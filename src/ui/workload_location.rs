use super::*;
use smol_studio::docker::Kind;

impl Studio {
    pub(super) fn workload_location(&mut self, ui: &mut egui::Ui) {
        let (kind, cloud) = match self.workspace {
            Workspace::CloudWorkloads(kind) => (kind, true),
            Workspace::Containers
                if matches!(self.docker.destination(), Kind::Containers | Kind::Images) =>
            {
                (self.docker.destination(), false)
            }
            _ => return,
        };
        let mut next = cloud;
        egui::Panel::top("workload-location")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(Margin::symmetric(22, 6)),
            )
            .show(ui, |ui| {
                ui.add_enabled_ui(!self.docker.mutating(), |ui| {
                    design::segmented(ui, &mut next, &[(false, "Local"), (true, "Cloud")]);
                });
            });
        if next != cloud {
            // A local inventory read may still be running when Cloud is opened.
            // Return to its originating page freely; changing kind waits for it.
            if !next && self.docker.navigating() && self.docker.destination() != kind {
                return;
            }
            if next {
                self.workspace = Workspace::CloudWorkloads(kind);
            } else {
                self.workspace = Workspace::Containers;
                if !self.docker.navigating() {
                    self.docker.navigate(&self.runtime, kind);
                }
            }
        }
    }

    pub(super) fn cloud_workloads(&mut self, ui: &mut egui::Ui, kind: Kind) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(22),
            )
            .show(ui, |ui| {
                if let Some(id) = self.cloud.workloads_ui(ui, kind) {
                    self.workspace = Workspace::Machines;
                    self.location = Location::Cloud;
                    self.query.clear();
                    self.state_filter = None;
                    self.selected_cloud = true;
                    self.cloud.take_created_selection();
                    self.cloud.select(&id);
                }
            });
    }
}
