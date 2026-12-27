//! `procerion-openecraft --input PROJECT.oec --output DESIGN.json [--language CODE]`: Studio
//! starts it from the import of an electrical design (`[[tools]]` with `scope = "design"`).
//! An error goes to stderr as one line, which Studio shows.
use plc_runtime_client::electrical::write;
use procerion_i18n::format;
use std::path::PathBuf;

fn arguments(args: &[String]) -> Result<(PathBuf, PathBuf), String> {
    let (mut input, mut output) = (None, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = args.next().map(PathBuf::from),
            "--output" => output = args.next().map(PathBuf::from),
            "--language" => {
                args.next();
            }
            other if other.starts_with("--language=") => {}
            other => return Err(format("Unknown argument: {}", &[other])),
        }
    }
    match (input, output) {
        (Some(input), Some(output)) => Ok((input, output)),
        _ => Err(
            "procerion-openecraft --input PROJECT --output DESIGN.json [--language CODE]".into(),
        ),
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let (input, output) = arguments(args)?;
    let cli = procerion_openecraft::find_cli()?;
    let answers = procerion_openecraft::read(&cli, &input)?;
    write(&output, &procerion_openecraft::design(&answers)?)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    procerion_i18n::install(&[procerion_openecraft::CATALOG]);
    procerion_i18n::apply_language_argument(&args);
    if let Err(error) = run(&args) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_input_and_output_are_required() {
        let args = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            arguments(&args("--input a.oec --output b.json --language nb")).unwrap(),
            ("a.oec".into(), "b.json".into())
        );
        assert!(arguments(&args("--input a.oec")).is_err());
        assert!(arguments(&args("--what")).is_err());
    }
}
