use super::*;
use smol_studio::registry_credentials::Plan;
use std::sync::{Arc, atomic::Ordering};

#[derive(Default)]
pub(super) struct Form {
    pub plan: Option<Arc<Plan>>,
    pub error: Option<String>,
    pub complete: Option<String>,
}
impl DockerView {
    pub(super) fn open_registry_signins(&mut self, runtime: &Runtime) {
        self.connection_open = false;
        self.registry_signins = Some(Form::default());
        self.submit(runtime, Action::ReviewRegistrySignins);
    }
    pub(super) fn registry_signins_dialog(&mut self, ctx: &egui::Context, runtime: &Runtime) {
        let Some(mut form) = self.registry_signins.take() else {
            return;
        };
        let busy = matches!(
            self.pending,
            Some(Action::ReviewRegistrySignins | Action::MigrateRegistrySignins(_))
        );
        let mut open = true;
        let mut close = false;
        let mut review = false;
        let mut apply = None;
        let mut window = egui::Window::new("Registry sign-ins")
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .default_width(510.0)
            .resizable(false)
            .collapsible(false);
        if !busy {
            window = window.open(&mut open);
        }
        window.show(ctx, |ui| {
            ui.label("Keep private-registry access after leaving Docker Desktop."); ui.add_space(12.0);
            egui::ScrollArea::vertical().id_salt("registry-signins-review")
                .max_height((ctx.content_rect().height() - 380.0).clamp(120.0, 320.0)).show(ui, |ui| {
                    if let Some(message) = &form.complete { design::card(ui.ctx()).show(ui, |ui| { ui.set_width(ui.available_width()); ui.add(egui::Label::new(message).wrap()); }); }
                    else if let Some(plan) = &form.plan {
                        if !plan.needed() { ui.label("Your configured helpers are already independent of Docker Desktop. No changes are needed."); }
                        else {
                            design::card(ui.ctx()).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(design::heading("Sign-ins to preserve", 14.0)); ui.add_space(8.0);
                                if plan.registries.is_empty() { ui.label("No saved registry sign-ins were reported by Docker Desktop."); }
                                for registry in &plan.registries {
                                    ui.add(egui::Label::new(RichText::new(&registry.server).strong()).wrap());
                                    ui.add(egui::Label::new(&registry.username).wrap()); ui.add_space(8.0);
                                }
                            });
                            ui.add_space(12.0);
                            ui.label("Studio copies these sign-ins to your operating system’s credential store and verifies them before changing Docker’s helper settings. Existing native sign-ins must match; source credentials are retained.");
                        }
                    }
                    if let Some(error) = &form.error {
                        ui.add_space(10.0); design::error_notice(ui, "Sign-in migration needs attention", error);
                        ui.label("Helper settings are only changed after verification. A failed or stopped copy can leave verified credentials in the native store; original credentials are retained. Review again to retry.");
                    }
                });
            if form.plan.as_ref().is_some_and(|plan| plan.needed()) {
                ui.add_space(12.0);
                ui.label("Applies to all Docker contexts, including Docker Desktop and OrbStack. Your default context and custom sign-in helpers stay unchanged. Keep Studio’s terminal tools installed.");
            }
            ui.add_space(12.0); ui.separator(); ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if busy {
                    ui.spinner(); ui.label(self.status());
                    if let Some(stop) = self.worker.transfer_cancellation() {
                        let stopping = stop.load(Ordering::Acquire);
                        if ui.add_enabled(!stopping, egui::Button::new(if stopping { "Stopping…" } else { "Stop" })).clicked() { stop.store(true, Ordering::Release); }
                    }
                } else {
                    if let Some(plan) = &form.plan && plan.needed() && ui.add(design::primary(ui, "Migrate sign-ins")).clicked() { apply = Some(plan.clone()); }
                    if form.complete.is_none() { review = ui.button("Review again").clicked(); }
                    close = ui.button("Done").clicked();
                }
            });
        });
        if !busy && (close || !open || ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
            self.connection_open = true;
            return;
        }
        if review {
            form.error = None;
            form.plan = None;
        }
        self.registry_signins = Some(form);
        if review {
            self.submit(runtime, Action::ReviewRegistrySignins);
        }
        if let Some(plan) = apply {
            self.submit(runtime, Action::MigrateRegistrySignins(plan));
        }
    }
}
