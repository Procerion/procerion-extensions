//! The window: the central system, the id tags and the chargers with their variables.
use crate::theme;
use eframe::egui;
use plc_runtime_client::extension_setup::{
    self as exchange, ProgramVariables, SetupRequest, SetupResult,
};
use procerion_i18n::{format, tr};
use procerion_ocpp::setup;
use procerion_ocpp::{ChargePoint, Config, Point, Role, MAX_CHARGE_POINTS};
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
    /// The id tags as the text field holds them, one per line.
    tags: String,
    error: Option<String>,
    remove_asked: bool,
    removed: bool,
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
            setup::new_setup()
        } else {
            serde_json::from_value(request.setup.clone()).unwrap_or_else(|e| {
                error = Some(format(
                    "The saved setup cannot be read ({}); a new one is shown.",
                    &[&e.to_string()],
                ));
                setup::new_setup()
            })
        };
        let tags = setup.id_tags.join("\n");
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
            tags,
            error,
            remove_asked: false,
            removed: false,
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

    pub fn device(&self) -> &str {
        if self.request.device.is_empty() {
            "PLC"
        } else {
            &self.request.device
        }
    }

    /// Reads the variables again when Studio wrote them anew.
    fn look(&mut self) {
        self.looked_at = Instant::now();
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

    fn central(&mut self, ui: &mut egui::Ui) {
        let setup = &mut self.setup;
        egui::Grid::new("central")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(tr("Port"));
                ui.add(egui::DragValue::new(&mut setup.port).range(1..=65535));
                ui.end_row();
                ui.label(tr("Password from the secret"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut setup.password_secret)
                            .desired_width(200.0)
                            .hint_text(tr("none")),
                    );
                    ui.weak(tr("The password is kept on the PLC only: save it in Studio under Data sources → Secrets on the PLC."));
                });
                ui.end_row();
                ui.label(tr("Heartbeat"));
                ui.add(
                    egui::DragValue::new(&mut setup.heartbeat_s)
                        .range(10..=86_400)
                        .suffix(" s"),
                );
                ui.end_row();
                ui.label(tr("Meter values every"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut setup.meter_interval_s)
                            .range(0..=3600)
                            .suffix(" s"),
                    );
                    ui.weak(tr("0: the charger's own setting"));
                });
                ui.end_row();
                ui.label(tr("Meter without a car every"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut setup.aligned_s)
                            .range(0..=86_400)
                            .suffix(" s"),
                    );
                    ui.weak(tr("0: the charger's own setting"));
                });
                ui.end_row();
                ui.label(tr("Look at the values every"));
                ui.add(
                    egui::DragValue::new(&mut setup.interval_ms)
                        .range(100..=10_000)
                        .suffix(" ms"),
                );
                ui.end_row();
            });
    }

    fn tags(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(
            &mut self.setup.accept_all,
            tr("Every card and app may charge"),
        );
        if !self.setup.accept_all {
            ui.label(tr("Id tags that may charge, one per line:"));
            if ui
                .add(
                    egui::TextEdit::multiline(&mut self.tags)
                        .desired_rows(4)
                        .desired_width(260.0)
                        .font(egui::TextStyle::Monospace),
                )
                .changed()
            {
                self.setup.id_tags = self
                    .tags
                    .lines()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            ui.weak(tr(
                "A remote start from the program always may, with the charger's own id tag.",
            ));
        }
    }

    fn chargers(&mut self, ui: &mut egui::Ui) {
        let variables = &self.variables;
        let filter = &mut self.filter;
        let port = self.setup.port;
        let mut remove = None;
        for (i, charge_point) in self.setup.charge_points.iter_mut().enumerate() {
            ui.push_id(("charger", i), |ui| {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    if charger(ui, charge_point, variables, filter, port) {
                        remove = Some(i);
                    }
                });
            });
            ui.add_space(6.0);
        }
        if let Some(i) = remove {
            self.setup.charge_points.remove(i);
        }
        let room = self.setup.charge_points.len() < MAX_CHARGE_POINTS;
        if ui
            .add_enabled(room, egui::Button::new(tr("+ Charger")))
            .clicked()
        {
            let taken: Vec<&ChargePoint> = self.setup.charge_points.iter().collect();
            let new = setup::new_charge_point(&taken);
            self.setup.charge_points.push(new);
        }
    }
}

