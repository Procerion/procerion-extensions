//! Home Assistant on the PLC, as the service of the extension `org.procerion.homeassistant`
//! (plugin API v1.44): the runtime starts this program beside itself with its configuration,
//! the variables it may read and write, and a login of its own (see
//! `plc_runtime_client::service`). It stays connected to an MQTT broker, announces each entity
//! with Home Assistant's MQTT discovery (retained configs, QoS 1) after each connection and
//! again when Home Assistant says `online` on its birth topic, removes retained configs of this
//! PLC that the setup no longer has, publishes the states retained when they change, and writes
//! the commands Home Assistant sends after checking them against the setup. Each command is one
//! line in the log.
//!
//! The broker's status topic says `online` while the program's values come from the runtime,
//! and `offline` when the runtime cannot be reached (or the connection to the broker is lost:
//! the last will), so Home Assistant shows the entities as unavailable instead of old values.
//!
//! The rules for entities, topics and commands are in [`entities`], which the setup tool uses
//! too.
use crate::entities::{self as ha, Command, HomeAssistant};
use plc_runtime_client::mqtt::{self, Framer, Packet};
use plc_runtime_client::service::Plc;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub mod discovery;
pub mod entities;
pub mod setup;

/// The texts of the setup and its tool, for `procerion_i18n::install`.
pub const CATALOG: &str = include_str!("translations.tsv");

/// The extension's id, as Studio and the runtime name it.
pub const EXTENSION: &str = "org.procerion.homeassistant";
pub const FORMAT: u32 = 1;
/// How long one read waits, so the loop sees new values and stop.
const READ_WAIT: Duration = Duration::from_millis(100);
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(30);

fn default_keepalive() -> u16 {
    60
}

fn default_timeout() -> u32 {
    10_000
}

fn default_max_bytes() -> u32 {
    256 * 1024
}

/// The MQTT broker Home Assistant listens to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Broker {
    /// `mqtt://host[:port]` or `mqtts://host[:port]` (TLS).
    pub url: String,
    /// Empty: the service makes one of its own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    /// The name of the secret on the PLC that holds the password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_secret: Option<String>,
    /// 10–3600 s.
    #[serde(default = "default_keepalive")]
    pub keepalive_s: u16,
    /// 100–60000 ms.
    #[serde(default = "default_timeout")]
    pub timeout_ms: u32,
    /// The largest message taken.
    #[serde(default = "default_max_bytes")]
    pub max_bytes: u32,
    /// The broker's CA certificate (PEM); empty: the public roots.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ca_pem: String,
    /// Where the service keeps `online`/`offline` (retained): Home Assistant's availability.
    pub status_topic: String,
}

/// `config` of the service in the program package's `services.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub format: u32,
    pub broker: Broker,
    pub home_assistant: HomeAssistant,
}

impl Config {
    pub fn check(&self) -> Result<(), String> {
        if self.format != FORMAT {
            return Err(format!(
                "format {} (this service reads format {FORMAT})",
                self.format
            ));
        }
        let broker = &self.broker;
        if plc_runtime_client::datasources::mqtt_address(&broker.url).is_none() {
            return Err(format!(
                "the broker's address {:?}: mqtt://host[:port] or mqtts://host[:port]",
                broker.url
            ));
        }
        if broker.client_id.len() > 23
            || !broker
                .client_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("the client id: at most 23 letters, digits, '-' and '_'".into());
        }
        if !(10..=3600).contains(&broker.keepalive_s) {
            return Err("keepalive: 10–3600 s".into());
        }
        if !(100..=60_000).contains(&broker.timeout_ms) {
            return Err("timeout: 100–60000 ms".into());
        }
        if !(1024..=16 * 1024 * 1024).contains(&broker.max_bytes) {
            return Err("the largest message: 1 KiB–16 MiB".into());
        }
        if let Some(secret) = &broker.password_secret {
            if !plc_runtime_client::datasources::valid_name(secret) {
                return Err(format!(
                    "the password's secret {secret:?}: letters, digits, '_', '-', '.'"
                ));
            }
        }
        if !mqtt::valid_topic(&broker.status_topic) {
            return Err(format!("the status topic {:?}", broker.status_topic));
        }
        self.home_assistant.check(&broker.status_topic)
    }

    /// The variables the service reads, and those Home Assistant may set, for `services.json`.
    pub fn uses(&self) -> (Vec<String>, Vec<String>) {
        let (mut reads, mut writes) = (Vec::new(), Vec::<String>::new());
        for entity in &self.home_assistant.entities {
            for (point, written) in entity.points() {
                let list = if written { &mut writes } else { &mut reads };
                if !list.iter().any(|p| p.eq_ignore_ascii_case(&point.path)) {
                    list.push(point.path);
                }
            }
        }
        reads.retain(|r| !writes.iter().any(|w| w.eq_ignore_ascii_case(r)));
        (reads, writes)
    }

    /// The secrets the service needs.
    pub fn secrets(&self) -> Vec<String> {
        self.broker.password_secret.iter().cloned().collect()
    }
}

