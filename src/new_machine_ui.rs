use crate::{design, file_picker::FilePicker};
use eframe::egui::{self, RichText};
use smol_studio::machine_settings::Protocol;
use smol_studio::model::{Machine, NewMachine, Operation, PublishedPort, SharedFolder};

#[cfg(target_os = "linux")]
mod linux_gpu;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ContainerImage {
    #[default]
    Bare,
    Ubuntu,
    Alpine,
    Custom,
}

impl ContainerImage {
    fn label(self) -> &'static str {
        match self {
            Self::Bare => "None (bare Linux)",
            Self::Ubuntu => "Ubuntu 24.04 LTS",
            Self::Alpine => "Alpine Linux 3.21",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Default)]
pub struct Editor {
    draft: NewMachine,
    memory_input: Option<String>,
    image_choice: ContainerImage,
    #[cfg(target_os = "linux")]
    gpu_setup: linux_gpu::Setup,
    custom_image: String,
    pub error: Option<String>,
    last_error: Option<String>,
    focused: bool,
    picker: FilePicker,
    picking_folder: Option<usize>,
}

fn resource_input(
    ui: &mut egui::Ui,
    label: &str,
    hint: &str,
    input: &mut Option<String>,
    value: &mut u32,
) {
    let label = ui.label(label);
    let text = input.get_or_insert_with(|| value.to_string());
    let field = ui
        .add(
            egui::TextEdit::singleline(text)
                .desired_width(f32::INFINITY)
                .hint_text(hint),
        )
        .labelled_by(label.id);
    if field.changed() {
        // Zero fails resource validation, so incomplete edits cannot submit the previous value.
        *value = text.trim().parse().unwrap_or_default();
    }
}

