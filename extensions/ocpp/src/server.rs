//! The central system: one WebSocket connection per charger, and the program's values.
//!
//! Each connection has a thread that answers the charger and sends what waits in its outbox.
//! [`Central::run`] looks at the program's values each interval: a changed current limit
//! becomes a charging profile, a rising edge on Start or Stop a remote start or stop, and the
//! chargers' state is written into the program when it changes.
use crate::protocol::{self, Message, Readings, SUBPROTOCOL};
use crate::{number_value, text_value, value_number, ChargePoint, Config, Role, Shape, Status};
use plc_runtime_client::service::Plc;
use plc_runtime_client::IecValue;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::{HeaderValue, StatusCode};

/// How long a call to a charger waits for its answer.
const ANSWER: Duration = Duration::from_secs(30);
/// How often a quiet charger is pinged.
const PING: Duration = Duration::from_secs(60);
/// How long the connection thread waits for the charger each round.
const POLL: Duration = Duration::from_millis(100);
/// The highest current limit sent (A).
const MAX_LIMIT: f64 = 500.;
/// Below this a charger cannot charge (IEC 61851): the limit becomes 0, a pause.
const MIN_CURRENT: f64 = 6.;

/// What the central system knows about one charger.
#[derive(Default)]
struct Station {
    /// Grows with each connection; an older connection stops when it sees a newer one.
    generation: u64,
    online: bool,
    /// The charger has been given the meter interval and asked for its status.
    configured: bool,
    status: Option<Status>,
    error: String,
    transaction: Option<i32>,
    meter_start_wh: Option<f64>,
    readings: Readings,
    /// The charger's own connector has sent its meter; the station's meter (connector 0) is
    /// then no longer used.
    own_meter: bool,
    tag: String,
    accepted: Option<bool>,
    /// Calls for the connection to send: (action, payload).
    outbox: VecDeque<(String, Value)>,
    limit_sent: Option<f64>,
    limit_pending: bool,
    start_before: Option<bool>,
    stop_before: Option<bool>,
    written: HashMap<Role, IecValue>,
}

/// The configuration and the chargers' state, shared by the connections.
pub struct Hub {
    pub config: Config,
    password: Option<String>,
    stations: Vec<Mutex<Station>>,
    next_transaction: AtomicI32,
}

impl Hub {
    fn station(&self, index: usize) -> MutexGuard<'_, Station> {
        self.stations[index]
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn charge_point(&self, index: usize) -> &ChargePoint {
        &self.config.charge_points[index]
    }

    /// Whether an id tag may charge at this charger: its own remote tag always may.
    fn accepts(&self, index: usize, tag: &str) -> bool {
        self.config.accepts(tag) || self.charge_point(index).remote_tag() == tag
    }