/// One charger; gives whether it is to be removed.
fn charger(
    ui: &mut egui::Ui,
    charge_point: &mut ChargePoint,
    variables: &ProgramVariables,
    filter: &mut String,
    port: u16,
) -> bool {
    let mut remove = false;
    ui.horizontal(|ui| {
        ui.strong(&charge_point.name);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("×")
                .on_hover_text(tr("Remove the charger"))
                .clicked()
            {
                remove = true;
            }
        });
    });
    egui::Grid::new("charger")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label(tr("Name"));
            ui.add(egui::TextEdit::singleline(&mut charge_point.name).desired_width(200.0));
            ui.end_row();
            ui.label(tr("Charge point id"));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut charge_point.id).desired_width(200.0));
                ui.weak(tr("as the charger names itself"));
            });
            ui.end_row();
            ui.label(tr("Connector"));
            ui.add(egui::DragValue::new(&mut charge_point.connector).range(1..=8));
            ui.end_row();
            ui.label(tr("Id tag of a remote start"));
            ui.add(
                egui::TextEdit::singleline(&mut charge_point.id_tag)
                    .desired_width(200.0)
                    .hint_text(procerion_ocpp::DEFAULT_ID_TAG),
            );
            ui.end_row();
            ui.label(tr("Address in the charger"));
            let address = format!("ws://<PLC>:{port}/ocpp/{}", charge_point.id.trim());
            ui.horizontal(|ui| {
                ui.monospace(&address).on_hover_text(tr(
                    "The central system's address in the charger's OCPP settings: the PLC's IP address instead of <PLC>. Many chargers take the address without the id and add it themselves.",
                ));
                if ui.small_button(tr("Copy")).clicked() {
                    ui.ctx().copy_text(address.clone());
                }
            });
            ui.end_row();
        });
    egui::CollapsingHeader::new(tr("Variables in the program"))
        .default_open(true)
        .show(ui, |ui| {
            egui::Grid::new("roles")
                .num_columns(3)
                .spacing([10.0, 4.0])
                .striped(true)
                .show(ui, |ui| {
                    for role in procerion_ocpp::Role::ALL {
                        role_row(ui, role, charge_point, variables, filter);
                    }
                });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(tr("Standard names"))
                    .on_hover_text(tr("Names every variable after the charger: Ev1_LimitA, Ev1_Status …"))
                    .clicked()
                {
                    let prefix = charge_point
                        .points
                        .get(&Role::Limit)
                        .and_then(|p| p.path.strip_suffix("_LimitA"))
                        .filter(|p| !p.is_empty() && !p.contains('.'))
                        .unwrap_or("Ev1")
                        .to_owned();
                    charge_point.points = setup::standard_points(&prefix);
                }
                if ui
                    .button(tr("Copy the declarations"))
                    .on_hover_text(tr("The variables as ST, to paste into the program's VAR … END_VAR."))
                    .clicked()
                {
                    ui.ctx().copy_text(setup::declarations(charge_point));
                }
            });
            ui.weak(tr("Status: 0 Available, 1 Preparing, 2 Charging, 3 Suspended by the charger, 4 Suspended by the car, 5 Finishing, 6 Reserved, 7 Unavailable, 8 Faulted, −1 not connected. Below 6 A the limit pauses charging."));
        });
    remove
}

