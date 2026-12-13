use super::*;
use serde_json::Value;
use smol_studio::docker::{Action, DockerWorker, Kind, Output};

#[derive(Clone, Debug, Eq, PartialEq)]
enum Owner {
    Machine(String),
    Container { name: String, id: String },
}

impl Owner {
    fn name(&self) -> &str {
        match self {
            Self::Machine(name) | Self::Container { name, .. } => name,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Port {
    target: String,
    host: Option<String>,
}

#[derive(Clone, Debug)]
struct Workload {
    owner: Owner,
    networks: Vec<String>,
    ports: Vec<Port>,
}

fn container_workloads(rows: Vec<Value>) -> Result<Vec<Workload>, String> {
    let mut workloads = Vec::with_capacity(rows.len());
    for row in rows {
        let field = |key: &str| {
            row[key]
                .as_str()
                .ok_or("Incomplete container network inventory.")
        };
        let id = field("ID")?;
        smol_studio::docker::validate_container_id(id)?;
        let mut networks: Vec<String> = field("Networks")?
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        networks.sort();
        let mut ports = vec![];
        for entry in field("Ports")?
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let (host, target) = match entry.split_once("->") {
                Some((host, target)) => {
                    let binding = match host.rsplit_once(':') {
                        Some((ip, port)) if ip.contains(':') && !ip.starts_with('[') => {
                            format!("[{ip}]:{port}")
                        }
                        _ => host.to_owned(),
                    };
                    (Some(binding), target)
                }
                None => (None, entry),
            };
            ports.push(Port {
                host,
                target: target.to_owned(),
            });
        }
        workloads.push(Workload {
            owner: Owner::Container {
                name: field("Names")?.into(),
                id: id.into(),
            },
            networks,
            ports,
        });
    }
    Ok(workloads)
}

#[derive(Default)]
pub(super) struct View {
    worker: Option<DockerWorker>,
    schedule: RefreshSchedule,
    pending: bool,
    result: Option<Result<Vec<Workload>, String>>,
    networks: Option<Result<Vec<Value>, String>>,
    selected_network: Option<String>,
    details: Option<Result<smol_studio::network::Details, String>>,
    selection_changed: bool,
    filter: String,
}

impl View {
    pub(super) fn update(&mut self, ctx: &egui::Context, runtime: &Runtime, visible: bool) {
        if let Some(worker) = &self.worker
            && let Ok(done) = worker.events.try_recv()
        {
            self.pending = false;
            self.schedule.completed(Instant::now());
            match done.result {
                Ok(Output::NetworkInventory(inventory)) => {
                    self.result = Some(inventory.workloads.and_then(container_workloads));
                    self.networks = Some(inventory.networks);
                    if let Action::Networking(id) = done.action
                        && id == self.selected_network
                    {
                        self.details = inventory.details;
                        if let Some(Ok(rows)) = &self.networks
                            && !rows.iter().any(|r| r["ID"].as_str() == id.as_deref())
                        {
                            self.selected_network = None;
                        }
                    }
                }
                other => {
                    let message = other
                        .err()
                        .unwrap_or_else(|| "Unexpected network inventory.".into());
                    self.result = Some(Err(message.clone()));
                    self.networks = Some(Err(message));
                    self.details = None;
                }
            }
        }
        if self.schedule.due(Instant::now(), visible, self.pending)
            || (visible && self.selection_changed && !self.pending)
        {
            self.selection_changed = false;
            let worker = self.worker.get_or_insert_with(|| {
                let ctx = ctx.clone();
                DockerWorker::new(move || ctx.request_repaint())
            });
            match worker.submit(
                runtime.clone(),
                Action::Networking(self.selected_network.clone()),
            ) {
                Ok(()) => self.pending = true,
                Err(error) => {
                    self.networks = Some(Err(error.clone()));
                    self.details = None;
                    self.result = Some(Err(error));
                    self.schedule.completed(Instant::now());
                }
            }
        }
    }
}

impl View {
    fn network_list(&mut self, ui: &mut egui::Ui, query: &str, enabled: bool) -> Option<Owner> {
        ui.label(design::heading("Networks", 16.0));
        ui.add_space(6.0);
        let rows = match &self.networks {
            Some(Ok(rows)) => rows,
            Some(Err(e)) => {
                ui.weak("Network list unavailable.").on_hover_text(e);
                return None;
            }
            None => {
                ui.weak("Loading networks…");
                return None;
            }
        };
        let colors = design::palette(ui);
        let width = ui.available_width();
        let mut found = false;
        let mut selected_name = None;
        for row in rows {
            let (Some(id), Some(name), Some(driver)) = (
                row["ID"].as_str(),
                row["Name"].as_str(),
                row["Driver"].as_str(),
            ) else {
                continue;
            };
            if !name.to_lowercase().contains(query) && !driver.to_lowercase().contains(query) {
                continue;
            }
            if !found {
                network_summary_row(ui, width, colors.surface, None);
                found = true;
            }
            let selected = self.selected_network.as_deref() == Some(id);
            let scope = row["Scope"].as_str().unwrap_or("—");
            let response = ui
                .push_id(id, |ui| {
                    network_summary_row(
                        ui,
                        width,
                        if selected {
                            colors.selected
                        } else {
                            colors.base
                        },
                        Some((name, driver, scope)),
                    )
                    .interact(egui::Sense::click())
                })
                .inner;
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, selected, name)
            });
            if response.clicked() && !selected {
                self.selected_network = Some(id.to_owned());
                self.details = None;
                self.selection_changed = true;
                ui.ctx().request_repaint();
            }
            if self.selected_network.as_deref() == Some(id) {
                selected_name = Some(name);
            }
        }
        if !found {
            ui.weak(if query.is_empty() {
                "No networks"
            } else {
                "No matching networks"
            });
        }
        let mut open = None;
        if let Some(name) = selected_name {
            ui.add_space(12.0);
            let close = ui
                .horizontal(|ui| {
                    ui.label(design::heading(name, 16.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        design::small_button(ui, "Close details").clicked()
                    })
                    .inner
                })
                .inner;
            if close {
                self.selected_network = None;
                self.details = None;
            } else {
                match &self.details {
                    Some(Ok(d)) if Some(&d.id) == self.selected_network.as_ref() => {
                        if let Some((id, name)) = crate::docker_ui::network_members(ui, d, enabled)
                        {
                            open = Some(Owner::Container { id, name });
                        }
                        crate::docker_ui::network_overview(ui, d);
                    }
                    Some(Err(e)) => {
                        ui.weak("Network details unavailable.").on_hover_text(e);
                    }
                    _ => {
                        ui.spinner();
                    }
                }
            }
        }

