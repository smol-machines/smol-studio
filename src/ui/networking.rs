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
struct Binding {
    host: String,
    port: u16,
    target: String,
    protocol: String,
    owner: Owner,
}

fn container_bindings(rows: Vec<Value>) -> Result<Vec<Binding>, String> {
    let mut bindings = vec![];
    for row in rows {
        let field = |key: &str| {
            row[key]
                .as_str()
                .ok_or("Incomplete container port inventory.")
        };
        let id = field("ID")?;
        smol_studio::docker::validate_container_id(id)?;
        let name = field("Names")?;
        for entry in field("Ports")?.split(',') {
            // Docker also lists exposed ports without a published host binding.
            let Some((host, destination)) = entry.trim().split_once("->") else {
                continue;
            };
            let (target, protocol) = destination
                .split_once('/')
                .ok_or("Missing port protocol.")?;
            let (address, ports) = host.rsplit_once(':').unwrap_or(("", host));
            let port = ports
                .split('-')
                .next()
                .and_then(|p| p.parse::<u16>().ok())
                .ok_or("Invalid published port.")?;
            let host = if address.contains(':') && !address.starts_with('[') {
                format!("[{address}]:{ports}")
            } else {
                host.to_owned()
            };
            bindings.push(Binding {
                host,
                port,
                target: target.into(),
                protocol: protocol.to_ascii_uppercase(),
                owner: Owner::Container {
                    name: name.into(),
                    id: id.into(),
                },
            });
        }
    }
    Ok(bindings)
}

#[derive(Default)]
pub(super) struct View {
    worker: Option<DockerWorker>,
    schedule: RefreshSchedule,
    pending: bool,
    result: Option<Result<Vec<Binding>, String>>,
    filter: String,
}

impl View {
    pub(super) fn update(&mut self, ctx: &egui::Context, runtime: &Runtime, visible: bool) {
        if let Some(worker) = &self.worker
            && let Ok(done) = worker.events.try_recv()
        {
            self.pending = false;
            self.schedule.completed(Instant::now());
            self.result = Some(done.result.and_then(|output| match output {
                Output::Rows(Kind::Containers, rows) => container_bindings(rows),
                _ => Err("Unexpected container port inventory.".into()),
            }));
        }
        if self.schedule.due(Instant::now(), visible, self.pending) {
            let worker = self.worker.get_or_insert_with(|| {
                let ctx = ctx.clone();
                DockerWorker::new(move || ctx.request_repaint())
            });
            match worker.submit(runtime.clone(), Action::PublishedPorts) {
                Ok(()) => self.pending = true,
                Err(error) => {
                    self.result = Some(Err(error));
                    self.schedule.completed(Instant::now());
                }
            }
        }
    }
}

impl Studio {
    pub(super) fn networking_header(&mut self, ui: &mut egui::Ui) {
        use crate::navigation_ui::Destination;
        let ports = self.workspace == Workspace::PublishedPorts;
        egui::Panel::top("networking-header")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(egui::Margin::symmetric(20, 8)),
            )
            .show(ui, |ui| {
                ui.label(design::heading("Networking", 24.0));
                ui.add_enabled_ui(!self.modal_open(), |ui| {
                    ui.horizontal(|ui| {
                        if design::tab(ui, ports, "Ports").clicked() && !ports {
                            self.navigate(Destination::PublishedPorts);
                        }
                        ui.add_enabled_ui(!self.docker.navigating() || !ports, |ui| {
                            if design::tab(ui, !ports, "Container networking").clicked() && ports {
                                self.navigate(Destination::Docker(Kind::Networks));
                            }
                        });
                    });
                });
            });
    }

    pub(super) fn published_ports_ui(&mut self, ui: &mut egui::Ui) {
        design::workspace_search(
            ui,
            &mut self.published_ports.filter,
            "Find a port or workload…",
        );
        ui.add_space(12.0);
        let mut bindings = vec![];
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
                for mapping in mappings {
                    bindings.push(Binding {
                        host: format!("localhost:{}", mapping.host),
                        port: mapping.host,
                        target: mapping.guest.to_string(),
                        protocol: mapping.protocol.to_ascii_uppercase(),
                        owner: Owner::Machine(machine.name.clone()),
                    });
                }
            }
        } else if self.refresh_error {
            ui.weak("Virtual machine ports unavailable.")
                .on_hover_text(self.error.as_deref().unwrap_or_default());
        } else {
            ui.weak("Loading virtual machine ports…");
        }
        match &self.published_ports.result {
            Some(Ok(rows)) => bindings.extend_from_slice(rows),
            Some(Err(error)) => {
                complete = false;
                ui.weak("Container ports unavailable.").on_hover_text(error);
            }
            None => {
                complete = false;
                ui.weak("Loading container ports…");
            }
        }
        let query = self.published_ports.filter.trim().to_lowercase();
        bindings.retain(|b| {
            [&b.host, &b.protocol, &b.target, b.owner.name()]
                .iter()
                .any(|s| s.to_lowercase().contains(&query))
        });
        bindings.sort_by(|a, b| {
            (a.port, &a.protocol, a.owner.name(), &a.host, &a.target).cmp(&(
                b.port,
                &b.protocol,
                b.owner.name(),
                &b.host,
                &b.target,
            ))
        });
        if bindings.is_empty() {
            if complete {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    if query.is_empty() {
                        design::empty_state(ui, Icon::Network, "No forwarded ports", "Port mappings from running virtual machines and containers appear here.");
                    } else {
                        ui.label("No matching ports");
                        if ui.button("Clear search").clicked() {
                            self.published_ports.filter.clear();
                        }
                    }
                });
            }
            return;
        }
        let mut open = None;
        egui::ScrollArea::both().show(ui, |ui| {
            egui::Grid::new("published-port-bindings")
                .striped(true)
                .spacing([20.0, 9.0])
                .show(ui, |ui| {
                    for header in ["This computer", "Forwards to", "Port", "Protocol", "Type"] {
                        ui.strong(header);
                    }
                    ui.end_row();
                    for b in &bindings {
                        ui.monospace(&b.host);

                        if ui
                            .add_enabled(!self.docker.navigating(), egui::Link::new(b.owner.name()))
                            .clicked()
                        {
                            open = Some(b.owner.clone());
                        }
                        ui.monospace(&b.target);
                        ui.label(&b.protocol);
                        ui.label(match b.owner {
                            Owner::Machine(_) => "Virtual machine",
                            Owner::Container { .. } => "Container",
                        });
                        ui.end_row();
                    }
                });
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_bindings_keep_ranges_and_ipv6_and_omit_unpublished_ports() {
        let rows = vec![
            serde_json::json!({"ID":"abcdef123456","Names":"web","Ports":"80/tcp, 127.0.0.1:1234->80/tcp, :::2000-2002->3000-3002/udp"}),
        ];
        let result = container_bindings(rows).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].port, 1234);
        assert_eq!(result[1].host, "[::]:2000-2002");
        assert_eq!(result[1].target, "3000-3002");
        assert_eq!(result[1].protocol, "UDP");
    }
}
