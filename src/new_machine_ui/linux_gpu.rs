use eframe::egui;
use std::{
    ffi::CStr,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[derive(Default)]
pub(super) struct Setup {
    available: Option<bool>,
    installer: Option<Receiver<Result<(), String>>>,
    message: Option<String>,
}

fn libraries_present() -> bool {
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("engine/lib/libvirglrenderer.so.1")));
    fn loadable(name: &CStr) -> bool {
        // Probe the loader once when GPU is enabled. No library symbols escape this call.
        unsafe {
            let handle = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if handle.is_null() {
                return false;
            }
            libc::dlclose(handle);
        }
        true
    }
    (bundled.is_some_and(|path| path.is_file()) || loadable(c"libvirglrenderer.so.1"))
        && loadable(c"libvulkan.so.1")
}

fn install_command() -> Option<&'static [&'static str]> {
    [
        &[
            "/usr/bin/apt-get",
            "install",
            "-y",
            "libvirglrenderer1",
            "libvulkan1",
            "mesa-vulkan-drivers",
        ][..],
        &[
            "/usr/bin/dnf",
            "install",
            "-y",
            "virglrenderer",
            "vulkan-loader",
            "mesa-vulkan-drivers",
        ],
        &[
            "/usr/bin/pacman",
            "-S",
            "--needed",
            "--noconfirm",
            "virglrenderer",
            "vulkan-icd-loader",
        ],
    ]
    .into_iter()
    .find(|args| Path::new(args[0]).is_file())
}

impl Setup {
    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        if let Some(installer) = &self.installer {
            match installer.try_recv() {
                Err(TryRecvError::Empty) => {
                    ui.label("Installing Vulkan libraries…");
                    return;
                }
                result => {
                    self.installer = None;
                    self.available = None;
                    self.message = result
                        .unwrap_or_else(|_| Err("Installer stopped.".into()))
                        .err();
                }
            }
        }
        if *self.available.get_or_insert_with(libraries_present) {
            return;
        }
        ui.label("Guest Vulkan needs virglrenderer and a host Vulkan driver.");
        if let Some(args) = install_command() {
            if Path::new("/usr/bin/pkexec").is_file() {
                if ui.button("Install Vulkan libraries").clicked() {
                    let (tx, rx) = mpsc::channel();
                    self.installer = Some(rx);
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let result = Command::new("/usr/bin/pkexec")
                            .args(args)
                            .current_dir("/")
                            .stdin(Stdio::null())
                            .status()
                            .map_err(|e| format!("Could not open the installer: {e}"))
                            .and_then(|status| {
                                status.success().then_some(()).ok_or_else(|| {
                                    "Installation did not finish. You can retry.".into()
                                })
                            });
                        let _ = tx.send(result);
                        ctx.request_repaint();
                    });
                }
            } else {
                ui.monospace(args.join(" "));
            }
        }
        if let Some(message) = &self.message {
            ui.label(message);
        }
        if crate::design::small_button(ui, "Check again").clicked() {
            self.available = None;
            self.message = None;
        }
    }
}
