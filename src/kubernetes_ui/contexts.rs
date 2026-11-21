use crate::design;
use crate::desktop_menu::model::{Action, Choice, ContextMenu, Target, Verb};
use eframe::egui;
use smol_studio::kubeconfig::{Selection, Snapshot, Sources};
use std::sync::mpsc;

struct Pending {
    receiver: mpsc::Receiver<Result<Snapshot, String>>,
    switching: bool,
}
#[derive(Default)]
pub(super) struct View {
    snapshot: Option<Snapshot>,
    pending: Option<Pending>,
    error: Option<String>,
    was_visible: bool,
    menu_failure: bool,
}
impl View {
    pub fn registered(&mut self, snapshot: Snapshot) {
        self.pending = None;
        self.error = None;
        self.menu_failure = false;
        self.snapshot = Some(snapshot);
    }
    pub fn mutating(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.switching)
    }
    pub fn take_menu_failure(&mut self) -> bool {
        std::mem::take(&mut self.menu_failure)
    }
    pub fn refresh(&mut self, ctx: &egui::Context) {
        if self.pending.is_none() {
            self.submit(ctx, None);
        }
    }
    fn submit(&mut self, ctx: &egui::Context, selection: Option<Selection>) {
        if self.pending.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let switching = selection.is_some();
        self.pending = Some(Pending {
            receiver,
            switching,
        });
        self.error = None;
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let result = Sources::host().and_then(|sources| match selection {
                Some(selection) => sources.select(&selection),
                None => sources.load(),
            });
            let _ = sender.send(result);
            repaint.request_repaint();
        });
    }
    pub fn select(&mut self, ctx: &egui::Context, selection: Selection) {
        // Do not accept an old native item after a refresh or another selection.
        if self
            .snapshot
            .as_ref()
            .and_then(|s| s.selection(&selection.name))
            .as_ref()
            == Some(&selection)
        {
            self.submit(ctx, Some(selection));
        }
    }
    pub fn logic(&mut self, ctx: &egui::Context, visible: bool) {
        let result = self
            .pending
            .as_ref()
            .and_then(|pending| match pending.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(
                    "The context worker stopped; refresh before retrying.".into(),
                )),
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some(result) = result {
            let pending = self.pending.take().unwrap();
            match result {
                Ok(snapshot) => self.snapshot = Some(snapshot),
                Err(error) => {
                    self.error = Some(error);
                    self.snapshot = None;
                    self.menu_failure = pending.switching;
                }
            }
        }
        if visible && !self.was_visible && self.error.is_none() && !self.menu_failure {
            self.refresh(ctx);
        }
        self.was_visible = visible;
    }
    pub fn menu(&self, enabled: bool) -> ContextMenu {
        let notice = if self.pending.is_some() {
            Some(if self.mutating() {
                "Switching terminal connection…"
            } else {
                "Loading connections…"
            })
        } else if self.error.is_some() {
            Some("Open Kubernetes → Command-line tools to check the connection")
        } else if self.snapshot.as_ref().is_none_or(|s| s.contexts.is_empty()) {
            Some("No saved connections")
        } else {
            None
        };
        ContextMenu {
            notice: notice.map(str::to_owned),
            choices: self
                .snapshot
                .as_ref()
                .map(|snapshot| {
                    snapshot
                        .contexts
                        .iter()
                        .map(|context| Choice {
                            title: context.name.chars().filter(|c| !c.is_control()).collect(),
                            checked: context.name == snapshot.current,
                            enabled: enabled && self.pending.is_none() && self.error.is_none(),
                            action: Action {
                                target: Target::KubernetesContext(
                                    snapshot.selection(&context.name).unwrap(),
                                ),
                                verb: Verb::SelectContext,
                            },
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let mut selection = None;
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Terminal connection");
            let current = self
                .snapshot
                .as_ref()
                .filter(|s| s.selection(&s.current).is_some())
                .map(|s| s.current.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("None selected");
            let ready = self.pending.is_none() && self.error.is_none();
            ui.add_enabled_ui(ready, |ui| {
                egui::ComboBox::from_id_salt("host-kubernetes-context")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        if let Some(snapshot) = &self.snapshot {
                            for context in &snapshot.contexts {
                                if ui
                                    .selectable_label(context.name == current, &context.name)
                                    .on_hover_text(format!(
                                        "Cluster: {}\nNamespace: {}",
                                        context.cluster,
                                        if context.namespace.is_empty() {
                                            "default"
                                        } else {
                                            &context.namespace
                                        }
                                    ))
                                    .clicked()
                                {
                                    selection = snapshot.selection(&context.name);
                                }
                            }
                        }
                    })
                    .response
                    .on_hover_text(
                        self.snapshot
                            .as_ref()
                            .map(|s| {
                                s.paths()
                                    .iter()
                                    .map(|p| p.display().to_string())
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                            .unwrap_or_default(),
                    );
            });
            if ui
                .add_enabled(
                    self.pending.is_none(),
                    egui::Button::new("Refresh connections"),
                )
                .clicked()
            {
                self.refresh(ui.ctx());
            }
            if self.pending.is_some() {
                ui.spinner();
            }
        });
        if let Some(error) = &self.error {
            design::error_notice(ui, "Terminal connection unavailable", error);
        }
        if let Some(selection) = selection {
            self.select(ui.ctx(), selection);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    const CONFIG: &str = "apiVersion: v1\nkind: Config\ncurrent-context: old\ncontexts:\n- name: old\n  context: {cluster: first}\n- name: new\n  context: {cluster: second}\n";

    #[test]
    fn host_context_worker_keeps_hidden_success_and_surfaces_failed_switch() {
        const CHILD: &str = "SMOL_STUDIO_CONTEXT_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config");
            fs::write(&path, CONFIG).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "kubernetes_ui::contexts::tests::host_context_worker_keeps_hidden_success_and_surfaces_failed_switch", "--nocapture"])
                .env(CHILD, "1").env("KUBECONFIG", &path).output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        fn settle(view: &mut View, ctx: &egui::Context) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while view.pending.is_some() {
                view.logic(ctx, false);
                assert!(Instant::now() < deadline, "context worker did not finish");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let ctx = egui::Context::default();
        let mut view = View::default();
        view.refresh(&ctx);
        view.refresh(&ctx);
        settle(&mut view, &ctx);
        let menu = view.menu(true);
        assert_eq!(menu.choices.len(), 2);
        assert_eq!(menu.choices.iter().filter(|c| c.checked).count(), 1);
        assert!(view.menu(false).choices.iter().all(|c| !c.enabled));
        let old_selection = view.snapshot.as_ref().unwrap().selection("new").unwrap();
        view.select(&ctx, old_selection.clone());
        assert!(view.mutating());
        assert!(view.menu(true).choices.iter().all(|c| !c.enabled));
        settle(&mut view, &ctx);
        assert_eq!(view.snapshot.as_ref().unwrap().current, "new");
        assert!(!view.take_menu_failure());
        assert!(!Verb::SelectContext.opens_studio());
        view.select(&ctx, old_selection);
        assert!(
            view.pending.is_none(),
            "stale native selection must not dispatch"
        );
        let selection = view.snapshot.as_ref().unwrap().selection("old").unwrap();
        let path = PathBuf::from(std::env::var_os("KUBECONFIG").unwrap());
        fs::write(&path, CONFIG.to_owned() + "# external edit\n").unwrap();
        view.select(&ctx, selection);
        settle(&mut view, &ctx);
        assert!(view.take_menu_failure());
        assert!(view.error.as_ref().unwrap().contains("changed"));
        assert!(view.menu(true).choices.is_empty());
        view.logic(&ctx, true);
        assert!(
            view.pending.is_none(),
            "showing the error must not clear it or retry automatically"
        );
        assert!(
            fs::read_to_string(path)
                .unwrap()
                .ends_with("# external edit\n")
        );
    }
    use std::path::PathBuf;
}