    /// The answer to a call from the charger.
    fn answer(
        &self,
        index: usize,
        action: &str,
        payload: &Value,
    ) -> Result<Value, (&'static str, String)> {
        let charge_point = self.charge_point(index);
        let mine = |payload: &Value| {
            payload
                .get("connectorId")
                .and_then(Value::as_u64)
                .is_none_or(|c| c == u64::from(charge_point.connector))
        };
        let text = |name: &str| payload.get(name).and_then(Value::as_str).unwrap_or("");
        let tag_info =
            |accepted: bool| json!({"status": if accepted { "Accepted" } else { "Invalid" }});
        match action {
            "BootNotification" => {
                let firmware = text("firmwareVersion");
                eprintln!(
                    "OCPP: {} is {} {}{}",
                    charge_point.id,
                    text("chargePointVendor"),
                    text("chargePointModel"),
                    if firmware.is_empty() {
                        String::new()
                    } else {
                        format!(", firmware {firmware}")
                    }
                );
                Ok(json!({
                    "status": "Accepted",
                    "currentTime": protocol::utc_now(),
                    "interval": self.config.heartbeat_s,
                }))
            }
            "Heartbeat" => Ok(json!({"currentTime": protocol::utc_now()})),
            "StatusNotification" => {
                if mine(payload) && payload.get("connectorId").and_then(Value::as_u64) != Some(0) {
                    let mut station = self.station(index);
                    station.status = Status::parse(text("status"));
                    station.error = text("errorCode").to_owned();
                }
                Ok(json!({}))
            }
            "Authorize" => {
                let tag = text("idTag");
                let accepted = self.accepts(index, tag);
                self.station(index).tag = tag.to_owned();
                Ok(json!({"idTagInfo": tag_info(accepted)}))
            }
            "StartTransaction" => {
                let tag = text("idTag");
                let accepted = self.accepts(index, tag);
                let id = self.next_transaction.fetch_add(1, Ordering::SeqCst);
                if mine(payload) {
                    let mut station = self.station(index);
                    station.tag = tag.to_owned();
                    if accepted {
                        station.transaction = Some(id);
                        let start = protocol::number_at(payload, "meterStart");
                        station.meter_start_wh = start;
                        if start.is_some() {
                            station.readings.energy_wh = start;
                        }
                    }
                }
                Ok(json!({"transactionId": id, "idTagInfo": tag_info(accepted)}))
            }
            "StopTransaction" => {
                let mut station = self.station(index);
                let id = payload
                    .get("transactionId")
                    .and_then(Value::as_i64)
                    .map(|id| id as i32);
                if id.is_none() || id == station.transaction {
                    station.transaction = None;
                }
                if let Some(stop) = protocol::number_at(payload, "meterStop") {
                    station.readings.energy_wh = Some(stop);
                }
                Ok(json!({"idTagInfo": {"status": "Accepted"}}))
            }
            "MeterValues" => {
                let station_meter = payload.get("connectorId").and_then(Value::as_u64) == Some(0);
                if mine(payload) || station_meter {
                    let new = protocol::readings(payload.get("meterValue").unwrap_or(&Value::Null));
                    let mut station = self.station(index);
                    if station_meter && station.own_meter {
                        return Ok(json!({}));
                    }
                    if !station_meter && new.energy_wh.is_some() {
                        station.own_meter = true;
                    }
                    let old = station.readings;
                    station.readings = Readings {
                        energy_wh: new.energy_wh.or(old.energy_wh),
                        power_w: new.power_w.or(old.power_w),
                        current_a: new.current_a.or(old.current_a),
                        voltage_v: new.voltage_v.or(old.voltage_v),
                    };
                }
                Ok(json!({}))
            }
            "DataTransfer" => Ok(json!({"status": "UnknownVendorId"})),
            "FirmwareStatusNotification" | "DiagnosticsStatusNotification" => Ok(json!({})),
            _ => Err(("NotImplemented", format!("{action} is not handled"))),
        }
    }

    /// What the program should see of one charger.
    fn values(&self, index: usize) -> Vec<(Role, f64, String)> {
        let station = self.station(index);
        let online = station.online;
        let status = station.status.filter(|_| online);
        let charging = status == Some(Status::Charging);
        let flag = |on: bool| f64::from(u8::from(on));
        let reading = |value: Option<f64>, scale: f64| value.map_or(0., |v| v / scale);
        let session = match (station.readings.energy_wh, station.meter_start_wh) {
            (Some(now), Some(start)) if now >= start => (now - start) / 1000.,
            _ => 0.,
        };
        Role::ALL
            .into_iter()
            .map(|role| {
                let number = match role {
                    Role::Online => flag(online),
                    Role::Status => status.map_or(-1., |s| f64::from(s.code())),
                    Role::Plugged => flag(status.is_some_and(Status::plugged)),
                    Role::Charging => flag(charging),
                    Role::Power if charging => reading(station.readings.power_w, 1000.),
                    Role::Current if charging => reading(station.readings.current_a, 1.),
                    Role::Voltage if online => reading(station.readings.voltage_v, 1.),
                    Role::Energy => reading(station.readings.energy_wh, 1000.),
                    Role::Session => session,
                    Role::Transaction => station.transaction.map_or(0., f64::from),
                    Role::Accepted => flag(station.accepted == Some(true)),
                    _ => 0.,
                };
                let text = match role {
                    Role::Tag => station.tag.clone(),
                    Role::Error => station.error.clone(),
                    _ => String::new(),
                };
                (role, number, text)
            })
            .collect()
    }
}

