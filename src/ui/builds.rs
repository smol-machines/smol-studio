use crate::design;
use eframe::egui;
use smol_studio::build_history::{self, Build, History};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

struct Step {
    name: String,
    lines: Vec<String>,
    status: String,
}

fn steps(logs: &str) -> BTreeMap<u32, Step> {
    let mut steps = BTreeMap::new();
    for line in logs.lines() {
        let Some((prefix, text)) = line.split_once(' ') else {
            continue;
        };
        let Some(number) = prefix.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let step = steps.entry(number).or_insert_with(|| Step {
            name: text.into(),
            lines: Vec::new(),
            status: String::new(),
        });
        if matches!(
            text.split_whitespace().next(),
            Some("DONE" | "CACHED" | "CANCELED" | "ERROR:")
        ) {
            step.status = if text.starts_with("ERROR:") {
                "Failed"
            } else {
                text
            }
            .into();
        }
        step.lines.push(text.into());
    }
    steps
}

enum Page {
    History(History),
    Details(Build, BTreeMap<u32, Step>, String),
}
#[derive(Default)]
pub(super) struct View {
    page: Option<Page>,
    pending: Option<mpsc::Receiver<Result<Page, String>>>,
    selected: Option<Build>,
    error: Option<String>,
    stop: Arc<AtomicBool>,
}

impl Drop for View {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl View {
    fn refresh(&mut self, ctx: &egui::Context) {
        let build = self.selected.clone();
        let ctx = ctx.clone();
        let stop = self.stop.clone();
        let (send, receive) = mpsc::channel();
        self.error = None;
        self.pending = Some(receive);
        std::thread::spawn(move || {
            let result = match build {
                Some(build) => build_history::logs(&build, &stop)
                    .map(|logs| Page::Details(build, steps(&logs), logs)),
                None => build_history::list(&stop).map(Page::History),
            };
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    match result {
                        Ok(page) => self.page = Some(page),
                        Err(e) => self.error = Some(e),
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.error = Some("Build history task stopped.".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        } else if self.page.is_none() && self.error.is_none() {
            self.refresh(ui.ctx());
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(22),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(design::heading("Builds", 26.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(self.pending.is_none(), egui::Button::new("Refresh"))
                            .clicked()
                        {
                            self.refresh(ui.ctx());
                        }
                        if self.pending.is_some() {
                            ui.spinner();
                        }
                    });
                });
                ui.add_space(12.0);
                if self.selected.is_some() && ui.link("‹ Build history").clicked() {
                    self.pending = None;
                    self.selected = None;
                    self.page = None;
                    self.refresh(ui.ctx());
                }
                if let Some(error) = &self.error {
                    design::error_notice(ui, "Could not load builds.", error);
                }
                let mut select = None;
                egui::ScrollArea::both()
                    .id_salt(("builds", self.selected.as_ref().map(|b| &b.reference)))
                    .show(ui, |ui| match &self.page {
                        Some(Page::History(history)) => {
                            for warning in &history.warnings {
                                ui.label(warning);
                            }
                            if history.records.is_empty() && history.warnings.is_empty() {
                                ui.label(
                                    "No builds yet. Build an image using the smol Docker context.",
                                );
                            } else if !history.records.is_empty() {
                                egui::Grid::new("build-history")
                                    .num_columns(4)
                                    .striped(true)
                                    .spacing([20.0, 8.0])
                                    .show(ui, |ui| {
                                        for label in
                                            ["Build", "Status", "Started (UTC)", "Duration"]
                                        {
                                            ui.strong(label);
                                        }
                                        ui.end_row();
                                        for build in &history.records {
                                            if ui
                                                .link(if build.name.is_empty() {
                                                    &build.reference
                                                } else {
                                                    &build.name
                                                })
                                                .on_hover_text(&build.reference)
                                                .clicked()
                                            {
                                                select = Some(build.clone());
                                            }
                                            ui.label(&build.status);
                                            ui.label(
                                                build
                                                    .created_at
                                                    .get(..19)
                                                    .unwrap_or(&build.created_at)
                                                    .replace('T', " "),
                                            );
                                            ui.label(&build.duration);
                                            ui.end_row();
                                        }
                                    });
                            }
                        }
                        Some(Page::Details(build, steps, logs)) => {
                            ui.add_space(8.0);
                            ui.label(design::heading(&build.name, 20.0));
                            ui.label(format!(
                                "{} · {} · {}",
                                build.status, build.duration, build.builder
                            ));
                            ui.add_space(14.0);
                            ui.strong("Steps");
                            for (id, step) in steps {
                                let title = format!("#{id}  {}    {}", step.name, step.status);
                                egui::CollapsingHeader::new(title)
                                    .id_salt((&build.reference, id))
                                    .default_open(step.status == "Failed")
                                    .show(ui, |ui| {
                                        for line in &step.lines {
                                            ui.monospace(line);
                                        }
                                    });
                            }
                            ui.add_space(12.0);
                            ui.collapsing("Full log", |ui| {
                                if logs.is_empty() {
                                    ui.label("No output recorded.");
                                } else {
                                    if ui.small_button("Copy log").clicked() {
                                        ui.ctx().copy_text(logs.clone());
                                    }
                                    ui.monospace(logs);
                                }
                            });
                        }
                        None => {}
                    });
                if let Some(build) = select {
                    self.selected = Some(build);
                    self.page = None;
                    self.refresh(ui.ctx());
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_steps_keep_their_own_logs_and_failure() {
        let logs =
            "#1 [1/2] RUN first\n#2 [2/2] RUN second\n#2 0.1 output\n#1 CACHED\n#2 ERROR: failed\n";
        let steps = steps(logs);
        assert_eq!(steps[&1].status, "CACHED");
        assert_eq!(steps[&2].name, "[2/2] RUN second");
        assert_eq!(
            steps[&2].lines,
            ["[2/2] RUN second", "0.1 output", "ERROR: failed"]
        );
        assert_eq!(steps[&2].status, "Failed");
    }
}
