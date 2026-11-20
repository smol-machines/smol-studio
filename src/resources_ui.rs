use crate::design;
use eframe::egui::{self, RichText};
use smol_studio::resource_monitor::{Monitor, Sample, WINDOW};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct View {
    sort: usize,
}

pub fn bytes(value: f64) -> String {
    let mut v = value;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        if v < 1024.0 {
            break;
        }
        v /= 1024.0;
        unit = next;
    }
    format!("{v:.1} {unit}")
}
fn number(value: Option<f64>, format: impl FnOnce(f64) -> String) -> String {
    value.map(format).unwrap_or_else(|| "—".into())
}
fn plot(ui: &mut egui::Ui, monitor: &Monitor, max: f64, value: impl Fn(&Sample) -> Option<f64>) {
    // Anchor the graph to its sample, so unrelated input/repaints cannot move it.
    let now = monitor
        .history
        .back()
        .map(|s| s.at)
        .unwrap_or_else(Instant::now);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 90.0), egui::Sense::hover());
    let plot = rect.shrink(2.0);
    let colors = design::palette(ui);
    let painter = ui.painter_at(rect);
    for f in [0.0, 0.5, 1.0] {
        let y = plot.top() + f * plot.height();
        painter.line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            egui::Stroke::new(1.0, colors.line),
        );
    }
    let mut previous: Option<(Instant, egui::Pos2)> = None;
    for s in &monitor.history {
        let age = now.saturating_duration_since(s.at);
        if age > WINDOW {
            continue;
        }
        let Some(v) = value(s).filter(|v| v.is_finite()) else {
            previous = None;
            continue;
        };
        let p = egui::pos2(
            plot.right() - (age.as_secs_f64() / WINDOW.as_secs_f64()) as f32 * plot.width(),
            plot.bottom() - (v / max.max(1.0)).clamp(0.0, 1.0) as f32 * plot.height(),
        );
        if let Some((at, old)) = previous
            && s.at.saturating_duration_since(at) < Duration::from_secs(15)
        {
            painter.line_segment([old, p], egui::Stroke::new(1.8, colors.green));
        }
        painter.circle_filled(p, 2.0, colors.green);
        previous = Some((s.at, p));
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new("5 min ago").small().color(colors.muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new("Now").small().color(colors.muted));
        });
    });
}
fn metric_card(ui: &mut egui::Ui, monitor: &Monitor, index: usize) -> egui::Rect {
    let last = monitor.history.back();
    design::card(ui.ctx())
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (title, value, subtitle) = match index {
                0 => (
                    "CPU",
                    number(last.and_then(|s| s.cpu), |v| format!("{v:.1}%")),
                    last.map(|s| format!("Whole computer · {} logical cores", s.cores))
                        .unwrap_or_else(|| "Whole computer".into()),
                ),
                1 => (
                    "Memory",
                    last.map(|s| bytes(s.memory_used as f64))
                        .unwrap_or_else(|| "—".into()),
                    last.map(|s| format!("of {} physical memory", bytes(s.memory_total as f64)))
                        .unwrap_or_default(),
                ),
                2 => (
                    "Disk space",
                    last.and_then(|s| s.disk)
                        .map(|(used, _)| bytes(used as f64))
                        .unwrap_or_else(|| "—".into()),
                    last.and_then(|s| s.disk)
                        .map(|(used, total)| {
                            format!(
                                "{} free of {}",
                                bytes(total.saturating_sub(used) as f64),
                                bytes(total as f64)
                            )
                        })
                        .unwrap_or_default(),
                ),
                _ => (
                    "Smol disk I/O",
                    number(last.and_then(Sample::io), |v| format!("{}/s", bytes(v))),
                    "Reads + writes · listed host processes".into(),
                ),
            };
            ui.add(
                egui::Label::new(RichText::new(title).color(design::palette(ui).muted)).truncate(),
            );
            ui.add(egui::Label::new(design::heading(&value, 25.0)).truncate());
            ui.add_space(10.0);
            match index {
                0 => plot(ui, monitor, 100.0, |s| s.cpu),
                1 => plot(
                    ui,
                    monitor,
                    last.map(|s| s.memory_total as f64).unwrap_or(1.0),
                    |s| Some(s.memory_used as f64),
                ),
                2 => plot(
                    ui,
                    monitor,
                    last.and_then(|s| s.disk)
                        .map(|(_, t)| t as f64)
                        .unwrap_or(1.0),
                    |s| s.disk.map(|(u, _)| u as f64),
                ),
                _ => plot(
                    ui,
                    monitor,
                    monitor
                        .history
                        .iter()
                        .filter_map(Sample::io)
                        .fold(1024.0, f64::max),
                    Sample::io,
                ),
            }
            ui.add_space(6.0);
            // Reserve both footer lines even before the first sample arrives.
            let line_height = ui.text_style_height(&egui::TextStyle::Small);
            let footer_height = 2.0 * line_height + ui.spacing().item_spacing.y;
            ui.vertical(|ui| {
                ui.set_min_height(footer_height);
                let muted = design::palette(ui).muted;
                ui.add(egui::Label::new(RichText::new(subtitle).small().color(muted)).truncate());
                if index == 2
                    && let Some(sample) = last
                {
                    let volume = format!("Volume: {}", sample.disk_name);
                    ui.add(egui::Label::new(RichText::new(volume).small().color(muted)).truncate());
                }
            });
        })
        .response
        .rect
}

