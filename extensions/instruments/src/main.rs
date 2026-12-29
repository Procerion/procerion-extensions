//! `procerion-instruments simulated|scpi|modbus [--language CODE]`: Studio starts it for an
//! instrument in the scope (`[[tools]]` with `scope = "instrument"`) and talks to it over stdin
//! and stdout (`plc_runtime_client::instrument`).
use plc_runtime_client::instrument::{serve, Instrument};
use procerion_instruments::{modbus::Modbus, scpi::Scpi, simulated::Simulated};

fn run(mut instrument: impl Instrument) -> std::io::Result<()> {
    serve(&mut instrument, std::io::stdin(), std::io::stdout().lock())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    procerion_i18n::install(&[procerion_instruments::CATALOG, plc_runtime_client::CATALOG]);
    procerion_i18n::apply_language_argument(&args);
    let ended = match args.first().map(String::as_str) {
        Some("simulated") => run(Simulated::default()),
        Some("scpi") => run(Scpi::default()),
        Some("modbus") => run(Modbus::default()),
        _ => {
            eprintln!("Usage: procerion-instruments simulated|scpi|modbus [--language CODE]");
            std::process::exit(2);
        }
    };
    if let Err(error) = ended {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