/// When each state went last, and with what.
#[derive(Clone, Debug, Default)]
pub struct Published {
    pub last: Vec<Option<(String, Instant)>>,
}

impl Published {
    /// The states to publish now, given their texts (`None`: not known), as (index, text): a
    /// changed one when `min_interval` has gone since the last, every one the first time.
    pub fn due(
        &self,
        texts: &[Option<String>],
        min_interval: Duration,
        now: Instant,
    ) -> Vec<(usize, String)> {
        let mut due = Vec::new();
        for (index, text) in texts.iter().enumerate() {
            let Some(text) = text else { continue };
            let send = match self.last.get(index).and_then(|l| l.as_ref()) {
                None => true,
                Some((before, at)) => {
                    before != text && now.saturating_duration_since(*at) >= min_interval
                }
            };
            if send {
                due.push((index, text.clone()));
            }
        }
        due
    }

    pub fn sent(&mut self, index: usize, text: String, now: Instant) {
        if self.last.len() <= index {
            self.last.resize(index + 1, None);
        }
        self.last[index] = Some((text, now));
    }
}

/// What a message means to the service.
#[derive(Debug, PartialEq)]
pub enum Message {
    /// Home Assistant started: announce again.
    Started,
    /// A retained config of this PLC the setup no longer has: remove it.
    Stale,
    /// A command, or why it was refused.
    Command(Result<Command, String>),
    /// Nothing to do (an own config, an empty one, a retained command, another topic).
    Ignored,
}

/// What a message on `topic` means to the Home Assistant `setup`.
pub fn message(setup: &HomeAssistant, topic: &str, payload: &[u8], retain: bool) -> Message {
    if topic == setup.birth_topic() {
        return if payload == b"online" {
            Message::Started
        } else {
            Message::Ignored
        };
    }
    if mqtt::matches(&setup.config_filter(), topic) {
        return if payload.is_empty() || setup.announces(topic) {
            Message::Ignored
        } else {
            Message::Stale
        };
    }
    match setup.command(topic, payload) {
        // A retained command is old: a switch must not turn on because the broker kept it.
        Some(_) if retain => Message::Ignored,
        Some(outcome) => Message::Command(outcome),
        None => Message::Ignored,
    }
}

/// A connection to read from and write to: TCP, or TLS over TCP. The socket's own timeouts
/// are set on it (a cloned socket on Windows does not share them).
enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Stream {
    fn socket(&self) -> &TcpStream {
        match self {
            Stream::Plain(tcp) => tcp,
            Stream::Tls(tls) => tls.get_ref(),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(tcp) => tcp.read(buf),
            Stream::Tls(tls) => tls.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(tcp) => tcp.write(buf),
            Stream::Tls(tls) => tls.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(tcp) => tcp.flush(),
            Stream::Tls(tls) => tls.flush(),
        }
    }
}

fn tls_config(ca_pem: &str) -> Result<Arc<rustls::ClientConfig>, String> {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    let mut roots = rustls::RootCertStore::empty();
    if ca_pem.trim().is_empty() {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    } else {
        for certificate in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
            let certificate =
                certificate.map_err(|e| format!("the broker's CA certificate: {e}"))?;
            roots
                .add(certificate)
                .map_err(|e| format!("the broker's CA certificate: {e}"))?;
        }
        if roots.is_empty() {
            return Err("the broker's CA certificate has no certificate".into());
        }
    }
    Ok(Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth(),
    ))
}

