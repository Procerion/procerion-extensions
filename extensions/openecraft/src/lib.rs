//! OpenECraft's PLC data as Procerion's electrical design
//! (`plc_runtime_client::electrical::Design`).
//!
//! The project is read through OpenECraft's own command line (`openecraft-cli`), with
//! commands that change nothing, so the project's file format is OpenECraft's business alone:
//! `get_plc_hardware` (stations and cards), `get_plc_points` (channels), `list_devices` (the
//! part of each card), `list_device_descriptions` (order numbers) and `project_info` (name).

use plc_runtime_client::electrical::{Card, Channel, Design, Station, FORMAT, MAX_TEXT};
use procerion_i18n::{format, tr};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The texts, for `procerion_i18n::install`.
pub const CATALOG: &str = include_str!("translations.tsv");

pub const SOURCE: &str = "OpenECraft";
/// The command line to use, when it is not where OpenECraft's installer puts it.
pub const CLI_VARIABLE: &str = "PROCERION_OPENECRAFT_CLI";

/// OpenECraft's answers about one project.
#[derive(Clone, Debug, Default)]
pub struct Answers {
    pub info: Value,
    pub hardware: Value,
    pub points: Value,
    pub devices: Value,
    pub descriptions: Value,
}

/// OpenECraft's command line: `PROCERION_OPENECRAFT_CLI`, where the installer puts it, or on
/// the PATH.
pub fn find_cli() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(CLI_VARIABLE).map(PathBuf::from) {
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format("{} is not a file: {}", &[CLI_VARIABLE, &path.display().to_string()]))
        };
    }
    let name = format!("openecraft-cli{}", std::env::consts::EXE_SUFFIX);
    let below = |variable: &str, folder: &str| std::env::var_os(variable).map(|root| PathBuf::from(root).join(folder));
    let mut folders: Vec<PathBuf> = [
        below("LOCALAPPDATA", "Programs/OpenECraft"),
        below("ProgramFiles", "OpenECraft"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if cfg!(target_os = "macos") {
        folders.push("/Applications/OpenECraft.app/Contents/MacOS".into());
    }
    if let Some(path) = std::env::var_os("PATH") {
        folders.extend(std::env::split_paths(&path).filter(|p| p.is_absolute()));
    }
    folders
        .into_iter()
        .map(|folder| folder.join(&name))
        .find(|file| file.is_file())
        .ok_or_else(|| {
            format(
                "OpenECraft is not installed on this computer (openecraft-cli was not found). Install it, or set {} to the program.",
                &[CLI_VARIABLE],
            )
        })
}

fn ask(cli: &Path, project: &Path, command: &str) -> Result<Value, String> {
    let mut process = Command::new(cli);
    process
        .arg("--project")
        .arg(project)
        .arg(command)
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console beside Studio.
        process.creation_flags(0x0800_0000);
    }
    let output = process
        .output()
        .map_err(|e| format("Could not start {}: {}", &[&cli.display().to_string(), &e.to_string()]))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or_default();
        let said = said.strip_prefix("Error: ").unwrap_or(said);
        return Err(format("OpenECraft could not answer {}: {}", &[command, said]));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|e| format("OpenECraft's answer to {} is no JSON: {}", &[command, &e.to_string()]))
}

/// Asks OpenECraft about a project. Nothing in the project changes.
pub fn read(cli: &Path, project: &Path) -> Result<Answers, String> {
    Ok(Answers {
        info: ask(cli, project, "project_info")?,
        hardware: ask(cli, project, "get_plc_hardware")?,
        points: ask(cli, project, "get_plc_points")?,
        devices: ask(cli, project, "list_devices")?,
        descriptions: ask(cli, project, "list_device_descriptions")?,
    })
}