        open
    }
}

impl Studio {
    pub(super) fn networking_header(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("networking-header")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(egui::Margin::symmetric(20, 10)),
            )
            .show(ui, |ui| {
                ui.label(design::heading("Networking", 24.0));
            });
    }

    pub(super) fn networking_overview(&mut self, ui: &mut egui::Ui) {
        let mut workloads = vec![];
        let mut complete = self.inventory_valid;
        if self.inventory_valid {
            for machine in self
                .machines
                .iter()
                .filter(|m| matches!(m.state.as_str(), "running" | "paused"))
            {
                let mappings = machine.port_mappings.as_deref().unwrap_or_default();
                if mappings.len() < machine.ports {
                    complete = false;
                    ui.weak(format!("{} has unreported port mappings.", machine.name));
                }
                workloads.push(Workload {
                    owner: Owner::Machine(machine.name.clone()),
                    networks: vec![],
                    ports: mappings
                        .iter()
                        .map(|m| Port {
                            host: Some(format!("localhost:{}", m.host)),
                            target: format!("{}/{}", m.guest, m.protocol),
                        })
                        .collect(),
                });
            }
        } else if self.refresh_error {
            ui.weak("Virtual machine ports unavailable.")
                .on_hover_text(self.error.as_deref().unwrap_or_default());
        } else {
            ui.weak("Loading virtual machine ports…");
        }
        match &self.networking.result {
            Some(Ok(rows)) => workloads.extend_from_slice(rows),
            Some(Err(error)) => {
                complete = false;
                ui.weak("Container networking unavailable.")
                    .on_hover_text(error);
            }
            None => {
                complete = false;
                ui.weak("Loading containers…");
            }
        }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 90.0).clamp(120.0, 380.0);
            ui.allocate_ui(egui::vec2(width, 34.0), |ui| {
                design::workspace_search(
                    ui,
                    &mut self.networking.filter,
                    "Search workloads, ports or networks",
                );
            });
            if complete {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!(
                        "{} workload{}",
                        workloads.len(),
                        if workloads.len() == 1 { "" } else { "s" }
                    ));
                });
            }
        });
        ui.add_space(12.0);
        let query = self.networking.filter.trim().to_lowercase();
        let matches = |value: &str| value.to_lowercase().contains(&query);
        workloads.retain(|w| {
            matches(w.owner.name())
                || w.networks.iter().any(|n| matches(n))
                || w.ports
                    .iter()
                    .any(|p| matches(&p.target) || p.host.as_deref().is_some_and(matches))
        });
        workloads.sort_by(|a, b| {
            a.owner.name().cmp(b.owner.name()).then_with(|| {
                matches!(a.owner, Owner::Container { .. })
                    .cmp(&matches!(b.owner, Owner::Container { .. }))
            })
        });
        let mut open = None;
        let edge = design::reach_panel_edge(ui, design::PAGE_MARGIN);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .content_margin(edge)
            .show(ui, |ui| {
                ui.label(design::heading("Workloads", 16.0));
                ui.add_space(6.0);
                if workloads.is_empty() && complete {
                    ui.weak(if query.is_empty() {
                        "No active workloads"
                    } else {
                        "No matching workloads"
                    });
                    if query.is_empty() {
                        ui.horizontal(|ui| {
                            if ui.button("View virtual machines").clicked() {
                                self.navigate(crate::navigation_ui::Destination::Machines);
                            }
                            if ui
                                .add_enabled(
                                    !self.docker.navigating(),
                                    egui::Button::new("View containers"),
                                )
                                .clicked()
                            {
                                self.navigate(crate::navigation_ui::Destination::Docker(
                                    Kind::Containers,
                                ));
                            }
                        });
                    }
                }
                let compact = ui.available_width() < 640.0;
                if !compact && !workloads.is_empty() {
                    network_row(ui, None, false, false);
                }
                for (index, workload) in workloads.iter().enumerate() {
                    ui.push_id((&workload.owner.name(), index), |ui| {
                        if network_row(ui, Some(workload), compact, !self.docker.navigating()) {
                            open = Some(workload.owner.clone());
                        }
                    });
                }
                ui.add_space(18.0);
                if let Some(endpoint) =
                    self.networking
                        .network_list(ui, &query, !self.docker.navigating())
                {
                    open = Some(endpoint);
                }
            });
        match open {
            Some(Owner::Machine(name)) => {
                self.workspace = Workspace::Machines;
                self.location = Location::Local;
                self.query.clear();
                self.state_filter = None;
                self.selected_cloud = false;
                self.selected = Some(name);
                self.tab = Tab::Overview;
                self.logs.reset();
            }
            Some(Owner::Container { id, .. }) => {
                self.workspace = Workspace::Containers;
                self.docker.open_resource_container(&self.runtime, &id);
            }
            None => {}
        }
    }
}