/// Opens a TCP connection to `host`:`port` within `timeout`, with TLS when `tls`.
fn open(
    host: &str,
    port: u16,
    tls: bool,
    ca_pem: &str,
    timeout: Duration,
) -> Result<Stream, String> {
    let deadline = Instant::now() + timeout;
    let left = || {
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1))
    };
    let addresses: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("{host}: {e}"))?
        .collect();
    let mut last = None;
    let mut tcp = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, left()) {
            Ok(stream) => {
                tcp = Some(stream);
                break;
            }
            Err(error) => last = Some(error),
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    let tcp = tcp.ok_or_else(|| match last {
        Some(error) => format!("{host}:{port}: {error}"),
        None => format!("{host}: no address"),
    })?;
    let _ = tcp.set_nodelay(true);
    tcp.set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    // The TLS handshake happens while CONNECT is written, and waits for the broker this long.
    tcp.set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    Ok(if tls {
        let config = tls_config(ca_pem)?;
        let name = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| format!("{host} is not a host name for TLS"))?;
        let connection = rustls::ClientConnection::new(config, name).map_err(|e| e.to_string())?;
        Stream::Tls(Box::new(rustls::StreamOwned::new(connection, tcp)))
    } else {
        Stream::Plain(tcp)
    })
}

/// The service: one broker, one Home Assistant setup, the program through `plc`.
pub struct Service<'a> {
    pub config: Config,
    pub plc: &'a dyn Plc,
    /// The password, when the broker has one.
    pub password: Option<String>,
    pub stop: Arc<AtomicBool>,
    /// The device's software version in Home Assistant when the runtime's is not known yet.
    pub version: String,
}

/// How a session ended.
enum End {
    Stopped,
    /// A failure, and whether the broker had taken the subscription (then the next try comes
    /// after 1 s again).
    Failed(String, bool),
}

