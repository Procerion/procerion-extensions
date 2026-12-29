//! Instruments on USB, GPIB or anything else that VISA reaches, through the VISA the user has
//! installed (NI-VISA, Keysight IO Libraries, Rohde & Schwarz VISA). It is loaded when it is
//! asked for; nothing of it comes with Procerion. The declarations are our own, from the
//! functions and numbers that the open VISA specification (VPP-4.3) fixes for every maker.
use procerion_i18n::{format, tr};
use std::ffi::{c_char, CStr, CString};
use std::sync::Arc;
use std::time::Duration;

type Status = i32;
type Handle = u32;
type Description = [c_char; 256];

const TIMED_OUT: Status = 0xBFFF_0015_u32 as i32;
const NOTHING_FOUND: Status = 0xBFFF_0011_u32 as i32;
const TIMEOUT: u32 = 0x3FFF_001A;
const TERMINATOR_ENABLED: u32 = 0x3FFF_0038;
/// More are not listed.
const MOST: usize = 20;

/// The functions used.
#[derive(Clone, Copy)]
pub struct Functions {
    pub open_default_rm: unsafe extern "system" fn(*mut Handle) -> Status,
    pub find_rsrc: unsafe extern "system" fn(Handle, *const c_char, *mut Handle, *mut u32, *mut c_char) -> Status,
    pub find_next: unsafe extern "system" fn(Handle, *mut c_char) -> Status,
    pub open: unsafe extern "system" fn(Handle, *const c_char, u32, u32, *mut Handle) -> Status,
    pub close: unsafe extern "system" fn(Handle) -> Status,
    pub set_attribute: unsafe extern "system" fn(Handle, u32, usize) -> Status,
    pub write: unsafe extern "system" fn(Handle, *const u8, u32, *mut u32) -> Status,
    pub read: unsafe extern "system" fn(Handle, *mut u8, u32, *mut u32) -> Status,
    pub status_desc: unsafe extern "system" fn(Handle, Status, *mut c_char) -> Status,
}

/// An open VISA with its resource manager.
struct Manager {
    functions: Functions,
    handle: Handle,
    /// Holds the functions; none in tests.
    _library: Option<libloading::Library>,
}

impl Drop for Manager {
    fn drop(&mut self) {
        // SAFETY: the handle came from this library, which is still loaded.
        unsafe { (self.functions.close)(self.handle) };
    }
}

fn load() -> Result<(Functions, libloading::Library), String> {
    let names: &[&str] = if cfg!(windows) {
        &["visa64.dll", "visa32.dll"]
    } else if cfg!(target_os = "macos") {
        &["/Library/Frameworks/VISA.framework/VISA", "/Library/Frameworks/RsVisa.framework/RsVisa"]
    } else {
        &["libvisa.so", "libvisa.so.0", "librsvisa.so"]
    };
    for name in names {
        // SAFETY: a VISA library runs nothing but its own set-up when it is loaded, and each
        // function has the signature that VPP-4.3 gives it.
        unsafe {
            let Ok(library) = libloading::Library::new(name) else {
                continue;
            };
            macro_rules! symbol {
                ($name:literal) => {
                    match library.get($name) {
                        Ok(found) => *found,
                        Err(_) => continue,
                    }
                };
            }
            let functions = Functions {
                open_default_rm: symbol!(b"viOpenDefaultRM\0"),
                find_rsrc: symbol!(b"viFindRsrc\0"),
                find_next: symbol!(b"viFindNext\0"),
                open: symbol!(b"viOpen\0"),
                close: symbol!(b"viClose\0"),
                set_attribute: symbol!(b"viSetAttribute\0"),
                write: symbol!(b"viWrite\0"),
                read: symbol!(b"viRead\0"),
                status_desc: symbol!(b"viStatusDesc\0"),
            };
            return Ok((functions, library));
        }
    }
    Err(tr("VISA is not installed on this computer. It comes from the maker of the instrument or of the adapter, for example NI-VISA or Keysight IO Libraries.").into())
}

impl Manager {
    fn open(functions: Functions, library: Option<libloading::Library>) -> Result<Arc<Self>, String> {
        let mut handle = 0;
        // SAFETY: writes one handle.
        let status = unsafe { (functions.open_default_rm)(&mut handle) };
        if status < 0 {
            return Err(format("VISA did not start: {}", &[&format!("{status:#010X}")]));
        }
        Ok(Arc::new(Self {
            functions,
            handle,
            _library: library,
        }))
    }