impl Editor {
    fn container_image(&mut self, ui: &mut egui::Ui) {
        let label = ui.label("Container image (optional)");
        let choices = [
            ContainerImage::Bare,
            ContainerImage::Ubuntu,
            ContainerImage::Alpine,
            ContainerImage::Custom,
        ];
        egui::ComboBox::from_id_salt("container-image")
            .width(ui.available_width())
            .selected_text(self.image_choice.label())
            .show_ui(ui, |ui| {
                for choice in choices {
                    ui.selectable_value(&mut self.image_choice, choice, choice.label());
                }
            })
            .response
            .labelled_by(label.id);

        let reference = match self.image_choice {
            ContainerImage::Bare => "",
            ContainerImage::Ubuntu => "ubuntu:24.04",
            ContainerImage::Alpine => "alpine:3.21",
            ContainerImage::Custom => {
                let help = ui.label(
                    "Enter an image name with an optional tag, or a local image archive path.",
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.custom_image)
                        .desired_width(f32::INFINITY)
                        .hint_text("e.g. debian:bookworm"),
                )
                .labelled_by(help.id);
                &self.custom_image
            }
        };
        if self.draft.image != reference {
            self.draft.image = reference.to_owned();
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn gpu(&mut self, ui: &mut egui::Ui) {
        if ui
            .add(design::Checkbox::new(&mut self.draft.gpu, "Vulkan GPU"))
            .changed()
        {
            if self.draft.gpu && self.image_choice == ContainerImage::Bare {
                self.image_choice = ContainerImage::Ubuntu;
                self.draft.image = "ubuntu:24.04".into();
            } else if !self.draft.gpu {
                self.draft.gpu_vram_mib = None;
            }
        }
        if self.draft.gpu {
            ui.horizontal(|ui| {
                let label = ui.label("GPU memory");
                let text = |size: Option<u32>| {
                    size.map_or_else(|| "Default (4 GiB)".to_owned(), |m| format!("{m} MiB"))
                };
                egui::ComboBox::from_id_salt("gpu-vram")
                    .selected_text(text(self.draft.gpu_vram_mib))
                    .show_ui(ui, |ui| {
                        for size in [
                            None,
                            Some(512),
                            Some(1024),
                            Some(2048),
                            Some(4096),
                            Some(8192),
                        ] {
                            ui.selectable_value(&mut self.draft.gpu_vram_mib, size, text(size));
                        }
                    })
                    .response
                    .labelled_by(label.id);
            });
            if self.image_choice == ContainerImage::Alpine {
                ui.small("Install mesa-vulkan-virtio and vulkan-loader inside Alpine.");
            } else if self.image_choice != ContainerImage::Ubuntu {
                ui.small("Choose Ubuntu for automatic Vulkan driver setup.");
            }
            #[cfg(target_os = "linux")]
            self.gpu_setup.show(ui);
        }
    }

    pub fn picking(&self) -> bool {
        self.picker.is_open()
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        machines: &[Machine],
        pending: Option<&Operation>,
        inventory_valid: bool,
    ) -> (bool, Option<Operation>) {
        if let Some(selection) = self.picker.poll(ctx)
            && let (Some(index), Some(files)) = (self.picking_folder.take(), selection)
            && let Some(file) = files.first()
            && let Some(folder) = self.draft.folders.get_mut(index)
        {
            match file.path().to_str() {
                Some(path) => folder.host = path.to_owned(),
                None => self.error = Some("The selected folder path is not valid UTF-8.".into()),
            }
        }
        let creating = matches!(pending, Some(Operation::Create(_)));
        let enabled = pending.is_none() && !self.picking();
        let mut open = true;
        let mut close = false;
        let mut action = None;
        let error_changed = self.error != self.last_error;
        self.last_error = self.error.clone();
        egui::Window::new("New machine")
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .fixed_size(egui::vec2(
                510.0,
                (ctx.content_rect().height() - 80.0).clamp(400.0, 680.0),
            ))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("Create a virtual machine on this computer.")
                        .size(12.0)
                        .color(design::palette(ui).muted),
                );
                ui.add_space(12.0);
                let form_height = (ui.available_height() - 82.0).max(180.0);
                ui.add_enabled_ui(enabled, |ui| {
                    let mut scroll = egui::ScrollArea::vertical()
                        .id_salt("new-machine-form")
                        .max_height(form_height);
                    if error_changed {
                        scroll = scroll.vertical_scroll_offset(0.0);
                    }
                    scroll.show(ui, |ui| {
                        if let Some(error) = &self.error {
                            design::error_notice(
                                ui,
                                "Machine could not be created. Your settings are kept below.",
                                error,
                            );
                            ui.add_space(12.0);
                        }
                        ui.label(design::heading("General", 14.0));
                        ui.add_space(6.0);
                        ui.label("Name");
                        let name = ui.add(
                            egui::TextEdit::singleline(&mut self.draft.name)
                                .desired_width(f32::INFINITY)
                                .hint_text("my-project"),
                        );
                        if !self.focused {
                            name.request_focus();
                            self.focused = true;
                        }
                        ui.add_space(8.0);
                        self.container_image(ui);
                        ui.add_space(16.0);
                        ui.label(design::heading("Resources", 14.0));
                        ui.add_space(6.0);
                        design::card(ui.ctx()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.columns(2, |cols| {
                                let label = cols[0].label("CPU cores");
                                egui::ComboBox::from_id_salt("cpu-cores")
                                    .width(cols[0].available_width())
                                    .selected_text(self.draft.cpus.to_string())
                                    .show_ui(&mut cols[0], |ui| {
                                        for count in 1..=NewMachine::local_cpu_limit() {
                                            ui.selectable_value(&mut self.draft.cpus, count, count.to_string());
                                        }
                                    })
                                    .response.labelled_by(label.id);
                                resource_input(&mut cols[1], "Memory limit (MiB)", "256–262144", &mut self.memory_input, &mut self.draft.memory_mib);
                            });
                            #[cfg(any(target_os = "macos", target_os = "linux"))]
                            self.gpu(ui);
                            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                            ui.add(design::Checkbox::new(&mut self.draft.rosetta, "Run Intel Linux binaries (Rosetta)"));
                        });
                        ui.add_space(16.0);
                        ui.label(design::heading("Connectivity", 14.0));
                        ui.add(design::Checkbox::new(&mut self.draft.network, "Allow outbound network access"));
                        crate::live_access_ui::bindings(ui,&mut self.draft.credentials);
                        ui.add(design::Checkbox::new(&mut self.draft.ssh_agent, "Forward this computer’s SSH agent"));
                        if self.draft.ssh_agent {
                            ui.label(
                                RichText::new("Use your loaded SSH keys inside this machine without copying them.")
                                    .small()
                                    .color(design::palette(ui).muted),
                            );
                        }
                        ui.add_space(8.0);
                        egui::CollapsingHeader::new(format!(
                            "Shared folders · {}",
                            self.draft.folders.len()
                        ))
                        .id_salt("new-shared-folders")
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(
                                    "Make a folder on your computer available inside the machine.",
                                )
                                .small()
                                .color(design::palette(ui).muted),
                            );
                            let mut remove = None;
                            let mut pick = None;
                            for (index, folder) in self.draft.folders.iter_mut().enumerate() {
                                ui.push_id(("folder", index), |ui| {
                                    design::card(ui.ctx()).show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(
                                            RichText::new("On your computer")
                                                .small()
                                                .color(design::palette(ui).muted),
                                        );
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(&mut folder.host)
                                                    .desired_width(
                                                        (ui.available_width() - 90.0).max(100.0),
                                                    )
                                                    .hint_text("Choose a folder…"),
                                            );
                                            if ui.button("Choose").clicked() {
                                                pick = Some(index);
                                            }
                                        });
                                        ui.label(
                                            RichText::new("Inside the machine")
                                                .small()
                                                .color(design::palette(ui).muted),
                                        );
                                        ui.add(
                                            egui::TextEdit::singleline(&mut folder.guest)
                                                .desired_width(f32::INFINITY)
                                                .hint_text("/workspace"),
                                        );
                                        ui.horizontal(|ui| {
                                            ui.add(design::Checkbox::new(&mut folder.read_only, "Read only"));
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if design::small_button(ui, "Remove").clicked() {
                                                        remove = Some(index);
                                                    }
                                                },
                                            );
                                        });
                                    });
                                    ui.add_space(6.0);
                                });
                            }
                            if let Some(index) = remove {
                                self.draft.folders.remove(index);
                            }
                            if let Some(index) = pick {
                                self.picking_folder = Some(index);
                                self.picker.open_folder(
                                    frame,
                                    &self.draft.folders[index].host,
                                    ctx,
                                );
                            }
                            if ui.button("+ Add shared folder").clicked() {
                                self.draft.folders.push(SharedFolder {
                                    host: String::new(),
                                    guest: "/workspace".into(),
                                    read_only: true,
                                });
                            }
                        });
                        egui::CollapsingHeader::new(format!(
                            "Published ports · {}",
                            self.draft.ports.len()
                        ))
                        .id_salt("new-published-ports")
                        .show(ui, |ui| {
                            let mut remove = None;
                            for (index, port) in self.draft.ports.iter_mut().enumerate() {
                                ui.push_id(("port", index), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label("Host");
                                        ui.add(
                                            egui::DragValue::new(&mut port.host).range(1..=65535),
                                        );
                                        ui.label("Guest");
                                        ui.add(
                                            egui::DragValue::new(&mut port.guest).range(1..=65535),
                                        );
                                        egui::ComboBox::from_id_salt("protocol")
                                            .selected_text(if port.protocol == Protocol::Tcp {
                                                "TCP"
                                            } else {
                                                "UDP"
                                            })
                                            .width(64.0)
                                            .show_ui(ui, |ui| {
                                                ui.selectable_value(
                                                    &mut port.protocol,
                                                    Protocol::Tcp,
                                                    "TCP",
                                                );
                                                ui.selectable_value(
                                                    &mut port.protocol,
                                                    Protocol::Udp,
                                                    "UDP",
                                                );
                                            });
                                        if design::small_button(ui, "Remove").clicked() {
                                            remove = Some(index);
                                        }
                                    });
                                });
                            }
                            if let Some(index) = remove {
                                self.draft.ports.remove(index);
                            }
                            if ui.button("+ Add port").clicked() {
                                self.draft.ports.push(PublishedPort {
                                    host: 8080,
                                    guest: 8080,
                                    protocol: Protocol::Tcp,
                                });
                            }
                            ui.label(
                                RichText::new("Published ports also enable networking.")
                                    .small()
                                    .color(design::palette(ui).muted),
                            );
                        });
                        ui.add_space(8.0);
                        egui::CollapsingHeader::new("First-start setup")
                            .id_salt("new-first-start")
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("Run a shell script inside the machine on its first start.")
                                        .small()
                                        .color(design::palette(ui).muted),
                                );
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.draft.init_script)
                                        .id_salt("first-start-script")
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(6)
                                        .char_limit(16 * 1024)
                                        .hint_text("mkdir -p /workspace/project"),
                                );
                                ui.label(
                                    RichText::new("Enable outbound networking above if setup needs to download packages.")
                                        .small()
                                        .color(design::palette(ui).muted),
                                );
                            });
                        ui.add_space(8.0);
                        let duplicate = machines.iter().any(|m| m.name == self.draft.name);
                        if duplicate {
                            ui.label(
                                RichText::new("A machine with this name already exists.")
                                    .small()
                                    .color(design::palette(ui).red),
                            );
                        } else if !self.draft.name.is_empty()
                            && let Err(e) = self.draft.validate_local()
                        {
                            ui.label(RichText::new(e).small().color(design::palette(ui).red));
                        }
                    });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if creating {
                        ui.spinner();
                        ui.label(
                            RichText::new("Creating machine…")
                                .small()
                                .color(design::palette(ui).muted),
                        );
                    } else {
                        ui.label(
                            RichText::new("Starts when you’re ready.")
                                .small()
                                .color(design::palette(ui).muted),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let valid = self.draft.validate_local().is_ok()
                            && !machines.iter().any(|m| m.name == self.draft.name);
                        if ui
                            .add_enabled(
                                enabled && inventory_valid && valid,
                                design::primary(ui, "Create machine"),
                            )
                            .clicked()
                        {
                            self.error = None;
                            action = Some(Operation::Create(self.draft.clone()));
                        }
                        if ui
                            .add_enabled(enabled, egui::Button::new("Cancel"))
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
            });
        ((!open || close) && enabled, action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(
        ctx: &egui::Context,
        editor: &mut Editor,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<Operation>) {
        let mut action = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(960.0, 640.0),
                )),
                events,
                ..Default::default()
            },
            |root| {
                action = editor
                    .show(root.ctx(), &eframe::Frame::_new_kittest(), &[], None, true)
                    .1;
            },
        );
        output.textures_delta.clear();
        (output, action)
    }

    fn label(output: &egui::FullOutput, wanted: &str) -> egui::Rect {
        fn locate(shape: &egui::Shape, wanted: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == wanted => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| locate(s, wanted)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|s| locate(&s.shape, wanted).filter(|rect| s.clip_rect.contains_rect(*rect)))
            .unwrap_or_else(|| {
                for shape in &output.shapes {
                    if let egui::Shape::Text(text) = &shape.shape {
                        eprintln!(
                            "{:?}: {:?}, clip {:?}",
                            text.galley.job.text, text.pos, shape.clip_rect
                        );
                    }
                }
                panic!("Visible label missing: {wanted}")
            })
    }

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn choosing_images_sets_the_create_request_and_preserves_custom_input() {
        let ctx = egui::Context::default();
        design::theme(&ctx);
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut editor = Editor::default();
        editor.draft.name = "image-picker".into();
        draw(&ctx, &mut editor, vec![]);
        let choose = |editor: &mut Editor, next: ContainerImage| {
            let (output, _) = draw(&ctx, editor, vec![]);
            let combo = label(&output, editor.image_choice.label());
            draw(&ctx, editor, click(combo.center()));
            let (output, _) = draw(&ctx, editor, vec![]);
            let option = label(&output, next.label());
            draw(&ctx, editor, click(option.center()));
            assert!(editor.image_choice == next);
        };
        assert!(editor.draft.image.is_empty());
        choose(&mut editor, ContainerImage::Ubuntu);
        assert_eq!(editor.draft.image, "ubuntu:24.04");
        choose(&mut editor, ContainerImage::Custom);
        let (output, _) = draw(&ctx, &mut editor, vec![]);
        let input = label(&output, "e.g. debian:bookworm");
        draw(&ctx, &mut editor, click(input.center()));
        draw(
            &ctx,
            &mut editor,
            vec![egui::Event::Text("./images/base.tar".into())],
        );
        choose(&mut editor, ContainerImage::Alpine);
        assert_eq!(editor.draft.image, "alpine:3.21");
        choose(&mut editor, ContainerImage::Bare);
        assert!(editor.draft.image.is_empty());
        choose(&mut editor, ContainerImage::Custom);
        let (output, _) = draw(&ctx, &mut editor, vec![]);
        let submit = label(&output, "Create machine");
        let (_, Some(Operation::Create(draft))) = draw(&ctx, &mut editor, click(submit.center()))
        else {
            panic!("Create button did not submit");
        };
        assert_eq!(draft.image, "./images/base.tar");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn vulkan_toggle_submits_an_image_with_bundled_drivers() {
        let ctx = egui::Context::default();
        design::theme(&ctx);
        let mut editor = Editor::default();
        editor.draft.name = "gpu-test".into();
        draw(&ctx, &mut editor, vec![]);
        let (out, _) = draw(&ctx, &mut editor, vec![]);
        draw(&ctx, &mut editor, click(label(&out, "Vulkan GPU").center()));
        let (out, _) = draw(&ctx, &mut editor, vec![]);
        let (_, Some(Operation::Create(draft))) = draw(
            &ctx,
            &mut editor,
            click(label(&out, "Create machine").center()),
        ) else {
            panic!("GPU machine should submit")
        };
        assert!(draft.gpu);
        assert_eq!(draft.image, "ubuntu:24.04");
        assert_eq!(draft.gpu_vram_mib, None);
    }

    #[test]
    fn cpu_choices_and_typed_memory_validate_and_submit() {
        let ctx = egui::Context::default();
        design::theme(&ctx);
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut editor = Editor::default();
        editor.draft.name = "typed-limits".into();
        draw(&ctx, &mut editor, vec![]);
        fn replace(ctx: &egui::Context, editor: &mut Editor, old: &str, new: &str) {
            let (output, _) = draw(ctx, editor, vec![]);
            draw(ctx, editor, click(label(&output, old).center()));
            draw(
                ctx,
                editor,
                vec![
                    egui::Event::Key {
                        key: egui::Key::A,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    },
                    egui::Event::Text(new.into()),
                ],
            );
        }
        let limit = NewMachine::local_cpu_limit();
        assert_eq!(
            (editor.draft.cpus, editor.draft.memory_mib),
            (limit.min(4), 8192)
        );
        let (output, _) = draw(&ctx, &mut editor, vec![]);
        draw(
            &ctx,
            &mut editor,
            click(label(&output, &limit.min(4).to_string()).center()),
        );
        let (output, _) = draw(&ctx, &mut editor, vec![]);
        draw(&ctx, &mut editor, click(label(&output, "1").center()));
        replace(&ctx, &mut editor, "8192", "invalid");
        let (output, _) = draw(&ctx, &mut editor, vec![]);
        let submit = label(&output, "Create machine");
        assert!(draw(&ctx, &mut editor, click(submit.center())).1.is_none());
        replace(&ctx, &mut editor, "invalid", "3072");
        let (output, _) = draw(&ctx, &mut editor, vec![]);
        let (_, Some(Operation::Create(draft))) = draw(
            &ctx,
            &mut editor,
            click(label(&output, "Create machine").center()),
        ) else {
            panic!("Valid CPU and memory limits should submit");
        };
        assert_eq!((draft.cpus, draft.memory_mib), (1, 3072));
    }

    #[test]
    fn compact_creation_keeps_setup_and_submit_reachable() {
        let ctx = egui::Context::default();
        design::theme(&ctx);
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let script = "printf 'ready\\n'\n".repeat(100);
        let mut editor = Editor {
            draft: NewMachine {
                name: "setup-form".into(),
                init_script: script.clone(),
                ..Default::default()
            },
            ..Default::default()
        };
        draw(&ctx, &mut editor, vec![]);
        draw(&ctx, &mut editor, vec![]);
        let wheel = vec![
            egui::Event::PointerMoved(egui::pos2(700.0, 440.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -2000.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        draw(&ctx, &mut editor, wheel.clone());
        for _ in 0..5 {
            draw(&ctx, &mut editor, vec![]);
        }
        let (output, _) = draw(&ctx, &mut editor, vec![]);
        let agent = label(&output, "Forward this computer’s SSH agent");
        draw(&ctx, &mut editor, click(agent.center()));
        assert!(editor.draft.ssh_agent);
        draw(&ctx, &mut editor, wheel);
        let (output, _) = draw(&ctx, &mut editor, vec![]);
        let setup = label(&output, "First-start setup");
        draw(&ctx, &mut editor, click(setup.center()));
        draw(&ctx, &mut editor, vec![]);
        let (output, _) = draw(&ctx, &mut editor, vec![]);
        let submit = label(&output, "Create machine");
        assert!(
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 640.0))
                .contains_rect(submit)
        );
        let (_, action) = draw(&ctx, &mut editor, click(submit.center()));
        let Some(Operation::Create(draft)) = action else {
            panic!("Create button did not submit")
        };
        assert!(draft.ssh_agent);
        assert_eq!(draft.init_script, script);
    }
}
