use super::*;
use smol_studio::machine_return::{Phase, Plan, Record};

#[derive(Default)]
pub(super) struct View {
    pub open: bool,
    pub busy: bool,
    pub plan: Option<Plan>,
    pub record: Option<Record>,
    pub stage: String,
    pub error: Option<String>,
    pub stop_requested: bool,
}
impl CloudView {
    pub(super) fn return_dialog(&mut self, ctx: &egui::Context) {
        if !self.returning.open {
            return;
        }
        let mut view = std::mem::take(&mut self.returning);
        let mut open = true;
        let mut close = false;
        let mut action = None;
        let mut history = false;
        let mut stop = false;
        let mut window = egui::Window::new("Move to this computer")
            .id(egui::Id::unique("return-machine"))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .default_width(490.0)
            .resizable(false)
            .collapsible(false);
        if !view.busy {
            window = window.open(&mut open);
        }
        window.show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 260.0).max(180.0)).show(ui, |ui| {
                let recorded = view.record.is_some();
                if let Some(record) = &view.record {
                    ui.label(design::heading(if record.phase == Phase::Complete { "Return completed" } else if record.stopped { "Transfer stopped" } else { "Transfer needs attention" }, 16.0));
                    if record.phase == Phase::Complete {
                        ui.label("The machine passed execution checks here. Keep the cloud copy paused while working locally.");
                        if !record.plan.ports.is_empty() {
                            ui.add_space(8.0);
                            let requests = record.plan.ports.iter().map(|port| smol_studio::app_routes::Request::Local {
                                runtime: record.plan.runtime.clone(),
                                name: record.plan.local_name.clone(),
                                pid: record.local_pid,
                                guest: port.guest,
                            }).collect();
                            self.transfer_app_access(ui, requests, true);
                        }
                    } else {
                        ui.label(format!("Last saved step: {}", record.phase.label()));
                    }
                    if let Some(error) = &record.error { design::error_notice(ui, "Return did not finish cleanly.", error); }
                    ui.add_space(12.0);
                }
                if let Some(plan) = view.plan.as_mut().or_else(|| view.record.as_mut().map(|r| &mut r.plan)) {
                    design::card(ui.ctx()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        design::property(ui, "From", &format!("{} · {}", plan.source.name, plan.account_label));
                        design::property(ui, "To", if recorded { &plan.local_name } else { "This computer" });
                        design::property(ui, "Resources", &format!("{} CPUs · {}", plan.source.cpus, design::memory(plan.source.memory_mib)));
                        if !recorded { ui.label("Cloud execution pauses, then its memory and disk move here. The cloud copy stays paused."); }
                    });
                    if !recorded {
                        ui.add_space(12.0);
                        ui.add_enabled_ui(!view.busy, |ui| {
                            ui.label("Local machine name");
                            ui.add(egui::TextEdit::singleline(&mut plan.local_name).desired_width(f32::INFINITY));
                            for port in &mut plan.ports {
                                ui.horizontal(|ui| {
                                    ui.label(format!("App port {} → localhost:", port.guest));
                                    ui.add(egui::DragValue::new(&mut port.host).range(1..=65535));
                                });
                            }
                        });
                        design::note(ui, "Saved Studio app URLs reconnect here after the move. Connections briefly interrupt during transfer; direct cloud URLs stop while the cloud copy is paused.");
                        if let Err(error) = plan.validate() { design::notice(ui, &error); }
                    }
                }
                if view.busy {
                    ui.add_space(12.0);
                    ui.horizontal(|ui| { ui.spinner(); ui.label(if view.stop_requested { "Stopping at the next safe step…" } else { &view.stage }); });
                }
                if let Some(error) = &view.error { design::error_notice(ui, "Cannot return this machine.", error); }
            });
            ui.add_space(12.0);
            ui.separator();
            ui.horizontal(|ui| {
                if !view.busy && ui.button("All transfers").clicked() { history = true; }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if view.busy {
                        stop = ui.add_enabled(!view.stop_requested && self.worker.transfer_can_stop(), egui::Button::new("Stop transfer")).clicked();
                    } else {
                        if ui.button("Done").clicked() { close = true; }
                        if let Some(plan) = &view.plan {
                            if ui.add_enabled(!self.pending && self.signed_in() && plan.validate().is_ok(), design::primary(ui, "Move here")).clicked() { action = Some(Action::Return(Box::new(plan.clone()))); }
                        } else if let Some(record) = &view.record
                            && record.phase != Phase::Complete
                            && ui.add_enabled(!self.pending && self.signed_in(), egui::Button::new("Check and continue")).clicked() {
                            action = Some(Action::ContinueReturn(record.id.clone()));
                        }
                    }
                });
            });
        });
        view.open = open && !close;
        if stop {
            self.worker.stop_transfer_upload();
            view.stop_requested = true;
        }
        self.returning = view;
        if history {
            self.returning.open = false;
            self.transfer.open = true;
            self.show_transfer_history(0);
        }
        if let Some(action) = action {
            self.returning.error = None;
            self.returning.stage = "Checking transfer…".into();
            self.send(action);
        }
    }
}
