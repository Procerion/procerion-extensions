//! The bridge on the network: HTTP/1.1 over TCP, plain until Pair Verify and encrypted after
//! it, with the pairing messages (`/pair-setup`, `/pair-verify`, `/pairings`), the accessory
//! database (`/accessories`), the values (`/characteristics`) and events when a value a
//! controller asked to follow changes. Each connection has a thread of its own; the
//! announcement by multicast DNS follows the pairing state and the configuration number.
use crate::crypto::{self, counter_nonce, hkdf, named_nonce};
use crate::database::{self, Database};
use crate::store::{Pairing, Store};
use crate::tlv::{
    self, ERROR_AUTHENTICATION, ERROR_BUSY, ERROR_MAX_PEERS, ERROR_MAX_TRIES, ERROR_UNAVAILABLE,
    ERROR_UNKNOWN,
};
use crate::{hex, unhex, Config, BRIDGE};
use plc_runtime_client::mdns::{Advertised, Responder, HOMEKIT};
use plc_runtime_client::service::Plc;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

const MAX_CONNECTIONS: usize = 16;
/// Wrong setup codes before Pair Setup stops for good (until the service starts again).
const MAX_TRIES: u32 = 100;
const MAX_REQUEST: usize = 64 * 1024;
/// The most plain bytes in one encrypted frame.
const FRAME: usize = 1024;
const READ_WAIT: Duration = Duration::from_millis(100);

/// A request of a controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// The first whole request in `buffer`, taken out of it; none until it has all come.
pub fn take_request(buffer: &mut Vec<u8>) -> Result<Option<Request>, String> {
    let Some(end) = find(buffer, b"\r\n\r\n") else {
        return if buffer.len() > MAX_REQUEST {
            Err("a request without an end".into())
        } else {
            Ok(None)
        };
    };
    let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let method = first.next().unwrap_or("").to_owned();
    let path = first.next().unwrap_or("").to_owned();
    let mut length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().map_err(|_| "a bad Content-Length")?;
            }
        }
    }
    if length > MAX_REQUEST {
        return Err("a request too large".into());
    }
    let total = end + 4 + length;
    if buffer.len() < total {
        return Ok(None);
    }
    let body = buffer[end + 4..total].to_vec();
    buffer.drain(..total);
    Ok(Some(Request { method, path, body }))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        207 => "Multi-Status",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        422 => "Unprocessable Entity",
        470 => "Connection Authorization Required",
        _ => "Internal Server Error",
    }
}

/// An HTTP response.
pub fn response(status: u16, content_type: Option<&str>, body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status} {}\r\n", reason(status)).into_bytes();
    if let Some(kind) = content_type {
        out.extend(format!("Content-Type: {kind}\r\n").as_bytes());
    }
    if status != 204 {
        out.extend(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    out.extend(b"\r\n");
    out.extend(body);
    out
}

const TLV8: &str = "application/pairing+tlv8";
const JSON: &str = "application/hap+json";

fn pairing_answer(items: &[(u8, &[u8])]) -> Vec<u8> {
    response(200, Some(TLV8), &tlv::encode(items))
}

fn pairing_error(state: u8, error: u8) -> Vec<u8> {
    pairing_answer(&[(tlv::STATE, &[state]), (tlv::ERROR, &[error])])
}

fn json_answer(status: u16, value: &Value) -> Vec<u8> {
    response(status, Some(JSON), value.to_string().as_bytes())
}

/// The encryption of one verified connection: a key and a counter each way.
pub struct Session {
    read_key: [u8; 32],
    write_key: [u8; 32],
    read_count: u64,
    write_count: u64,
}

impl Session {
    pub fn new(read_key: [u8; 32], write_key: [u8; 32]) -> Self {
        Self {
            read_key,
            write_key,
            read_count: 0,
            write_count: 0,
        }
    }

    /// The accessory's session after Pair Verify, from the shared secret.
    pub fn accessory(shared: &[u8; 32]) -> Self {
        Self::new(
            hkdf(shared, b"Control-Salt", b"Control-Write-Encryption-Key"),
            hkdf(shared, b"Control-Salt", b"Control-Read-Encryption-Key"),
        )
    }

    /// `plain` in frames of at most 1024 bytes: the length (little-endian, also the
    /// authenticated data), the encrypted bytes and the tag.
    pub fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in plain.chunks(FRAME) {
            let length = (chunk.len() as u16).to_le_bytes();
            out.extend(length);
            out.extend(crypto::seal(
                &self.write_key,
                counter_nonce(self.write_count),
                &length,
                chunk,
            ));
            self.write_count += 1;
        }
        out
    }

    /// The whole frames at the front of `encrypted`, opened into `plain`; an error when one
    /// does not open (the connection is then closed).
    pub fn open(
        &mut self,
        encrypted: &mut Vec<u8>,
        plain: &mut Vec<u8>,
    ) -> Result<(), &'static str> {
        loop {
            if encrypted.len() < 2 {
                return Ok(());
            }
            let length = u16::from_le_bytes([encrypted[0], encrypted[1]]) as usize;
            if length > FRAME {
                return Err("a frame that does not open");
            }
            let total = 2 + length + 16;
            if encrypted.len() < total {
                return Ok(());
            }
            let opened = crypto::open(
                &self.read_key,
                counter_nonce(self.read_count),
                &encrypted[..2],
                &encrypted[2..total],
            )
            .ok_or("a frame that does not open")?;
            self.read_count += 1;
            plain.extend(opened);
            encrypted.drain(..total);
        }
    }
}