impl Service<'_> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Runs until `stop`: connects, and again after a lost connection (1 s, then twice as long
    /// each time, at most 30 s).
    pub fn run(&self) {
        let broker = &self.config.broker;
        let client_id = if broker.client_id.is_empty() {
            // At most 23 bytes: "prc-ha-" + 8 + "-" + 4.
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u32);
            format!("prc-ha-{:08x}-{:04x}", std::process::id(), now & 0xffff)
        } else {
            broker.client_id.clone()
        };
        let mut retry = FIRST_RETRY;
        let mut last_logged: Option<(String, Instant)> = None;
        loop {
            if self.stopped() {
                return;
            }
            match self.session(&client_id) {
                End::Stopped => return,
                End::Failed(message, subscribed) => {
                    if subscribed {
                        retry = FIRST_RETRY;
                    }
                    let again = last_logged.as_ref().is_none_or(|(text, at)| {
                        *text != message || at.elapsed() >= Duration::from_secs(600)
                    });
                    if again {
                        eprintln!("Home Assistant: {message}");
                        last_logged = Some((message, Instant::now()));
                    }
                }
            }
            let until = Instant::now() + retry;
            while Instant::now() < until {
                if self.stopped() {
                    return;
                }
                std::thread::sleep(READ_WAIT);
            }
            retry = (retry * 2).min(LAST_RETRY);
        }
    }

    /// The texts of the states as the runtime gives them; none while it cannot be reached.
    fn texts(&self, states: &[ha::State]) -> Option<Vec<Option<String>>> {
        if self.plc.problem().is_some() {
            return None;
        }
        let setup = &self.config.home_assistant;
        Some(
            states
                .iter()
                .map(|state| {
                    let value = self.plc.value(&state.point.path)?;
                    setup.entities[state.entity].state_text(state.part, &value)
                })
                .collect(),
        )
    }

    fn session(&self, client_id: &str) -> End {
        let broker = &self.config.broker;
        let setup = &self.config.home_assistant;
        let Some((host, port, tls)) = plc_runtime_client::datasources::mqtt_address(&broker.url)
        else {
            return End::Failed(format!("the address {} cannot be used", broker.url), false);
        };
        let timeout = Duration::from_millis(u64::from(broker.timeout_ms));
        let mut stream = match open(&host, port, tls, &broker.ca_pem, timeout) {
            Ok(opened) => opened,
            Err(message) => return End::Failed(message, false),
        };
        let broken = |e: std::io::Error| format!("{host}:{port}: {e}");
        let send = |stream: &mut Stream, bytes: &[u8]| -> Result<(), String> {
            stream.write_all(bytes).map_err(broken)?;
            stream.flush().map_err(broken)
        };
        let fail = |message: String, subscribed: bool| End::Failed(message, subscribed);
        if let Err(message) = send(
            &mut stream,
            &mqtt::connect(&mqtt::Connect {
                client_id,
                username: (!broker.username.is_empty()).then_some(broker.username.as_str()),
                password: self.password.as_deref(),
                keepalive_s: broker.keepalive_s,
                will: Some((broker.status_topic.as_str(), b"offline".as_slice(), true)),
            }),
        ) {
            return fail(message, false);
        }
        let _ = stream.socket().set_read_timeout(Some(READ_WAIT));
        let states = setup.states();
        let min_interval = Duration::from_millis(u64::from(setup.min_interval_ms));
        let filters: Vec<String> = {
            let mut all = vec![setup.birth_topic(), setup.config_filter()];
            all.extend(setup.command_filters());
            all
        };
        let mut published = Published::default();
        let mut available: Option<bool> = None;
        let mut next_id: u16 = 1;
        let mut take_id = || {
            next_id = if next_id == u16::MAX { 2 } else { next_id + 1 };
            next_id
        };
        let mut framer = Framer::default();
        let mut chunk = vec![0u8; 16 * 1024];
        let max_bytes = broker.max_bytes as usize + 1024;
        let started = Instant::now();
        let mut connected = false;
        let mut subscribed = false;
        let mut last_sent = Instant::now();
        let mut ping_sent: Option<Instant> = None;
        let keepalive = Duration::from_secs(u64::from(broker.keepalive_s));
        loop {
            if self.stopped() {
                if connected {
                    let id = take_id();
                    let _ = send(
                        &mut stream,
                        &mqtt::publish(&broker.status_topic, b"offline", 1, true, Some(id)),
                    );
                }
                let _ = send(&mut stream, &mqtt::disconnect());
                return End::Stopped;
            }
            match stream.read(&mut chunk) {
                Ok(0) => {
                    return fail(
                        format!("{host}:{port}: the broker closed the connection"),
                        subscribed,
                    )
                }
                Ok(n) => framer.push(&chunk[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return fail(broken(e), subscribed),
            }
            loop {
                let packet = match framer.next(max_bytes) {
                    Ok(Some(packet)) => packet,
                    Ok(None) => break,
                    Err(message) => return fail(message, subscribed),
                };
                let outcome = match packet {
                    Packet::ConnAck { code: 0, .. } if !connected => {
                        connected = true;
                        last_sent = Instant::now();
                        self.announce(&mut stream, &mut take_id).and_then(|()| {
                            let list: Vec<(&str, u8)> =
                                filters.iter().map(|f| (f.as_str(), 1)).collect();
                            send(&mut stream, &mqtt::subscribe(1, &list))
                        })
                    }
                    Packet::ConnAck { code, .. } => {
                        return fail(
                            format!(
                                "the broker refused the connection: {}",
                                mqtt::connack_text(code)
                            ),
                            false,
                        )
                    }
                    Packet::SubAck { codes, .. } => {
                        if let Some(at) = codes.iter().position(|code| *code >= 0x80) {
                            let filter = filters.get(at).map_or("?", String::as_str);
                            return fail(format!("the broker refused the topic {filter}"), false);
                        }
                        if !subscribed {
                            eprintln!(
                                "Home Assistant: connected to {host}:{port}, {} entities announced",
                                setup.entities.len()
                            );
                        }
                        subscribed = true;
                        Ok(())
                    }
                    Packet::Publish {
                        topic,
                        payload,
                        qos,
                        retain,
                        packet_id,
                    } => {
                        let acked = if qos == 1 {
                            last_sent = Instant::now();
                            send(&mut stream, &mqtt::puback(packet_id.unwrap_or(0)))
                        } else {
                            Ok(())
                        };
                        acked.and_then(|()| match message(setup, &topic, &payload, retain) {
                            Message::Started => {
                                last_sent = Instant::now();
                                // Every state again, as after a new connection.
                                published = Published::default();
                                available = None;
                                self.announce(&mut stream, &mut take_id)
                            }
                            Message::Stale => {
                                last_sent = Instant::now();
                                eprintln!(
                                    "Home Assistant: removed the config {topic}, the setup no longer has it"
                                );
                                let id = take_id();
                                send(&mut stream, &mqtt::publish(&topic, b"", 1, true, Some(id)))
                            }
                            Message::Command(outcome) => {
                                self.command(outcome);
                                Ok(())
                            }
                            Message::Ignored => Ok(()),
                        })
                    }
                    Packet::PingResp => {
                        ping_sent = None;
                        Ok(())
                    }
                    _ => Ok(()),
                };
                if let Err(message) = outcome {
                    return fail(message, subscribed);
                }
            }
            if !subscribed && started.elapsed() > timeout {
                return fail(
                    format!(
                        "the broker did not take the connection and the topics within {} ms",
                        timeout.as_millis()
                    ),
                    false,
                );
            }
            if ping_sent.is_some_and(|t| t.elapsed() > timeout) {
                return fail(
                    format!("no answer to PINGREQ within {} ms", timeout.as_millis()),
                    subscribed,
                );
            }
            if connected && ping_sent.is_none() && last_sent.elapsed() >= keepalive / 2 {
                if let Err(message) = send(&mut stream, &mqtt::pingreq()) {
                    return fail(message, subscribed);
                }
                last_sent = Instant::now();
                ping_sent = Some(last_sent);
            }
            if !subscribed {
                continue;
            }
            let texts = self.texts(&states);
            let now_available = texts.is_some();
            if available != Some(now_available) {
                let id = take_id();
                let text: &[u8] = if now_available { b"online" } else { b"offline" };
                if let Err(message) = send(
                    &mut stream,
                    &mqtt::publish(&broker.status_topic, text, 1, true, Some(id)),
                ) {
                    return fail(message, subscribed);
                }
                if available.is_some() {
                    eprintln!(
                        "Home Assistant: {}",
                        match self.plc.problem() {
                            Some(problem) => format!("offline: {problem}"),
                            None => "online again".into(),
                        }
                    );
                }
                available = Some(now_available);
                last_sent = Instant::now();
            }
            let Some(texts) = texts else { continue };
            let now = Instant::now();
            for (index, text) in published.due(&texts, min_interval, now) {
                if let Err(message) = send(
                    &mut stream,
                    &mqtt::publish(&states[index].topic, text.as_bytes(), 0, true, None),
                ) {
                    return fail(message, subscribed);
                }
                last_sent = now;
                published.sent(index, text, now);
            }
        }
    }

    /// Sends Home Assistant the config of every entity, retained.
    fn announce(
        &self,
        stream: &mut Stream,
        take_id: &mut impl FnMut() -> u16,
    ) -> Result<(), String> {
        let version = self
            .plc
            .runtime_version()
            .unwrap_or_else(|| self.version.clone());
        for (topic, config) in self
            .config
            .home_assistant
            .discovery(&self.config.broker.status_topic, &version)
        {
            let packet = mqtt::publish(&topic, config.as_bytes(), 1, true, Some(take_id()));
            stream
                .write_all(&packet)
                .and_then(|()| stream.flush())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// A command from Home Assistant: the value into the program, one line in the log.
    fn command(&self, outcome: Result<Command, String>) {
        let command = match outcome {
            Ok(command) => command,
            Err(why) => {
                eprintln!("Home Assistant: command refused: {why}");
                return;
            }
        };
        let id = &self.config.home_assistant.entities[command.entity].id;
        let shown = command.value.to_json();
        match self.plc.write(&command.point.path, command.value) {
            Ok(()) => eprintln!("Home Assistant {id}: {} := {shown}", command.point.path),
            Err(error) => eprintln!(
                "Home Assistant {id}: {} not written: {error}",
                command.point.path
            ),
        }
    }
}

#[cfg(test)]
mod tests;