fn column(ui: &mut egui::Ui, width: f32, content: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            ui.set_width(width);
            content(ui);
        },
    );
}

fn endpoint(ui: &mut egui::Ui, value: Option<&str>) {
    let text = match value {
        Some(value) => RichText::new(value).monospace().size(12.5),
        None => RichText::new("Not published")
            .color(design::palette(ui).muted)
            .size(12.5),
    };
    let full = text.text().to_owned();
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 20.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add(egui::Label::new(text).truncate())
                .on_hover_text(full);
        },
    );
}

fn workload_identity(ui: &mut egui::Ui, owner: &Owner, enabled: bool) -> bool {
    let (icon, kind) = match owner {
        Owner::Container { .. } => (Icon::Containers, "Container"),
        Owner::Machine(_) => (Icon::Machine, "Virtual machine"),
    };
    ui.horizontal_top(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(21.0, 23.0), egui::Sense::hover());
        design::icon(ui.painter(), rect, icon, design::palette(ui).muted);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let open = ui
                .add_enabled(
                    enabled,
                    egui::Button::new(RichText::new(owner.name()).strong())
                        .frame(false)
                        .truncate(),
                )
                .on_hover_text(format!("Open {}", owner.name()))
                .clicked();
            ui.label(
                RichText::new(kind)
                    .size(11.5)
                    .color(design::palette(ui).muted),
            );
            open
        })
        .inner
    })
    .inner
}

