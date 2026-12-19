//! `procerion-homekit`: the service of the extension `org.procerion.homekit`. The runtime
//! starts it; see the library for what it does.
//!
//! `procerion-homekit --check CONFIG` checks a configuration and prints the variables it reads
//! and writes, without listening. The setup code is never written to the log.
use plc_runtime_client::service::{Arguments, Link};
use procerion_homekit::server::Bridge;
use procerion_homekit::store::Store;
use procerion_homekit::Config;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("procerion-homekit {}", env!("CARGO_PKG_VERSION"));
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
        eprintln!("Apple Home: {message}");
        std::process::exit(1);
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let arguments = Arguments::parse(args)?;
    let config: Config = arguments.config()?;
    config.check()?;
    let store = Store::open(&arguments.data)?;
    let link = Link::start(&arguments, config.interval_ms)?;
    let version = format!("procerion-homekit {}", env!("CARGO_PKG_VERSION"));
    let port = config.port;
    let bridge = Bridge::start(
        config,
        store,
        ([0, 0, 0, 0], port).into(),
        env!("CARGO_PKG_VERSION"),
    )?;
    {
        let hub = bridge.hub();
        eprintln!(
            "Apple Home: {version}, {} accessories on port {}, {}",
            hub.config.accessories.len(),
            bridge.local_addr().port(),
            if hub.store.paired() {
                "paired"
            } else {
                "waiting to be paired"
            }
        );
    }
    let stop = Arc::new(AtomicBool::new(false));
    bridge.run(&link, &stop, true);
    stop.store(true, Ordering::SeqCst);
    Ok(())
}
