//! The window: the bridge, its setup code, and the accessories.
use eframe::egui;
use plc_runtime_client::extension_setup::{
    self as exchange, Offer, ProgramVariables, SetupRequest, SetupResult,
};
use procerion_homekit::setup::{self, Taken};
use procerion_homekit::{Accessory, Config, Kind, Point, MAX_ACCESSORIES};
use procerion_i18n::{format, tr};
use procerion_ui::{self as ui, field, hint, note};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// How long a change waits before it goes to Studio, so typing is one write.
const SETTLE: Duration = Duration::from_millis(300);
const LOOK: Duration = Duration::from_secs(1);

pub struct App {
    folder: PathBuf,
    request: SetupRequest,
    setup: Config,
    variables: ProgramVariables,
    variables_seen: Option<SystemTime>,
    written: serde_json::Value,
    changed_at: Option<Instant>,
    looked_at: Instant,
    result: SetupResult,
    filter: String,
    error: Option<String>,
    remove_asked: bool,
    forget_asked: bool,
    removed: bool,
    /// The last offer taken from Studio.
    offer_seq: u64,
    /// What the last offer did, as sentences.
    offered: Vec<String>,
    /// The accessory to scroll to and give the keyboard.
    focus: Option<usize>,
    /// Bring the window to the front at the next frame.
    raise: bool,
}

impl App {
    pub fn open(folder: PathBuf) -> Self {
        let (request, error) =
            match exchange::read::<SetupRequest>(&folder.join(exchange::REQUEST_FILE)) {
                Ok(request) => (request, None),
                Err(error) => (SetupRequest::default(), Some(error)),
            };
        let mut error = error;
        let setup = if request.setup.is_null() {
            setup::new_setup(&request.device)
        } else {
            serde_json::from_value(request.setup.clone()).unwrap_or_else(|e| {
                error = Some(format(
                    "The saved setup cannot be read ({}); a new one is shown.",
                    &[&e.to_string()],
                ));
                setup::new_setup(&request.device)
            })
        };
        let mut app = App {
            folder,
            request,
            setup,
            variables: ProgramVariables::default(),
            variables_seen: None,
            written: serde_json::Value::Null,
            changed_at: None,
            looked_at: Instant::now() - LOOK,
            result: SetupResult::default(),
            filter: String::new(),
            error,
            remove_asked: false,
            forget_asked: false,
            removed: false,
            offer_seq: 0,
            offered: Vec::new(),
            focus: None,
            raise: false,
        };
        if !app.request.setup.is_null() {
            app.written = serde_json::to_value(&app.setup).unwrap_or_default();
        }
        app.look();
        app.result = setup::build(&app.written, &app.variables);
        // A new setup goes to Studio at once, so the project shows it.
        if app.request.setup.is_null() {
            app.changed_at = Some(Instant::now() - SETTLE);
        }
        app
    }

