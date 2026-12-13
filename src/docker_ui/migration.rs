use super::*;
use smol_studio::docker_migration::{Imported, Plan, Selection, Source};
use std::{
    collections::BTreeSet,
    sync::{Arc, atomic::Ordering},
};

#[derive(Default)]
pub(super) struct Form {
    source: Source,
    bookmark: String,
    pub plan: Option<Arc<Plan>>,
    pub selected: BTreeSet<String>,
    pub error: Option<String>,
    pub imported: Option<Imported>,
}
impl DockerView {
    pub(super) fn open_migration(&mut self, runtime: &Runtime) {
        self.connection_open = false;
        self.migration = Some(Form::default());
        self.submit(runtime, Action::ScanDesktop(Source::DockerDesktop));
    }
    pub(super) fn migration_dialog(&mut self, ctx: &egui::Context, runtime: &Runtime) {
        if self.registry_signins.is_some() {
            return;
        }
        let Some(mut form) = self.migration.take() else {
            return;
        };
        let busy = self.pending.is_some();
        let importing = matches!(self.pending, Some(Action::ImportDesktop(_)));
        let mut open = true;
        let mut scan = false;
        let mut registry_access = false;
        let mut apply = None;
        let mut close = false;
        let mut window = egui::Window::new("Import containers")
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .default_width(570.0);
        if !busy {
            window = window.open(&mut open);
        }
        window.show(ctx, |ui| {
            if form.source == Source::OrbStack {
                ui.collapsing("Update a local bookmark", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut form.bookmark)
                        .hint_text("https://service.project.orb.local/path")
                        .desired_width(f32::INFINITY));
                    if !form.bookmark.is_empty() {
                        match smol_studio::app_gateway::bookmark::migrate(form.bookmark.trim()) {
                            Ok(url) => {
                                ui.label(url.as_str());
                                if ui.add(design::copy_button("Copy Studio URL")).clicked() { ctx.copy_text(url.to_string()); }
                            }
                            Err(error) => { ui.label(error); }
                        }
                    }
                });
            }
            ui.add_enabled_ui(!busy && form.imported.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Import from");
                    for source in [Source::DockerDesktop, Source::OrbStack] {
                        if ui.selectable_value(&mut form.source, source, source.name()).changed() {
                            scan = true;
                        }
                    }
                });
            });
            if scan { return; }
            ui.add_space(12.0);
            egui::ScrollArea::vertical().id_salt("desktop-migration")
                .max_height((ctx.content_rect().height()-250.0).clamp(120.0,460.0))
                .show(ui, |ui| {
                if let Some(imported) = &form.imported {
                    design::card(ui.ctx()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(format!("Imported {} containers", imported.names.len())).strong());
                        ui.label("Your copies are ready in Containers. Start them there when you're ready. The originals remain stopped on the source engine.");
                        ui.add_space(8.0);
                        ui.label(RichText::new("Import receipt").small());
                        ui.add(egui::Label::new(imported.receipt.display().to_string()).wrap().selectable(true));
                    });
                } else if let Some(plan) = &form.plan {
                    if plan.workloads.is_empty() { ui.label("No containers found on the source engine."); }
                    for w in &plan.workloads {
                        design::card(ui.ctx()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let mut selected = form.selected.contains(&w.id);
                            if ui.add_enabled(!busy && w.blockers.is_empty(), design::Checkbox::new(&mut selected, RichText::new(&w.name).strong())).changed() {
                                if selected {form.selected.insert(w.id.clone());} else {form.selected.remove(&w.id);}
                            }
                            ui.label(RichText::new(format!("{} · {} · {} volumes · {} shared folders",w.image,if w.running {"Running"} else {"Stopped"},w.volumes.len(),w.binds)).small().color(design::palette(ui).muted));
                            if let Some(project) = &w.project {ui.label(format!("Compose project: {project}"));}
                            for error in &w.blockers {ui.add(egui::Label::new(error).wrap());}
                        });
                        ui.add_space(6.0);
                    }
                    ui.add_space(8.0);
                    ui.label("Selected containers will stop on the source engine. Smol copies their writable files, image settings and local volumes, then verifies volume contents and ownership. Host folders stay in place. Compose networks and aliases are recreated with new IP addresses.");
                    ui.add_space(6.0);
                    ui.label("Imported containers stay stopped for review. Original containers and data are retained. Your default Docker context stays unchanged.");
                    ui.label(RichText::new("Host networks, static IPs, privileged containers and non-default storage drivers need manual migration. Image tags and build caches are not copied; each container gets its own snapshot.").small().color(design::palette(ui).muted));
                    let selection = Selection { plan: plan.clone(), ids: form.selected.clone() };
                    if !form.selected.is_empty() { for problem in selection.problems() {ui.label(problem);} }
                }
                if let Some(error) = &form.error {ui.add_space(10.0);design::error_notice(ui,"Import needs attention",error);}
            });
            ui.add_space(12.0);
            if !busy && form.source == Source::DockerDesktop {
                ui.collapsing("Private registry access", |ui| {
                    ui.label("If you use private images, you can preserve registry credentials saved in Docker Desktop; this is not required to browse local resources or import containers.");
                    registry_access = ui.button("Import saved registry access").clicked();
                });
            }
            ui.add_space(12.0);ui.separator();ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if busy {ui.spinner();ui.label(self.status());}
                if importing {
                    if let Some(cancel) = self.worker.transfer_cancellation() {
                        let stopping = cancel.load(Ordering::Acquire);
                        if ui.add_enabled(!stopping,egui::Button::new(if stopping {"Stopping"} else {"Stop import"})).clicked() {cancel.store(true,Ordering::Release);}
                    }
                } else if !busy {
                    if form.imported.is_some() {close=ui.add(design::primary(ui,"View containers")).clicked();}
                    else {
                        scan=ui.button("Scan again").clicked();
                        if let Some(plan) = &form.plan {
                            let selection=Selection {plan:plan.clone(),ids:form.selected.clone()};
                            let stops=plan.workloads.iter().any(|w| w.running && form.selected.contains(&w.id));
                            if ui.add_enabled(selection.problems().is_empty(),design::primary(ui,if stops {"Stop and import selected"} else {"Import selected"})).clicked() {apply=Some(selection);}
                        }
                        close=ui.button("Cancel").clicked();
                    }
                }
            });
        });
        if !busy && (close || !open || ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
            if form.imported.is_some() {
                self.kind = Kind::Containers;
                self.compose = false;
                self.selected = None;
                self.query.clear();
                self.refresh(runtime);
            }
            return;
        }
        if scan {
            form.error = None;
            form.plan = None;
            form.selected.clear();
        }
        let source = form.source;
        self.migration = Some(form);
        if registry_access {
            self.open_registry_signins(runtime);
        }
        if scan {
            self.submit(runtime, Action::ScanDesktop(source));
        }
        if let Some(selection) = apply {
            self.submit(runtime, Action::ImportDesktop(selection));
        }
    }
}