impl View {
    pub fn show(&mut self, ui: &mut egui::Ui, monitor: &Monitor) {
        egui::CentralPanel::default().frame(egui::Frame::new().fill(design::palette(ui).base).inner_margin(22)).show(ui, |ui| {
            ui.label(design::heading("Resources", 24.0));
            ui.add_space(4.0);
            let last = monitor.history.back();
            let status = if !monitor.active { "Monitoring paused while this view is inactive" }
                else if last.is_some() { "This computer · updates every 5 seconds" }
                else { "Measuring this computer…" };
            ui.label(RichText::new(status).color(design::palette(ui).muted));
            ui.add_space(18.0);
            egui::ScrollArea::vertical().id_salt("resources-page").show(ui, |ui| {
                let columns = match ui.available_width() {
                    w if w >= 900.0 => 4,
                    w if w >= 440.0 => 2,
                    _ => 1,
                };
                for group in (0..4).collect::<Vec<_>>().chunks(columns) {
                    ui.columns(group.len(), |cols| {
                        for (&index, col) in group.iter().zip(cols) {
                            metric_card(col, monitor, index);
                        }
                    });
                    ui.add_space(12.0);
                }
                if let Some(error) = &monitor.error { design::error_notice(ui, "Resource measurements are unavailable", error); }
                ui.add_space(8.0);
                ui.label(design::heading("Utilization", 18.0));
                ui.add_space(4.0);
                ui.label(RichText::new("Smol processes on this computer · CPU: 100% = one core · memory: resident host memory").small().color(design::palette(ui).muted));
                if let Some(sample) = last {
                    if let Some(error) = &sample.inventory_error { design::error_notice(ui, "Process usage could not be refreshed", error); }
                    let mut rows: Vec<_> = sample.rows.iter().collect();
                    let key = |r: &&smol_studio::resource_monitor::Attribution| match self.sort { 1 => r.memory.map(|v| v as f64), 2 => r.read, 3 => r.write, _ => r.cpu }.unwrap_or(-1.0);
                    rows.sort_by(|a,b| key(b).total_cmp(&key(a)).then_with(|| a.name.cmp(&b.name)));
                    ui.add_space(12.0);
                    egui::ScrollArea::horizontal().id_salt("resources-table-scroll").show(ui, |ui| {
                        egui::Grid::new("resources-table").striped(true).min_col_width(85.0).spacing(egui::vec2(18.0, 13.0)).show(ui, |ui| {
                            ui.strong("Process"); ui.strong("Type");
                            for (index, label) in ["CPU", "Memory", "Read/s", "Write/s"].iter().enumerate() {
                                if ui.selectable_label(self.sort == index, *label).clicked() { self.sort = index; }
                            }
                            ui.end_row();
                            for row in rows {
                                ui.allocate_ui_with_layout(egui::vec2(240.0, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| { ui.add(egui::Label::new(&row.name).truncate()).on_hover_text(format!("{} · PID {}", row.name, row.pid)); });
                                ui.label(&row.kind);
                                ui.label(number(row.cpu, |v| format!("{v:.1}%")));
                                ui.label(number(row.memory.map(|v| v as f64), bytes));
                                ui.label(number(row.read, bytes));
                                ui.label(number(row.write, bytes));
                                ui.end_row();
                            }
                        });
                    });
                }
                ui.add_space(14.0);
                ui.label(RichText::new("Container and cluster rows include their VM overhead; containers sharing a VM are accounted for together. Shared resident pages can appear in more than one process. Disk I/O is measured traffic, not storage occupied. Cloud usage is not included.").small().color(design::palette(ui).muted));
                ui.add_space(6.0);
                ui.label(RichText::new("— means unavailable or waiting for a second sample. Collection pauses when you leave this view or hide Studio.").small().color(design::palette(ui).muted));
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_cards_keep_matching_dimensions_as_samples_arrive() {
        let mut monitor = Monitor::new(|| {});
        for sampled in [false, true] {
            if sampled {
                monitor.history.push_back(Sample {
                    at: Instant::now(),
                    cpu: Some(12.5),
                    cores: 16,
                    memory_used: 1024,
                    memory_total: 4096,
                    disk: Some((1024, 4096)),
                    disk_name: "A long volume name ".repeat(20),
                    rows: vec![],
                    inventory_error: None,
                });
            }
            for (width, count) in [(320.0, 1), (460.0, 2), (960.0, 4)] {
                let ctx = egui::Context::default();
                let mut sizes = Vec::new();
                let mut output = ctx.run_ui(Default::default(), |ui| {
                    ui.set_width(width);
                    for row in [0, 1, 2, 3].chunks(count) {
                        ui.columns(count, |cols| {
                            for (&metric, col) in row.iter().zip(cols) {
                                sizes.push(metric_card(col, &monitor, metric).size());
                            }
                        });
                    }
                });
                output.textures_delta.clear();
                for size in &sizes {
                    assert!((size.x - sizes[0].x).abs() <= 1.0, "{sizes:?}");
                    assert!((size.y - sizes[0].y).abs() <= 1.0, "{sizes:?}");
                }
            }
        }
    }
}
