use super::*;
use smol_cloud::types::Machine;
use smol_studio::docker::Kind;
use std::collections::BTreeMap;

fn images_in_use(machines: &[Machine]) -> BTreeMap<&str, Vec<&Machine>> {
    let mut groups = BTreeMap::new();
    for machine in machines {
        if let Some(source) = &machine.source
            && source.source_type == "image"
            && let Some(reference) = source.reference.as_deref().filter(|s| !s.trim().is_empty())
        {
            groups
                .entry(reference)
                .or_insert_with(Vec::new)
                .push(machine);
        }
    }
    groups
}

impl CloudView {
    pub(crate) fn workload_rows(&self, images: bool) -> Vec<(String, String, String)> {
        if !self.valid
            || !self
                .snapshot
                .identity
                .as_ref()
                .is_some_and(|i| i.allows("machine:read"))
        {
            return Vec::new();
        }
        let mut rows = Vec::new();
        for (image, machines) in images_in_use(&self.snapshot.machines) {
            if images {
                rows.push((image.into(), image.into(), "Smol Cloud".into()));
            } else {
                rows.extend(machines.into_iter().map(|m| {
                    (
                        m.id.clone(),
                        m.display_name().into(),
                        format!("Smol Cloud · {image}"),
                    )
                }));
            }
        }
        rows
    }

    /// Returns the selected control-plane ID for navigation to machine details.
    pub(crate) fn workloads_ui(
        &mut self,
        ui: &mut egui::Ui,
        kind: Kind,
        selected_id: Option<&str>,
    ) -> Option<String> {
        ui.horizontal_wrapped(|ui| {
            if self.signed_in()
                && ui
                    .add_enabled(!self.pending, egui::Button::new("Refresh"))
                    .clicked()
            {
                self.refresh();
            }
            if self.signed_in()
                && ui
                    .add_enabled(self.can_create(), design::primary(ui, "New from image"))
                    .clicked()
            {
                self.begin_create();
            }
        });
        ui.add_space(10.0);
        if !self.signed_in() {
            self.account_ui(ui);
            return None;
        }
        self.connection_notice(ui);
        if !self.valid {
            if self.pending {
                ui.spinner();
            }
            return None;
        }
        if !self
            .snapshot
            .identity
            .as_ref()
            .is_some_and(|i| i.allows("machine:read"))
        {
            ui.label("This account needs machine read access to view cloud workloads.");
            return None;
        }
        let groups = images_in_use(&self.snapshot.machines);
        let images = kind == Kind::Images;
        design::eyebrow(
            ui,
            if images {
                "Images used by cloud machines"
            } else {
                "Image-based cloud workloads"
            },
        );
        if groups.is_empty() {
            ui.label("No cloud machines in this account use a registry image.");
            return None;
        }
        let mut selected = None;
        let mut launch = None;
        let can_create = self.can_create();
        let edge = design::reach_panel_edge(ui, design::PAGE_MARGIN);
        egui::ScrollArea::vertical()
            .id_salt(("cloud-workloads", kind.label(), &self.tenant))
            .auto_shrink([false, false])
            .content_margin(edge)
            .show(ui, |ui| {
                for (reference, machines) in groups {
                    if images && selected_id != Some(reference) {
                        continue;
                    }
                    if !images && !machines.iter().any(|m| Some(m.id.as_str()) == selected_id) {
                        continue;
                    }
                    ui.add_space(8.0);
                    if images {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(reference).strong());
                            if ui.add(design::copy_button("Copy reference")).clicked() {
                                ui.ctx().copy_text(reference.into());
                            }
                            if ui
                                .add_enabled(can_create, egui::Button::new("Use image"))
                                .clicked()
                            {
                                launch = Some(reference.to_owned());
                            }
                        });
                    }
                    for machine in machines {
                        if !images && selected_id != Some(machine.id.as_str()) {
                            continue;
                        }
                        let state = if machine.is_started() {
                            if machine.is_ready() {
                                "running"
                            } else {
                                "starting"
                            }
                        } else {
                            &machine.state
                        };
                        ui.push_id(&machine.id, |ui| {
                            let subtitle = if images { "Cloud machine" } else { reference };
                            if design::resource_row(
                                ui,
                                false,
                                machine.display_name(),
                                subtitle,
                                state,
                                design::Icon::Machine,
                            )
                            .on_hover_text("Open cloud machine")
                            .clicked()
                            {
                                selected = Some(machine.id.clone());
                            }
                        });
                    }
                }
            });
        if let Some(image) = launch {
            self.begin_create();
            if let Some(draft) = &mut self.create {
                draft.image = image;
            }
        }
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn use_image_opens_a_draft_for_that_reference_without_submitting() {
        let ctx = egui::Context::default();
        design::theme(&ctx);
        let mut view = CloudView::new(
            &ctx,
            smol_studio::runtime::Runtime {
                executable: "unused".into(),
                state_dir: None,
            },
        );
        view.valid = true;
        view.snapshot.identity = Some(serde_json::from_value(serde_json::json!({
            "subject":"fixture","tenantId":"team","tenantStatus":"active","scopes":["machine:read","machine:create"]
        })).unwrap());
        view.snapshot.machines = vec![serde_json::from_value(serde_json::json!({
            "id":"one","name":"worker","state":"started","source":{"type":"image","reference":"example/app:v1"}
        })).unwrap()];
        let mut draw = |events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(820.0, 640.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    view.workloads_ui(ui, Kind::Images, Some("example/app:v1"));
                },
            );
            out.textures_delta.clear();
            out.shapes.into_iter().find_map(|s| match s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Use image" => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
                }
                _ => None,
            })
        };
        let pos = draw(vec![]).unwrap();
        let mut click = vec![egui::Event::PointerMoved(pos)];
        for pressed in [true, false] {
            click.push(egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            });
        }
        draw(click);
        assert_eq!(view.create.unwrap().image, "example/app:v1");
        assert!(!view.pending);
    }

    #[test]
    fn groups_oci_workloads_by_exact_reference_and_keeps_machine_ids() {
        let machine = |id, source| {
            serde_json::from_value(
                serde_json::json!({"id":id,"name":"worker","state":"started","source":source}),
            )
            .unwrap()
        };
        let image = serde_json::json!({"type":"image","reference":"example/app:v1"});
        let machines = [
            machine("one", image.clone()),
            machine("two", image),
            machine(
                "packed",
                serde_json::json!({"type":"smolmachine","reference":"example/app:v1"}),
            ),
            machine("unknown", serde_json::Value::Null),
        ];
        let groups = images_in_use(&machines);
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups["example/app:v1"]
                .iter()
                .map(|m| &*m.id)
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
    }
}
