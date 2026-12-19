//! `procerion-homeassistant`: the service of the extension `org.procerion.homeassistant`. The
//! runtime starts it; see the library for what it does.
//!
//! `procerion-homeassistant --check CONFIG` checks a configuration and prints the variables it
//! reads and writes, without connecting.
use plc_runtime_client::service::{secret, Arguments, Link};
use procerion_homeassistant::{Config, Service};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("procerion-homeassistant {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some("--check") => {
            let outcome = args
                .get(1)
                .ok_or_else(|| "--check CONFIG".to_owned())
                .and_then(|file| std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}")))
                .and_then(|text| serde_json::from_str::<Config>(&text).map_err(|e| e.to_string()))
                .and_then(|config| config.check().map(|()| config));
            match outcome {
                Ok(config) => {
                    let (reads, writes) = config.uses();
                    println!("reads: {}", reads.join(", "));
                    println!("writes: {}", writes.join(", "));
                }
                Err(message) => {
                    eprintln!("{message}");
                    std::process::exit(2);
                }
            }
            return;
        }
        _ => {}
    }
    if let Err(message) = run(args) {
        eprintln!("Home Assistant: {message}");
        std::process::exit(1);
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let arguments = Arguments::parse(args)?;
    let config: Config = arguments.config()?;
    config.check()?;
    let password = match &config.broker.password_secret {
        Some(name) => Some(secret(name).ok_or_else(|| {
            format!("the secret {name} is not kept on the PLC (set it in Studio: Data sources → Secrets)")
        })?),
        None => None,
    };
    let link = Link::start(&arguments, config.home_assistant.min_interval_ms.max(100))?;
    eprintln!(
        "Home Assistant: procerion-homeassistant {}, {} entities",
        env!("CARGO_PKG_VERSION"),
        config.home_assistant.entities.len()
    );
    Service {
        config,
        plc: &link,
        password,
        stop: Arc::new(AtomicBool::new(false)),
        version: format!("procerion-homeassistant {}", env!("CARGO_PKG_VERSION")),
    }
    .run();
    Ok(())
}