/// The limit sent for what the program asks: below 6 A a pause, otherwise to 0.1 A.
pub fn limit_target(asked: f64) -> f64 {
    if !asked.is_finite() || asked < MIN_CURRENT {
        0.
    } else {
        (asked.min(MAX_LIMIT) * 10.).round() / 10.
    }
}

/// The charging profile with the current limit, for all transactions of the connector.
pub fn charging_profile(connector: u32, limit: f64) -> Value {
    json!({
        "connectorId": connector,
        "csChargingProfiles": {
            "chargingProfileId": 1,
            "stackLevel": 0,
            "chargingProfilePurpose": "TxDefaultProfile",
            "chargingProfileKind": "Absolute",
            "chargingSchedule": {
                "startSchedule": protocol::utc_now(),
                "chargingRateUnit": "A",
                "chargingSchedulePeriod": [{"startPeriod": 0, "limit": limit}]
            }
        }
    })
}

/// The central system with its listening socket.
pub struct Central {
    listener: TcpListener,
    hub: Hub,
}

impl Central {
    /// Listens on `listen`; `password` is the chargers' password, if they need one.
    pub fn start(
        config: Config,
        password: Option<String>,
        listen: SocketAddr,
    ) -> Result<Self, String> {
        config.check()?;
        let listener =
            TcpListener::bind(listen).map_err(|e| format!("port {}: {e}", listen.port()))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        // Transaction ids grow also across restarts of the service.
        let first = since
            .saturating_sub(1_700_000_000)
            .clamp(1, i32::MAX as u64 / 2) as i32;
        let stations = config
            .charge_points
            .iter()
            .map(|_| Mutex::default())
            .collect();
        Ok(Self {
            listener,
            hub: Hub {
                config,
                password: password.filter(|p| !p.is_empty()),
                stations,
                next_transaction: AtomicI32::new(first),
            },
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.listener
            .local_addr()
            .unwrap_or_else(|_| ([0, 0, 0, 0], 0).into())
    }

    pub fn hub(&self) -> &Hub {
        &self.hub
    }

    /// Serves the chargers until `stop` is set.
    pub fn run(&self, plc: &dyn Plc, stop: &AtomicBool) {
        let interval = Duration::from_millis(u64::from(self.hub.config.interval_ms));
        std::thread::scope(|scope| {
            let mut looked = Instant::now() - interval;
            while !stop.load(Ordering::SeqCst) {
                loop {
                    match self.listener.accept() {
                        Ok((stream, peer)) => {
                            scope.spawn(move || connection(&self.hub, stream, peer, stop));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) => {
                            eprintln!("OCPP: accept: {e}");
                            break;
                        }
                    }
                }
                if looked.elapsed() >= interval {
                    looked = Instant::now();
                    for index in 0..self.hub.stations.len() {
                        commands(&self.hub, plc, index);
                        publish(&self.hub, plc, index);
                    }
                }
                plc.wait_change(POLL.min(interval));
            }
        });
    }
}

/// What the program sets: the limit, start and stop.
fn commands(hub: &Hub, plc: &dyn Plc, index: usize) {
    let charge_point = hub.charge_point(index);
    let read = |role: Role| {
        charge_point
            .points
            .get(&role)
            .and_then(|p| plc.value(&p.path))
    };
    let limit = read(Role::Limit).as_ref().and_then(value_number);
    let start = read(Role::Start)
        .as_ref()
        .and_then(value_number)
        .map(|v| v != 0.);
    let stop = read(Role::Stop)
        .as_ref()
        .and_then(value_number)
        .map(|v| v != 0.);
    let mut station = hub.station(index);
    if !(station.online && station.configured) {
        station.start_before = None;
        station.stop_before = None;
        return;
    }
    if let Some(asked) = limit {
        let target = limit_target(asked);
        if station.limit_sent != Some(target) && !station.limit_pending {
            station.limit_sent = Some(target);
            station.limit_pending = true;
            station.outbox.push_back((
                "SetChargingProfile".into(),
                charging_profile(charge_point.connector, target),
            ));
        }
    }
    let rising =
        |before: Option<bool>, now: Option<bool>| before == Some(false) && now == Some(true);
    if rising(station.start_before, start) && station.transaction.is_none() {
        station.outbox.push_back((
            "RemoteStartTransaction".into(),
            json!({"connectorId": charge_point.connector, "idTag": charge_point.remote_tag()}),
        ));
    }
    if rising(station.stop_before, stop) {
        if let Some(id) = station.transaction {
            station
                .outbox
                .push_back(("RemoteStopTransaction".into(), json!({"transactionId": id})));
        }
    }
    station.start_before = start.or(station.start_before);
    station.stop_before = stop.or(station.stop_before);
}

/// Writes what changed of a charger's state into the program.
fn publish(hub: &Hub, plc: &dyn Plc, index: usize) {
    let charge_point = hub.charge_point(index);
    let mut changes = Vec::new();
    for (role, number, text) in hub.values(index) {
        let Some(point) = charge_point.points.get(&role) else {
            continue;
        };
        if role.set_by_program() {
            continue;
        }
        let kind = point.kind.trim().to_ascii_uppercase();
        let value = match role.shape() {
            Shape::Bool => Some(IecValue::Bool(number != 0.)),
            Shape::Number | Shape::Integer => number_value(&kind, number),
            Shape::Text => text_value(&kind, &text),
        };
        let Some(value) = value else {
            continue;
        };
        if hub.station(index).written.get(&role) != Some(&value) {
            changes.push((role, point.path.clone(), value));
        }
    }
    for (role, path, value) in changes {
        if plc.write(&path, value.clone()).is_ok() {
            hub.station(index).written.insert(role, value);
        }
    }
}

/// One charger's connection, from the handshake to its end.
// The rejection's type is tungstenite's own.
#[allow(clippy::result_large_err)]
fn connection(hub: &Hub, stream: TcpStream, peer: SocketAddr, stop: &AtomicBool) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut chosen = None;
    let callback = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        handshake(hub, request, response).map(|(index, response)| {
            chosen = Some(index);
            response
        })
    };
    let mut socket = match tungstenite::accept_hdr(stream, callback) {
        Ok(socket) => socket,
        Err(e) => {
            eprintln!("OCPP: a connection from {peer} was refused: {e}");
            return;
        }
    };
    let Some(index) = chosen else {
        return;
    };
    let id = hub.charge_point(index).id.clone();
    let _ = socket.get_mut().set_read_timeout(Some(POLL));
    let generation = {
        let mut station = hub.station(index);
        station.generation += 1;
        station.online = true;
        station.configured = false;
        station.outbox.clear();
        station.limit_sent = None;
        station.limit_pending = false;
        station.generation
    };
    eprintln!("OCPP: {id} connected from {peer}");
    let quiet =
        Duration::from_secs(u64::from(hub.config.heartbeat_s) * 3).max(Duration::from_secs(180));
    let mut pending: HashMap<String, (String, Instant)> = HashMap::new();
    let mut counter = 0u64;
    let mut heard = Instant::now();
    let mut pinged = Instant::now();
    let mut talked = false;
    let ending = loop {
        if stop.load(Ordering::SeqCst) {
            let _ = socket.close(None);
            break "the service stops".to_owned();
        }
        if hub.station(index).generation != generation {
            let _ = socket.close(None);
            break "it connected again".to_owned();
        }
        let mut outgoing: Vec<(String, Value)> = Vec::new();
        match socket.read() {
            Ok(tungstenite::Message::Text(text)) => {
                heard = Instant::now();
                talked = true;
                match Message::parse(text.as_str()) {
                    Ok(Message::Call {
                        id: call,
                        action,
                        payload,
                    }) => {
                        let reply = match hub.answer(index, &action, &payload) {
                            Ok(payload) => Message::Result { id: call, payload },
                            Err((code, description)) => Message::Error {
                                id: call,
                                code: code.into(),
                                description,
                            },
                        };
                        if let Err(e) = socket.send(tungstenite::Message::text(reply.text())) {
                            break e.to_string();
                        }
                    }
                    Ok(Message::Result { id: call, payload }) => {
                        if let Some((action, _)) = pending.remove(&call) {
                            answered(hub, index, &action, Some(&payload), "");
                        }
                    }
                    Ok(Message::Error {
                        id: call,
                        code,
                        description,
                    }) => {
                        if let Some((action, _)) = pending.remove(&call) {
                            answered(hub, index, &action, None, &format!("{code} {description}"));
                        }
                    }
                    Err(e) => eprintln!("OCPP: {id} sent what is not OCPP: {e}"),
                }
            }
            Ok(tungstenite::Message::Close(_)) => break "it closed the connection".to_owned(),
            Ok(_) => heard = Instant::now(),
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                break "the connection closed".to_owned()
            }
            Err(e) => break e.to_string(),
        }
        if talked && !hub.station(index).configured {
            let config = &hub.config;
            if config.meter_interval_s > 0 {
                outgoing.push((
                    "ChangeConfiguration".into(),
                    json!({"key": "MeterValueSampleInterval", "value": config.meter_interval_s.to_string()}),
                ));
                outgoing.push((
                    "ChangeConfiguration".into(),
                    json!({"key": "MeterValuesSampledData", "value": "Energy.Active.Import.Register,Power.Active.Import,Current.Import,Voltage"}),
                ));
            }
            if config.aligned_s > 0 {
                outgoing.push((
                    "ChangeConfiguration".into(),
                    json!({"key": "ClockAlignedDataInterval", "value": config.aligned_s.to_string()}),
                ));
                outgoing.push((
                    "ChangeConfiguration".into(),
                    json!({"key": "MeterValuesAlignedData", "value": "Energy.Active.Import.Register,Voltage"}),
                ));
            }
            outgoing.push((
                "TriggerMessage".into(),
                json!({"requestedMessage": "StatusNotification", "connectorId": hub.charge_point(index).connector}),
            ));
            hub.station(index).configured = true;
        }
        outgoing.extend(hub.station(index).outbox.drain(..));
        let mut failed = None;
        for (action, payload) in outgoing {
            counter += 1;
            // The key goes with a configuration change, so its answer can be told apart.
            let label = match payload.get("key").and_then(Value::as_str) {
                Some(key) if action == "ChangeConfiguration" => format!("{action} {key}"),
                _ => action.clone(),
            };
            let call = format!("{generation}-{counter}");
            let message = Message::Call {
                id: call.clone(),
                action: action.clone(),
                payload,
            };
            if let Err(e) = socket.send(tungstenite::Message::text(message.text())) {
                failed = Some(e.to_string());
                break;
            }
            pending.insert(call, (label, Instant::now()));
        }
        if let Some(e) = failed {
            break e;
        }
        let late: Vec<String> = pending
            .iter()
            .filter(|(_, (_, sent))| sent.elapsed() > ANSWER)
            .map(|(call, _)| call.clone())
            .collect();
        for call in late {
            if let Some((action, _)) = pending.remove(&call) {
                answered(hub, index, &action, None, "no answer");
            }
        }
        if heard.elapsed() > quiet {
            break "it has been quiet too long".to_owned();
        }
        if heard.elapsed() > PING && pinged.elapsed() > PING {
            pinged = Instant::now();
            if socket
                .send(tungstenite::Message::Ping(Vec::new().into()))
                .is_err()
            {
                break "the ping failed".to_owned();
            }
        }
        match socket.flush() {
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                break "the connection closed".to_owned()
            }
            Err(e) => break e.to_string(),
            Ok(()) => {}
        }
    };
    let mut station = hub.station(index);
    if station.generation == generation {
        station.online = false;
        station.configured = false;
        station.outbox.clear();
        station.limit_pending = false;
        station.limit_sent = None;
        drop(station);
        eprintln!("OCPP: {id} disconnected: {ending}");
    }
}

