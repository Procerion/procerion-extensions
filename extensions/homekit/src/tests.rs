//! The bridge with a controller of the test's own: it pairs as the Home app does (SRP, Ed25519,
//! X25519, ChaCha20-Poly1305), reads the accessories, sets a switch and follows a sensor.
use crate::crypto::{self, hkdf, named_nonce, Signer};
use crate::server::{Bridge, Session};
use crate::store::Store;
use crate::{tlv, Accessory, Config, Kind, Point, FORMAT};
use plc_runtime_client::service::Plc;
use plc_runtime_client::IecValue;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) struct FakePlc {
    pub values: Mutex<HashMap<String, IecValue>>,
    pub written: Mutex<Vec<(String, IecValue)>>,
}

impl FakePlc {
    pub fn new(values: &[(&str, IecValue)]) -> Self {
        Self {
            values: Mutex::new(
                values
                    .iter()
                    .map(|(p, v)| (p.to_string(), v.clone()))
                    .collect(),
            ),
            written: Mutex::new(Vec::new()),
        }
    }

    pub fn set(&self, path: &str, value: IecValue) {
        self.values.lock().unwrap().insert(path.into(), value);
    }
}

impl Plc for FakePlc {
    fn value(&self, path: &str) -> Option<IecValue> {
        self.values.lock().unwrap().get(path).cloned()
    }

    fn write(&self, path: &str, value: IecValue) -> Result<(), String> {
        self.written
            .lock()
            .unwrap()
            .push((path.into(), value.clone()));
        self.set(path, value);
        Ok(())
    }

    fn problem(&self) -> Option<String> {
        None
    }

    fn runtime_version(&self) -> Option<String> {
        Some("procerion-runtime 0.80.0".into())
    }

    fn wait_change(&self, timeout: Duration) {
        std::thread::sleep(timeout.min(Duration::from_millis(20)));
    }
}

pub(crate) fn point(path: &str, kind: &str) -> Point {
    Point {
        path: path.into(),
        kind: kind.into(),
    }
}

pub(crate) fn house() -> Config {
    Config {
        format: FORMAT,
        name: "House".into(),
        setup_code: "031-45-154".into(),
        setup_id: "PRCN".into(),
        port: crate::DEFAULT_PORT,
        interval_ms: 100,
        forget: 0,
        accessories: vec![
            Accessory {
                id: "pump".into(),
                name: "Pump".into(),
                kind: Kind::Switch,
                value: point("Main.Pump", "BOOL"),
                ..Accessory::default()
            },
            Accessory {
                id: "room".into(),
                name: "Living room".into(),
                kind: Kind::Temperature,
                value: point("Main.Room", "REAL"),
                ..Accessory::default()
            },
            Accessory {
                id: "heat".into(),
                name: "Heating".into(),
                kind: Kind::Thermostat,
                value: point("Main.Room", "REAL"),
                target: Some(point("Main.Setpoint", "REAL")),
                enable: Some(point("Main.HeatOn", "BOOL")),
                heating: Some(point("Main.Heats", "BOOL")),
                ..Accessory::default()
            },
        ],
    }
}

/// A message of the bridge: its first line and its body.
fn take_message(buffer: &mut Vec<u8>) -> Option<(String, Vec<u8>)> {
    let end = buffer.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
    let length = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    if buffer.len() < end + 4 + length {
        return None;
    }
    let body = buffer[end + 4..end + 4 + length].to_vec();
    buffer.drain(..end + 4 + length);
    Some((head.lines().next().unwrap().to_owned(), body))
}

struct Controller {
    stream: TcpStream,
    session: Option<Session>,
    encrypted: Vec<u8>,
    plain: Vec<u8>,
    id: String,
    signer: Signer,
}

impl Controller {
    fn connect(address: std::net::SocketAddr) -> Self {
        let stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        Self {
            stream,
            session: None,
            encrypted: Vec::new(),
            plain: Vec::new(),
            id: "11111111-2222-3333-4444-555555555555".into(),
            signer: Signer::new(&[9u8; 32]),
        }
    }

