//! The central system with a charger of the test's own over WebSocket on 127.0.0.1: it boots,
//! reports its status, is started, charges, is limited and stopped, as a real charger would.
use crate::protocol::{base64_encode, Message};
use crate::server::Central;
use crate::setup;
use crate::{Config, Role, FORMAT};
use plc_runtime_client::service::Plc;
use plc_runtime_client::IecValue;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::WebSocket;

pub(crate) struct FakePlc {
    pub values: Mutex<HashMap<String, IecValue>>,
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
        }
    }

    pub fn set(&self, path: &str, value: IecValue) {
        self.values.lock().unwrap().insert(path.into(), value);
    }

    fn get(&self, path: &str) -> Option<IecValue> {
        self.values.lock().unwrap().get(path).cloned()
    }
}

impl Plc for FakePlc {
    fn value(&self, path: &str) -> Option<IecValue> {
        self.get(path)
    }

    fn write(&self, path: &str, value: IecValue) -> Result<(), String> {
        self.set(path, value);
        Ok(())
    }

    fn problem(&self) -> Option<String> {
        None
    }

    fn runtime_version(&self) -> Option<String> {
        Some("procerion-runtime 0.82.0".into())
    }

    fn wait_change(&self, timeout: Duration) {
        std::thread::sleep(timeout.min(Duration::from_millis(10)));
    }
}

/// Waits until the program's variable has the value.
fn eventually(plc: &FakePlc, path: &str, value: IecValue) {
    let until = Instant::now() + Duration::from_secs(5);
    while plc.get(path) != Some(value.clone()) {
        assert!(
            Instant::now() < until,
            "{path} is {:?}, not {value:?}",
            plc.get(path)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A charger as the test plays it.
struct Charger {
    socket: WebSocket<TcpStream>,
    next: u32,
    /// The central system's calls not yet looked at: (action, payload).
    received: VecDeque<(String, Value)>,
    /// The answer's status per action; others are accepted.
    refuse: HashMap<&'static str, &'static str>,
}

fn connect(port: u16, id: &str, password: Option<&str>) -> Result<Charger, String> {
    let stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    let mut request = format!("ws://127.0.0.1:{port}/steve/websocket/CentralSystemService/{id}")
        .into_client_request()
        .map_err(|e| e.to_string())?;
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "ocpp1.6".parse().unwrap());
    if let Some(password) = password {
        let header = format!(
            "Basic {}",
            base64_encode(format!("{id}:{password}").as_bytes())
        );
        request
            .headers_mut()
            .insert("Authorization", header.parse().unwrap());
    }
    let (socket, response) = tungstenite::client::client(request, stream).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(tungstenite::Error::Http(response)) => {
            format!("HTTP {}", response.status().as_u16())
        }
        other => other.to_string(),
    })?;
    assert_eq!(
        response.headers().get("Sec-WebSocket-Protocol").unwrap(),
        "ocpp1.6"
    );
    socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    Ok(Charger {
        socket,
        next: 0,
        received: VecDeque::new(),
        refuse: HashMap::new(),
    })
}