fn text(value: &Value, key: &str) -> String {
    let text = value[key].as_str().unwrap_or_default();
    // One line: a function text may be written on several.
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(MAX_TEXT).collect()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// Byte and bit (none for a word) of `I0.3`, `%QX1.2`, `IW64`, `%IW64`: OpenECraft counts
/// words in bytes.
fn position(address: &str) -> Option<(u32, Option<u32>)> {
    let address = address.trim().trim_start_matches('%').to_ascii_uppercase();
    let mut rest = address.strip_prefix(['I', 'E', 'Q', 'A'])?;
    if let Some(bits) = rest.strip_prefix('X') {
        rest = bits;
    }
    if let Some(word) = rest.strip_prefix(['W', 'D']) {
        return Some((word.parse().ok()?, None));
    }
    let (byte, bit) = rest.split_once('.')?;
    let bit: u32 = bit.parse().ok()?;
    (bit < 8).then_some((byte.parse().ok()?, Some(bit)))
}

/// The number at the end of a channel name (`DI3`, `AO 1`), which counts from 1.
fn trailing_number(name: &str) -> Option<u16> {
    let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 || digits == name.len() {
        return None;
    }
    let before = name[..name.len() - digits].trim_end();
    // "DI1" and "Input 1", not the bit of an address.
    if before.ends_with(['.', ':', '/']) {
        return None;
    }
    name[name.len() - digits..].parse::<u16>().ok()?.checked_sub(1)
}

/// A card's start bytes (inputs, outputs), when it stands in a station.
type Starts = HashMap<String, (u32, u32)>;

struct Point<'a> {
    value: &'a Value,
    input: bool,
    analog: bool,
}

/// The channels of one card, with their numbers among those of the same direction and kind.
fn channels(card: &str, points: &[Point], starts: &Starts, notes: &mut Vec<String>) -> Vec<Channel> {
    let mut guessed = false;
    let mut out: Vec<Channel> = points
        .iter()
        .map(|point| {
            let address = text(point.value, "address");
            let place = position(&address);
            let start = starts.get(card).map(|(i, o)| if point.input { *i } else { *o });
            let index = match place {
                Some((byte, bit)) if bit.is_some() != point.analog => {
                    let first = start.unwrap_or_else(|| {
                        // In no station: count from the card's lowest address.
                        guessed = true;
                        points
                            .iter()
                            .filter(|p| p.input == point.input && p.analog == point.analog)
                            .filter_map(|p| position(p.value["address"].as_str()?))
                            .map(|(byte, _)| byte)
                            .min()
                            .unwrap_or(byte)
                    });
                    byte.checked_sub(first).and_then(|offset| match bit {
                        Some(bit) => u16::try_from(offset * 8 + bit).ok(),
                        None => offset
                            .is_multiple_of(2)
                            .then(|| u16::try_from(offset / 2).ok())
                            .flatten(),
                    })
                }
                _ => trailing_number(&text(point.value, "designation")).or_else(|| trailing_number(&address)),
            };
            let symbol = point.value["symbol"].as_u64().unwrap_or(0);
            Channel {
                id: match point.value["channel"].as_u64() {
                    Some(channel) => format!("{symbol}:{channel}"),
                    None => symbol.to_string(),
                },
                input: point.input,
                analog: point.analog,
                index,
                address,
                name: text(point.value, "symbolic"),
                data_type: text(point.value, "data_type"),
                description: text(point.value, "comment"),
                connected: text(point.value, "connected"),
            }
        })
        .collect();
    if guessed {
        notes.push(format(
            "{} stands in no station: its channels are counted from its lowest address.",
            &[card],
        ));
    }
    out.sort_by_key(|c| (!c.input, c.analog, c.index.unwrap_or(u16::MAX)));
    out
}

