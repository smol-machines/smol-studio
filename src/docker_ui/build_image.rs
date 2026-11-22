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
                    if ui.button("Choose folder…").clicked() {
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
