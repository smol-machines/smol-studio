use crate::design;
use eframe::egui::{self, RichText};
use smol_studio::resource_monitor::{Attribution, Monitor, Sample, WINDOW};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct View {
    sort: Column,
    ascending: bool,
    query: String,
    allocations: bool,
    selected: Option<(u32, String)>,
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
    Vcpus,
    Limit,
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

const ALLOCATIONS: [(Column, &str); 4] = [
    (Column::Process, "Process"),
    (Column::Type, "Type"),
    (Column::Vcpus, "vCPUs"),
    (Column::Limit, "Memory limit"),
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
            Self::Vcpus => row
                .vcpus
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".into()),
            Self::Limit => number(row.memory_limit_mib.map(|m| m as f64 * 1048576.0), bytes),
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
            Self::Vcpus => row.vcpus.map(f64::from),
            Self::Limit => row.memory_limit_mib.map(|m| m as f64),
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
fn plot(
    ui: &mut egui::Ui,
    monitor: &Monitor,
    max: f64,
    color: egui::Color32,
    value: impl Fn(&Sample) -> Option<f64>,
) {
    // Anchor the graph to its sample, so unrelated input/repaints cannot move it.
    let now = monitor
        .history
        .back()
        .map(|s| s.at)
        .unwrap_or_else(Instant::now);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.0), egui::Sense::hover());
    let plot = rect.shrink(2.0);
    let colors = design::palette(ui);
    let painter = ui.painter_at(rect);
    for f in [0.5, 1.0] {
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
            painter.line_segment([old, p], egui::Stroke::new(1.8, color));
        }
        if previous.is_none() || s.at == now {
            painter.circle_filled(p, 2.0, color);
        }
        previous = Some((s.at, p));
    }
}
fn disk_percent_used(sample: &Sample) -> Option<f64> {
    let (used, total) = sample.disk?;
    (total > 0).then(|| 100.0 * used as f64 / total as f64)
}

fn metric_color(ui: &egui::Ui, index: usize) -> egui::Color32 {
    let dark = ui.visuals().dark_mode;
    match (index, dark) {
        (0, _) => design::palette(ui).green,
        (1, true) => egui::Color32::from_rgb(118, 185, 248),
        (1, false) => egui::Color32::from_rgb(43, 106, 173),
        (2, true) => egui::Color32::from_rgb(211, 173, 100),
        (2, false) => egui::Color32::from_rgb(147, 97, 24),
        (_, true) => egui::Color32::from_rgb(196, 158, 242),
        (_, false) => egui::Color32::from_rgb(132, 81, 168),
    }
}

fn core_meters(ui: &mut egui::Ui, sample: &Sample) {
    let columns = ((ui.available_width() / 162.0) as usize).clamp(1, 6);
    let colors = design::palette(ui);
    for start in (0..sample.cores).step_by(columns) {
        ui.columns(columns, |cols| {
            for (offset, col) in cols
                .iter_mut()
                .enumerate()
                .take((sample.cores - start).min(columns))
            {
                let index = start + offset;
                let usage = sample
                    .core_usage
                    .get(index)
                    .copied()
                    .filter(|v| v.is_finite());
                col.horizontal(|ui| {
                    ui.add_sized(
                        [26.0, 16.0],
                        egui::Label::new(RichText::new(index.to_string()).monospace().small()),
                    );
                    let w = (ui.available_width() - 43.0).max(16.0);
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(w, 8.0), egui::Sense::hover());
                    let slots = (w / 5.0).floor().max(1.0) as usize;
                    let step = w / slots as f32;
                    let lit = usage.map_or(0, |v| {
                        (v.clamp(0.0, 100.0) * slots as f32 / 100.0).round() as usize
                    });
                    for n in 0..slots {
                        let r = egui::Rect::from_min_size(
                            rect.min + egui::vec2(n as f32 * step, 0.0),
                            egui::vec2(step - 1.0, rect.height()),
                        );
                        ui.painter().rect_filled(
                            r,
                            1.0,
                            if n < lit { colors.green } else { colors.line },
                        );
                    }
                    ui.label(
                        RichText::new(
                            usage
                                .map(|v| format!("{v:.0}%"))
                                .unwrap_or_else(|| "—".into()),
                        )
                        .monospace()
                        .small(),
                    );
                });
            }
        });
    }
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
                    last.map(|s| format!("{} logical cores", s.cores))
                        .unwrap_or_default(),
                ),
                1 => (
                    "Memory",
                    last.map(|s| bytes(s.memory_used as f64))
                        .unwrap_or_else(|| "—".into()),
                    last.map(|s| format!("{} total", bytes(s.memory_total as f64)))
                        .unwrap_or_default(),
                ),
                2 => (
                    "Disk used",
                    number(last.and_then(disk_percent_used), |v| format!("{v:.1}%")),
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
                    "Disk reads and writes by listed processes".into(),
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
            let color = metric_color(ui, index);
            match index {
                0 => plot(ui, monitor, 100.0, color, |s| s.cpu),
                1 => plot(
                    ui,
                    monitor,
                    last.map(|s| s.memory_total as f64).unwrap_or(1.0),
                    color,
                    |s| Some(s.memory_used as f64),
                ),
                2 => plot(ui, monitor, 100.0, color, disk_percent_used),
                _ => plot(
                    ui,
                    monitor,
                    monitor
                        .history
                        .iter()
                        .filter_map(Sample::io)
                        .fold(1024.0, f64::max),
                    color,
                    Sample::io,
                ),
            }
        })
        .response
        .rect
}