/// What the bridge knows of one connection.
#[derive(Default)]
struct Peer {
    controller: Option<String>,
    subscribed: BTreeSet<(u64, u64)>,
    events: Vec<(u64, u64, Value)>,
    close: bool,
}

/// What the connections share.
pub struct Hub {
    pub store: Store,
    pub config: Config,
    pub database: Database,
    setup_owner: Option<u64>,
    tries: u32,
    peers: BTreeMap<u64, Peer>,
    values: HashMap<(u64, u64), Value>,
    config_number: u32,
    /// The pairing state changed: the announcement must say so.
    changed: bool,
}

impl Hub {
    /// The texts of the announcement.
    pub fn texts(&self) -> Vec<String> {
        let device = self.store.device_id();
        let mut texts = vec![
            format!("c#={}", self.config_number),
            "ff=0".into(),
            format!("id={device}"),
            format!("md={}", self.config.name.trim()),
            "pv=1.1".into(),
            "s#=1".into(),
            format!("sf={}", if self.store.paired() { 0 } else { 1 }),
            format!("ci={BRIDGE}"),
        ];
        if !self.config.setup_id.is_empty() {
            let hash = crypto::sha512(&[self.config.setup_id.as_bytes(), device.as_bytes()]);
            texts.push(format!("sh={}", crate::base64(&hash[..4])));
        }
        texts
    }

    pub fn config_number(&self) -> u32 {
        self.config_number
    }
}

/// The bridge: its listening socket and what its connections share.
pub struct Bridge {
    hub: Mutex<Hub>,
    listener: TcpListener,
}

