use super::*;

#[derive(Default)]
pub(super) struct Form {
    folder: String,
    reference: String,
    pub(super) error: Option<String>,
    pub(super) picker: crate::file_picker::FilePicker,
}

impl DockerView {
    pub(super) fn build_image_form(
        &mut self,
        ui: &mut egui::Ui,
        runtime: &Runtime,
        frame: &eframe::Frame,
    ) {
        let form = self.build_image.as_mut().unwrap();
        let ctx = ui.ctx().clone();
        if let Some(Some(files)) = form.picker.poll(&ctx)
            && let Some(path) = files.first().map(|f| f.path())
        {
            form.folder = path.to_string_lossy().into_owned();
            if form.reference.is_empty()
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                let name = name
                    .to_lowercase()
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("-");
                if !name.is_empty() {
                    form.reference = format!("{name}:latest");
                }
            }
            form.error = None;
        }
        let mut start = false;
        let mut cancel = false;
        ui.set_max_width(ui.available_width().min(560.0));
        ui.label(design::heading("Build image", 20.0));
        ui.add_space(12.0);
        ui.add_enabled_ui(self.pending.is_none() && !form.picker.is_open(), |ui| {
            ui.label("Folder containing Dockerfile");
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Choose folder").clicked() {
                        form.picker.open_folder(frame, &form.folder, &ctx);
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut form.folder)
                            .desired_width(f32::INFINITY)
                            .hint_text("Project folder"),
                    );
                });
            });
            ui.add_space(8.0);
            ui.label("Image name and tag");
            ui.add(
                egui::TextEdit::singleline(&mut form.reference)
                    .hint_text("my-app:latest")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                start = ui
                    .add_enabled(
                        !form.folder.trim().is_empty() && !form.reference.trim().is_empty(),
                        design::primary(ui, "Build and load"),
                    )
                    .clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if let Some(error) = &form.error {
            design::error_notice(ui, "Could not build image.", error);
        }
        if start {
            match smol_studio::image_tag::reference(form.reference.trim()) {
                Ok(reference) => {
                    let folder = std::path::PathBuf::from(form.folder.trim());
                    form.error = None;
                    self.submit(runtime, Action::BuildImage { folder, reference });
                }
                Err(e) => form.error = Some(e),
            }
        } else if cancel {
            self.build_image = None;
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use smol_studio::docker_connection::{Connection, State};

    #[test]
    fn images_offers_build_and_history_and_keeps_context_during_editing() {
        let ctx = egui::Context::default();
        design::theme(&ctx);
        let mut view = DockerView::new(&ctx);
        view.kind = Kind::Images;
        view.opened = true;
        view.valid = true;
        view.connection = Some(Connection {
            shared_vm: false,
            state: State::Ready,
            terminal_tools_installed: false,
            cli: String::new(),
            endpoint: None,
            engine: None,
            api: None,
            detail: None,
        });
        let runtime = Runtime {
            executable: "unused".into(),
            state_dir: None,
        };
        let frame = eframe::Frame::_new_kittest();
        let draw = |view: &mut DockerView, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(720.0, 640.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| view.ui(ui, &runtime, &frame),
            );
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Text(t) => Some((
                        t.galley.text().to_owned(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()).center(),
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let pos = |rows: &[(String, egui::Pos2)], label: &str| {
            rows.iter()
                .find(|(s, _)| s == label)
                .unwrap_or_else(|| panic!("missing {label} in {rows:?}"))
                .1
        };
        let click = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    pressed: true,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    pressed: false,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        draw(&mut view, vec![]);
        let rows = draw(&mut view, vec![]);
        pos(&rows, "Build history");
        let search = pos(&rows, "Search images…");
        let all = pos(&rows, "All");
        let local = pos(&rows, "Local");
        let cloud = pos(&rows, "Cloud");
        assert!(search.y < all.y && all.x < local.x && local.x < cloud.x);
        assert!(
            (all.y - local.y).abs() <= 2.0 && (local.y - cloud.y).abs() <= 2.0,
            "{all:?} {local:?} {cloud:?}"
        );
        draw(&mut view, click(cloud));
        assert_eq!(
            view.requested_location.take(),
            Some(design::Location::Cloud)
        );
        draw(&mut view, click(all));
        assert_eq!(view.requested_location.take(), Some(design::Location::All));

        draw(&mut view, click(pos(&rows, "Build image")));
        let rows = draw(&mut view, vec![]);
        pos(&rows, "Build and load");
        assert!(view.kind == Kind::Images && view.build_image.is_some());
        draw(&mut view, click(pos(&rows, "Cancel")));
        assert!(view.build_image.is_none());
        assert!(view.build_history.is_none());
    }
}