    fn message(&mut self, wait: Duration) -> Option<(String, Vec<u8>)> {
        let until = Instant::now() + wait;
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(message) = take_message(&mut self.plain) {
                return Some(message);
            }
            if Instant::now() > until {
                return None;
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => return None,
                Ok(n) => match &mut self.session {
                    Some(session) => {
                        self.encrypted.extend(&chunk[..n]);
                        session.open(&mut self.encrypted, &mut self.plain).unwrap();
                    }
                    None => self.plain.extend(&chunk[..n]),
                },
                Err(_) => {}
            }
        }
    }

    fn request(&mut self, method: &str, path: &str, kind: &str, body: &[u8]) -> (u16, Vec<u8>) {
        let mut out = format!("{method} {path} HTTP/1.1\r\nHost: bridge\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        out.extend(body);
        let bytes = match &mut self.session {
            Some(session) => session.seal(&out),
            None => out,
        };
        self.stream.write_all(&bytes).unwrap();
        let (line, body) = self.message(Duration::from_secs(10)).expect("an answer");
        (line.split(' ').nth(1).unwrap().parse().unwrap(), body)
    }

    fn tlv(&mut self, path: &str, items: &[(u8, &[u8])]) -> Vec<(u8, Vec<u8>)> {
        let (status, body) = self.request(
            "POST",
            path,
            "application/pairing+tlv8",
            &tlv::encode(items),
        );
        assert_eq!(status, 200);
        tlv::decode(&body).unwrap()
    }

    fn json(&mut self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let text = if body.is_null() {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        let (status, body) = self.request(method, path, "application/hap+json", &text);
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    /// Pair Setup with `code`; the accessory's id and key, or its error.
    fn pair(&mut self, code: &str) -> Result<(String, Vec<u8>), u8> {
        let m2 = self.tlv("/pair-setup", &[(tlv::STATE, &[1]), (tlv::METHOD, &[0])]);
        if let Some(error) = tlv::get(&m2, tlv::ERROR) {
            return Err(error[0]);
        }
        let client = crate::srp::Client::new();
        let (key, m1, m2_expected) = client.proof(
            tlv::get(&m2, tlv::SALT).unwrap(),
            tlv::get(&m2, tlv::PUBLIC_KEY).unwrap(),
            code,
        );
        let m4 = self.tlv(
            "/pair-setup",
            &[
                (tlv::STATE, &[3]),
                (tlv::PUBLIC_KEY, client.public()),
                (tlv::PROOF, &m1),
            ],
        );
        if let Some(error) = tlv::get(&m4, tlv::ERROR) {
            return Err(error[0]);
        }
        assert_eq!(tlv::get(&m4, tlv::PROOF).unwrap(), m2_expected);
        let encrypt = hkdf(&key, b"Pair-Setup-Encrypt-Salt", b"Pair-Setup-Encrypt-Info");
        let x = hkdf(
            &key,
            b"Pair-Setup-Controller-Sign-Salt",
            b"Pair-Setup-Controller-Sign-Info",
        );
        let public = self.signer.public();
        let signature = self
            .signer
            .sign(&[x.as_slice(), self.id.as_bytes(), &public].concat());
        let inner = tlv::encode(&[
            (tlv::IDENTIFIER, self.id.as_bytes()),
            (tlv::PUBLIC_KEY, &public),
            (tlv::SIGNATURE, &signature),
        ]);
        let sealed = crypto::seal(&encrypt, named_nonce(b"PS-Msg05"), b"", &inner);
        let m6 = self.tlv(
            "/pair-setup",
            &[(tlv::STATE, &[5]), (tlv::ENCRYPTED_DATA, &sealed)],
        );
        if let Some(error) = tlv::get(&m6, tlv::ERROR) {
            return Err(error[0]);
        }
        let plain = crypto::open(
            &encrypt,
            named_nonce(b"PS-Msg06"),
            b"",
            tlv::get(&m6, tlv::ENCRYPTED_DATA).unwrap(),
        )
        .unwrap();
        let inner = tlv::decode(&plain).unwrap();
        let device = tlv::get(&inner, tlv::IDENTIFIER).unwrap().to_vec();
        let accessory_key = tlv::get(&inner, tlv::PUBLIC_KEY).unwrap().to_vec();
        let x = hkdf(
            &key,
            b"Pair-Setup-Accessory-Sign-Salt",
            b"Pair-Setup-Accessory-Sign-Info",
        );
        assert!(crypto::verify(
            &accessory_key,
            &[x.as_slice(), &device, &accessory_key].concat(),
            tlv::get(&inner, tlv::SIGNATURE).unwrap()
        ));
        Ok((String::from_utf8(device).unwrap(), accessory_key))
    }

    /// Pair Verify; after it the connection is encrypted.
    fn verify(&mut self, accessory_key: &[u8]) -> Result<(), u8> {
        let (private, public) = crypto::ephemeral();
        let m2 = self.tlv(
            "/pair-verify",
            &[(tlv::STATE, &[1]), (tlv::PUBLIC_KEY, &public)],
        );
        let accessory = tlv::get(&m2, tlv::PUBLIC_KEY).unwrap().to_vec();
        let shared = crypto::agree(private, &accessory).unwrap();
        let key = hkdf(
            &shared,
            b"Pair-Verify-Encrypt-Salt",
            b"Pair-Verify-Encrypt-Info",
        );
        let plain = crypto::open(
            &key,
            named_nonce(b"PV-Msg02"),
            b"",
            tlv::get(&m2, tlv::ENCRYPTED_DATA).unwrap(),
        )
        .unwrap();
        let inner = tlv::decode(&plain).unwrap();
        let device = tlv::get(&inner, tlv::IDENTIFIER).unwrap();
        assert!(crypto::verify(
            accessory_key,
            &[accessory.as_slice(), device, &public].concat(),
            tlv::get(&inner, tlv::SIGNATURE).unwrap()
        ));
        let signature = self
            .signer
            .sign(&[public.as_slice(), self.id.as_bytes(), &accessory].concat());
        let inner = tlv::encode(&[
            (tlv::IDENTIFIER, self.id.as_bytes()),
            (tlv::SIGNATURE, &signature),
        ]);
        let sealed = crypto::seal(&key, named_nonce(b"PV-Msg03"), b"", &inner);
        let m4 = self.tlv(
            "/pair-verify",
            &[(tlv::STATE, &[3]), (tlv::ENCRYPTED_DATA, &sealed)],
        );
        if let Some(error) = tlv::get(&m4, tlv::ERROR) {
            return Err(error[0]);
        }
        self.session = Some(Session::new(
            hkdf(&shared, b"Control-Salt", b"Control-Read-Encryption-Key"),
            hkdf(&shared, b"Control-Salt", b"Control-Write-Encryption-Key"),
        ));
        Ok(())
    }
}

fn find<'a>(accessories: &'a Value, aid: u64, kind: &str) -> &'a Value {
    accessories["accessories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["aid"] == aid)
        .unwrap()["services"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["characteristics"].as_array().unwrap())
        .find(|c| c["type"] == kind)
        .unwrap()
}

#[test]
fn the_home_app_pairs_reads_the_accessories_sets_a_switch_and_follows_a_sensor() {
    let plc = FakePlc::new(&[
        ("Main.Pump", IecValue::Bool(false)),
        ("Main.Room", IecValue::Real(21.5)),
        ("Main.Setpoint", IecValue::Real(20.0)),
        ("Main.HeatOn", IecValue::Bool(true)),
        ("Main.Heats", IecValue::Bool(false)),
    ]);
    let bridge = Bridge::start(
        house(),
        Store::in_memory(),
        ([127, 0, 0, 1], 0).into(),
        "0.1.0",
    )
    .unwrap();
    let address = bridge.local_addr();
    assert!(bridge.hub().texts().contains(&"sf=1".to_owned()));
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| bridge.run(&plc, &stop, false));
        // Before pairing nothing is shown.
        let mut stranger = Controller::connect(address);
        assert_eq!(stranger.json("GET", "/accessories", &Value::Null).0, 470);
        // A wrong code is refused, the right one pairs.
        let mut phone = Controller::connect(address);
        assert_eq!(phone.pair("031-45-155"), Err(tlv::ERROR_AUTHENTICATION));
        let (device, key) = phone.pair("031-45-154").unwrap();
        assert_eq!(device, bridge.hub().store.device_id());
        assert!(bridge.hub().texts().contains(&"sf=0".to_owned()));
        // A second pairing is not possible once paired.
        assert_eq!(
            Controller::connect(address).pair("031-45-154"),
            Err(tlv::ERROR_UNAVAILABLE)
        );
        // Pair Verify with a key the bridge does not know fails.
        let mut other = Controller::connect(address);
        other.signer = Signer::new(&[8u8; 32]);
        assert_eq!(other.verify(&key), Err(tlv::ERROR_AUTHENTICATION));
        // Verified, the accessories come.
        let mut phone = Controller::connect(address);
        phone.verify(&key).unwrap();
        let (status, accessories) = phone.json("GET", "/accessories", &Value::Null);
        assert_eq!(status, 200);
        assert_eq!(accessories["accessories"].as_array().unwrap().len(), 4);
        let on = find(&accessories, 2, "25");
        assert_eq!(on["value"], json!(false));
        assert_eq!(find(&accessories, 3, "11")["value"], json!(21.5));
        assert_eq!(find(&accessories, 4, "33")["valid-values"], json!([0, 1]));
        assert_eq!(find(&accessories, 4, "35")["value"], json!(20.0));
        let on_iid = on["iid"].as_u64().unwrap();
        let room_iid = find(&accessories, 3, "11")["iid"].as_u64().unwrap();
        // The Home app sets the switch.
        let (status, _) = phone.json(
            "PUT",
            "/characteristics",
            &json!({"characteristics": [{"aid": 2, "iid": on_iid, "value": true}]}),
        );
        assert_eq!(status, 204);
        assert_eq!(
            plc.written.lock().unwrap().last().unwrap(),
            &("Main.Pump".to_owned(), IecValue::Bool(true))
        );
        // A setpoint outside the range, and a sensor, are refused.
        let target = find(&accessories, 4, "35")["iid"].as_u64().unwrap();
        let (status, answer) = phone.json(
            "PUT",
            "/characteristics",
            &json!({"characteristics": [
                {"aid": 4, "iid": target, "value": 60.0},
                {"aid": 3, "iid": room_iid, "value": 1.0},
            ]}),
        );
        assert_eq!(status, 207);
        assert_eq!(answer["characteristics"][0]["status"], json!(-70410));
        assert_eq!(answer["characteristics"][1]["status"], json!(-70404));
        let (status, _) = phone.json(
            "PUT",
            "/characteristics",
            &json!({"characteristics": [{"aid": 4, "iid": target, "value": 22.5}]}),
        );
        assert_eq!(status, 204);
        assert_eq!(plc.value("Main.Setpoint"), Some(IecValue::Real(22.5)));
        // Values are read, and the sensor followed.
        let (status, values) = phone.json(
            "GET",
            &format!("/characteristics?id=2.{on_iid},3.{room_iid}"),
            &Value::Null,
        );
        assert_eq!(status, 200);
        assert_eq!(values["characteristics"][0]["value"], json!(true));
        let (status, _) = phone.json(
            "PUT",
            "/characteristics",
            &json!({"characteristics": [{"aid": 3, "iid": room_iid, "ev": true}]}),
        );
        assert_eq!(status, 204);
        std::thread::sleep(Duration::from_millis(200));
        plc.set("Main.Room", IecValue::Real(19.0));
        let (line, body) = phone.message(Duration::from_secs(5)).expect("an event");
        assert_eq!(line, "EVENT/1.0 200 OK");
        let event: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            event["characteristics"][0],
            json!({"aid": 3, "iid": room_iid, "value": 19.0})
        );
        // The pairings are listed; removing the only administrator unpairs the bridge.
        let list = phone.tlv("/pairings", &[(tlv::STATE, &[1]), (tlv::METHOD, &[5])]);
        assert_eq!(
            tlv::get(&list, tlv::IDENTIFIER).unwrap(),
            phone.id.as_bytes()
        );
        let id = phone.id.clone();
        let removed = phone.tlv(
            "/pairings",
            &[
                (tlv::STATE, &[1]),
                (tlv::METHOD, &[4]),
                (tlv::IDENTIFIER, id.as_bytes()),
            ],
        );
        assert_eq!(tlv::state(&removed), Some(2));
        assert!(!bridge.hub().store.paired());
        assert!(
            phone.message(Duration::from_secs(2)).is_none(),
            "the connection is closed"
        );
        stop.store(true, Ordering::SeqCst);
    });
}