impl Charger {
    /// Reads one message: answers the central system's calls and keeps them; gives a result.
    fn read(&mut self) -> Option<Message> {
        match self.socket.read() {
            Ok(tungstenite::Message::Text(text)) => {
                let message = Message::parse(text.as_str()).unwrap();
                if let Message::Call {
                    id,
                    action,
                    payload,
                } = &message
                {
                    let status = self
                        .refuse
                        .get(action.as_str())
                        .copied()
                        .unwrap_or("Accepted");
                    let reply = Message::Result {
                        id: id.clone(),
                        payload: json!({"status": status}),
                    };
                    self.socket
                        .send(tungstenite::Message::text(reply.text()))
                        .unwrap();
                    self.received.push_back((action.clone(), payload.clone()));
                }
                Some(message)
            }
            Ok(_) => None,
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                None
            }
            Err(e) => panic!("{e}"),
        }
    }

    /// A call to the central system and its answer.
    fn call(&mut self, action: &str, payload: Value) -> Value {
        self.next += 1;
        let id = format!("c{}", self.next);
        let message = Message::Call {
            id: id.clone(),
            action: action.into(),
            payload,
        };
        self.socket
            .send(tungstenite::Message::text(message.text()))
            .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < until, "no answer to {action}");
            match self.read() {
                Some(Message::Result {
                    id: answered,
                    payload,
                }) if answered == id => return payload,
                Some(Message::Error {
                    id: answered, code, ..
                }) if answered == id => return json!({"error": code}),
                _ => {}
            }
        }
    }

    /// The next call of `action` from the central system (the others before it are dropped).
    fn expect(&mut self, action: &str) -> Value {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            while let Some((name, payload)) = self.received.pop_front() {
                if name == action {
                    return payload;
                }
            }
            assert!(
                Instant::now() < until,
                "no {action} from the central system"
            );
            self.read();
        }
    }

    /// Whether the central system calls `action` within a while.
    fn calls_within(&mut self, action: &str, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        while Instant::now() < until {
            self.read();
            if self.received.iter().any(|(name, _)| name == action) {
                return true;
            }
        }
        false
    }
}

fn config() -> Config {
    let mut config = setup::new_setup();
    config.charge_points[0].id = "EVC04-1".into();
    config.charge_points[0].name = "Garage".into();
    config
}

fn sampled(values: &[(&str, &str, Option<&str>)]) -> Value {
    let samples: Vec<Value> = values
        .iter()
        .map(|(measurand, value, phase)| {
            let unit = match *measurand {
                "Energy.Active.Import.Register" => "Wh",
                "Power.Active.Import" => "W",
                "Current.Import" => "A",
                _ => "V",
            };
            let mut sample = json!({"value": value, "measurand": measurand, "unit": unit});
            if let Some(phase) = phase {
                sample["phase"] = json!(phase);
            }
            sample
        })
        .collect();
    json!([{"timestamp": "2026-12-13T10:00:00Z", "sampledValue": samples}])
}

