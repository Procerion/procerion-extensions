//! `procerion-ocpp`: the service of the extension `org.procerion.ocpp`. The runtime starts it;
//! see the library for what it does.
//!
//! `procerion-ocpp --check CONFIG` checks a configuration and prints the variables it reads and
//! writes, without listening. The chargers' password comes from the PLC's secret the setup
//! names and is never written to the log.
use plc_runtime_client::service::{secret, Arguments, Link};
use procerion_ocpp::server::Central;
use procerion_ocpp::Config;
use std::sync::atomic::AtomicBool;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("procerion-ocpp {}", env!("CARGO_PKG_VERSION"));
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
        eprintln!("OCPP: {message}");
        std::process::exit(1);
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let arguments = Arguments::parse(args)?;
    let config: Config = arguments.config()?;
    config.check()?;
    let password = if config.password_secret.is_empty() {
        None
    } else {
        Some(secret(&config.password_secret).ok_or_else(|| {
            format!(
                "the PLC has no secret {} for the chargers' password",
                config.password_secret
            )
        })?)
    };
    let link = Link::start(&arguments, config.interval_ms)?;
    let listen = config.listen()?;
    let central = Central::start(config, password, listen)?;
    eprintln!(
        "OCPP: procerion-ocpp {}, {} chargers on port {}{}",
        env!("CARGO_PKG_VERSION"),
        central.hub().config.charge_points.len(),
        central.local_addr().port(),
        if central.hub().config.password_secret.is_empty() {
            ", without a password"
        } else {
            ""
        }
    );
    central.run(&link, &AtomicBool::new(false));
    Ok(())
}
