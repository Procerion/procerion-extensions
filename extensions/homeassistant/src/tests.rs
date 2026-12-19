use super::*;
use plc_runtime_client::IecValue;
use std::collections::HashMap;
use std::net::TcpListener;
use std::sync::Mutex;

/// A broker on 127.0.0.1: takes one connection at a time, answers CONNECT and SUBSCRIBE,
/// records what clients subscribe to and publish, and sends each client the messages put in
/// `outbox`.
struct Broker {
    address: String,
    subscribed: Arc<Mutex<Vec<String>>>,
    outbox: Arc<Mutex<Vec<Vec<u8>>>>,
    /// What clients published: (topic, message, retain).
    published: Arc<Mutex<Vec<(String, String, bool)>>>,
    /// The will of the last CONNECT: (topic, message).
    will: Arc<Mutex<Option<(String, String)>>>,
}

fn text(body: &[u8], at: &mut usize) -> String {
    let length = u16::from_be_bytes([body[*at], body[*at + 1]]) as usize;
    let text = String::from_utf8_lossy(&body[*at + 2..*at + 2 + length]).into_owned();
    *at += 2 + length;
    text
}

fn broker() -> Broker {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let broker = Broker {
        address: listener.local_addr().unwrap().to_string(),
        subscribed: Arc::default(),
        outbox: Arc::default(),
        published: Arc::default(),
        will: Arc::default(),
    };
    let (subscribed, outbox, published, will) = (
        broker.subscribed.clone(),
        broker.outbox.clone(),
        broker.published.clone(),
        broker.will.clone(),
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(20)));
            let mut framer = Framer::default();
            let mut chunk = [0u8; 4096];
            let mut ready = false;
            'client: loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => framer.push(&chunk[..n]),
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
                while let Ok(Some(packet)) = framer.next(1 << 20) {
                    match packet {
                        Packet::Other { kind: 1, body, .. } => {
                            let flags = body[7];
                            let mut at = 10;
                            let _client = text(&body, &mut at);
                            if flags & 0x04 != 0 {
                                let topic = text(&body, &mut at);
                                let message = text(&body, &mut at);
                                *will.lock().unwrap() = Some((topic, message));
                            }
                            let _ = stream.write_all(&[0x20, 2, 0, 0]);
                        }
                        Packet::Other { kind: 8, body, .. } => {
                            let mut at = 2;
                            let mut codes = Vec::new();
                            while at < body.len() {
                                let filter = text(&body, &mut at);
                                codes.push(body[at]);
                                at += 1;
                                subscribed.lock().unwrap().push(filter);
                            }
                            let mut answer = vec![0x90, 2 + codes.len() as u8, body[0], body[1]];
                            answer.extend(codes);
                            let _ = stream.write_all(&answer);
                            ready = true;
                        }
                        Packet::Publish {
                            topic,
                            payload,
                            qos,
                            retain,
                            packet_id,
                        } => {
                            published.lock().unwrap().push((
                                topic,
                                String::from_utf8_lossy(&payload).into_owned(),
                                retain,
                            ));
                            if qos == 1 {
                                let _ = stream.write_all(&mqtt::puback(packet_id.unwrap_or(0)));
                            }
                        }
                        Packet::Other { kind: 12, .. } => {
                            let _ = stream.write_all(&[0xD0, 0]);
                        }
                        Packet::Other { kind: 14, .. } => break 'client,
                        _ => {}
                    }
                }
                if ready {
                    for message in outbox.lock().unwrap().drain(..) {
                        let _ = stream.write_all(&message);
                    }
                }
            }
        }
    });
    broker
}

/// The program as the service sees it.
#[derive(Default)]
struct FakePlc {
    values: Mutex<HashMap<String, IecValue>>,
    problem: Mutex<Option<String>>,
    writes: Mutex<Vec<(String, IecValue)>>,
}

impl Plc for FakePlc {
    fn value(&self, path: &str) -> Option<IecValue> {
        self.values.lock().unwrap().get(path).cloned()
    }

    fn write(&self, path: &str, value: IecValue) -> Result<(), String> {
        self.writes
            .lock()
            .unwrap()
            .push((path.to_owned(), value.clone()));
        self.values.lock().unwrap().insert(path.to_owned(), value);
        Ok(())
    }

    fn problem(&self) -> Option<String> {
        self.problem.lock().unwrap().clone()
    }

    fn runtime_version(&self) -> Option<String> {
        Some("procerion-runtime 0.79.0".into())
    }

    fn wait_change(&self, timeout: Duration) {
        std::thread::sleep(timeout.min(Duration::from_millis(10)));
    }
}

fn config(address: &str) -> Config {
    serde_json::from_str(&format!(
        r#"{{"format":1,"broker":{{"url":"mqtt://{address}","timeout_ms":2000,"status_topic":"procerion/house/status"}},
        "home_assistant":{{"node_id":"house-plc","base":"procerion/house","min_interval_ms":100,"device":{{"name":"House PLC"}},"entities":[
          {{"id":"floor_heat","name":"Floor heat","component":"switch","path":"Main.FloorHeat","type":"BOOL"}},
          {{"id":"living","name":"Living room","component":"climate","path":"Main.LivingTemp","type":"REAL","min":5,"max":30,"step":0.5,
            "target":{{"path":"Main.LivingSet","type":"REAL"}},"enable":{{"path":"Main.LivingOn","type":"BOOL"}}}}]}}}}"#
    ))
    .unwrap()
}

