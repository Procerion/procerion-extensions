//! The setup tool of the extension `org.procerion.homeassistant` (Studio 0.999.294).
//!
//! Studio starts it from the PLC's extension row with `--setup DIR --language CODE`, where
//! `DIR` holds the files of `plc_runtime_client::extension_setup`: the window edits the setup
//! and writes the result each time it changes, and Studio takes it into the project. When the
//! program is built, Studio starts it with `--build DIR`: it writes the service's part of
//! `services.json` without a window and ends. Passwords never pass through it; the setup names
//! the secret on the PLC that holds the broker's password.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod app;
use eframe::egui;
use plc_runtime_client::extension_setup::{self as exchange, ProgramVariables, SetupRequest};
use std::path::{Path, PathBuf};

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Mode {
    Window(PathBuf),
    Build(PathBuf),
}

fn mode(args: &[String]) -> Result<Mode, String> {
    let mut mode = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--setup" => {
                mode = Some(Mode::Window(
                    rest.next().ok_or("--setup needs a folder")?.into(),
                ))
            }
            "--build" => {
                mode = Some(Mode::Build(
                    rest.next().ok_or("--build needs a folder")?.into(),
                ))
            }
            "--language" => {
                rest.next();
            }
            other if other.starts_with("--language=") => {}
            other => return Err(format!("Unknown argument: {other}")),
        }
    }
    mode.ok_or_else(|| "Studio starts this tool with --setup DIR or --build DIR".into())
}

/// The variables Studio gave, or none yet.
fn variables(folder: &Path) -> ProgramVariables {
    exchange::read(&folder.join(exchange::VARIABLES_FILE)).unwrap_or_default()
}

/// The build mode: the result once, without a window.
fn build(folder: &Path) -> Result<(), String> {
    let request: SetupRequest = exchange::read(&folder.join(exchange::REQUEST_FILE))?;
    let result = procerion_homeassistant::setup::build(&request.setup, &variables(folder));
    exchange::write(&folder.join(exchange::RESULT_FILE), &result)
}

fn main() -> eframe::Result<()> {
    procerion_i18n::install(&[procerion_homeassistant::CATALOG]);
    let args: Vec<String> = std::env::args().skip(1).collect();
    procerion_i18n::apply_language_argument(&args);
    let folder = match mode(&args) {
        Ok(Mode::Build(folder)) => {
            if let Err(error) = build(&folder) {
                eprintln!("{error}");
                std::process::exit(1);
            }
            return Ok(());
        }
        Ok(Mode::Window(folder)) => folder,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let app = app::App::open(folder);
    let title = format!("{} · Home Assistant", app.device());
    eframe::run_native(
        &title,
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_icon(procerion_ui::icon())
                .with_title(&title)
                .with_inner_size([1180.0, 780.0])
                .with_min_inner_size([720.0, 480.0]),
            ..Default::default()
        },
        Box::new(move |creation| {
            procerion_ui::start(&creation.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn arguments_from_studio_are_understood() {
        assert_eq!(
            mode(&args("--setup C:/x --language nb")).unwrap(),
            Mode::Window("C:/x".into())
        );
        assert_eq!(
            mode(&args("--build /tmp/y --language=de")).unwrap(),
            Mode::Build("/tmp/y".into())
        );
        assert!(mode(&args("--password secret")).is_err());
        assert!(mode(&args("--language nb")).is_err());
    }

    /// Every text the tool and the setup translate has a row in the extension's catalog.
    /// The tool calls `tr` and `format` by their short names; the check reads the full ones.
    fn qualified(source: &str) -> String {
        let mut out = String::with_capacity(source.len());
        let mut rest = source;
        while !rest.is_empty() {
            let next = ["tr(", "format("]
                .iter()
                .filter_map(|call| rest.find(call).map(|at| (at, *call)))
                .min();
            let Some((at, call)) = next else {
                out.push_str(rest);
                break;
            };
            let before = rest[..at].chars().next_back();
            let own =
                before.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == ':' || c == '"'));
            out.push_str(&rest[..at]);
            if own {
                out.push_str("procerion_i18n::");
            }
            out.push_str(call);
            rest = &rest[at + call.len()..];
        }
        out
    }

    #[test]
    fn every_translated_text_has_a_catalog_row() {
        let catalog = procerion_homeassistant::CATALOG;
        procerion_i18n::validate(catalog).unwrap();
        let mut missing = Vec::new();
        for source in [
            include_str!("main.rs"),
            include_str!("app.rs"),
            include_str!("../../homeassistant/src/setup.rs"),
        ] {
            missing.extend(procerion_i18n::missing_rows(catalog, &qualified(source)));
        }
        assert!(
            missing.is_empty(),
            "texts without a catalog row: {missing:?}"
        );
    }

    /// The build mode writes the service from the setup and the variables Studio gave.
    #[test]
    fn the_build_mode_writes_the_service() {
        let folder =
            std::env::temp_dir().join(format!("procerion-ha-setup-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut setup = procerion_homeassistant::setup::new_setup("Hus");
        setup.home_assistant.entities.push(
            procerion_homeassistant::setup::suggest("Temp", "REAL", Some("Stue [°C]"), &[])
                .unwrap(),
        );
        exchange::write(
            &folder.join(exchange::REQUEST_FILE),
            &SetupRequest {
                extension: procerion_homeassistant::EXTENSION.into(),
                setup: serde_json::to_value(&setup).unwrap(),
                ..SetupRequest::default()
            },
        )
        .unwrap();
        exchange::write(
            &folder.join(exchange::VARIABLES_FILE),
            &ProgramVariables {
                format: 1,
                instance: "MainInstance".into(),
                built: true,
                variables: vec![exchange::Variable {
                    path: "Temp".into(),
                    kind: "REAL".into(),
                    comment: String::new(),
                }],
            },
        )
        .unwrap();
        build(&folder).unwrap();
        let result: exchange::SetupResult =
            exchange::read(&folder.join(exchange::RESULT_FILE)).unwrap();
        result.check(procerion_homeassistant::EXTENSION).unwrap();
        assert_eq!(result.service.unwrap().reads, ["MainInstance.Temp"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