impl View {
    fn process_list(&mut self, ui: &mut egui::Ui, processes: &[Attribution]) {
        let previous = self.allocations;
        ui.horizontal(|ui| {
            if design::tab(ui, !self.allocations, "Utilization").clicked() {
                self.allocations = false;
            }
            if design::tab(ui, self.allocations, "VM allocations")
                .on_hover_text("Configured CPU and memory for active VMs")
                .clicked()
            {
                self.allocations = true;
            }
        });
        let changed = previous != self.allocations;
        if changed {
            self.sort = if self.allocations {
                Column::Limit
            } else {
                Column::Cpu
            };
            self.ascending = false;
        }
        let mut reset_scroll =
            design::workspace_search(ui, &mut self.query, "Filter by process, type, or PID…")
                .changed()
                || changed;
        let query = self.query.trim().to_lowercase();
        let eligible = processes
            .iter()
            .filter(|row| !self.allocations || row.vcpus.is_some());
        let total = eligible.clone().count();
        let mut rows: Vec<_> = eligible
            .filter(|row| {
                query.is_empty()
                    || row.name.to_lowercase().contains(&query)
                    || row.kind.to_lowercase().contains(&query)
                    || row.pid.to_string().contains(&query)
            })
            .collect();
        if rows.is_empty() {
            ui.label(if query.is_empty() && self.allocations {
                "No active VMs"
            } else if query.is_empty() {
                "No processes"
            } else {
                "No matching processes"
            });
            return;
        }
        let count = if query.is_empty() {
            rows.len().to_string()
        } else {
            format!("{} of {}", rows.len(), total)
        };
        let noun = if self.allocations {
            if total == 1 { "VM" } else { "VMs" }
        } else if total == 1 {
            "process"
        } else {
            "processes"
        };
        ui.label(
            RichText::new(format!("{count} {noun}"))
                .small()
                .color(design::palette(ui).muted),
        );
        if let Some((pid, name)) = &self.selected {
            if let Some(row) = rows
                .iter()
                .copied()
                .find(|r| r.pid == *pid && r.name == *name)
            {
                let mut close = false;
                design::card(ui.ctx()).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&row.name);
                        ui.label(format!("{} · PID {}", row.kind, row.pid));
                        close = ui.small_button("Close").clicked();
                    });
                    ui.horizontal_wrapped(|ui| {
                        for (col, label) in COLUMNS[3..]
                            .iter()
                            .chain(ALLOCATIONS[2..].iter().filter(|_| row.vcpus.is_some()))
                        {
                            ui.label(format!("{label}  {}", col.value(row)));
                        }
                    });
                });
                if close {
                    self.selected = None;
                }
            } else {
                self.selected = None;
            }
        }
        let gap = ui.spacing().item_spacing.x;
        let columns = if self.allocations {
            &ALLOCATIONS[..]
        } else {
            &COLUMNS[..]
        };
        let mut widths = [0.0, 112.0, 60.0, 76.0, 88.0, 84.0, 84.0];
        if self.allocations {
            widths[3] = 112.0;
        }
        let widths = &mut widths[..columns.len()];
        widths[0] = (ui.available_width()
            - widths.iter().sum::<f32>()
            - gap * (columns.len() - 1) as f32
            - 16.0)
            .max(140.0);
        let height = (ui.ctx().content_rect().height() * 0.45).clamp(140.0, 520.0);
        egui::ScrollArea::horizontal()
            .id_salt("process-columns")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for ((column, name), width) in
                        columns.iter().copied().zip(widths.iter().copied())
                    {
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
                scroll.show_rows(ui, 24.0, rows.len(), |ui, range| {
                    for i in range {
                        let row = rows[i];
                        let selected = self
                            .selected
                            .as_ref()
                            .is_some_and(|(pid, name)| *pid == row.pid && name == &row.name);
                        if selected || i % 2 == 1 {
                            let rect = egui::Rect::from_min_size(
                                ui.next_widget_position(),
                                egui::vec2(
                                    widths.iter().sum::<f32>() + (columns.len() - 1) as f32 * gap,
                                    24.0,
                                ),
                            );
                            ui.painter().rect_filled(
                                rect,
                                0.0,
                                if selected {
                                    design::palette(ui).selected
                                } else {
                                    ui.visuals().faint_bg_color
                                },
                            );
                        }
                        let cells = ui.horizontal(|ui| {
                            for ((column, _), width) in
                                columns.iter().copied().zip(widths.iter().copied())
                            {
                                let align = if matches!(column, Column::Process | Column::Type) {
                                    egui::Align::Min
                                } else {
                                    egui::Align::Max
                                };
                                ui.add_sized(
                                    [width, 24.0],
                                    egui::Label::new(if align == egui::Align::Max {
                                        RichText::new(column.value(row)).monospace()
                                    } else {
                                        RichText::new(column.value(row))
                                    })
                                    .halign(align)
                                    .truncate(),
                                );
                            }
                        });
                        let response = ui.interact(
                            cells.response.rect,
                            ui.make_persistent_id(("process-row", row.pid, &row.name)),
                            egui::Sense::click(),
                        );
                        if response.clicked() {
                            self.selected = Some((row.pid, row.name.clone()));
                        }
                        response.context_menu(|ui| {
                            if ui.button("Inspect process").clicked() {
                                self.selected = Some((row.pid, row.name.clone()));
                                ui.close();
                            }
                            if ui.button("Copy process name").clicked() {
                                ui.ctx().copy_text(row.name.clone());
                                ui.close();
                            }
                            if ui.button("Copy PID").clicked() {
                                ui.ctx().copy_text(row.pid.to_string());
                                ui.close();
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
                    "Paused"
                } else if last.is_some() {
                    "Last 5 min"
                } else {
                    "Measuring…"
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
                        if let Some(sample) = last {
                            egui::CollapsingHeader::new(format!("CPU cores ({})", sample.cores))
                                .id_salt("logical-cpu-meters")
                                .default_open(true)
                                .show(ui, |ui| core_meters(ui, sample));
                        }
                        if let Some(error) = &monitor.error {
                            design::error_notice(ui, "Metrics unavailable", error);
                        }
                        ui.add_space(8.0);
                        ui.add_space(4.0);
                        if let Some(sample) = last {
                            if let Some(error) = &sample.inventory_error {
                                design::error_notice(ui, "Process list unavailable", error);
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
                vcpus: Some(2),
                memory_limit_mib: Some(2048),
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
                .any(|s| s == "No matching processes")
        );
        view.query.clear();
        view.ascending = true;
        let visible = labels(&mut view);
        assert!(visible.iter().any(|s| s == "worker-2"));
        assert!(!visible.iter().any(|s| s == "worker-1"));
    }

    #[test]
    fn secondary_click_opens_actions_for_the_process_under_the_pointer() {
        let rows = vec![Attribution {
            name: "dev".into(),
            kind: "Machine".into(),
            pid: 42,
            cpu: Some(11.0),
            memory: Some(512),
            vcpus: Some(2),
            memory_limit_mib: Some(2048),
            read: None,
            write: None,
        }];
        let ctx = egui::Context::default();
        let mut view = View::default();
        let mut frame = |events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 680.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| view.process_list(ui, &rows),
            );
            out.textures_delta.clear();
            out
        };
        let locate = |out: &egui::FullOutput, text: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == text => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            })
        };
        frame(vec![]);
        let pos = locate(&frame(vec![]), "dev").unwrap();
        let click = |pos, button, pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![
            egui::Event::PointerMoved(pos),
            click(pos, egui::PointerButton::Secondary, true),
        ]);
        frame(vec![click(pos, egui::PointerButton::Secondary, false)]);
        let popup = frame(vec![]);
        let copy = locate(&popup, "Copy PID").expect("row context menu");
        frame(vec![
            egui::Event::PointerMoved(copy),
            click(copy, egui::PointerButton::Primary, true),
        ]);
        let copied = frame(vec![click(copy, egui::PointerButton::Primary, false)]);
        assert!(
            copied
                .platform_output
                .commands
                .iter()
                .any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == "42"))
        );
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
                    core_usage: vec![12.5; 16],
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