#[test]
fn a_charger_boots_charges_with_the_programs_limit_and_is_started_and_stopped() {
    let config = config();
    config.check().unwrap();
    let plc = FakePlc::new(&[
        ("Ev1_LimitA", IecValue::Real(16.)),
        ("Ev1_Start", IecValue::Bool(false)),
        ("Ev1_Stop", IecValue::Bool(false)),
    ]);
    let central = Central::start(config, None, ([127, 0, 0, 1], 0).into()).unwrap();
    let port = central.local_addr().port();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| central.run(&plc, &stop));
        eventually(&plc, "Ev1_Online", IecValue::Bool(false));
        eventually(&plc, "Ev1_Status", IecValue::Int(-1));
        assert_eq!(
            connect(port, "Unknown", None).err().as_deref(),
            Some("HTTP 404")
        );

        let mut charger = connect(port, "EVC04-1", None).unwrap();
        eventually(&plc, "Ev1_Online", IecValue::Bool(true));
        let boot = charger.call(
            "BootNotification",
            json!({"chargePointVendor": "Vestel", "chargePointModel": "EVC04", "firmwareVersion": "3.75"}),
        );
        assert_eq!(boot["status"], "Accepted");
        assert_eq!(boot["interval"], 300);
        assert!(boot["currentTime"].as_str().unwrap().ends_with('Z'));
        let interval = charger.expect("ChangeConfiguration");
        assert_eq!(
            interval,
            json!({"key": "MeterValueSampleInterval", "value": "10"})
        );
        assert_eq!(
            charger.expect("TriggerMessage"),
            json!({"requestedMessage": "StatusNotification", "connectorId": 1})
        );
        let profile = charger.expect("SetChargingProfile");
        let schedule = &profile["csChargingProfiles"]["chargingSchedule"];
        assert_eq!(profile["connectorId"], 1);
        assert_eq!(
            profile["csChargingProfiles"]["chargingProfilePurpose"],
            "TxDefaultProfile"
        );
        assert_eq!(schedule["chargingRateUnit"], "A");
        assert_eq!(schedule["chargingSchedulePeriod"][0]["limit"], 16.0);
        eventually(&plc, "Ev1_LimitAccepted", IecValue::Bool(true));

        let heartbeat = charger.call("Heartbeat", json!({}));
        assert!(heartbeat["currentTime"].is_string());
        charger.call(
            "StatusNotification",
            json!({"connectorId": 1, "errorCode": "NoError", "status": "Preparing"}),
        );
        eventually(&plc, "Ev1_Status", IecValue::Int(1));
        eventually(&plc, "Ev1_CarConnected", IecValue::Bool(true));
        eventually(&plc, "Ev1_Error", IecValue::String("NoError".into()));

        // The program starts charging: a rising edge on Start.
        plc.set("Ev1_Start", IecValue::Bool(true));
        assert_eq!(
            charger.expect("RemoteStartTransaction"),
            json!({"connectorId": 1, "idTag": "PROCERION"})
        );
        let started = charger.call(
            "StartTransaction",
            json!({"connectorId": 1, "idTag": "PROCERION", "meterStart": 1000, "timestamp": "2026-12-13T10:00:00Z"}),
        );
        assert_eq!(started["idTagInfo"]["status"], "Accepted");
        let transaction = started["transactionId"].as_i64().unwrap() as i32;
        assert!(transaction > 0);
        eventually(&plc, "Ev1_Transaction", IecValue::Dint(transaction));
        eventually(&plc, "Ev1_IdTag", IecValue::String("PROCERION".into()));
        charger.call(
            "StatusNotification",
            json!({"connectorId": 1, "errorCode": "NoError", "status": "Charging"}),
        );
        charger.call(
            "MeterValues",
            json!({"connectorId": 1, "transactionId": transaction, "meterValue": sampled(&[
                ("Energy.Active.Import.Register", "2500", None),
                ("Power.Active.Import", "7200", None),
                ("Current.Import", "31.2", Some("L1")),
                ("Voltage", "230.5", Some("L1-N")),
            ])}),
        );
        eventually(&plc, "Ev1_Charging", IecValue::Bool(true));
        eventually(&plc, "Ev1_PowerKW", IecValue::Real(7.2));
        eventually(&plc, "Ev1_MeterKWh", IecValue::Lreal(2.5));
        eventually(&plc, "Ev1_SessionKWh", IecValue::Real(1.5));
        eventually(&plc, "Ev1_CurrentA", IecValue::Real(31.2));
        eventually(&plc, "Ev1_VoltageV", IecValue::Real(230.5));

        // A new limit, which the charger refuses; below 6 A it is a pause.
        charger.refuse.insert("SetChargingProfile", "Rejected");
        plc.set("Ev1_LimitA", IecValue::Real(10.04));
        let profile = charger.expect("SetChargingProfile");
        assert_eq!(
            profile["csChargingProfiles"]["chargingSchedule"]["chargingSchedulePeriod"][0]["limit"],
            10.0
        );
        eventually(&plc, "Ev1_LimitAccepted", IecValue::Bool(false));
        charger.refuse.clear();
        plc.set("Ev1_LimitA", IecValue::Real(4.));
        let pause = charger.expect("SetChargingProfile");
        assert_eq!(
            pause["csChargingProfiles"]["chargingSchedule"]["chargingSchedulePeriod"][0]["limit"],
            0.0
        );
        eventually(&plc, "Ev1_LimitAccepted", IecValue::Bool(true));
        // The same limit again is not sent.
        plc.set("Ev1_LimitA", IecValue::Real(3.));
        assert!(!charger.calls_within("SetChargingProfile", Duration::from_millis(1500)));

        // The program stops charging.
        plc.set("Ev1_Stop", IecValue::Bool(true));
        assert_eq!(
            charger.expect("RemoteStopTransaction"),
            json!({"transactionId": transaction})
        );
        charger.call(
            "StopTransaction",
            json!({"transactionId": transaction, "meterStop": 3000, "timestamp": "2026-12-13T11:00:00Z"}),
        );
        charger.call(
            "StatusNotification",
            json!({"connectorId": 1, "errorCode": "NoError", "status": "Finishing"}),
        );
        eventually(&plc, "Ev1_Transaction", IecValue::Dint(0));
        eventually(&plc, "Ev1_Charging", IecValue::Bool(false));
        eventually(&plc, "Ev1_PowerKW", IecValue::Real(0.));
        eventually(&plc, "Ev1_SessionKWh", IecValue::Real(2.));
        eventually(&plc, "Ev1_MeterKWh", IecValue::Lreal(3.));

        // An unknown call is answered with an error, not by closing.
        assert_eq!(
            charger.call("ReserveNow", json!({}))["error"],
            "NotImplemented"
        );
        drop(charger);
        eventually(&plc, "Ev1_Online", IecValue::Bool(false));
        eventually(&plc, "Ev1_Status", IecValue::Int(-1));
        eventually(&plc, "Ev1_CarConnected", IecValue::Bool(false));
        stop.store(true, Ordering::SeqCst);
    });
}