    /// Takes a new offer from Studio: adds its variables or shows the accessories that have them.
    fn take_offer(&mut self) {
        let path = self.folder.join(exchange::OFFER_FILE);
        if !path.is_file() {
            return;
        }
        let offer: Offer = match exchange::read(&path) {
            Ok(offer) => offer,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        if offer.seq <= self.offer_seq || self.removed {
            return;
        }
        self.offer_seq = offer.seq;
        let variables: Vec<_> = offer
            .variables
            .into_iter()
            .take(exchange::MAX_OFFERED)
            .collect();
        let taken = setup::take_offer(&mut self.setup, &variables);
        let accessories = &self.setup.accessories;
        self.offered = taken
            .iter()
            .map(|t| match t {
                Taken::Added(i) => format(
                    "Added: {} ({}).",
                    &[&accessories[*i].name, &accessories[*i].value.path],
                ),
                Taken::Present(i) => format("Already in Apple Home: {}.", &[&accessories[*i].name]),
                Taken::Unshown { path, kind } => format(
                    "{} : {} cannot be shown in Apple Home: only BOOL and numbers can.",
                    &[path, kind],
                ),
                Taken::Full { path } => format(
                    "{} was not added: a bridge takes at most {} accessories.",
                    &[path, &MAX_ACCESSORIES.to_string()],
                ),
            })
            .collect();
        self.focus = taken.iter().rev().find_map(Taken::accessory);
        self.raise = true;
    }

    pub fn device(&self) -> &str {
        if self.request.device.is_empty() {
            "PLC"
        } else {
            &self.request.device
        }
    }

    /// Reads the variables again when Studio wrote them anew, and takes a new offer.
    fn look(&mut self) {
        self.looked_at = Instant::now();
        self.take_offer();
        let path = self.folder.join(exchange::VARIABLES_FILE);
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if modified.is_some() && modified != self.variables_seen {
            self.variables_seen = modified;
            if let Ok(variables) = exchange::read(&path) {
                self.variables = variables;
                self.result = setup::build(&self.written, &self.variables);
            }
        }
    }

    /// Gives Studio the setup as it is now.
    fn write(&mut self, value: serde_json::Value) {
        self.result = setup::build(&value, &self.variables);
        match exchange::write(&self.folder.join(exchange::RESULT_FILE), &self.result) {
            Ok(()) => {
                self.written = value;
                self.changed_at = None;
            }
            Err(error) => self.error = Some(format("Studio did not get the setup: {}", &[&error])),
        }
    }

    fn bridge(&mut self, ui: &mut egui::Ui) {
        let setup = &mut self.setup;
        egui::Grid::new("bridge")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(tr("Name in the Home app"));
                ui.add(field(&mut setup.name).desired_width(252.0));
                ui.end_row();
                ui.label(tr("Setup code"));
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&setup.setup_code).monospace().size(20.0));
                    if ui
                        .button(tr("New code"))
                        .on_hover_text(tr("A paired Home app keeps working; a new code is needed only to pair again."))
                        .clicked()
                    {
                        setup.setup_code = procerion_homekit::new_code();
                    }
                });
                ui.end_row();
                if setup.setup_id.is_empty() {
                    setup.setup_id = procerion_homekit::new_setup_id();
                }
                if let Some(uri) = procerion_homekit::setup_uri(
                    &setup.setup_code,
                    &setup.setup_id,
                    procerion_homekit::BRIDGE,
                ) {
                    ui.label(tr("Setup payload"));
                    ui.horizontal(|ui| {
                        ui.monospace(&uri).on_hover_text(tr(
                            "The text of HomeKit's QR code: a QR code made from it lets the Home app add the bridge without typing the code.",
                        ));
                        if ui.small_button(tr("Copy")).clicked() {
                            ui.ctx().copy_text(uri.clone());
                        }
                    });
                    ui.end_row();
                }
                ui.label(tr("Port"));
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut setup.port).range(1..=65535));
                    ui.label(tr("Look at the values every"));
                    ui.add(
                        egui::DragValue::new(&mut setup.interval_ms)
                            .range(100..=10_000)
                            .suffix(" ms"),
                    );
                });
                ui.end_row();
            });
        note(ui, tr("In the Home app: + → Add accessory → More options …, choose the bridge, and type the setup code. The app says the accessory is not certified; add it anyway. The iPhone or iPad must be on the same network as the PLC."));
    }

    fn accessories(&mut self, ui: &mut egui::Ui) {
        let variables = &self.variables;
        let filter = &mut self.filter;
        let focus = self.focus.take();
        let setup = &mut self.setup;
        let mut remove = None;
        if !setup.accessories.is_empty() {
            ui::wide_table::scroll(ui, "hk-scroll", f32::INFINITY, |ui| {
                // The accessory on each row; a row under it for its other variables has none.
                let mut rows = vec![None];
                let mut names = ui::wide_table::Pinned::new(180.0);
                egui::Grid::new("hk-accessories")
                    .num_columns(5)
                    .spacing([8.0, 4.0])
                    .striped(true)
                    .show(ui, |ui| {
                        names.cell(ui);
                        // The headers hold the columns' widths: a grid gives a text field the
                        // width its column had.
                        for (header, width) in [
                            ("Kind", 150.0),
                            ("Variable", 200.0),
                            ("Id", 120.0),
                            ("", 0.0),
                        ] {
                            ui.horizontal(|ui| {
                                ui.set_min_width(width);
                                ui::column(ui, tr(header));
                            });
                        }
                        ui.end_row();
                        for (i, accessory) in setup.accessories.iter_mut().enumerate() {
                            rows.push(Some(i));
                            if accessory_row(ui, i, accessory, variables, filter, &mut names) {
                                remove = Some(i);
                            }
                            rows.resize(names.rows(), None);
                        }
                    });
                names.show(ui, |ui, row| match rows[row] {
                    Some(i) => {
                        let name = &mut setup.accessories[i].name;
                        let name = ui.add(field(name).desired_width(180.0));
                        if focus == Some(i) {
                            // The accessory Studio asked for: in view, with the keyboard on
                            // its name.
                            name.scroll_to_me(Some(egui::Align::Center));
                            name.request_focus();
                        }
                    }
                    None if row == 0 => {
                        ui::column(ui, tr("Name"));
                    }
                    None => {}
                });
            });
        }
        if setup.accessories.is_empty() {
            note(ui, tr("Nothing is shown in Apple Home yet. Take variables from the program, or add an accessory by hand."));
        }
        if let Some(i) = remove {
            setup.accessories.remove(i);
        }
        ui.horizontal_wrapped(|ui| {
            let room = setup.accessories.len() < MAX_ACCESSORIES;
            let taken: Vec<String> = setup.accessories.iter().map(|a| a.id.clone()).collect();
            let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
            let suggestions = setup::suggestions(setup, variables);
            ui.add_enabled_ui(room, |ui| {
                procerion_ui::menu::button(ui, tr("+ From the program …"), |ui| {
                    if variables.variables.is_empty() {
                        ui.label(tr("Studio has not given the program's variables yet."));
                        return;
                    }
                    if suggestions.is_empty() {
                        ui.label(tr("Every variable Apple Home can show is in the list."));
                        return;
                    }
                    let free = MAX_ACCESSORIES - setup.accessories.len();
                    if ui
                        .button(format("Add all {}", &[&suggestions.len().min(free).to_string()]))
                        .on_hover_text(tr("The program's own variables and the global ones, named from their comments: Temp : REAL; (* Living room [°C] *)"))
                        .clicked()
                    {
                        setup.accessories.extend(suggestions.iter().take(free).cloned());
                        procerion_ui::menu::close(ui);
                    }
                    ui.separator();
                    ui.add(field(filter).hint_text(hint(tr("Search the variables"))));
                    let wanted = filter.to_ascii_lowercase();
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for accessory in suggestions
                            .iter()
                            .filter(|a| {
                                a.value.path.to_ascii_lowercase().contains(&wanted)
                                    || a.name.to_ascii_lowercase().contains(&wanted)
                            })
                            .take(300)
                        {
                            let text = format!(
                                "{} · {} : {} · {}",
                                accessory.name,
                                accessory.value.path,
                                accessory.value.kind,
                                tr(setup::kind_text(accessory.kind))
                            );
                            if ui.button(text).clicked() {
                                setup.accessories.push(accessory.clone());
                                procerion_ui::menu::close(ui);
                            }
                        }
                    });
                });
                if ui.button(tr("+ Accessory")).clicked() {
                    let name = tr("New accessory");
                    setup.accessories.push(Accessory {
                        id: setup::free_id(name, &taken),
                        name: name.into(),
                        ..Accessory::default()
                    });
                }
                if ui
                    .button(tr("+ Thermostat"))
                    .on_hover_text(tr("A room: its temperature, the setpoint the Home app sets, and optionally heating and on/off"))
                    .clicked()
                {
                    let name = tr("Room");
                    let mut accessory = Accessory {
                        id: setup::free_id(name, &taken),
                        name: name.into(),
                        ..Accessory::default()
                    };
                    setup::set_kind(&mut accessory, Kind::Thermostat);
                    setup.accessories.push(accessory);
                }
            });
            note(ui, format("{} accessories", &[&setup.accessories.len().to_string()]));
        });
    }
}

