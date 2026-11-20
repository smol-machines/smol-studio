use crate::design;
use eframe::egui::{self, RichText};
use smol_studio::resource_monitor::{Attribution, Monitor, Sample, WINDOW};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct View {
    sort: Column,
    ascending: bool,
    query: String,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Column {
    Process,
    Type,
    Pid,
    #[default]
    Cpu,
    Memory,
    Read,
    Write,
}

const COLUMNS: [(Column, &str); 7] = [
    (Column::Process, "Process"),
    (Column::Type, "Type"),
    (Column::Pid, "PID"),
    (Column::Cpu, "CPU"),
    (Column::Memory, "Memory"),
    (Column::Read, "Read/s"),
    (Column::Write, "Write/s"),
];

impl Column {
    fn value(self, row: &Attribution) -> String {
        match self {
            Self::Process => row.name.clone(),
            Self::Type => row.kind.clone(),
            Self::Pid => row.pid.to_string(),
            Self::Cpu => number(row.cpu, |v| format!("{v:.1}%")),
            Self::Memory => number(row.memory.map(|v| v as f64), bytes),
            Self::Read => number(row.read, bytes),
            Self::Write => number(row.write, bytes),
        }
    }

    fn compare(self, a: &Attribution, b: &Attribution, ascending: bool) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let (first, second) = if ascending { (a, b) } else { (b, a) };
        let metric = |row: &Attribution| match self {
            Self::Cpu => row.cpu,
            Self::Memory => row.memory.map(|v| v as f64),
            Self::Read => row.read,
            Self::Write => row.write,
            _ => None,
        };
        match self {
            Self::Process => first.name.cmp(&second.name),
            Self::Type => first.kind.cmp(&second.kind),
            Self::Pid => first.pid.cmp(&second.pid),
            _ => match (metric(a), metric(b)) {
                (Some(a), Some(b)) if ascending => a.total_cmp(&b),
                (Some(a), Some(b)) => b.total_cmp(&a),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            },
        }
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.pid.cmp(&b.pid))
    }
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
fn disk_percent_used(sample: &Sample) -> Option<f64> {
    let (used, total) = sample.disk?;
    (total > 0).then(|| 100.0 * used as f64 / total as f64)
}

fn metric_card(ui: &mut egui::Ui, monitor: &Monitor, index: usize) -> egui::Rect {
    let last = monitor.history.back();
    design::card(ui.ctx())
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (title, value, detail) = match index {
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
                    last.map(|s| format!("{} total memory", bytes(s.memory_total as f64)))
                        .unwrap_or_default(),
                ),
                2 => (
                    "Disk capacity",
                    number(last.and_then(disk_percent_used), |v| {
                        format!("{v:.1}% used")
                    }),
                    last.and_then(|s| {
                        let (used, total) = s.disk?;
                        Some(format!(
                            "{} used of {} on {}",
                            bytes(used as f64),
                            bytes(total as f64),
                            s.disk_name
                        ))
                    })
                    .unwrap_or_default(),
                ),
                _ => (
                    "I/O",
                    number(last.and_then(Sample::io), |v| format!("{}/s", bytes(v))),
                    "Disk reads + writes · listed processes".into(),
                ),
            };
            let heading = ui.add(
                egui::Label::new(RichText::new(title).color(design::palette(ui).muted)).truncate(),
            );
            if !detail.is_empty() {
                heading.on_hover_text(detail);
            }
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
                2 => plot(ui, monitor, 100.0, disk_percent_used),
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
        })
        .response
        .rect
}