    /// What a status means, in VISA's own words.
    fn why(&self, status: Status) -> String {
        let mut text: Description = [0; 256];
        // SAFETY: VISA writes at most 256 characters with the zero that ends them.
        let known = unsafe { (self.functions.status_desc)(self.handle, status, text.as_mut_ptr()) };
        let text = spelled(&text);
        if known < 0 || text.is_empty() {
            format!("{status:#010X}")
        } else {
            text
        }
    }

    /// The resources with an instrument on them, without the computer's own serial ports.
    fn found(&self) -> Result<Vec<String>, String> {
        let mut list = 0;
        let mut count = 0;
        let mut text: Description = [0; 256];
        let mut names = Vec::new();
        // SAFETY: the expression ends with a zero, and each name has room for 256 characters.
        unsafe {
            let status = (self.functions.find_rsrc)(self.handle, c"?*INSTR".as_ptr(), &mut list, &mut count, text.as_mut_ptr());
            if status == NOTHING_FOUND {
                return Ok(names);
            }
            if status < 0 {
                return Err(self.why(status));
            }
            names.push(spelled(&text));
            for _ in 1..count.min(200) {
                if (self.functions.find_next)(list, text.as_mut_ptr()) < 0 {
                    break;
                }
                names.push(spelled(&text));
            }
            (self.functions.close)(list);
        }
        names.retain(|n| !n.to_ascii_uppercase().starts_with("ASRL"));
        names.truncate(MOST);
        Ok(names)
    }
}

fn spelled(text: &Description) -> String {
    let mut text = *text;
    text[255] = 0;
    // SAFETY: it ends with a zero, at the last place at the latest.
    let text = unsafe { CStr::from_ptr(text.as_ptr()) };
    text.to_string_lossy().trim().to_owned()
}

/// An instrument opened through VISA.
pub struct Session {
    manager: Arc<Manager>,
    handle: Handle,
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the handle is this session's own.
        unsafe { (self.manager.functions.close)(self.handle) };
    }
}

impl Session {
    /// Opens the resource; the only instrument that is found when none is named.
    pub fn open(resource: &str) -> Result<Self, String> {
        let (functions, library) = load()?;
        Self::with(functions, Some(library), resource)
    }

    pub fn with(functions: Functions, library: Option<libloading::Library>, resource: &str) -> Result<Self, String> {
        let manager = Manager::open(functions, library)?;
        let named = if resource.is_empty() {
            let mut found = manager.found()?;
            match found.len() {
                0 => return Err(tr("VISA finds no instrument. Check the cable and that the instrument is on.").into()),
                1 => found.remove(0),
                _ => {
                    return Err(format(
                        "VISA finds several instruments. Copy one of them into the field: {}",
                        &[&found.join(", ")],
                    ))
                }
            }
        } else {
            resource.to_owned()
        };
        let name = CString::new(named.as_str()).map_err(|e| e.to_string())?;
        let mut handle = 0;
        // SAFETY: the name ends with a zero, and one handle is written. No lock is asked for.
        let status = unsafe { (functions.open)(manager.handle, name.as_ptr(), 0, 3000, &mut handle) };
        if status < 0 {
            return Err(format("{} did not open: {}", &[&named, &manager.why(status)]));
        }
        let session = Self { manager, handle };
        if named.to_ascii_uppercase().ends_with("SOCKET") {
            // A socket has no other end of a message than the line's.
            session.set(TERMINATOR_ENABLED, 1);
        }
        Ok(session)
    }

    fn set(&self, attribute: u32, value: usize) {
        // SAFETY: the attributes used take a number.
        unsafe { (self.manager.functions.set_attribute)(self.handle, attribute, value) };
    }