/// One accessory in the grid, with its other variables as rows under it; true to remove it.
fn accessory_row(
    ui: &mut egui::Ui,
    i: usize,
    accessory: &mut Accessory,
    variables: &ProgramVariables,
    filter: &mut String,
    names: &mut ui::wide_table::Pinned,
) -> bool {
    names.cell(ui);
    let mut kind = accessory.kind;
    egui::ComboBox::from_id_salt(("hk-kind", i))
        .selected_text(tr(setup::kind_text(kind)))
        .width(145.0)
        .show_ui(ui, |ui| {
            for k in Kind::ALL {
                ui.selectable_value(&mut kind, k, tr(setup::kind_text(k)));
            }
        });
    if kind != accessory.kind {
        setup::set_kind(accessory, kind);
    }
    ui.horizontal(|ui| {
        let k = accessory.kind;
        picker(
            ui,
            ("hk-var", i),
            variables,
            filter,
            &mut accessory.value,
            &move |t| setup::fits(k, t),
        );
    });
    ui.add(field(&mut accessory.id).desired_width(132.0))
        .on_hover_text(tr("The Home app knows the accessory by its id: letters, digits, '-' and '_'. Keep it, or the accessory comes again as a new one."));
    let remove = ui::cross(ui, tr("Remove")).clicked();
    ui.end_row();
    let parts: Vec<(&str, &str, &mut Option<Point>, &str)> = match accessory.kind {
        Kind::Light => vec![(
            "hk-bright",
            "Brightness (%)",
            &mut accessory.brightness,
            "REAL",
        )],
        Kind::Blind => vec![(
            "hk-target",
            "Wanted position (%)",
            &mut accessory.target,
            "REAL",
        )],
        Kind::Thermostat => vec![
            ("hk-target", "Setpoint", &mut accessory.target, "REAL"),
            ("hk-heat", "Heating", &mut accessory.heating, "BOOL"),
            ("hk-on", "On/off", &mut accessory.enable, "BOOL"),
        ],
        _ => Vec::new(),
    };
    for (salt, label, point, kind) in parts {
        names.cell(ui);
        note(ui, format!("↳ {}", tr(label)));
        ui.horizontal(|ui| {
            let mut current = point.clone().unwrap_or(Point {
                path: String::new(),
                kind: kind.into(),
            });
            let fits = move |k: &str| {
                if kind == "BOOL" {
                    k == "BOOL"
                } else {
                    procerion_homekit::number(k)
                }
            };
            picker(ui, (salt, i), variables, filter, &mut current, &fits);
            // The setpoint and the wanted position are needed; the rest may be empty.
            *point = if current.path.trim().is_empty() && salt != "hk-target" {
                None
            } else {
                Some(current)
            };
        });
        ui.end_row();
    }
    if accessory.kind == Kind::Thermostat {
        names.cell(ui);
        note(ui, format!("↳ {}", tr("Setpoint range")));
        ui.horizontal(|ui| {
            let (mut low, mut high) = accessory.range();
            ui.add(
                egui::DragValue::new(&mut low)
                    .range(-50.0..=100.0)
                    .suffix(" °C"),
            );
            ui.label("–");
            ui.add(
                egui::DragValue::new(&mut high)
                    .range(-50.0..=100.0)
                    .suffix(" °C"),
            );
            accessory.min = (low != 10.0).then_some(low);
            accessory.max = (high != 38.0).then_some(high);
        });
        ui.end_row();
    }
    if accessory.kind == Kind::Contact {
        names.cell(ui);
        ui.label("");
        ui.checkbox(&mut accessory.invert, tr("TRUE means closed"));
        ui.end_row();
    }
    remove
}