impl View {
    fn process_list(&mut self, ui: &mut egui::Ui, processes: &[Attribution]) {
        ui.add_space(8.0);
        let mut reset_scroll =
            design::workspace_search(ui, &mut self.query, "Filter by process, type, or PID…")
                .changed();
        let query = self.query.trim().to_lowercase();
        let mut rows: Vec<_> = processes
            .iter()
            .filter(|row| {
                query.is_empty()
                    || row.name.to_lowercase().contains(&query)
                    || row.kind.to_lowercase().contains(&query)
                    || row.pid.to_string().contains(&query)
            })
            .collect();
        if rows.is_empty() {
            ui.label(if query.is_empty() {
                "No processes reported."
            } else {
                "No matching processes."
            });
            return;
        }
        let count = if query.is_empty() {
            rows.len().to_string()
        } else {
            format!("{} of {}", rows.len(), processes.len())
        };
        let noun = if processes.len() == 1 {
            "process"
        } else {
            "processes"
        };
        ui.label(
            RichText::new(format!("{count} {noun}"))
                .small()
                .color(design::palette(ui).muted),
        );
        let gap = ui.spacing().item_spacing.x;
        let mut widths = [0.0, 124.0, 64.0, 72.0, 96.0, 90.0, 90.0];
        widths[0] =
            (ui.available_width() - widths.iter().sum::<f32>() - gap * 6.0 - 16.0).max(150.0);
        let height = (ui.ctx().content_rect().height() * 0.45).clamp(140.0, 520.0);
        egui::ScrollArea::horizontal()
            .id_salt("process-columns")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for ((column, name), width) in COLUMNS.into_iter().zip(widths) {
                        let selected = self.sort == column;
                        let label = if selected {
                            format!("{name} {}", if self.ascending { "↑" } else { "↓" })
                        } else {
                            name.to_owned()
                        };
                        if ui
                            .add_sized([width, 24.0], egui::Button::selectable(selected, label))
                            .clicked()
                        {
                            self.ascending = if selected {
                                !self.ascending
                            } else {
                                matches!(column, Column::Pid | Column::Process | Column::Type)
                            };
                            self.sort = column;
                            reset_scroll = true;
                        }
                    }
                });
                rows.sort_unstable_by(|a, b| self.sort.compare(a, b, self.ascending));
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt("process-rows")
                    .max_height(height);
                if reset_scroll {
                    scroll = scroll.vertical_scroll_offset(0.0);
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                scroll.show_rows(ui, 28.0, rows.len(), |ui, range| {
                    for i in range {
                        let row = rows[i];
                        if i % 2 == 1 {
                            let rect = egui::Rect::from_min_size(
                                ui.next_widget_position(),
                                egui::vec2(widths.iter().sum::<f32>() + 6.0 * gap, 28.0),
                            );
                            ui.painter()
                                .rect_filled(rect, 0.0, ui.visuals().faint_bg_color);
                        }
                        ui.horizontal(|ui| {
                            for ((column, _), width) in COLUMNS.into_iter().zip(widths) {
                                let align = if matches!(column, Column::Process | Column::Type) {
                                    egui::Align::Min
                                } else {
                                    egui::Align::Max
                                };
                                ui.add_sized(
                                    [width, 28.0],
                                    egui::Label::new(column.value(row)).halign(align).truncate(),
                                );
                            }
                        });
                    }
                });
            });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, monitor: &Monitor) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(22),
            )
            .show(ui, |ui| {
                ui.label(design::heading("Resources", 24.0));
                ui.add_space(4.0);
                let last = monitor.history.back();
                let status = if !monitor.active {
                    "Monitoring paused while this view is inactive"
                } else if last.is_some() {
                    "Updated every 5 seconds"
                } else {
                    "Measuring this computer…"
                };
                ui.label(RichText::new(status).color(design::palette(ui).muted));
                ui.add_space(18.0);
                egui::ScrollArea::vertical()
                    .id_salt("resources-page")
                    .show(ui, |ui| {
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
                        if let Some(error) = &monitor.error {
                            design::error_notice(
                                ui,
                                "Resource measurements are unavailable",
                                error,
                            );
                        }
                        ui.add_space(8.0);
                        ui.label(design::heading("Utilization", 18.0));
                        ui.add_space(4.0);
                        if let Some(sample) = last {
                            if let Some(error) = &sample.inventory_error {
                                design::error_notice(
                                    ui,
                                    "Process usage could not be refreshed",
                                    error,
                                );
                            }
                            self.process_list(ui, &sample.rows);
                        }
                    });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_process_list_filters_and_renders_only_the_visible_rows() {
        let processes: Vec<_> = (1..=1000)
            .map(|pid| Attribution {
                pid,
                name: format!("worker-{pid}"),
                kind: "Machine".into(),
                cpu: (pid != 1).then_some(pid as f64),
                memory: None,
                read: None,
                write: None,
            })
            .collect();
        let ctx = egui::Context::default();
        let mut view = View::default();
        let labels = |view: &mut View| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 620.0),
                    )),
                    ..Default::default()
                },
                |ui| view.process_list(ui, &processes),
            );
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let visible = labels(&mut view);
        assert!(visible.iter().any(|s| s == "worker-1000"));
        assert!(visible.iter().filter(|s| s.starts_with("worker-")).count() < 30);
        view.query = "wOrKeR-317".into();
        assert!(labels(&mut view).iter().any(|s| s == "1 of 1000 processes"));
        view.query = "not present".into();
        assert!(
            labels(&mut view)
                .iter()
                .any(|s| s == "No matching processes.")
        );
        view.query.clear();
        view.ascending = true;
        let visible = labels(&mut view);
        assert!(visible.iter().any(|s| s == "worker-2"));
        assert!(!visible.iter().any(|s| s == "worker-1"));
    }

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
