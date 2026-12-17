mod output;

use crate::design::{self, Icon};
use eframe::egui::{self, RichText};
use output::Output;
use smol_studio::build_history::{self, Build, History};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

struct Read<T> {
    reply: mpsc::Receiver<Result<T, String>>,
    stop: Arc<AtomicBool>,
    started: Instant,
}

impl<T: Send + 'static> Read<T> {
    fn start(
        ctx: &egui::Context,
        read: impl FnOnce(&AtomicBool) -> Result<T, String> + Send + 'static,
    ) -> Self {
        let (send, reply) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = read(&flag);
            let _ = send.send(result);
            ctx.request_repaint();
        });
        Self {
            reply,
            stop,
            started: Instant::now(),
        }
    }

    /// A read younger than a quiet load draws as idle, so a quick read does not flash.
    fn quiet(&self) -> bool {
        self.started.elapsed() < super::QUIET_LOAD
    }

    fn spinner(&self, ui: &mut egui::Ui) {
        if self.quiet() {
            ui.ctx().request_repaint_after(super::QUIET_LOAD);
        } else {
            ui.spinner();
        }
    }

    fn poll(&self) -> Option<Result<T, String>> {
        match self.reply.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Build history task stopped.".into()))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}

impl<T> Drop for Read<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn status(build: &Build) -> &str {
    match build.status.as_str() {
        "Error" | "Failed" => "failed",
        "Completed" => "succeeded",
        "Canceled" | "Cancelled" => "canceled",
        _ => &build.status,
    }
}

fn display_name(build: &Build) -> &str {
    if build.name.trim().is_empty() {
        build
            .reference
            .rsplit('/')
            .next()
            .unwrap_or(&build.reference)
    } else {
        &build.name
    }
}

#[derive(Default)]
pub(super) struct View {
    history: Option<History>,
    history_job: Option<Read<History>>,
    history_error: Option<String>,
    query: String,
    failures_only: bool,
    selected: Option<String>,
    output: Option<Result<Output, String>>,
    output_job: Option<Read<Output>>,
    raw: bool,
    slowest: bool,
}

impl View {
    fn refresh(&mut self, ctx: &egui::Context) {
        self.history_error = None;
        self.history_job = Some(Read::start(ctx, build_history::list));
    }

    fn load_output(&mut self, ctx: &egui::Context, build: &Build) {
        self.selected = Some(build.reference.clone());
        self.output = None;
        let build = build.clone();
        self.output_job = Some(Read::start(ctx, move |stop| {
            build_history::details(&build, stop).map(Output::from_details)
        }));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.history_job.as_ref().and_then(Read::poll) {
            self.history_job = None;
            match result {
                Ok(history) => self.history = Some(history),
                Err(error) => self.history_error = Some(error),
            }
        }
        if self.history.is_none() && self.history_job.is_none() && self.history_error.is_none() {
            self.refresh(ctx);
        }
        if let Some(result) = self.output_job.as_ref().and_then(Read::poll) {
            self.output_job = None;
            self.output = Some(result);
        }
    }

    fn history(&mut self, ui: &mut egui::Ui) {
        design::workspace_search(ui, &mut self.query, "Search builds…");
        ui.add_space(6.0);
        design::segmented(
            ui,
            &mut self.failures_only,
            &[(false, "All builds"), (true, "Failed")],
        );
        ui.add_space(8.0);
        let Some(history) = &self.history else { return };
        for warning in &history.warnings {
            ui.label(warning);
        }
        let query = self.query.trim().to_lowercase();
        let rows: Vec<_> = history
            .records
            .iter()
            .filter(|b| {
                (!self.failures_only || status(b) == "failed")
                    && (b.name.to_lowercase().contains(&query)
                        || b.reference.to_lowercase().contains(&query))
            })
            .collect();
        let mut selected = rows
            .iter()
            .copied()
            .find(|b| Some(&b.reference) == self.selected.as_ref())
            .or_else(|| rows.first().copied());
        if rows.is_empty() {
            if !history.records.is_empty() {
                ui.label("No matching builds.");
                if ui.button("Clear filters").clicked() {
                    self.query.clear();
                    self.failures_only = false;
                }
            }
        } else {
            egui::ScrollArea::vertical()
                .id_salt("build-list")
                .auto_shrink([false, false])
                .show_rows(ui, 60.0, rows.len(), |ui, range| {
                    for build in &rows[range] {
                        let subtitle = format!("{} · {}", build.age, build.duration);
                        let active = selected.is_some_and(|b| b.reference == build.reference);
                        if design::resource_row(
                            ui,
                            active,
                            display_name(build),
                            &subtitle,
                            status(build),
                            Icon::Build,
                        )
                        .clicked()
                        {
                            selected = Some(build);
                        }
                    }
                });
        }
        let next = selected.map(|b| b.reference.as_str());
        if next != self.selected.as_deref() {
            if let Some(build) = selected.cloned() {
                self.raw = false;
                self.load_output(ui.ctx(), &build);
            } else {
                self.selected = None;
                self.output_job = None;
                self.output = None;
            }
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        let Some(build) = self.history.as_ref().and_then(|h| {
            h.records
                .iter()
                .find(|b| Some(&b.reference) == self.selected.as_ref())
        }) else {
            return;
        };
        let mut retry = false;
        let edge = design::reach_panel_edge(ui, design::PAGE_MARGIN);
        egui::ScrollArea::vertical()
            .id_salt(("build-inspector", &build.reference))
            .auto_shrink([false, false])
            .content_margin(edge)
            .show(ui, |ui| {
                ui.push_id(&build.reference, |ui| {
                    ui.label(design::heading(display_name(build), 21.0));
                    ui.horizontal_wrapped(|ui| {
                        design::badge(ui, status(build));
                        let started = build
                            .created_at
                            .get(..19)
                            .unwrap_or(&build.created_at)
                            .replace('T', " ");
                        ui.label(format!("{} · {}", build.duration, build.age))
                            .on_hover_text(format!("{started} UTC · {}", build.builder));
                    });
                    ui.add_space(12.0);
                    match &self.output {
                        Some(Ok(output)) => {
                            output.show(ui, build, &mut self.raw, &mut self.slowest)
                        }
                        Some(Err(error)) => {
                            retry = design::error_notice_with(
                                ui,
                                "Could not load build output.",
                                error,
                                |ui| ui.button("Retry").clicked(),
                            );
                        }
                        None => {
                            if let Some(job) = &self.output_job {
                                job.spinner(ui);
                            }
                        }
                    }
                });
            });
        if retry {
            self.load_output(ui.ctx(), &build.clone());
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        self.poll(ui.ctx());
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(design::PAGE_MARGIN),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(design::heading("Build history", 16.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                self.history_job.as_ref().is_none_or(Read::quiet),
                                egui::Button::new("Refresh"),
                            )
                            .clicked()
                        {
                            self.refresh(ui.ctx());
                        }
                        if let Some(job) = &self.history_job {
                            job.spinner(ui);
                        }
                    });
                });
                ui.add_space(12.0);
                if let Some(error) = &self.history_error {
                    design::error_notice(ui, "Could not load build history.", error);
                }
                let Some(history) = &self.history else { return };
                if history.records.is_empty() {
                    if history.warnings.is_empty() {
                        design::empty_state(
                            ui,
                            Icon::Build,
                            "No builds yet",
                            "Choose Build image to build from a local Dockerfile.",
                        );
                    } else {
                        for warning in &history.warnings {
                            ui.label(warning);
                        }
                    }
                    return;
                }
                let wide = ui.available_width() >= 680.0;
                if wide {
                    egui::Panel::left("build-history-list")
                        .resizable(true)
                        .default_size(260.0)
                        .size_range(210.0..=320.0)
                        .frame(egui::Frame::new().inner_margin(egui::Margin {
                            right: 12,
                            ..Default::default()
                        }))
                        .show(ui, |ui| self.history(ui));
                } else {
                    let height = (ui.available_height() * 0.4).clamp(130.0, 230.0);
                    egui::Panel::top("build-history-compact")
                        .exact_size(height)
                        .resizable(false)
                        .frame(egui::Frame::new().inner_margin(egui::Margin {
                            bottom: 8,
                            ..Default::default()
                        }))
                        .show(ui, |ui| self.history(ui));
                }
                ui.add_space(6.0);
                // Beside the list, the details start a page margin away from the divider.
                let left = if wide { design::PAGE_MARGIN } else { 0 };
                egui::Frame::new()
                    .inner_margin(egui::Margin {
                        left,
                        ..Default::default()
                    })
                    .show(ui, |ui| self.inspector(ui));
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_build_and_diagnostic_share_the_viewport_at_both_layout_sizes() {
        for width in [490.0, 900.0] {
            let ctx = egui::Context::default();
            design::theme(&ctx);
            let build = Build {
                reference: "smol/smol/1".into(),
                name: "web-api".into(),
                status: "Error".into(),
                created_at: "2026-11-21T10:00:00Z".into(),
                duration: "3.1s".into(),
                age: "2 minutes ago".into(),
                builder: "smol".into(),
            };
            let mut view = View {
                selected: Some(build.reference.clone()),
                history: Some(History {
                    records: vec![build],
                    warnings: vec![],
                }),
                output: Some(Ok(Output::parse(format!(
                    "#1 RUN test\n#1 0.1 assertion failed\n#1 ERROR: exit code 1\n#2 [1/2] FROM docker.io/library/alpine:latest@sha256:{}\n#2 DONE 0.0s\n",
                    "f".repeat(64)
                )))),
                ..Default::default()
            };
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 640.0));
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| view.show(ui),
            );
            out.textures_delta.clear();
            let position = |label| {
                out.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                            assert!(
                                screen.contains_rect(rect) && s.clip_rect.contains_rect(rect),
                                "{label} clipped at {width}: {rect:?}"
                            );
                            Some(rect)
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{label} missing at {width}"))
            };
            let list = position("All builds");
            let failure = position("Copy failure");
            position("0.1 assertion failed");
            position("exit code 1");
            if width > 680.0 {
                let step = position(
                    format!(
                        "[1/2] FROM docker.io/library/alpine:latest@sha256:{}   0.0s",
                        "f".repeat(64)
                    )
                    .as_str(),
                );
                assert!(step.right() <= width - f32::from(design::PAGE_MARGIN));
                assert!(failure.center().x > list.center().x + 140.0);
                // The details keep a page margin from the list's divider.
                let divider = out
                    .shapes
                    .iter()
                    .find_map(|s| match s.shape {
                        egui::Shape::LineSegment { points: [a, b], .. }
                            if a.x == b.x && a.x > list.right() =>
                        {
                            Some(a.x)
                        }
                        _ => None,
                    })
                    .expect("list divider");
                let heading = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == "web-api" => Some(t.pos.x),
                        _ => None,
                    })
                    .fold(f32::MIN, f32::max);
                assert!(
                    heading >= divider + f32::from(design::PAGE_MARGIN),
                    "{heading} beside {divider}"
                );
            } else {
                assert!(failure.center().y > list.center().y + 80.0);
            }
        }
    }
}