/// A variable's field with a menu of the program's variables that fit.
fn picker(
    ui: &mut egui::Ui,
    salt: (&str, usize),
    variables: &ProgramVariables,
    filter: &mut String,
    point: &mut Point,
    fits: &dyn Fn(&str) -> bool,
) {
    ui.add(field(&mut point.path).desired_width(172.0))
        .on_hover_text(format!("{} : {}", point.path, point.kind));
    ui.push_id(salt, |ui| {
        procerion_ui::menu::button(ui, "…", |ui| {
            if variables.variables.is_empty() {
                ui.label(tr("Studio has not given the program's variables yet."));
                return;
            }
            ui.add(field(filter).hint_text(hint(tr("Search the variables"))));
            let wanted = filter.to_ascii_lowercase();
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for variable in variables
                        .variables
                        .iter()
                        .filter(|v| {
                            fits(&v.kind.to_ascii_uppercase())
                                && v.path.to_ascii_lowercase().contains(&wanted)
                        })
                        .take(300)
                    {
                        let text = if variable.comment.is_empty() {
                            format!("{} : {}", variable.path, variable.kind)
                        } else {
                            format!(
                                "{} : {} · {}",
                                variable.path, variable.kind, variable.comment
                            )
                        };
                        if ui.button(text).clicked() {
                            point.path = variable.path.clone();
                            point.kind = variable.kind.to_ascii_uppercase();
                            procerion_ui::menu::close(ui);
                        }
                    }
                });
        });
    });
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }
}

