//! The window: the broker Home Assistant listens to, the device, and the entities.
use eframe::egui;
use plc_runtime_client::extension_setup::{
    self as exchange, Offer, ProgramVariables, SetupRequest, SetupResult,
};
use procerion_homeassistant::discovery::{self, Found, Kind};
use procerion_homeassistant::entities::{Component, Entity, Point, MAX_ENTITIES};
use procerion_homeassistant::setup::{self, Taken, COMPONENTS};
use procerion_homeassistant::Config;
use procerion_i18n::{format, tr};
use procerion_ui::{self as ui, field, hint, note};
use std::collections::BTreeMap;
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
    options: BTreeMap<usize, String>,
    error: Option<String>,
    remove_asked: bool,
    removed: bool,
    /// The last offer taken from Studio.
    offer_seq: u64,
    /// What the last offer did, as sentences.
    offered: Vec<String>,
    /// The entity to scroll to and give the keyboard.
    focus: Option<usize>,
    /// Bring the window to the front at the next frame.
    raise: bool,
    /// The search for the broker on the network, while it runs.
    search: Option<std::sync::mpsc::Receiver<Result<Vec<Found>, String>>>,
    /// What the last search found.
    found: Option<Result<Vec<Found>, String>>,
    /// Fill in the broker when the search finds exactly one (a new setup).
    fill: bool,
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
            options: BTreeMap::new(),
            error,
            remove_asked: false,
            removed: false,
            offer_seq: 0,
            offered: Vec::new(),
            focus: None,
            raise: false,
            search: None,
            found: None,
            fill: false,
        };
        // What Studio holds; an offer read below changes the setup after it, and the change goes
        // to Studio as any other.
        if !app.request.setup.is_null() {
            app.written = serde_json::to_value(&app.setup).unwrap_or_default();
        }
        app.look();
        app.result = setup::build(&app.written, &app.variables);
        // A new setup goes to Studio at once, so the project shows it, and looks for the broker.
        if app.request.setup.is_null() {
            app.changed_at = Some(Instant::now() - SETTLE);
            app.fill = true;
            app.start_search();
        }
        app
    }

    /// Asks the network for the broker, without holding up the window.
    fn start_search(&mut self) {
        if self.search.is_some() {
            return;
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(discovery::search());
        });
        self.search = Some(receiver);
    }

    /// Takes the search's answer when it has come.
    fn take_search(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.search else {
            return;
        };
        match receiver.try_recv() {
            Ok(found) => {
                self.search = None;
                if std::mem::take(&mut self.fill) {
                    if let Ok(list) = &found {
                        let usable: Vec<&String> =
                            list.iter().filter_map(|f| f.url.as_ref()).collect();
                        let untouched = self.setup.broker.url.trim() == setup::DEFAULT_BROKER;
                        if usable.len() == 1 && untouched {
                            self.setup.broker.url = usable[0].clone();
                        }
                    }
                }
                self.found = Some(found);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.search = None,
        }
    }

    /// The search's answer under the broker's address.
    fn found_part(&mut self, ui: &mut egui::Ui) {
        if self.search.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                note(ui, tr("Looking for the broker on the network …"));
            });
            return;
        }
        let Some(found) = &self.found else {
            return;
        };
        let list = match found {
            Ok(list) => list,
            Err(error) => {
                ui.colored_label(
                    ui::error(),
                    format("The network could not be asked: {}", &[error]),
                );
                return;
            }
        };
        if list.is_empty() {
            note(ui, tr("Nothing announced itself on this network. The search does not cross routers: give the broker's address by hand, often the address of Home Assistant with port 1883."));
            return;
        }
        let url = &mut self.setup.broker.url;
        for found in list {
            ui.horizontal_wrapped(|ui| {
                let text = match found.kind {
                    Kind::Broker => format("MQTT broker «{}»", &[&found.name]),
                    Kind::SecureBroker => format("MQTT broker with TLS «{}»", &[&found.name]),
                    Kind::HomeAssistant => format("Home Assistant «{}» with its broker", &[&found.name]),
                    Kind::HomeAssistantWithoutBroker => format(
                        "Home Assistant «{}» ({}): no broker answers on port 1883. Install and start the add-on «Mosquitto broker» in Home Assistant.",
                        &[&found.name, &found.host],
                    ),
                };
                match &found.url {
                    Some(address) => {
                        let chosen = url.trim() == address;
                        let hover = format(
                            "{}: the PLC gets the IP address, since it does not always find .local names. Give the broker's computer a fixed address in the router.",
                            &[if found.host.is_empty() { address } else { &found.host }],
                        );
                        if chosen {
                            ui.label("✓").on_hover_text(tr("In use"));
                        } else if ui.button(tr("Use")).on_hover_text(&hover).clicked() {
                            *url = address.clone();
                        }
                        ui.label(text);
                        ui.monospace(address).on_hover_text(hover);
                    }
                    None => {
                        ui.colored_label(ui::warning(), text);
                    }
                }
            });
        }
    }

    /// Takes a new offer from Studio: adds its variables or shows the entities that have them.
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
        let taken = setup::take_offer(&mut self.setup.home_assistant, &variables);
        let entities = &self.setup.home_assistant.entities;
        self.offered = taken
            .iter()
            .map(|t| match t {
                Taken::Added(i) => {
                    format("Added: {} ({}).", &[&entities[*i].name, &entities[*i].path])
                }
                Taken::Present(i) => format(
                    "Already in Home Assistant: {} ({}).",
                    &[&entities[*i].name, &entities[*i].path],
                ),
                Taken::Unshown { path, kind } => format(
                    "{} : {} cannot be shown in Home Assistant: only BOOL, numbers and STRING can.",
                    &[path, kind],
                ),
                Taken::Full { path } => format(
                    "{} was not added: Home Assistant takes at most {} entities from one PLC.",
                    &[
                        path,
                        &procerion_homeassistant::entities::MAX_ENTITIES.to_string(),
                    ],
                ),
            })
            .collect();
        self.focus = taken.iter().rev().find_map(Taken::entity);
        self.options.clear();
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

    fn broker(&mut self, ui: &mut egui::Ui) {
        let searching = self.search.is_some();
        let mut search = false;
        let broker = &mut self.setup.broker;
        egui::Grid::new("broker").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(tr("Address"));
            ui.horizontal(|ui| {
                ui.add(
                    field(&mut broker.url)
                        .hint_text(hint("mqtt://homeassistant.local:1883"))
                        .desired_width(332.0),
                )
                .on_hover_text(tr("The MQTT broker Home Assistant uses: mqtt://host:1883, or mqtts:// with TLS."));
                if ui
                    .add_enabled(!searching, egui::Button::new(tr("Find on the network")))
                    .on_hover_text(tr("Asks the network by multicast DNS for MQTT brokers and Home Assistant, as a printer is found."))
                    .clicked()
                {
                    search = true;
                }
            });
            ui.end_row();
            ui.label(tr("User name"));
            ui.horizontal(|ui| {
                ui.add(field(&mut broker.username).desired_width(172.0));
                ui.label(tr("Password from the secret"));
                let mut secret = broker.password_secret.clone().unwrap_or_default();
                ui.add(
                    field(&mut secret)
                        .hint_text(hint(tr("secret's name")))
                        .desired_width(172.0),
                )
                .on_hover_text(tr("The password is kept on the PLC, never in the project: save it in Studio under Data Sources → On the PLC → Secrets on the PLC, with this name."));
                broker.password_secret = (!secret.trim().is_empty()).then(|| secret.trim().to_owned());
            });
            ui.end_row();
            ui.label(tr("Status topic"));
            ui.add(
                field(&mut broker.status_topic)
                    .hint_text(hint("procerion/plc/status"))
                    .desired_width(252.0),
            )
            .on_hover_text(tr("The PLC keeps «online» here while its values are fresh and «offline» when not; Home Assistant shows the entities as unavailable then."));
            ui.end_row();
        });
        if search {
            self.start_search();
        }
        self.found_part(ui);
        let broker = &mut self.setup.broker;
        egui::CollapsingHeader::new(tr("More MQTT settings"))
            .id_salt("more-mqtt")
            .show(ui, |ui| {
                egui::Grid::new("broker-more")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(tr("Client id"));
                        ui.add(
                            field(&mut broker.client_id)
                                .hint_text(hint(tr("made by the PLC")))
                                .desired_width(212.0),
                        );
                        ui.end_row();
                        ui.label(tr("Keepalive"));
                        ui.add(
                            egui::DragValue::new(&mut broker.keepalive_s)
                                .range(10..=3600)
                                .suffix(" s"),
                        );
                        ui.end_row();
                        ui.label(tr("Timeout"));
                        ui.add(
                            egui::DragValue::new(&mut broker.timeout_ms)
                                .range(100..=60_000)
                                .suffix(" ms"),
                        );
                        ui.end_row();
                        ui.label(tr("Largest message"));
                        ui.add(
                            egui::DragValue::new(&mut broker.max_bytes)
                                .range(1024..=16 * 1024 * 1024)
                                .suffix(" B"),
                        );
                        ui.end_row();
                        ui.label(tr("The broker's CA (PEM)"));
                        ui.add(
                            egui::TextEdit::multiline(&mut broker.ca_pem)
                                .hint_text(hint(tr("empty: the public roots")))
                                .desired_rows(3)
                                .desired_width(432.0)
                                .font(egui::TextStyle::Monospace),
                        );
                        ui.end_row();
                    });
            });
    }

    fn device_part(&mut self, ui: &mut egui::Ui) {
        let home = &mut self.setup.home_assistant;
        egui::Grid::new("ha-device").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(tr("Device name"));
            ui.horizontal(|ui| {
                ui.add(field(&mut home.device.name).desired_width(212.0));
                ui.label(tr("Area"));
                ui.add(field(&mut home.device.suggested_area).hint_text(hint(tr("optional"))).desired_width(152.0));
            });
            ui.end_row();
            ui.label(tr("Node id"));
            ui.horizontal(|ui| {
                ui.add(field(&mut home.node_id).desired_width(152.0))
                    .on_hover_text(tr("Names this PLC in Home Assistant; keep it when the PLC is renamed, or the entities come again under new ids."));
                ui.label(tr("Topics under"));
                ui.add(field(&mut home.base).desired_width(192.0));
                ui.label(tr("Discovery prefix"));
                ui.add(field(&mut home.prefix).desired_width(132.0));
            });
            ui.end_row();
            ui.label(tr("At most every"));
            ui.add(egui::DragValue::new(&mut home.min_interval_ms).range(100..=60_000).suffix(" ms"))
                .on_hover_text(tr("A changed state is published at most this often."));
            ui.end_row();
        });
    }

    fn entities(&mut self, ui: &mut egui::Ui) {
        let variables = &self.variables;
        let filter = &mut self.filter;
        let options = &mut self.options;
        let focus = self.focus.take();
        let home = &mut self.setup.home_assistant;
        let mut remove = None;
        if !home.entities.is_empty() {
            ui::wide_table::scroll(ui, "ha-entities-scroll", f32::INFINITY, |ui| {
                // The entity on each row; a thermostat's own variables stand on rows without.
                let mut rows = vec![None];
                let mut names = ui::wide_table::Pinned::new(160.0);
                egui::Grid::new("ha-entities")
                    .num_columns(8)
                    .spacing([8.0, 4.0])
                    .striped(true)
                    .show(ui, |ui| {
                        names.cell(ui);
                        // The headers hold the columns' widths: a grid gives a text field the width
                        // its column had.
                        for (header, width) in [
                            ("Kind", 115.0),
                            ("Variable", 175.0),
                            ("Unit", 50.0),
                            ("Class", 120.0),
                            ("Limits", 120.0),
                            ("Id", 110.0),
                            ("", 0.0),
                        ] {
                            ui.horizontal(|ui| {
                                ui.set_min_width(width);
                                ui::column(ui, tr(header));
                            });
                        }
                        ui.end_row();
                        for (i, entity) in home.entities.iter_mut().enumerate() {
                            rows.push(Some(i));
                            entity_row(
                                ui,
                                i,
                                entity,
                                variables,
                                filter,
                                options,
                                &mut remove,
                                &mut names,
                            );
                            rows.resize(names.rows(), None);
                        }
                    });
                names.show(ui, |ui, row| match rows[row] {
                    Some(i) => {
                        let name = &mut home.entities[i].name;
                        let name = ui.add(field(name).desired_width(160.0));
                        if focus == Some(i) {
                            // The entity Studio asked for: in view, with the keyboard on its
                            // name.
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
        if home.entities.is_empty() {
            note(ui, tr("Home Assistant shows nothing yet. Take variables from the program, or add an entity by hand."));
        }
        if let Some(i) = remove {
            home.entities.remove(i);
            options.clear();
        }
        ui.horizontal_wrapped(|ui| {
            let room = home.entities.len() < MAX_ENTITIES;
            let taken: Vec<String> = home.entities.iter().map(|e| e.id.clone()).collect();
            let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
            let suggestions = setup::suggestions(home, variables);
            ui.add_enabled_ui(room, |ui| {
                procerion_ui::menu::button(ui, tr("+ From the program …"), |ui| {
                    if variables.variables.is_empty() {
                        ui.label(tr("Studio has not given the program's variables yet."));
                        return;
                    }
                    if suggestions.is_empty() {
                        ui.label(tr("Every variable Home Assistant can show is in the list."));
                        return;
                    }
                    if ui
                        .button(format("Add all {}", &[&suggestions.len().min(MAX_ENTITIES - home.entities.len()).to_string()]))
                        .on_hover_text(tr("The program's own variables and the global ones, named from their comments: Temp : REAL; (* Living room [°C] *)"))
                        .clicked()
                    {
                        let room = MAX_ENTITIES - home.entities.len();
                        home.entities.extend(suggestions.iter().take(room).cloned());
                        procerion_ui::menu::close(ui);
                    }
                    ui.separator();
                    ui.add(field(filter).hint_text(hint(tr("Search the variables"))));
                    let wanted = filter.to_ascii_lowercase();
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for entity in suggestions
                            .iter()
                            .filter(|e| e.path.to_ascii_lowercase().contains(&wanted) || e.name.to_ascii_lowercase().contains(&wanted))
                            .take(300)
                        {
                            let text = format!("{} · {} : {} · {}", entity.name, entity.path, entity.kind, tr(setup::component_text(entity.component)));
                            if ui.button(text).clicked() {
                                home.entities.push(entity.clone());
                                procerion_ui::menu::close(ui);
                            }
                        }
                    });
                });
                if ui.button(tr("+ Entity")).clicked() {
                    if let Some(mut entity) = setup::suggest("Value", "REAL", None, &taken) {
                        entity.path.clear();
                        entity.name = tr("New entity").into();
                        home.entities.push(entity);
                    }
                }
                if ui
                    .button(tr("+ Thermostat"))
                    .on_hover_text(tr("A room: its temperature, the setpoint Home Assistant sets, and optionally heating and on/off"))
                    .clicked()
                {
                    if let Some(mut entity) = setup::suggest("Room", "REAL", None, &taken) {
                        entity.path.clear();
                        entity.name = tr("Room").into();
                        entity.device_class.clear();
                        entity.state_class.clear();
                        setup::set_component(&mut entity, Component::Climate);
                        home.entities.push(entity);
                    }
                }
            });
            note(ui, format("{} entities", &[&home.entities.len().to_string()]));
        });
    }
}

/// One entity in the grid, with a thermostat's own variables as rows under it.
#[allow(clippy::too_many_arguments)]
fn entity_row(
    ui: &mut egui::Ui,
    i: usize,
    entity: &mut Entity,
    variables: &ProgramVariables,
    filter: &mut String,
    options: &mut BTreeMap<usize, String>,
    remove: &mut Option<usize>,
    names: &mut ui::wide_table::Pinned,
) {
    names.cell(ui);
    let mut component = entity.component;
    egui::ComboBox::from_id_salt(("ha-kind", i))
        .selected_text(tr(setup::component_text(component)))
        .width(110.0)
        .show_ui(ui, |ui| {
            for c in COMPONENTS {
                ui.selectable_value(&mut component, c, tr(setup::component_text(c)));
            }
        });
    setup::set_component(entity, component);
    ui.horizontal(|ui| {
        let mut own = Point {
            path: entity.path.clone(),
            kind: entity.kind.clone(),
        };
        let c = entity.component;
        picker(ui, ("ha-var", i), variables, filter, &mut own, &move |k| {
            setup::fits(c, k)
        });
        entity.path = own.path;
        entity.kind = own.kind;
    });
    let units = procerion_homeassistant::entities::units_of(&entity.device_class)
        .filter(|_| matches!(entity.component, Component::Sensor | Component::Number));
    if let Some(units) = units {
        // Home Assistant takes only these units for the class: choose among them.
        setup::fit_unit(&mut entity.unit, units);
        egui::ComboBox::from_id_salt(("ha-unit", i))
            .selected_text(entity.unit.as_str())
            .width(50.0)
            .show_ui(ui, |ui| {
                for unit in units {
                    ui.selectable_value(&mut entity.unit, (*unit).to_owned(), *unit);
                }
            })
            .response
            .on_hover_text(tr("Home Assistant takes only these units for the class."));
    } else if matches!(
        entity.component,
        Component::Sensor | Component::Number | Component::Climate
    ) {
        ui.add(field(&mut entity.unit).desired_width(62.0));
    } else {
        ui.label("");
    }
    ui.horizontal(|ui| {
        let classes = setup::device_classes(entity.component);
        if classes.len() > 1 {
            egui::ComboBox::from_id_salt(("ha-class", i))
                .selected_text(if entity.device_class.is_empty() { "—" } else { &entity.device_class })
                .width(110.0)
                .show_ui(ui, |ui| {
                    for class in classes {
                        ui.selectable_value(&mut entity.device_class, (*class).to_owned(), if class.is_empty() { "—" } else { class });
                    }
                });
        }
        if entity.component == Component::Sensor && !plc_runtime_client::datasources::is_string_type(&entity.kind) {
            egui::ComboBox::from_id_salt(("ha-state", i))
                .selected_text(if entity.state_class.is_empty() { "—" } else { &entity.state_class })
                .width(110.0)
                .show_ui(ui, |ui| {
                    for class in ["", "measurement", "total", "total_increasing"] {
                        ui.selectable_value(&mut entity.state_class, class.to_owned(), if class.is_empty() { "—" } else { class });
                    }
                })
                .response
                .on_hover_text(tr("measurement: a value now (shown as a graph with statistics); total_increasing: a meter that only counts up (energy)."));
        }
    });
    ui.horizontal(|ui| match entity.component {
        Component::Number | Component::Climate => {
            for (label, value, default) in [
                ("min", &mut entity.min, 0.0),
                ("max", &mut entity.max, 100.0),
                ("step", &mut entity.step, 1.0),
            ] {
                let mut v = value.unwrap_or(default);
                ui::column(ui, label);
                if ui.add(egui::DragValue::new(&mut v).speed(0.1)).changed() || value.is_none() {
                    *value = Some(v);
                }
            }
        }
        Component::Select => {
            let text = options
                .entry(i)
                .or_insert_with(|| setup::options_text(&entity.options));
            if ui
                .add(
                    field(text)
                        .hint_text(hint("0=Away; 1=Home"))
                        .desired_width(212.0),
                )
                .changed()
            {
                entity.options = setup::parse_options(text);
            }
        }
        _ => {}
    });
    ui.add(field(&mut entity.id).desired_width(122.0))
        .on_hover_text(tr("The entity's id under the node id: a–z, 0–9 and '_'. Home Assistant knows the entity by it."));
    if ui::cross(ui, tr("Remove")).clicked() {
        *remove = Some(i);
    }
    ui.end_row();
    if entity.component == Component::Climate {
        // The thermostat's own variables, one row of the grid each, under its room temperature.
        for (part, label, point, kind) in [
            ("ha-target", "Setpoint", &mut entity.target, "REAL"),
            ("ha-heat", "Heating", &mut entity.heating, "BOOL"),
            ("ha-on", "On/off", &mut entity.enable, "BOOL"),
        ] {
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
                        setup::number(k)
                    }
                };
                picker(ui, (part, i), variables, filter, &mut current, &fits);
                *point = (!current.path.trim().is_empty()).then_some(current);
            });
            ui.end_row();
        }
    }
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
    ui.add(field(&mut point.path).desired_width(152.0))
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
                        .filter(|v| fits(&v.kind) && v.path.to_ascii_lowercase().contains(&wanted))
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
                            point.kind = variable.kind.clone();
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
        self.take_search(ctx);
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
            title: "Home Assistant",
            owner: &owner,
            about: tr("About this page"),
            help: tr("The PLC announces the entities to Home Assistant by MQTT discovery: they appear under the MQTT integration by themselves, with their states, and what Home Assistant sets is checked against the limits here before the program gets it."),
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
                    ui::card(ui, tr("MQTT broker"), |ui| self.broker(ui));
                    ui::card(ui, tr("Device in Home Assistant"), |ui| {
                        self.device_part(ui)
                    });
                    ui::card(ui, tr("Entities"), |ui| self.entities(ui));
                    if ui
                        .button(tr("Remove Home Assistant from this PLC …"))
                        .clicked()
                    {
                        self.remove_asked = true;
                    }
                });
            },
        );
        if self.remove_asked {
            let closed = ui::dialog(ctx, tr("Stop announcing to Home Assistant"), 460., |ui| {
                ui.label(tr("The setup and its entities are deleted from the project. Home Assistant keeps the entities it has already found until the device is deleted there (Settings → Devices & services → MQTT)."));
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
    fn a_window_opened_with_an_offer_adds_the_entity_and_gives_it_to_studio() {
        let folder =
            std::env::temp_dir().join(format!("procerion-ha-offer-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let setup = setup::new_setup("Hus");
        exchange::write(
            &folder.join(exchange::REQUEST_FILE),
            &SetupRequest {
                format: exchange::FORMAT,
                extension: procerion_homeassistant::EXTENSION.into(),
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
        let entities = &app.setup.home_assistant.entities;
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].name, "Stue");
        assert_eq!(app.focus, Some(0));
        assert!(app.raise);
        assert_ne!(
            serde_json::to_value(&app.setup).unwrap(),
            app.written,
            "the new entity is a change Studio gets"
        );
        app.look();
        assert_eq!(app.setup.home_assistant.entities.len(), 1, "taken once");
        exchange::write(
            &folder.join(exchange::OFFER_FILE),
            &offer(2, "GVL.Door", "BOOL"),
        )
        .unwrap();
        app.look();
        assert_eq!(app.setup.home_assistant.entities.len(), 2);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// The window in the dark and light looks, wide and narrow:
    /// `PROCERION_UI_PREVIEW=folder cargo test previews -- --ignored`.
    #[test]
    #[ignore = "writes previews to PROCERION_UI_PREVIEW"]
    fn write_previews_of_the_window() {
        use procerion_ui::preview;
        let out = preview::folder().expect("PROCERION_UI_PREVIEW");
        procerion_i18n::install(&[procerion_homeassistant::CATALOG]);
        procerion_i18n::set_code(&std::env::var("PROCERION_LANGUAGE").unwrap_or_default());
        let folder = std::env::temp_dir().join(format!(
            "procerion-homeassistant-look-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&folder).unwrap();
        // With a saved setup the window does not search the network by itself.
        let request = SetupRequest {
            setup: serde_json::to_value(setup::new_setup("PLC_1")).unwrap(),
            ..SetupRequest::default()
        };
        exchange::write(&folder.join(exchange::REQUEST_FILE), &request).unwrap();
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
                        ("Temp", "REAL", "Living room [°C]", Component::Sensor),
                        ("Lamp", "BOOL", "Kitchen lamp", Component::Switch),
                        ("Room", "REAL", "Bathroom [°C]", Component::Climate),
                    ] {
                        let mut new = setup::suggest(path, kind, Some(comment), &[]).unwrap();
                        setup::set_component(&mut new, shown);
                        app.setup.home_assistant.entities.push(new);
                    }
                }
                app.written = serde_json::to_value(&app.setup).unwrap();
                app.result = setup::build(&app.written, &app.variables);
                app.changed_at = None;
                let ctx = egui::Context::default();
                ui::fix(&ctx, palette);
                let svg = preview::render(&ctx, size.into(), |ctx| app.frame(ctx));
                let name = format!(
                    "homeassistant-{look}-{}{}.svg",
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
            std::fs::write(out.join(format!("homeassistant-{look}-remove.svg")), svg).unwrap();
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