#[test]
fn the_setup_payload_and_the_codes_are_as_homekit_reads_them() {
    assert!(crate::valid_code("031-45-154"));
    for code in [
        "111-11-111",
        "123-45-678",
        "876-54-321",
        "12345678",
        "123-45-67a",
    ] {
        assert!(!crate::valid_code(code), "{code}");
    }
    for _ in 0..50 {
        assert!(crate::valid_code(&crate::new_code()));
        assert!(crate::valid_setup_id(&crate::new_setup_id()));
    }
    // HAP-NodeJS's example: code 031-45-154, category 2 (bridge), setup id 1QJ8.
    assert_eq!(
        crate::setup_uri("031-45-154", "1QJ8", 2).unwrap(),
        "X-HM://0023ISYWY1QJ8"
    );
    assert_eq!(crate::base64(b"Man"), "TWFu");
    assert_eq!(crate::base64(b"Ma"), "TWE=");
    assert_eq!(crate::base64(b"M"), "TQ==");
    let config = house();
    config.check().unwrap();
    let (reads, writes) = config.uses();
    assert_eq!(reads, ["Main.Room", "Main.Heats"]);
    assert_eq!(writes, ["Main.Pump", "Main.Setpoint", "Main.HeatOn"]);
    let mut wrong = house();
    wrong.accessories[1].value.kind = "BOOL".into();
    assert!(wrong.check().unwrap_err().contains("number"));
    let mut twice = house();
    twice.accessories[1].id = "pump".into();
    assert!(twice.check().is_err());
}