#[test]
fn a_password_and_a_list_of_tags_keep_strangers_out() {
    let mut config = config();
    config.password_secret = "OCPP_PASSWORD".into();
    config.accept_all = false;
    config.id_tags = vec!["04A2B3C4".into()];
    let plc = FakePlc::new(&[]);
    let central = Central::start(
        config,
        Some("riktig passord".into()),
        ([127, 0, 0, 1], 0).into(),
    )
    .unwrap();
    let port = central.local_addr().port();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| central.run(&plc, &stop));
        assert_eq!(
            connect(port, "EVC04-1", None).err().as_deref(),
            Some("HTTP 401")
        );
        assert_eq!(
            connect(port, "EVC04-1", Some("feil")).err().as_deref(),
            Some("HTTP 401")
        );
        let mut charger = connect(port, "EVC04-1", Some("riktig passord")).unwrap();
        let known = charger.call("Authorize", json!({"idTag": "04a2b3c4"}));
        assert_eq!(known["idTagInfo"]["status"], "Accepted");
        let stranger = charger.call("Authorize", json!({"idTag": "DEADBEEF"}));
        assert_eq!(stranger["idTagInfo"]["status"], "Invalid");
        let refused = charger.call(
            "StartTransaction",
            json!({"connectorId": 1, "idTag": "DEADBEEF", "meterStart": 0, "timestamp": "2026-12-13T10:00:00Z"}),
        );
        assert_eq!(refused["idTagInfo"]["status"], "Invalid");
        eventually(&plc, "Ev1_Transaction", IecValue::Dint(0));
        eventually(&plc, "Ev1_IdTag", IecValue::String("DEADBEEF".into()));
        // A new connection of the same charger takes over from the old one.
        let mut again = connect(port, "EVC04-1", Some("riktig passord")).unwrap();
        assert!(again.call("Heartbeat", json!({}))["currentTime"].is_string());
        eventually(&plc, "Ev1_Online", IecValue::Bool(true));
        drop(charger);
        stop.store(true, Ordering::SeqCst);
    });
}