/// The charger's answer to a call of the central system (`None`: an error or no answer).
fn answered(hub: &Hub, index: usize, action: &str, payload: Option<&Value>, problem: &str) {
    let id = &hub.charge_point(index).id;
    let status = payload
        .and_then(|p| p.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut station = hub.station(index);
    match action {
        "SetChargingProfile" => {
            station.limit_pending = false;
            let accepted = status == "Accepted";
            if payload.is_none() {
                // Sent again at the next look.
                station.limit_sent = None;
            }
            if station.accepted != Some(accepted) && !accepted {
                eprintln!(
                    "OCPP: {id} did not take the charging profile: {}",
                    if problem.is_empty() { status } else { problem }
                );
            }
            station.accepted = Some(accepted);
        }
        _ if payload.is_none() => eprintln!("OCPP: {id}: {action}: {problem}"),
        _ if !matches!(status, "" | "Accepted") => eprintln!("OCPP: {id}: {action}: {status}"),
        _ => {}
    }
}

/// Checks a charger's opening request: a known charge point, OCPP 1.6 and the password.
#[allow(clippy::result_large_err)]
fn handshake(
    hub: &Hub,
    request: &Request,
    mut response: Response,
) -> Result<(usize, Response), ErrorResponse> {
    let refuse = |status: StatusCode, text: &str| {
        let mut answer = ErrorResponse::new(Some(text.to_owned()));
        *answer.status_mut() = status;
        if status == StatusCode::UNAUTHORIZED {
            answer.headers_mut().insert(
                "WWW-Authenticate",
                HeaderValue::from_static("Basic realm=\"OCPP\""),
            );
        }
        answer
    };
    let path = request.uri().path().trim_end_matches('/');
    let id = path.rsplit('/').next().unwrap_or("");
    let Some(index) = hub
        .config
        .charge_points
        .iter()
        .position(|p| p.id.eq_ignore_ascii_case(id))
    else {
        eprintln!("OCPP: a charger asked for the unknown charge point {id:?}");
        return Err(refuse(StatusCode::NOT_FOUND, "unknown charge point"));
    };
    let offered: Vec<&str> = request
        .headers()
        .get_all("Sec-WebSocket-Protocol")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    if !offered.is_empty() {
        if !offered.iter().any(|p| p.eq_ignore_ascii_case(SUBPROTOCOL)) {
            eprintln!(
                "OCPP: {id} does not speak OCPP 1.6 ({})",
                offered.join(", ")
            );
            return Err(refuse(StatusCode::BAD_REQUEST, "only ocpp1.6"));
        }
        response.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static(SUBPROTOCOL),
        );
    }
    if let Some(password) = &hub.password {
        let given = request
            .headers()
            .get("Authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(protocol::basic_credentials);
        let ok = given.is_some_and(|(user, secret)| {
            user.eq_ignore_ascii_case(&hub.charge_point(index).id)
                && protocol::same_secret(&secret, password)
        });
        if !ok {
            eprintln!("OCPP: {id} did not give the right password");
            return Err(refuse(StatusCode::UNAUTHORIZED, "password"));
        }
    }
    Ok((index, response))
}
