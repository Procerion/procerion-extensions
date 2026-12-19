//! Finding the MQTT broker Home Assistant uses on the local network (Studio 0.999.296).
//!
//! A broker that announces itself (`_mqtt._tcp`, `_secure-mqtt._tcp`) is offered as it is. The
//! Mosquitto add-on of Home Assistant does not announce itself, but Home Assistant does
//! (`_home-assistant._tcp`): its host is offered when something answers on the MQTT port there.
//! The address is the IPv4 address the answer gave, since a PLC does not always resolve `.local`
//! names; the host's name goes with it so the user can choose.
use plc_runtime_client::mdns::{self, Service};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

/// The MQTT port without TLS.
pub const MQTT_PORT: u16 = 1883;
/// How long the network is asked.
pub const WAIT: Duration = Duration::from_millis(2500);
const PROBE: Duration = Duration::from_millis(600);

/// A broker address the user may take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// `mqtt://192.0.2.7:1883`; none when nothing answers there.
    pub url: Option<String>,
    /// The host's own name, when it gave one (`homeassistant.local`).
    pub host: String,
    /// What it is: an announced broker, or Home Assistant with or without a broker answering.
    pub kind: Kind,
    /// The name it announced (`Mosquitto broker`, `Home`).
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A broker that announced itself.
    Broker,
    /// A broker with TLS that announced itself.
    SecureBroker,
    /// Home Assistant, with a broker answering on port 1883.
    HomeAssistant,
    /// Home Assistant, with no broker answering on port 1883 (the Mosquitto add-on is not
    /// installed or not started).
    HomeAssistantWithoutBroker,
}

/// The broker addresses among the services found; `answers` tells whether a TCP port takes a
/// connection.
pub fn candidates(services: &[Service], answers: &dyn Fn(Ipv4Addr, u16) -> bool) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let push = |out: &mut Vec<Found>, found: Found| {
        let duplicate = found.url.is_some() && out.iter().any(|f| f.url == found.url);
        if !duplicate {
            out.push(found);
        }
    };
    for service in services {
        let address = service.addresses.first().map(Ipv4Addr::to_string);
        let at = address.clone().unwrap_or_else(|| service.host.clone());
        if at.is_empty() || service.port == 0 {
            continue;
        }
        let kind = if service.kind == mdns::MQTT {
            Kind::Broker
        } else if service.kind == mdns::SECURE_MQTT {
            Kind::SecureBroker
        } else {
            continue;
        };
        let scheme = if kind == Kind::SecureBroker {
            "mqtts"
        } else {
            "mqtt"
        };
        push(
            &mut out,
            Found {
                url: Some(format!("{scheme}://{at}:{}", service.port)),
                host: service.host.clone(),
                kind,
                name: service.name.clone(),
            },
        );
    }
    for service in services.iter().filter(|s| s.kind == mdns::HOME_ASSISTANT) {
        let Some(address) = service.addresses.first().copied() else {
            continue;
        };
        let name = service
            .texts
            .get("location_name")
            .filter(|n| !n.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| service.name.clone());
        let url = format!("mqtt://{address}:{MQTT_PORT}");
        if out.iter().any(|f| f.url.as_deref() == Some(url.as_str())) {
            continue;
        }
        let broker = answers(address, MQTT_PORT);
        push(
            &mut out,
            Found {
                url: broker.then_some(url),
                host: service.host.clone(),
                kind: if broker {
                    Kind::HomeAssistant
                } else {
                    Kind::HomeAssistantWithoutBroker
                },
                name,
            },
        );
    }
    out
}

/// Whether a TCP port takes a connection within a short while.
pub fn answers(address: Ipv4Addr, port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from((address, port)), PROBE).is_ok()
}

/// Asks the local network and gives the broker addresses found.
pub fn search() -> Result<Vec<Found>, String> {
    let services = mdns::browse(&[mdns::MQTT, mdns::SECURE_MQTT, mdns::HOME_ASSISTANT], WAIT)
        .map_err(|e| e.to_string())?;
    Ok(candidates(&services, &answers))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(kind: &str, name: &str, host: &str, port: u16, address: [u8; 4]) -> Service {
        Service {
            kind: kind.into(),
            name: name.into(),
            host: host.into(),
            port,
            addresses: vec![Ipv4Addr::from(address)],
            texts: Default::default(),
        }
    }

    #[test]
    fn an_announced_broker_and_home_assistant_with_its_add_on_are_offered() {
        let mut home = service(
            mdns::HOME_ASSISTANT,
            "Home",
            "homeassistant.local",
            8123,
            [192, 0, 2, 7],
        );
        home.texts.insert("location_name".into(), "Huset".into());
        let other = service(
            mdns::HOME_ASSISTANT,
            "Cabin",
            "cabin.local",
            8123,
            [192, 0, 2, 9],
        );
        let services = [
            service(mdns::MQTT, "Mosquitto", "nas.local", 1883, [192, 0, 2, 20]),
            service(
                mdns::SECURE_MQTT,
                "Mosquitto",
                "nas.local",
                8883,
                [192, 0, 2, 20],
            ),
            home,
            other,
        ];
        let found = candidates(&services, &|address, port| {
            address == Ipv4Addr::new(192, 0, 2, 7) && port == MQTT_PORT
        });
        let urls: Vec<_> = found.iter().map(|f| f.url.clone()).collect();
        assert_eq!(
            urls,
            [
                Some("mqtt://192.0.2.20:1883".into()),
                Some("mqtts://192.0.2.20:8883".into()),
                Some("mqtt://192.0.2.7:1883".into()),
                None,
            ]
        );
        assert_eq!(found[2].kind, Kind::HomeAssistant);
        assert_eq!(found[2].name, "Huset");
        assert_eq!(found[3].kind, Kind::HomeAssistantWithoutBroker);
        // A broker on Home Assistant's own host that also announces itself comes once.
        let both = [
            service(
                mdns::MQTT,
                "Mosquitto",
                "homeassistant.local",
                1883,
                [192, 0, 2, 7],
            ),
            service(
                mdns::HOME_ASSISTANT,
                "Home",
                "homeassistant.local",
                8123,
                [192, 0, 2, 7],
            ),
        ];
        assert_eq!(candidates(&both, &|_, _| true).len(), 1);
    }
}
