//! `procerion-control [--language CODE]`: Studio starts it for a view of the scope (`[[tools]]`
//! with `scope = "analysis"`) and talks to it over stdin and stdout
//! (`plc_runtime_client::analysis`).
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    procerion_i18n::install(&[procerion_control::CATALOG]);
    procerion_i18n::apply_language_argument(&args);
    let (input, output) = (std::io::stdin().lock(), std::io::stdout().lock());
    if let Err(error) = plc_runtime_client::analysis::serve(&mut procerion_control::Loop::default(), input, output) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