    pub fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.set(TIMEOUT, 3000);
        let mut written = 0;
        // SAFETY: as many bytes as the slice has.
        let status = unsafe { (self.manager.functions.write)(self.handle, bytes.as_ptr(), bytes.len() as u32, &mut written) };
        if status < 0 || written as usize != bytes.len() {
            return Err(self.manager.why(status));
        }
        Ok(())
    }

    /// Reads into `buffer`; 0 when nothing came in time. The end of a message without an end of
    /// line gets one.
    pub fn receive(&mut self, buffer: &mut Vec<u8>, timeout: Duration) -> Result<usize, String> {
        self.set(TIMEOUT, timeout.as_millis().clamp(1, 60_000) as usize);
        let mut bytes = [0; 4096];
        let mut count = 0;
        // SAFETY: at most as many bytes as the buffer has.
        let status = unsafe { (self.manager.functions.read)(self.handle, bytes.as_mut_ptr(), bytes.len() as u32, &mut count) };
        let count = (count as usize).min(bytes.len());
        buffer.extend_from_slice(&bytes[..count]);
        match status {
            TIMED_OUT => Ok(count),
            0 if count > 0 && bytes[count - 1] != b'\n' => {
                buffer.push(b'\n');
                Ok(count + 1)
            }
            status if status < 0 => Err(self.manager.why(status)),
            _ => Ok(count),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Mutex;

    static ASKED: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    const NAMES: [&str; 3] = [
        "ASRL1::INSTR",
        "USB0::0xFFFF::0x0001::1234::INSTR",
        "GPIB0::7::INSTR",
    ];

    fn put(text: &str, to: *mut c_char) {
        for (n, byte) in text.bytes().chain([0]).enumerate() {
            // SAFETY: shorter than the 256 characters there are.
            unsafe { *to.add(n) = byte as c_char };
        }
    }
    unsafe extern "system" fn open_default_rm(handle: *mut Handle) -> Status {
        *handle = 1;
        0
    }
    unsafe extern "system" fn find_two(_: Handle, _: *const c_char, list: *mut Handle, count: *mut u32, name: *mut c_char) -> Status {
        *list = 2;
        *count = 2;
        put(NAMES[0], name);
        0
    }
    unsafe extern "system" fn find_next(list: Handle, name: *mut c_char) -> Status {
        assert_eq!(list, 2);
        put(NAMES[1], name);
        0
    }
    unsafe extern "system" fn open(rm: Handle, name: *const c_char, _: u32, _: u32, handle: *mut Handle) -> Status {
        assert_eq!(rm, 1);
        *handle = 3;
        if CStr::from_ptr(name).to_str() == Ok(NAMES[1]) {
            0
        } else {
            NOTHING_FOUND
        }
    }
    unsafe extern "system" fn close(_: Handle) -> Status {
        0
    }
    unsafe extern "system" fn set_attribute(handle: Handle, _: u32, _: usize) -> Status {
        assert_eq!(handle, 3);
        0
    }
    unsafe extern "system" fn write(_: Handle, bytes: *const u8, count: u32, written: *mut u32) -> Status {
        *ASKED.lock().unwrap() = std::slice::from_raw_parts(bytes, count as usize).to_vec();
        *written = count;
        0
    }
    unsafe extern "system" fn read(_: Handle, bytes: *mut u8, _: u32, count: *mut u32) -> Status {
        let asked = std::mem::take(&mut *ASKED.lock().unwrap());
        let answer: &[u8] = match asked.as_slice() {
            b"*IDN?\n" => b"Example,USB meter,1234",
            b"FUNC?\n" => b"\"CURR:DC\"\n",
            b"READ?\n" => b"+1.25E-1\n",
            _ => {
                *count = 0;
                return TIMED_OUT;
            }
        };
        std::ptr::copy_nonoverlapping(answer.as_ptr(), bytes, answer.len());
        *count = answer.len() as u32;
        0
    }
    unsafe extern "system" fn status_desc(_: Handle, _: Status, text: *mut c_char) -> Status {
        put("VI_ERROR_RSRC_NFOUND", text);
        0
    }

    /// A VISA with a serial port and one USB instrument.
    pub const FUNCTIONS: Functions = Functions {
        open_default_rm,
        find_rsrc: find_two,
        find_next,
        open,
        close,
        set_attribute,
        write,
        read,
        status_desc,
    };

    #[test]
    fn the_only_instrument_is_found_and_answers() {
        let mut session = Session::with(FUNCTIONS, None, "").unwrap();
        session.send(b"*IDN?\n").unwrap();
        let mut answer = Vec::new();
        let wait = Duration::from_millis(10);
        assert!(session.receive(&mut answer, wait).unwrap() > 0);
        assert_eq!(answer, b"Example,USB meter,1234\n");
        assert_eq!(session.receive(&mut answer, wait), Ok(0));
        let refused = Session::with(FUNCTIONS, None, "GPIB0::9::INSTR").err().unwrap();
        assert!(refused.contains("GPIB0::9") && refused.contains("NFOUND"), "{refused}");
    }

    #[test]
    fn a_choice_between_several_is_the_users() {
        unsafe extern "system" fn find_three(rm: Handle, what: *const c_char, list: *mut Handle, count: *mut u32, name: *mut c_char) -> Status {
            let status = find_two(rm, what, list, count, name);
            put(NAMES[2], name);
            status
        }
        let several = Functions {
            find_rsrc: find_three,
            ..FUNCTIONS
        };
        let error = Session::with(several, None, "").err().unwrap();
        assert!(error.contains(NAMES[1]) && error.contains(NAMES[2]), "{error}");
    }
}