fn network_summary_row(
    ui: &mut egui::Ui,
    width: f32,
    fill: egui::Color32,
    data: Option<(&str, &str, &str)>,
) -> egui::Response {
    let colors = design::palette(ui);
    design::table_row(ui, width, fill, if data.is_some() { 9 } else { 6 }, |ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let usable = ui.available_width() - 24.0;
        let (name, driver, scope) = data.unwrap_or(("Network", "Driver", "Scope"));
        ui.horizontal_top(|ui| {
            for (index, (label, fraction)) in [(name, 0.52), (driver, 0.27), (scope, 0.21)]
                .into_iter()
                .enumerate()
            {
                column(ui, usable * fraction, |ui| {
                    let text = if data.is_none() {
                        RichText::new(label).size(12.0).color(colors.muted)
                    } else if index == 0 {
                        RichText::new(label).strong()
                    } else {
                        RichText::new(label)
                    };
                    ui.add(egui::Label::new(text).truncate())
                        .on_hover_text(label);
                    if index == 0
                        && data.is_some()
                        && let Some(description) = match driver {
                            "bridge" => Some("Private container network"),
                            "host" => Some("Shares the engine host’s network"),
                            "null" => Some("No external networking"),
                            _ => None,
                        }
                    {
                        ui.add(
                            egui::Label::new(
                                RichText::new(description).size(11.5).color(colors.muted),
                            )
                            .truncate(),
                        )
                        .on_hover_text(description);
                    }
                });
            }
        });
    })
    .response
}