/// OpenECraft's answers as an electrical design.
pub fn design(answers: &Answers) -> Result<Design, String> {
    let mut notes = Vec::new();
    // Device description -> order number; tag -> its main part.
    let orders: HashMap<String, String> = list(&answers.descriptions)
        .iter()
        .map(|d| (text(d, "id"), text(d, "order_number")))
        .filter(|(id, order)| !id.is_empty() && !order.is_empty())
        .collect();
    let mut parts: HashMap<String, (String, String)> = HashMap::new();
    for device in list(&answers.devices) {
        let assigned = list(&device["parts"]);
        let main = assigned
            .iter()
            .find(|p| p["role"] == "main")
            .or(assigned.first())
            .map(|p| text(p, "number"))
            .unwrap_or_default();
        parts.insert(text(device, "tag"), (main, text(device, "description")));
    }
    let order_of = |tag: &str, description: &str| -> String {
        let part = parts.get(tag).map(|(part, _)| part.as_str()).unwrap_or_default();
        [part, description]
            .into_iter()
            .find_map(|id| orders.get(id).cloned())
            .unwrap_or_else(|| if part.is_empty() { description } else { part }.to_owned())
    };
    let about = |tag: &str| parts.get(tag).map(|(_, text)| text.clone()).unwrap_or_default();

    let mut by_card: BTreeMap<String, Vec<Point>> = BTreeMap::new();
    let mut undirected = 0;
    for value in list(&answers.points) {
        // Supply points carry no signal, and a variable is no channel of the card.
        if !matches!(value["group"].as_str(), None | Some("io")) {
            continue;
        }
        let Some(input) = value["input"].as_bool() else {
            undirected += 1;
            continue;
        };
        let analog = matches!(value["kind"].as_str(), Some("AI" | "AO"));
        by_card.entry(text(value, "card")).or_default().push(Point { value, input, analog });
    }
    if undirected > 0 {
        notes.push(format(
            "{} channels are left out: OpenECraft does not say whether they are inputs or outputs.",
            &[&undirected.to_string()],
        ));
    }

    let mut starts = Starts::new();
    for module in list(&answers.hardware["stations"]).iter().flat_map(|s| list(&s["modules"])) {
        let start = |key: &str| module[key][0].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
        starts.insert(text(module, "card"), (start("input_range"), start("output_range")));
    }
    let mut seen = BTreeSet::new();
    let mut card = |tag: &str, description: &str, notes: &mut Vec<String>| -> Option<Card> {
        seen.insert(tag.to_owned()).then(|| Card {
            id: tag.to_owned(),
            tag: tag.to_owned(),
            order_number: order_of(tag, description),
            description: about(tag),
            channels: by_card.get(tag).map(|points| channels(tag, points, &starts, notes)).unwrap_or_default(),
        })
    };
    let mut stations = Vec::new();
    for station in list(&answers.hardware["stations"]) {
        let kind = station["kind"].as_str().unwrap_or_default();
        if !matches!(kind, "controller" | "io_device") {
            continue;
        }
        let head = text(station, "tag");
        let mut head_order = order_of(&head, &text(station, "device"));
        // OpenECraft lists the cards by rack and slot already.
        let mut cards = Vec::new();
        for module in list(&station["modules"]) {
            let tag = text(module, "card");
            let is_head = module["cpu"] == true || module["bus_coupler"] == true || (!head.is_empty() && tag == head);
            let Some(card) = card(&tag, &text(module, "device"), &mut notes) else { continue };
            if is_head {
                if head_order.is_empty() {
                    head_order = card.order_number.clone();
                }
                // The head itself is no module, unless it has channels of its own.
                if card.channels.is_empty() {
                    continue;
                }
            } else if module["power_supply"] == true && card.channels.is_empty() {
                notes.push(format("{} is a power supply without channels and is left out.", &[&tag]));
                continue;
            }
            cards.push(card);
        }
        let name = text(station, "name");
        stations.push(Station {
            id: name.clone(),
            name,
            remote: kind == "io_device",
            controller: text(station, "controller"),
            order_number: head_order,
            address: text(station, "address"),
            cards,
        });
    }
    let mut loose: Vec<String> = list(&answers.hardware["unassigned_cards"])
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    loose.extend(by_card.keys().cloned());
    let loose: Vec<Card> = loose
        .iter()
        .filter(|tag| !tag.is_empty())
        .filter_map(|tag| card(tag, "", &mut notes))
        .collect();
    if !loose.is_empty() {
        stations.push(Station { cards: loose, ..Default::default() });
    }
    let design = Design {
        format: FORMAT,
        source: SOURCE.into(),
        project: text(&answers.info, "name"),
        stations,
        notes,
    };
    if design.stations.iter().all(|s| s.cards.is_empty()) {
        return Err(tr("The OpenECraft project has no PLC cards.").into());
    }
    design.check()?;
    Ok(design)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn point(symbol: u64, card: &str, address: &str, kind: &str, comment: &str) -> Value {
        json!({"symbol": symbol, "channel": null, "card": card, "address": address,
               "input": kind.ends_with('I'), "kind": kind, "designation": "", "comment": comment,
               "symbolic": "", "data_type": if kind.starts_with('A') {"Int"} else {"Bool"},
               "group": "io", "connected": "-K1:14"})
    }

    fn answers() -> Answers {
        Answers {
            info: json!({"name": "Pumps"}),
            hardware: json!({"stations": [
                {"name": "PLC1", "kind": "controller", "tag": "-A0", "device": null, "address": "192.168.10.20", "modules": [
                    {"card": "-A0", "device": null, "cpu": true, "input_range": [0, 0], "output_range": [0, 0]},
                    {"card": "-A1", "device": "WAG.750-430", "input_range": [2, 1], "output_range": [0, 0]},
                    {"card": "-A2", "device": null, "input_range": [64, 8], "output_range": [0, 0]}]},
                {"name": "HMI", "kind": "hmi", "modules": []}],
                "unassigned_cards": ["-A3"]}),
            points: json!([
                point(12, "-A1", "%IX2.3", "DI", "Pump 1\nready"),
                point(11, "-A1", "I2.0", "DI", "Pump 1 running"),
                point(13, "-A2", "%IW66", "AI", "Pressure"),
                point(14, "-A3", "Q4.1", "DO", "Lamp"),
                point(15, "-A3", "Q5.0", "DO", "Horn"),
                {"symbol": 16, "card": "-A1", "address": "", "input": null, "kind": "PS", "group": "power_supply"}]),
            devices: json!([
                {"tag": "-A0", "description": "", "parts": [{"number": "WAG.750-8212", "role": "main"}]},
                {"tag": "-A1", "description": "Inputs", "parts": [{"number": "GEN.END", "role": "accessory"}, {"number": "WAG.750-430", "role": "main"}]}]),
            descriptions: json!([{"id": "WAG.750-430", "order_number": "750-430"}]),
        }
    }

    #[test]
    fn cards_and_channels_are_numbered_from_the_cards_start() {
        let design = design(&answers()).unwrap();
        assert_eq!(design.project, "Pumps");
        assert_eq!(design.stations.len(), 2);
        let plc = &design.stations[0];
        assert_eq!((plc.name.as_str(), plc.order_number.as_str(), plc.remote), ("PLC1", "WAG.750-8212", false));
        assert_eq!(plc.cards.iter().map(|c| c.tag.as_str()).collect::<Vec<_>>(), ["-A1", "-A2"]);
        let inputs = &plc.cards[0];
        assert_eq!((inputs.order_number.as_str(), inputs.description.as_str()), ("750-430", "Inputs"));
        assert_eq!(
            inputs.channels.iter().map(|c| (c.id.as_str(), c.index, c.description.as_str())).collect::<Vec<_>>(),
            [("11", Some(0), "Pump 1 running"), ("12", Some(3), "Pump 1 ready")]
        );
        let analog = &plc.cards[1].channels[0];
        assert_eq!((analog.analog, analog.index), (true, Some(1)));
        // A card in no station counts from its lowest address, and says so.
        let loose = &design.stations[1];
        assert!(loose.name.is_empty());
        assert_eq!(loose.cards[0].channels.iter().map(|c| c.index).collect::<Vec<_>>(), [Some(1), Some(8)]);
        assert_eq!(design.notes.len(), 1);
        assert!(design.notes[0].contains("-A3"));
    }

    #[test]
    fn addresses_and_channel_names_are_read() {
        assert_eq!(position("I0.3"), Some((0, Some(3))));
        assert_eq!(position("%QX12.7"), Some((12, Some(7))));
        assert_eq!(position("EW64"), Some((64, None)));
        assert_eq!(position("%IW64"), Some((64, None)));
        assert_eq!(position("Local:1:I.Data.0"), None);
        assert_eq!(position("I0.9"), None);
        assert_eq!(trailing_number("DI1"), Some(0));
        assert_eq!(trailing_number("Input 16"), Some(15));
        assert_eq!(trailing_number("Local:1:I.Data.4"), None);
        assert_eq!(trailing_number("U"), None);
        assert_eq!(trailing_number("12"), None);
    }

    #[test]
    fn a_project_without_cards_says_so() {
        assert!(design(&Answers::default()).is_err());
    }

    #[test]
    fn every_translated_text_has_a_catalog_row() {
        let missing: Vec<String> = [include_str!("lib.rs"), include_str!("main.rs")]
            .iter()
            .flat_map(|source| {
                let source = source.split("#[cfg(test)]").next().unwrap_or_default();
                procerion_i18n::missing_rows(CATALOG, &qualified(source))
            })
            .collect();
        assert!(missing.is_empty(), "{missing:#?}");
    }

    /// The short calls written out, as `missing_rows` looks for them.
    fn qualified(source: &str) -> String {
        source
            .replace(" tr(", " procerion_i18n::tr(")
            .replace("(tr(", "(procerion_i18n::tr(")
            .replace(" format(", " procerion_i18n::format(")
            .replace("(format(", "(procerion_i18n::format(")
    }
}