#[test]
fn the_configuration_is_checked_and_names_what_it_reads_and_writes() {
    let config = config("127.0.0.1:1883");
    config.check().unwrap();
    let (reads, writes) = config.uses();
    assert_eq!(reads, ["Main.LivingTemp"]);
    assert_eq!(
        writes,
        ["Main.FloorHeat", "Main.LivingSet", "Main.LivingOn"]
    );
    assert!(config.secrets().is_empty());
    let mut wrong = config.clone();
    wrong.broker.status_topic.clear();
    assert!(wrong.check().is_err());
    let mut wrong = config.clone();
    wrong.broker.url = "http://x".into();
    assert!(wrong.check().unwrap_err().contains("mqtt://"));
    let mut wrong = config;
    wrong.format = 2;
    assert!(wrong.check().is_err());
}

#[test]
fn home_assistant_finds_the_entities_sees_their_states_and_sets_them() {
    let broker = broker();
    let plc = Arc::new(FakePlc::default());
    for (path, value) in [
        ("Main.FloorHeat", IecValue::Bool(false)),
        ("Main.LivingTemp", IecValue::Real(0.0)),
        ("Main.LivingSet", IecValue::Real(20.0)),
        ("Main.LivingOn", IecValue::Bool(false)),
    ] {
        plc.values.lock().unwrap().insert(path.into(), value);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let (plc, stop, config) = (plc.clone(), stop.clone(), config(&broker.address));
        std::thread::spawn(move || {
            Service {
                config,
                plc: &*plc,
                password: None,
                stop,
                version: "test".into(),
            }
            .run()
        })
    };
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(
                Instant::now() < deadline,
                "{what}: {:?}",
                broker.published.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let count = |topic: &str, message: &str| {
        broker
            .published
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, m, _)| t == topic && (message.is_empty() || m == message))
            .count()
    };
    let send = |topic: &str, message: &str, retain: bool| {
        let mut packet = mqtt::publish(topic, message.as_bytes(), 0, retain, None);
        if retain {
            packet[0] |= 1;
        }
        broker.outbox.lock().unwrap().push(packet);
    };
    let value = |path: &str| plc.values.lock().unwrap().get(path).cloned().unwrap();
    wait("the configs and the states", &|| {
        count("homeassistant/switch/house-plc/floor_heat/config", "") == 1
            && count("homeassistant/climate/house-plc/living/config", "") == 1
            && count("procerion/house/floor_heat/state", "false") == 1
            && count("procerion/house/living/current", "0") == 1
            && count("procerion/house/living/mode", "off") == 1
            && count("procerion/house/status", "online") == 1
    });
    assert_eq!(
        *broker.will.lock().unwrap(),
        Some(("procerion/house/status".into(), "offline".into()))
    );
    assert!(broker.published.lock().unwrap().iter().any(|(t, m, _)| t
        == "homeassistant/switch/house-plc/floor_heat/config"
        && m.contains("procerion-runtime 0.79.0")));
    let subscribed = broker.subscribed.lock().unwrap().clone();
    for filter in [
        "homeassistant/status",
        "homeassistant/+/house-plc/+/config",
        "procerion/house/+/set",
        "procerion/house/+/+/set",
    ] {
        assert!(
            subscribed.iter().any(|s| s == filter),
            "{filter}: {subscribed:?}"
        );
    }
    assert!(broker
        .published
        .lock()
        .unwrap()
        .iter()
        .all(|(t, _, retain)| *retain || !t.starts_with("procerion/house/")));
    // Commands from Home Assistant reach the program; the states follow.
    send("procerion/house/floor_heat/set", "ON", false);
    send("procerion/house/living/target/set", "21.5", false);
    send("procerion/house/living/mode/set", "heat", false);
    wait("the commands", &|| {
        value("Main.FloorHeat") == IecValue::Bool(true)
            && value("Main.LivingOn") == IecValue::Bool(true)
    });
    assert_eq!(value("Main.LivingSet"), IecValue::Real(21.5));
    wait("the new states", &|| {
        count("procerion/house/floor_heat/state", "true") == 1
            && count("procerion/house/living/target", "21.5") == 1
    });
    // A setpoint outside the limits, and a retained (old) command, are not written.
    let written = plc.writes.lock().unwrap().len();
    send("procerion/house/living/target/set", "99", false);
    send("procerion/house/floor_heat/set", "OFF", true);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(plc.writes.lock().unwrap().len(), written);
    // A config this PLC announced before but the setup no longer has is removed.
    send("homeassistant/sensor/house-plc/old/config", "{}", true);
    wait("the old config removed", &|| {
        broker
            .published
            .lock()
            .unwrap()
            .iter()
            .any(|(t, m, retain)| {
                t == "homeassistant/sensor/house-plc/old/config" && m.is_empty() && *retain
            })
    });
    // Home Assistant started again: the configs and the states once more.
    send("homeassistant/status", "online", false);
    wait("announced again", &|| {
        count("homeassistant/climate/house-plc/living/config", "") == 2
            && count("procerion/house/floor_heat/state", "true") == 2
    });
    // The runtime cannot be reached: Home Assistant shows the entities as unavailable.
    *plc.problem.lock().unwrap() = Some("The runtime did not answer".into());
    wait("offline", &|| {
        count("procerion/house/status", "offline") == 1
    });
    *plc.problem.lock().unwrap() = None;
    wait("online again", &|| {
        count("procerion/house/status", "online") == 3
    });
    stop.store(true, Ordering::SeqCst);
    thread.join().unwrap();
    // The broker takes the last message in its own thread: wait for it.
    wait("offline when stopped", &|| {
        count("procerion/house/status", "offline") == 2
    });
}