#[test]
fn the_setup_builds_the_service_with_full_paths_and_the_secret() {
    use plc_runtime_client::extension_setup::{ProgramVariables, Variable};
    let mut setup = config();
    setup.password_secret = "OCPP_PASSWORD".into();
    setup.charge_points[0].points.remove(&Role::Tag);
    let charge_point = &setup.charge_points[0];
    let text = setup::declarations(charge_point);
    assert!(text.contains("Ev1_LimitA : REAL := 16.0;"), "{text}");
    assert!(text.contains("Ev1_Status : INT;"), "{text}");
    let variables = ProgramVariables {
        format: 1,
        instance: "MainInstance".into(),
        built: true,
        variables: charge_point
            .points
            .values()
            .map(|p| Variable {
                path: p.path.clone(),
                kind: p.kind.clone(),
                comment: String::new(),
            })
            .collect(),
    };
    let result = setup::build(&serde_json::to_value(&setup).unwrap(), &variables);
    result.check(crate::EXTENSION).unwrap();
    assert!(result.problems.is_empty(), "{:?}", result.problems);
    let service = result.service.unwrap();
    assert_eq!(service.secrets, ["OCPP_PASSWORD"]);
    assert_eq!(
        service.reads,
        [
            "MainInstance.Ev1_LimitA",
            "MainInstance.Ev1_Start",
            "MainInstance.Ev1_Stop"
        ]
    );
    assert!(service
        .writes
        .contains(&"MainInstance.Ev1_Status".to_owned()));
    let config: Config = serde_json::from_value(service.config).unwrap();
    assert_eq!(config.format, FORMAT);
    config.check().unwrap();
    // A variable the program does not have stops the build.
    let mut fewer = variables.clone();
    fewer.variables.retain(|v| v.path != "Ev1_Status");
    let missing = setup::build(&serde_json::to_value(&setup).unwrap(), &fewer);
    assert!(missing.service.is_none());
    assert_eq!(missing.problems.len(), 1);
    // A wrong type is a problem too.
    let mut wrong = setup.clone();
    wrong.charge_points[0]
        .points
        .get_mut(&Role::Start)
        .unwrap()
        .kind = "INT".into();
    assert!(wrong.check().unwrap_err().contains("Start"));
}

#[test]
fn an_idle_charger_is_asked_for_its_meter_and_the_stations_meter_counts_until_its_own_comes() {
    let config = config();
    let plc = FakePlc::new(&[("Ev1_LimitA", IecValue::Real(16.))]);
    let central = Central::start(config, None, ([127, 0, 0, 1], 0).into()).unwrap();
    let port = central.local_addr().port();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| central.run(&plc, &stop));
        let mut charger = connect(port, "EVC04-1", None).unwrap();
        charger.call(
            "BootNotification",
            json!({"chargePointVendor": "Vestel", "chargePointModel": "EVC04"}),
        );
        let keys: Vec<Value> = (0..4)
            .map(|_| charger.expect("ChangeConfiguration"))
            .collect();
        assert_eq!(
            keys,
            vec![
                json!({"key": "MeterValueSampleInterval", "value": "10"}),
                json!({"key": "MeterValuesSampledData", "value": "Energy.Active.Import.Register,Power.Active.Import,Current.Import,Voltage"}),
                json!({"key": "ClockAlignedDataInterval", "value": "60"}),
                json!({"key": "MeterValuesAlignedData", "value": "Energy.Active.Import.Register,Voltage"}),
            ]
        );
        charger.call(
            "StatusNotification",
            json!({"connectorId": 1, "errorCode": "NoError", "status": "Available"}),
        );
        // Without a car: the station's meter at the clock, no transaction.
        charger.call(
            "MeterValues",
            json!({"connectorId": 0, "meterValue": sampled(&[
                ("Energy.Active.Import.Register", "93000", None),
                ("Voltage", "234", Some("L1-N")),
            ])}),
        );
        eventually(&plc, "Ev1_MeterKWh", IecValue::Lreal(93.));
        eventually(&plc, "Ev1_VoltageV", IecValue::Real(234.));
        eventually(&plc, "Ev1_PowerKW", IecValue::Real(0.));
        // The connector's own meter, then the station's no longer counts.
        charger.call(
            "MeterValues",
            json!({"connectorId": 1, "meterValue": sampled(&[
                ("Energy.Active.Import.Register", "93100", None),
            ])}),
        );
        eventually(&plc, "Ev1_MeterKWh", IecValue::Lreal(93.1));
        charger.call(
            "MeterValues",
            json!({"connectorId": 0, "meterValue": sampled(&[
                ("Energy.Active.Import.Register", "99000", None),
            ])}),
        );
        charger.call("Heartbeat", json!({}));
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(plc.get("Ev1_MeterKWh"), Some(IecValue::Lreal(93.1)));
        stop.store(true, Ordering::SeqCst);
    });
}