fn network_row(
    ui: &mut egui::Ui,
    workload: Option<&Workload>,
    compact: bool,
    enabled: bool,
) -> bool {
    let colors = design::palette(ui);
    let mut open = false;
    design::table_row(
        ui,
        ui.available_width(),
        if workload.is_some() {
            colors.base
        } else {
            colors.surface
        },
        if workload.is_some() { 9 } else { 6 },
        |ui| {
            let gap = 12.0;
            ui.spacing_mut().item_spacing.x = gap;
            let available = ui.available_width();
            let usable = available - 3.0 * gap;
            let widths = [usable * 0.29, usable * 0.30, usable * 0.18, usable * 0.23];
            let titles = ["Workload", "On this computer", "Workload port", "Networks"];
            let Some(w) = workload else {
                ui.horizontal_top(|ui| {
                    for (title, width) in titles.into_iter().zip(widths) {
                        column(ui, width, |ui| {
                            ui.label(RichText::new(title).size(12.0).color(colors.muted));
                        });
                    }
                });
                return;
            };
            let networks = w.networks.join(", ");
            if compact {
                open = workload_identity(ui, &w.owner, enabled);
                if !networks.is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Networks · {networks}"))
                                .size(12.0)
                                .color(colors.muted),
                        )
                        .wrap(),
                    );
                }
                if !w.ports.is_empty() {
                    ui.add_space(5.0);
                    let width = (available - gap) * 0.56;
                    ui.horizontal_top(|ui| {
                        for (title, size, host) in [
                            (titles[1], width, true),
                            (titles[2], available - gap - width, false),
                        ] {
                            column(ui, size, |ui| {
                                ui.weak(title);
                                for port in &w.ports {
                                    endpoint(
                                        ui,
                                        if host {
                                            port.host.as_deref()
                                        } else {
                                            Some(port.target.as_str())
                                        },
                                    );
                                }
                            });
                        }
                    });
                } else {
                    ui.weak("No reported ports");
                }
            } else {
                ui.horizontal_top(|ui| {
                    column(ui, widths[0], |ui| {
                        open = workload_identity(ui, &w.owner, enabled);
                    });
                    for (width, host) in [(widths[1], true), (widths[2], false)] {
                        column(ui, width, |ui| {
                            if w.ports.is_empty() {
                                ui.weak("—");
                            }
                            for port in &w.ports {
                                endpoint(
                                    ui,
                                    if host {
                                        port.host.as_deref()
                                    } else {
                                        Some(port.target.as_str())
                                    },
                                );
                            }
                        });
                    }
                    column(ui, widths[3], |ui| {
                        if networks.is_empty() {
                            ui.weak("—");
                        } else {
                            ui.add(egui::Label::new(&networks).wrap());
                        }
                    });
                });
            }
        },
    );
    open
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unused_host_network_opens_details_below_the_table() {
        let ctx = egui::Context::default();
        let id = "ab".repeat(32);
        let mut view = View {
            networks: Some(Ok(vec![
                serde_json::json!({"ID":id,"Name":"host","Driver":"host"}),
                serde_json::json!({"ID":"ef".repeat(32),"Name":"none","Driver":"null"}),
            ])),
            ..Default::default()
        };
        let render = |view: &mut View, query: &str, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(700., 450.),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                view.network_list(ui, query, false);
            });
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => {
                        Some((t.galley.job.text.clone(), t.visual_bounding_rect().center()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let rows = render(&mut view, "", vec![]);
        let pos = rows.iter().find(|(text, _)| text == "host").unwrap().1;
        for pressed in [true, false] {
            render(
                &mut view,
                "",
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert_eq!(view.selected_network.as_deref(), Some(id.as_str()));
        assert!(view.selection_changed);
        view.details = Some(smol_studio::network::Details::parse(
            &id,
            &serde_json::to_vec(
                &serde_json::json!({"Id":id,"Name":"host","Driver":"host","Containers":{}}),
            )
            .unwrap(),
        ));
        let expanded = render(&mut view, "", vec![]);
        let row_y = |label: &str| expanded.iter().find(|(s, _)| s == label).unwrap().1.y;
        assert!(row_y("Network ID") > row_y("none"));
        assert!(expanded.iter().any(|(s, _)| s == "No containers attached"));
        assert!(
            render(&mut view, "bridge", vec![])
                .iter()
                .any(|(s, _)| s == "No matching networks")
        );
    }

    #[test]
    fn endpoint_rows_align_in_wide_and_compact_views() {
        let workload = Workload {
            owner: Owner::Container {
                name: "frontend".into(),
                id: "ab".repeat(32),
            },
            networks: vec!["app".into()],
            ports: vec![
                Port {
                    target: "8080/tcp".into(),
                    host: Some("127.0.0.1:9000".into()),
                },
                Port {
                    target: "8123/udp".into(),
                    host: None,
                },
            ],
        };
        for (width, compact) in [(760.0, false), (390.0, true)] {
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 300.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    if !compact {
                        network_row(ui, None, false, false);
                    }
                    network_row(ui, Some(&workload), compact, true);
                },
            );
            output.textures_delta.clear();
            let pos = |label: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.job.text == label => Some(t.pos),
                        _ => None,
                    })
                    .expect(label)
            };
            for (host, target) in [
                ("127.0.0.1:9000", "8080/tcp"),
                ("Not published", "8123/udp"),
            ] {
                assert!((pos(host).x - pos("On this computer").x).abs() < 2.0);
                assert!((pos(target).x - pos("Workload port").x).abs() < 2.0);
                assert!((pos(host).y - pos(target).y).abs() < 2.5);
            }
        }
    }

    #[test]
    fn container_ports_and_networks_stay_with_their_owner() {
        let rows = vec![
            serde_json::json!({"ID":"abcdef123456","Names":"web","Networks":"frontend,backend","Ports":"80/tcp, 127.0.0.1:1234->80/tcp, :::2000-2002->3000-3002/udp"}),
            serde_json::json!({"ID":"aaaa","Names":"worker","Networks":"backend","Ports":""}),
        ];
        let result = container_workloads(rows).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].networks, ["backend", "frontend"]);
        assert_eq!(result[0].ports.len(), 3);
        assert_eq!(
            result[0].ports[0],
            Port {
                target: "80/tcp".into(),
                host: None
            }
        );
        assert_eq!(result[0].ports[1].host.as_deref(), Some("127.0.0.1:1234"));
        assert_eq!(
            result[0].ports[2],
            Port {
                target: "3000-3002/udp".into(),
                host: Some("[::]:2000-2002".into())
            }
        );
        assert!(result[1].ports.is_empty());
    }
}