/// One role's variable: the text, the path with its picker, and the type.
fn role_row(
    ui: &mut egui::Ui,
    role: Role,
    charge_point: &mut ChargePoint,
    variables: &ProgramVariables,
    filter: &mut String,
) {
    let direction = if role.set_by_program() { "→" } else { "←" };
    ui.label(format!("{direction} {}", setup::role_text(role)))
        .on_hover_text(if role.set_by_program() {
            tr("The program sets it; the charger gets it.")
        } else {
            tr("The charger gives it; the program reads it.")
        });
    let point = charge_point.points.entry(role).or_insert_with(|| Point {
        path: String::new(),
        kind: role.standard().1.into(),
    });
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut point.path)
                .desired_width(200.0)
                .hint_text(tr("not used")),
        );
        ui.push_id(role.standard().0, |ui| {
            ui.menu_button("…", |ui| {
                if variables.variables.is_empty() {
                    ui.label(tr("Studio has not given the program's variables yet."));
                    return;
                }
                ui.add(egui::TextEdit::singleline(filter).hint_text(tr("Search the variables")));
                let wanted = filter.to_ascii_lowercase();
                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .show(ui, |ui| {
                        for variable in variables
                            .variables
                            .iter()
                            .filter(|v| {
                                role.fits(&v.kind) && v.path.to_ascii_lowercase().contains(&wanted)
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
                                ui.close_menu();
                            }
                        }
                    });
            });
        });
        if !point.path.is_empty() && ui.small_button("×").on_hover_text(tr("Not used")).clicked() {
            point.path.clear();
        }
    });
    let known = variables
        .variables
        .iter()
        .find(|v| v.path.eq_ignore_ascii_case(point.path.trim()));
    if let Some(variable) = known {
        point.kind = variable.kind.to_ascii_uppercase();
    }
    if !point.path.trim().is_empty() && !role.fits(&point.kind) {
        ui.colored_label(theme::error(), &point.kind);
    } else {
        ui.weak(&point.kind);
    }
    ui.end_row();
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        theme::follow(ctx);
        if self.looked_at.elapsed() >= LOOK {
            // Studio removes the folder when it closes or the setup is gone from the project.
            if !self.folder.is_dir() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            self.look();
        }
        ctx.request_repaint_after(LOOK);
        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            egui::menu::bar(ui, procerion_i18n::menu);
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if self.removed {
                    ui.colored_label(theme::warning(), tr("Removed from the project. Close the window."));
                } else if self.changed_at.is_some() {
                    ui.weak(tr("Giving Studio the change …"));
                } else {
                    ui.weak(tr("Studio has the setup; it goes to the PLC with the next build and upload. Save the project in Studio."));
                }
                if !self.variables.built && !self.variables.variables.is_empty() {
                    ui.weak(tr("· The variables are the declared ones: build the program for the full list."));
                }
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.heading(format!("OCPP · {}", self.device()));
                ui.weak(tr("The PLC is an OCPP 1.6 central system: EV chargers connect to it over the network, the program sees their state, power and sessions, and sets their current limit and starts and stops charging."));
                if let Some(error) = &self.error {
                    ui.colored_label(theme::error(), error);
                }
                for problem in &self.result.problems {
                    ui.colored_label(theme::error(), problem);
                }
                for note in &self.result.notes {
                    ui.colored_label(theme::warning(), note);
                }
                ui.add_enabled_ui(!self.removed, |ui| {
                    ui.add_space(6.0);
                    ui.strong(tr("Central system"));
                    self.central(ui);
                    ui.add_space(8.0);
                    ui.strong(tr("Who may charge"));
                    self.tags(ui);
                    ui.add_space(8.0);
                    ui.strong(tr("Chargers"));
                    self.chargers(ui);
                    ui.add_space(16.0);
                    ui.separator();
                    if ui.button(tr("Remove OCPP from this PLC …")).clicked() {
                        self.remove_asked = true;
                    }
                });
            });
        });
        if self.remove_asked {
            let mut open = true;
            egui::Window::new(tr("Remove the OCPP central system"))
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label(tr("The setup and its chargers are deleted from the project; with the next upload the PLC stops being their central system."));
                    ui.horizontal(|ui| {
                        if ui.button(tr("Delete")).clicked() {
                            self.write(serde_json::Value::Null);
                            self.removed = true;
                            self.remove_asked = false;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            self.remove_asked = false;
                        }
                    });
                });
            if !open {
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