impl App {
    fn frame(&mut self, ctx: &mut egui::Ui) {
        if std::mem::take(&mut self.raise) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if self.looked_at.elapsed() >= LOOK {
            // Studio removes the folder when it closes or the setup is gone from the project.
            if !self.folder.is_dir() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            self.look();
        }
        ctx.request_repaint_after(LOOK);
        let status = if self.removed {
            (
                ui::warning(),
                tr("Removed from the project. Close the window."),
            )
        } else if self.changed_at.is_some() {
            (ui::accent(), tr("Giving Studio the change …"))
        } else {
            (ui::success(), tr("Studio has the setup; it goes to the PLC with the next build and upload. Save the project in Studio."))
        };
        let declared = (!self.variables.built && !self.variables.variables.is_empty()).then(|| {
            tr("· The variables are the declared ones: build the program for the full list.")
        });
        let owner = self.device().to_owned();
        let top = ui::tool::Top {
            title: "Apple Home",
            owner: &owner,
            about: tr("About this page"),
            help: tr("The PLC is a HomeKit bridge on the local network: the Home app finds it by itself, shows each accessory with the program's values, and what the Home app sets is written into the program."),
        };
        ui::tool::window(
            ctx,
            ui::pictures::house,
            top,
            procerion_i18n::menu,
            (status.0, status.1, declared),
            |ui| {
                if let Some(error) = &self.error {
                    ui::message(ui, ui::error(), error, None);
                }
                for problem in &self.result.problems {
                    ui::message(ui, ui::error(), problem, None);
                }
                for text in &self.result.notes {
                    ui::message(ui, ui::warning(), text, None);
                }
                if !self.offered.is_empty()
                    && ui::message(
                        ui,
                        ui::success(),
                        &self.offered.join(" "),
                        Some(tr("Close")),
                    )
                {
                    self.offered.clear();
                }
                ui.add_enabled_ui(!self.removed, |ui| {
                    ui::card(ui, tr("Bridge"), |ui| self.bridge(ui));
                    ui::card(ui, tr("Accessories"), |ui| self.accessories(ui));
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(tr("Forget all pairings …"))
                            .on_hover_text(tr("For a PLC that moves to another home, or a Home app that lost the bridge."))
                            .clicked()
                        {
                            self.forget_asked = true;
                        }
                        if ui.button(tr("Remove Apple Home from this PLC …")).clicked() {
                            self.remove_asked = true;
                        }
                    });
                });
            },
        );
        if self.forget_asked {
            let closed = ui::dialog(ctx, tr("Forget all pairings"), 460., |ui| {
                ui.label(tr("With the next upload the PLC forgets every Home app it is paired with, and can be added again with the setup code. Remove the bridge in the Home app too."));
                ui::dialog_buttons(ui, |ui| {
                    if ui::danger(ui, true, tr("Forget")).clicked() {
                        self.setup.forget = self.setup.forget.saturating_add(1);
                        self.forget_asked = false;
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        self.forget_asked = false;
                    }
                });
            });
            if closed {
                self.forget_asked = false;
            }
        }
        if self.remove_asked {
            let closed = ui::dialog(ctx, tr("Stop showing the PLC in Apple Home"), 460., |ui| {
                ui.label(tr("The setup and its accessories are deleted from the project. Remove the bridge in the Home app too."));
                ui::dialog_buttons(ui, |ui| {
                    if ui::danger(ui, true, tr("Delete")).clicked() {
                        self.write(serde_json::Value::Null);
                        self.removed = true;
                        self.remove_asked = false;
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        self.remove_asked = false;
                    }
                });
            });
            if closed {
                self.remove_asked = false;
            }
        }
        if self.removed {
            return;
        }
        let now = serde_json::to_value(&self.setup).unwrap_or_default();
        if now != self.written {
            let at = *self.changed_at.get_or_insert_with(Instant::now);
            if at.elapsed() >= SETTLE {
                self.write(now);
            } else {
                ctx.request_repaint_after(SETTLE);
            }
        } else {
            self.changed_at = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plc_runtime_client::extension_setup::Variable;

    /// A window opened with an offer adds the variable, and the change goes to Studio; an offer
    /// it has taken is not taken again, a new one is.
    #[test]
    fn a_window_opened_with_an_offer_adds_the_accessory_and_gives_it_to_studio() {
        let folder =
            std::env::temp_dir().join(format!("procerion-homekit-offer-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let setup = setup::new_setup("Hus");
        exchange::write(
            &folder.join(exchange::REQUEST_FILE),
            &SetupRequest {
                format: exchange::FORMAT,
                extension: procerion_homekit::EXTENSION.into(),
                device: "Hus".into(),
                language: "en".into(),
                setup: serde_json::to_value(&setup).unwrap(),
            },
        )
        .unwrap();
        let offer = |seq: u64, path: &str, kind: &str| Offer {
            format: exchange::FORMAT,
            seq,
            variables: vec![Variable {
                path: path.into(),
                kind: kind.into(),
                comment: "Stue [°C]".into(),
            }],
        };
        exchange::write(
            &folder.join(exchange::OFFER_FILE),
            &offer(1, "Temp", "REAL"),
        )
        .unwrap();
        let mut app = App::open(folder.clone());
        assert_eq!(app.setup.accessories.len(), 1);
        assert_eq!(app.setup.accessories[0].name, "Stue");
        assert_eq!(app.setup.accessories[0].kind, Kind::Temperature);
        assert_eq!(app.focus, Some(0));
        assert!(app.raise);
        assert_ne!(serde_json::to_value(&app.setup).unwrap(), app.written);
        app.look();
        assert_eq!(app.setup.accessories.len(), 1, "taken once");
        exchange::write(
            &folder.join(exchange::OFFER_FILE),
            &offer(2, "GVL.Door", "BOOL"),
        )
        .unwrap();
        app.look();
        assert_eq!(app.setup.accessories.len(), 2);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// The window in the dark and light looks, wide and narrow:
    /// `PROCERION_UI_PREVIEW=folder cargo test previews -- --ignored`.
    #[test]
    #[ignore = "writes previews to PROCERION_UI_PREVIEW"]
    fn write_previews_of_the_window() {
        use procerion_ui::preview;
        let out = preview::folder().expect("PROCERION_UI_PREVIEW");
        procerion_i18n::install(&[procerion_homekit::CATALOG]);
        procerion_i18n::set_code(&std::env::var("PROCERION_LANGUAGE").unwrap_or_default());
        let folder =
            std::env::temp_dir().join(format!("procerion-homekit-look-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (look, palette) in [("dark", ui::Palette::DARK), ("light", ui::Palette::LIGHT)] {
            for (size, filled) in [
                ([1180., 780.], true),
                ([760., 900.], true),
                ([1000., 640.], false),
            ] {
                let mut app = App::open(folder.clone());
                app.request.device = "PLC_1".into();
                if filled {
                    for (path, kind, comment, shown) in [
                        ("Temp", "REAL", "Living room [°C]", Kind::Temperature),
                        ("Lamp", "BOOL", "Kitchen lamp", Kind::Light),
                        ("Room", "REAL", "Bathroom [°C]", Kind::Thermostat),
                    ] {
                        let mut new = setup::suggest(path, kind, Some(comment), &[]).unwrap();
                        setup::set_kind(&mut new, shown);
                        app.setup.accessories.push(new);
                    }
                }
                app.written = serde_json::to_value(&app.setup).unwrap();
                app.result = setup::build(&app.written, &app.variables);
                app.changed_at = None;
                let ctx = egui::Context::default();
                ui::fix(&ctx, palette);
                let svg = preview::render(&ctx, size.into(), |ctx| app.frame(ctx));
                let name = format!(
                    "homekit-{look}-{}{}.svg",
                    size[0],
                    if filled { "" } else { "-empty" }
                );
                std::fs::write(out.join(name), svg).unwrap();
            }
            let mut app = App::open(folder.clone());
            app.remove_asked = true;
            let ctx = egui::Context::default();
            ui::fix(&ctx, palette);
            let svg = preview::render(&ctx, egui::vec2(1000., 640.), |ctx| app.frame(ctx));
            std::fs::write(out.join(format!("homekit-{look}-remove.svg")), svg).unwrap();
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
