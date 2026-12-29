//! `procerion-instruments simulated [--language CODE]`: Studio starts it for an instrument in the
//! scope (`[[tools]]` with `scope = "instrument"`) and talks to it over stdin and stdout
//! (`plc_runtime_client::instrument`).
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    procerion_i18n::install(&[procerion_instruments::CATALOG, plc_runtime_client::CATALOG]);
    procerion_i18n::apply_language_argument(&args);
    let mut instrument = match args.first().map(String::as_str) {
        Some("simulated") => procerion_instruments::simulated::Simulated::default(),
        _ => {
            eprintln!("Usage: procerion-instruments simulated [--language CODE]");
            std::process::exit(2);
        }
    };
    if let Err(error) = plc_runtime_client::instrument::serve(
        &mut instrument,
        std::io::stdin(),
        std::io::stdout().lock(),
    ) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