impl Bridge {
    /// The bridge of `config` on `listen`, with what `store` keeps.
    pub fn start(
        config: Config,
        mut store: Store,
        listen: SocketAddr,
        version: &str,
    ) -> Result<Self, String> {
        if store.forget(config.forget) {
            eprintln!("HomeKit: every pairing is forgotten, as the setup asked");
        }
        let ids: Vec<&str> = config.accessories.iter().map(|a| a.id.as_str()).collect();
        let aids = store.aids(&ids);
        let database = Database::new(&config, &aids, store.device_id(), version);
        let config_number = store.config_number(&database.shape());
        store.save()?;
        let listener = TcpListener::bind(listen).map_err(|e| format!("{listen}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(Self {
            hub: Mutex::new(Hub {
                store,
                config,
                database,
                setup_owner: None,
                tries: 0,
                peers: BTreeMap::new(),
                values: HashMap::new(),
                config_number,
                changed: false,
            }),
            listener,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.listener.local_addr().expect("a bound listener")
    }

    pub fn hub(&self) -> std::sync::MutexGuard<'_, Hub> {
        self.hub.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What the announcement says.
    pub fn advertised(&self) -> Advertised {
        let hub = self.hub();
        let device: String = hub
            .store
            .device_id()
            .chars()
            .filter(|c| *c != ':')
            .collect();
        Advertised {
            kind: HOMEKIT.into(),
            name: hub.config.name.trim().to_owned(),
            host: format!(
                "procerion-{}.local",
                device[device.len().saturating_sub(6)..].to_ascii_lowercase()
            ),
            port: self.local_addr().port(),
            texts: hub.texts(),
        }
    }

    /// Serves until `stop`: connections, events, and (with `announce`) the announcement.
    pub fn run(&self, plc: &dyn Plc, stop: &AtomicBool, announce: bool) {
        let responder = if announce {
            match Responder::start(self.advertised()) {
                Ok(responder) => Some(responder),
                Err(e) => {
                    eprintln!("HomeKit: the Home app cannot find the bridge: multicast DNS on port 5353: {e}");
                    None
                }
            }
        } else {
            None
        };
        let interval = Duration::from_millis(self.hub().config.interval_ms as u64);
        std::thread::scope(|scope| {
            let mut next_id = 0u64;
            while !stop.load(Ordering::SeqCst) {
                loop {
                    match self.listener.accept() {
                        Ok((stream, _)) => {
                            next_id += 1;
                            let id = next_id;
                            {
                                let mut hub = self.hub();
                                if hub.peers.len() >= MAX_CONNECTIONS {
                                    continue;
                                }
                                hub.peers.insert(id, Peer::default());
                            }
                            scope.spawn(move || Connection::new(id, stream).serve(self, plc, stop));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => break,
                    }
                }
                plc.wait_change(interval.min(READ_WAIT));
                let announce_again = self.notice(plc);
                if announce_again {
                    if let Some(responder) = &responder {
                        responder.update(self.advertised());
                    }
                }
            }
            for peer in self.hub().peers.values_mut() {
                peer.close = true;
            }
        });
    }

    /// Looks at the values and gives the changed ones to the connections that follow them;
    /// whether the announcement must change.
    pub fn notice(&self, plc: &dyn Plc) -> bool {
        let mut hub = self.hub();
        let hub = &mut *hub;
        for c in hub.database.characteristics.iter().filter(|c| c.events()) {
            let Some(value) = c.value(plc) else { continue };
            let key = (c.aid, c.iid);
            let before = hub.values.insert(key, value.clone());
            if before.is_some_and(|b| b != value) {
                for peer in hub.peers.values_mut() {
                    if peer.subscribed.contains(&key) {
                        peer.events.push((c.aid, c.iid, value.clone()));
                    }
                }
            }
        }
        std::mem::take(&mut hub.changed)
    }
}

/// Pair Verify between M1 and M3: the shared secret, its key, both public keys.
type Verifying = ([u8; 32], [u8; 32], [u8; 32], Vec<u8>);

/// One controller's connection.
struct Connection {
    id: u64,
    stream: TcpStream,
    session: Option<Session>,
    srp: Option<crate::srp::Server>,
    setup_key: Option<[u8; 64]>,
    verify: Option<Verifying>,
    /// The verified controller and whether it is an administrator.
    controller: Option<(String, bool)>,
    plain: Vec<u8>,
    encrypted: Vec<u8>,
}

impl Connection {
    fn new(id: u64, stream: TcpStream) -> Self {
        Self {
            id,
            stream,
            session: None,
            srp: None,
            setup_key: None,
            verify: None,
            controller: None,
            plain: Vec::new(),
            encrypted: Vec::new(),
        }
    }

    fn send(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let out = match &mut self.session {
            Some(session) => session.seal(bytes),
            None => bytes.to_vec(),
        };
        self.stream.write_all(&out)
    }

    fn serve(mut self, bridge: &Bridge, plc: &dyn Plc, stop: &AtomicBool) {
        let _ = self.stream.set_nonblocking(false);
        let _ = self.stream.set_read_timeout(Some(READ_WAIT));
        let _ = self.stream.set_nodelay(true);
        let mut chunk = [0u8; 4096];
        'serving: while !stop.load(Ordering::SeqCst) {
            match self.stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => match &mut self.session {
                    Some(session) => {
                        self.encrypted.extend(&chunk[..n]);
                        if session.open(&mut self.encrypted, &mut self.plain).is_err() {
                            break;
                        }
                    }
                    None => self.plain.extend(&chunk[..n]),
                },
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => break,
            }
            loop {
                let request = match take_request(&mut self.plain) {
                    Ok(Some(request)) => request,
                    Ok(None) => break,
                    Err(_) => break 'serving,
                };
                let (answer, session) = self.handle(&request, bridge, plc);
                if self.send(&answer).is_err() {
                    break 'serving;
                }
                if session.is_some() {
                    self.session = session;
                }
            }
            let (events, close) = {
                let mut hub = bridge.hub();
                match hub.peers.get_mut(&self.id) {
                    Some(peer) => (std::mem::take(&mut peer.events), peer.close),
                    None => (Vec::new(), true),
                }
            };
            if !events.is_empty() && self.session.is_some() {
                let list: Vec<Value> = events
                    .iter()
                    .map(|(aid, iid, value)| json!({"aid": aid, "iid": iid, "value": value}))
                    .collect();
                let body = json!({ "characteristics": list }).to_string();
                let mut message = format!(
                    "EVENT/1.0 200 OK\r\nContent-Type: {JSON}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                message.extend(body.as_bytes());
                if self.send(&message).is_err() {
                    break;
                }
            }
            if close {
                break;
            }
        }
        let mut hub = bridge.hub();
        hub.peers.remove(&self.id);
        if hub.setup_owner == Some(self.id) {
            hub.setup_owner = None;
        }
    }

    /// The answer to a request, and the session that starts after it is sent.
    fn handle(
        &mut self,
        request: &Request,
        bridge: &Bridge,
        plc: &dyn Plc,
    ) -> (Vec<u8>, Option<Session>) {
        let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
        let verified = self.session.is_some();
        let unauthorized = || json_answer(470, &json!({"status": -70401}));
        match (request.method.as_str(), path) {
            ("POST", "/pair-setup") if !verified => (self.pair_setup(&request.body, bridge), None),
            ("POST", "/pair-verify") if !verified => self.pair_verify(&request.body, bridge),
            ("POST", "/identify") if !verified => {
                if bridge.hub().store.paired() {
                    (json_answer(400, &json!({"status": -70401})), None)
                } else {
                    eprintln!("HomeKit: the Home app asks the bridge to show itself");
                    (response(204, None, b""), None)
                }
            }
            ("POST", "/pairings") if verified => (self.pairings(&request.body, bridge), None),
            ("GET", "/accessories") if verified => {
                let hub = bridge.hub();
                (json_answer(200, &hub.database.json(plc)), None)
            }
            ("GET", "/characteristics") if verified => (self.read(query, bridge, plc), None),
            ("PUT", "/characteristics") if verified => {
                (self.write(&request.body, bridge, plc), None)
            }
            (_, "/accessories" | "/characteristics" | "/pairings") => (unauthorized(), None),
            _ => (response(404, None, b""), None),
        }
    }

    fn pair_setup(&mut self, body: &[u8], bridge: &Bridge) -> Vec<u8> {
        let Ok(items) = tlv::decode(body) else {
            return response(400, None, b"");
        };
        let mut hub = bridge.hub();
        match tlv::state(&items) {
            Some(1) => {
                if hub.store.paired() {
                    return pairing_error(2, ERROR_UNAVAILABLE);
                }
                if hub.tries >= MAX_TRIES {
                    return pairing_error(2, ERROR_MAX_TRIES);
                }
                if hub.setup_owner.is_some_and(|owner| owner != self.id) {
                    return pairing_error(2, ERROR_BUSY);
                }
                hub.setup_owner = Some(self.id);
                let server = crate::srp::Server::new(&hub.config.setup_code);
                let answer = pairing_answer(&[
                    (tlv::STATE, &[2]),
                    (tlv::SALT, server.salt()),
                    (tlv::PUBLIC_KEY, server.public()),
                ]);
                self.srp = Some(server);
                answer
            }
            Some(3) => {
                let Some(server) = self.srp.take() else {
                    return pairing_error(4, ERROR_UNKNOWN);
                };
                let (Some(a), Some(proof)) = (
                    tlv::get(&items, tlv::PUBLIC_KEY),
                    tlv::get(&items, tlv::PROOF),
                ) else {
                    return pairing_error(4, ERROR_UNKNOWN);
                };
                match server.verify(a, proof) {
                    Some((key, server_proof)) => {
                        self.setup_key = Some(key);
                        pairing_answer(&[(tlv::STATE, &[4]), (tlv::PROOF, &server_proof)])
                    }
                    None => {
                        hub.tries += 1;
                        hub.setup_owner = None;
                        eprintln!("HomeKit: a pairing with a wrong setup code was refused");
                        pairing_error(4, ERROR_AUTHENTICATION)
                    }
                }
            }
            Some(5) => {
                hub.setup_owner = None;
                let Some(secret) = self.setup_key.take() else {
                    return pairing_error(6, ERROR_UNKNOWN);
                };
                let key = hkdf(
                    &secret,
                    b"Pair-Setup-Encrypt-Salt",
                    b"Pair-Setup-Encrypt-Info",
                );
                let Some(plain) = tlv::get(&items, tlv::ENCRYPTED_DATA)
                    .and_then(|data| crypto::open(&key, named_nonce(b"PS-Msg05"), b"", data))
                else {
                    return pairing_error(6, ERROR_AUTHENTICATION);
                };
                let Ok(inner) = tlv::decode(&plain) else {
                    return pairing_error(6, ERROR_UNKNOWN);
                };
                let (Some(id), Some(public), Some(signature)) = (
                    tlv::get(&inner, tlv::IDENTIFIER),
                    tlv::get(&inner, tlv::PUBLIC_KEY),
                    tlv::get(&inner, tlv::SIGNATURE),
                ) else {
                    return pairing_error(6, ERROR_UNKNOWN);
                };
                let x = hkdf(
                    &secret,
                    b"Pair-Setup-Controller-Sign-Salt",
                    b"Pair-Setup-Controller-Sign-Info",
                );
                let signed = [x.as_slice(), id, public].concat();
                if !crypto::verify(public, &signed, signature) {
                    return pairing_error(6, ERROR_AUTHENTICATION);
                }
                if hub.store.paired() {
                    return pairing_error(6, ERROR_UNAVAILABLE);
                }
                let pairing = Pairing {
                    id: String::from_utf8_lossy(id).into_owned(),
                    public: hex(public),
                    admin: true,
                };
                if hub.store.add_pairing(pairing).is_err() {
                    return pairing_error(6, ERROR_MAX_PEERS);
                }
                if let Err(e) = hub.store.save() {
                    eprintln!("HomeKit: the pairing could not be kept: {e}");
                }
                hub.changed = true;
                eprintln!("HomeKit: paired with the Home app");
                let signer = hub.store.signer();
                let own = signer.public();
                let device = hub.store.device_id().as_bytes().to_vec();
                let x = hkdf(
                    &secret,
                    b"Pair-Setup-Accessory-Sign-Salt",
                    b"Pair-Setup-Accessory-Sign-Info",
                );
                let signature = signer.sign(&[x.as_slice(), &device, &own].concat());
                let inner = tlv::encode(&[
                    (tlv::IDENTIFIER, &device),
                    (tlv::PUBLIC_KEY, &own),
                    (tlv::SIGNATURE, &signature),
                ]);
                let sealed = crypto::seal(&key, named_nonce(b"PS-Msg06"), b"", &inner);
                pairing_answer(&[(tlv::STATE, &[6]), (tlv::ENCRYPTED_DATA, &sealed)])
            }
            _ => pairing_error(2, ERROR_UNKNOWN),
        }
    }

    fn pair_verify(&mut self, body: &[u8], bridge: &Bridge) -> (Vec<u8>, Option<Session>) {
        let Ok(items) = tlv::decode(body) else {
            return (response(400, None, b""), None);
        };
        let hub = bridge.hub();
        match tlv::state(&items) {
            Some(1) => {
                let Some(peer) = tlv::get(&items, tlv::PUBLIC_KEY).filter(|p| p.len() == 32) else {
                    return (pairing_error(2, ERROR_UNKNOWN), None);
                };
                let (private, own) = crypto::ephemeral();
                let Some(shared) = crypto::agree(private, peer) else {
                    return (pairing_error(2, ERROR_UNKNOWN), None);
                };
                let device = hub.store.device_id().as_bytes().to_vec();
                let signature = hub
                    .store
                    .signer()
                    .sign(&[own.as_slice(), &device, peer].concat());
                let key = hkdf(
                    &shared,
                    b"Pair-Verify-Encrypt-Salt",
                    b"Pair-Verify-Encrypt-Info",
                );
                let inner =
                    tlv::encode(&[(tlv::IDENTIFIER, &device), (tlv::SIGNATURE, &signature)]);
                let sealed = crypto::seal(&key, named_nonce(b"PV-Msg02"), b"", &inner);
                self.verify = Some((shared, key, own, peer.to_vec()));
                (
                    pairing_answer(&[
                        (tlv::STATE, &[2]),
                        (tlv::PUBLIC_KEY, &own),
                        (tlv::ENCRYPTED_DATA, &sealed),
                    ]),
                    None,
                )
            }
            Some(3) => {
                let Some((shared, key, own, peer)) = self.verify.take() else {
                    return (pairing_error(4, ERROR_UNKNOWN), None);
                };
                let Some(plain) = tlv::get(&items, tlv::ENCRYPTED_DATA)
                    .and_then(|data| crypto::open(&key, named_nonce(b"PV-Msg03"), b"", data))
                else {
                    return (pairing_error(4, ERROR_AUTHENTICATION), None);
                };
                let Ok(inner) = tlv::decode(&plain) else {
                    return (pairing_error(4, ERROR_UNKNOWN), None);
                };
                let (Some(id), Some(signature)) = (
                    tlv::get(&inner, tlv::IDENTIFIER),
                    tlv::get(&inner, tlv::SIGNATURE),
                ) else {
                    return (pairing_error(4, ERROR_UNKNOWN), None);
                };
                let id = String::from_utf8_lossy(id).into_owned();
                let Some(pairing) = hub.store.pairing(&id).cloned() else {
                    return (pairing_error(4, ERROR_AUTHENTICATION), None);
                };
                let public = unhex(&pairing.public).unwrap_or_default();
                let signed = [peer.as_slice(), id.as_bytes(), &own].concat();
                if !crypto::verify(&public, &signed, signature) {
                    return (pairing_error(4, ERROR_AUTHENTICATION), None);
                }
                drop(hub);
                self.controller = Some((id.clone(), pairing.admin));
                if let Some(peer) = bridge.hub().peers.get_mut(&self.id) {
                    peer.controller = Some(id);
                }
                (
                    pairing_answer(&[(tlv::STATE, &[4])]),
                    Some(Session::accessory(&shared)),
                )
            }
            _ => (pairing_error(2, ERROR_UNKNOWN), None),
        }
    }

    fn pairings(&mut self, body: &[u8], bridge: &Bridge) -> Vec<u8> {
        let Ok(items) = tlv::decode(body) else {
            return response(400, None, b"");
        };
        if !self.controller.as_ref().is_some_and(|(_, admin)| *admin) {
            return pairing_error(2, ERROR_AUTHENTICATION);
        }
        let mut hub = bridge.hub();
        let hub = &mut *hub;
        match tlv::get(&items, tlv::METHOD).and_then(|m| m.first().copied()) {
            Some(3) => {
                let (Some(id), Some(public)) = (
                    tlv::get(&items, tlv::IDENTIFIER),
                    tlv::get(&items, tlv::PUBLIC_KEY),
                ) else {
                    return pairing_error(2, ERROR_UNKNOWN);
                };
                let admin =
                    tlv::get(&items, tlv::PERMISSIONS).is_some_and(|p| p.first() == Some(&1));
                let pairing = Pairing {
                    id: String::from_utf8_lossy(id).into_owned(),
                    public: hex(public),
                    admin,
                };
                match hub.store.add_pairing(pairing) {
                    Ok(()) => {}
                    Err("no room") => return pairing_error(2, ERROR_MAX_PEERS),
                    Err(_) => return pairing_error(2, ERROR_UNKNOWN),
                }
                let _ = hub.store.save();
                pairing_answer(&[(tlv::STATE, &[2])])
            }
            Some(4) => {
                let Some(id) = tlv::get(&items, tlv::IDENTIFIER) else {
                    return pairing_error(2, ERROR_UNKNOWN);
                };
                let removed = hub.store.remove_pairing(&String::from_utf8_lossy(id));
                let _ = hub.store.save();
                if !hub.store.paired() {
                    hub.changed = true;
                    eprintln!("HomeKit: the Home app removed the bridge; it can be paired again");
                }
                for peer in hub.peers.values_mut() {
                    if peer
                        .controller
                        .as_ref()
                        .is_some_and(|c| removed.contains(c))
                    {
                        peer.close = true;
                    }
                }
                pairing_answer(&[(tlv::STATE, &[2])])
            }
            Some(5) => {
                let mut list: Vec<(u8, Vec<u8>)> = vec![(tlv::STATE, vec![2])];
                for (i, pairing) in hub.store.pairings().iter().enumerate() {
                    if i > 0 {
                        list.push((tlv::SEPARATOR, Vec::new()));
                    }
                    list.push((tlv::IDENTIFIER, pairing.id.as_bytes().to_vec()));
                    list.push((tlv::PUBLIC_KEY, unhex(&pairing.public).unwrap_or_default()));
                    list.push((tlv::PERMISSIONS, vec![u8::from(pairing.admin)]));
                }
                let borrowed: Vec<(u8, &[u8])> =
                    list.iter().map(|(k, v)| (*k, v.as_slice())).collect();
                pairing_answer(&borrowed)
            }
            _ => pairing_error(2, ERROR_UNKNOWN),
        }
    }

    fn read(&self, query: &str, bridge: &Bridge, plc: &dyn Plc) -> Vec<u8> {
        let ids = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("id="))
            .unwrap_or("");
        let hub = bridge.hub();
        let mut all_ok = true;
        let mut list = Vec::new();
        for item in ids.split(',').filter(|s| !s.is_empty()) {
            let parsed = item
                .split_once('.')
                .and_then(|(a, i)| Some((a.parse::<u64>().ok()?, i.parse::<u64>().ok()?)));
            let Some((aid, iid)) = parsed else {
                return response(400, None, b"");
            };
            let outcome = match hub.database.find(aid, iid) {
                None => Err(database::MISSING),
                Some(c) if !c.readable() => Err(-70405),
                Some(c) => c.value(plc).ok_or(database::COMMUNICATION),
            };
            match outcome {
                Ok(value) => {
                    list.push(json!({"aid": aid, "iid": iid, "value": value, "status": 0}))
                }
                Err(status) => {
                    all_ok = false;
                    list.push(json!({"aid": aid, "iid": iid, "status": status}));
                }
            }
        }
        if all_ok {
            for item in &mut list {
                if let Some(map) = item.as_object_mut() {
                    map.remove("status");
                }
            }
            json_answer(200, &json!({ "characteristics": list }))
        } else {
            json_answer(207, &json!({ "characteristics": list }))
        }
    }

    fn write(&self, body: &[u8], bridge: &Bridge, plc: &dyn Plc) -> Vec<u8> {
        let Ok(request) = serde_json::from_slice::<Value>(body) else {
            return response(400, None, b"");
        };
        let Some(items) = request["characteristics"].as_array() else {
            return response(400, None, b"");
        };
        let mut statuses = Vec::new();
        for item in items {
            let (Some(aid), Some(iid)) = (item["aid"].as_u64(), item["iid"].as_u64()) else {
                return response(400, None, b"");
            };
            let found = bridge.hub().database.find(aid, iid).cloned();
            let status = match found {
                None => database::MISSING,
                Some(c) => {
                    let mut status = database::OK;
                    if let Some(follow) = item.get("ev") {
                        let follow = follow.as_bool().or_else(|| follow.as_u64().map(|n| n != 0));
                        match follow {
                            _ if !c.events() => status = database::NO_EVENTS,
                            Some(follow) => {
                                if let Some(peer) = bridge.hub().peers.get_mut(&self.id) {
                                    if follow {
                                        peer.subscribed.insert((aid, iid));
                                    } else {
                                        peer.subscribed.remove(&(aid, iid));
                                    }
                                }
                            }
                            None => status = database::INVALID,
                        }
                    }
                    if let (database::OK, Some(value)) = (status, item.get("value")) {
                        if let Err(failed) = c.write(plc, value) {
                            status = failed;
                        } else if c.kind == "14" {
                            eprintln!("HomeKit: the Home app asks an accessory to show itself");
                        }
                    }
                    status
                }
            };
            statuses.push((aid, iid, status));
        }
        if statuses.iter().all(|(_, _, s)| *s == database::OK) {
            response(204, None, b"")
        } else {
            let list: Vec<Value> = statuses
                .iter()
                .map(|(aid, iid, status)| json!({"aid": aid, "iid": iid, "status": status}))
                .collect();
            json_answer(207, &json!({ "characteristics": list }))
        }
    }
}
