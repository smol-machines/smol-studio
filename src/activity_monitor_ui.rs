use crate::design;
use eframe::egui::{self, RichText};
use smol_studio::resource_monitor::{Attribution, Monitor, Sample, WINDOW};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct View {
    sort: Column,
    ascending: bool,
    query: String,
    selected: Option<(u32, u64)>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Column {
    Process,
    Group,
    Pid,
    #[default]
    Cpu,
    Memory,
    Read,
    Write,
    Network,
}

const COLUMNS: [(Column, &str); 8] = [
    (Column::Process, "Process"),
    (Column::Group, "Group"),
    (Column::Pid, "PID"),
    (Column::Cpu, "CPU"),
    (Column::Memory, "Memory"),
    (Column::Read, "Read/s"),
    (Column::Write, "Write/s"),
    (Column::Network, "Network/s"),
];

impl Column {
    fn value(self, row: &Attribution) -> String {
        match self {
            Self::Process => row.name.clone(),
            Self::Group => row.group.label().to_owned(),
            Self::Pid => row.pid.to_string(),
            Self::Cpu => number(row.cpu, |v| format!("{v:.1}%")),
            Self::Memory => number(row.memory.map(|v| v as f64), bytes),
            Self::Read => number(row.read, bytes),
            Self::Write => number(row.write, bytes),
            Self::Network => number(row.network, bytes),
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
            Self::Network => row.network,
            _ => None,
        };
        match self {
            Self::Process => first.name.cmp(&second.name),
            Self::Group => first.group.label().cmp(second.group.label()),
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

type MetricValue = fn(&Sample) -> Option<f64>;

fn metric_card(ui: &mut egui::Ui, monitor: &Monitor, index: usize) -> egui::Rect {
    let last = monitor.history.back();
    design::card(ui.ctx())
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (title, detail, metric): (&str, &str, MetricValue) = match index {
                0 => ("CPU", "100% is one logical core", |s| s.usage.cpu),
                1 => ("Memory", "Resident memory of listed processes", |s| {
                    s.usage.memory.map(|v| v as f64)
                }),
                2 => ("I/O", "Disk reads and writes by listed processes", |s| {
                    s.usage.io
                }),
                _ => (
                    "Network",
                    "Bytes sent and received by listed processes, where available",
                    |s| s.usage.network,
                ),
            };
            let value = number(last.and_then(metric), |v| match index {
                0 => format!("{v:.1}%"),
                1 => bytes(v),
                _ => format!("{}/s", bytes(v)),
            });
            let heading = ui.add(
                egui::Label::new(RichText::new(title).color(design::palette(ui).muted)).truncate(),
            );
            if index == 3
                && let Some(sample) = last
            {
                let count = sample
                    .rows
                    .iter()
                    .filter(|row| row.network.is_some())
                    .count();
                heading.on_hover_text(format!(
                    "{detail} ({count} of {} processes reporting)",
                    sample.rows.len()
                ));
            } else {
                heading.on_hover_text(detail);
            }
            ui.add(egui::Label::new(design::heading(&value, 25.0)).truncate());
            ui.add_space(10.0);
            let color = metric_color(ui, index);
            let max = monitor
                .history
                .iter()
                .filter_map(metric)
                .fold(if index == 0 { 100.0 } else { 1024.0 }, f64::max);
            plot(ui, monitor, max, color, metric);
        })
        .response
        .rect
}

fn table_label(ui: &mut egui::Ui, width: f32, text: RichText) {
    let size = egui::vec2(width, 24.0);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(size);
            ui.add(egui::Label::new(text).halign(egui::Align::Min).truncate());
        },
    );
}

impl View {
    fn process_list(&mut self, ui: &mut egui::Ui, processes: &[Attribution]) {
        ui.label(design::heading("Utilization", 16.0));
        let mut reset_scroll = design::workspace_search(
            ui,
            &mut self.query,
            "Filter by process, group, type, or PID…",
        )
        .changed();
        let query = self.query.trim().to_lowercase();
        let total = processes.len();
        let mut rows: Vec<_> = processes
            .iter()
            .filter(|row| {
                query.is_empty()
                    || row.name.to_lowercase().contains(&query)
                    || row.group.label().to_lowercase().contains(&query)
                    || row.kind.to_lowercase().contains(&query)
                    || row.pid.to_string().contains(&query)
            })
            .collect();
        if rows.is_empty() {
            self.selected = None;
            ui.label(if query.is_empty() {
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
        let noun = if total == 1 { "process" } else { "processes" };
        ui.label(
            RichText::new(format!("{count} {noun}"))
                .small()
                .color(design::palette(ui).muted),
        );
        let gap = ui.spacing().item_spacing.x;
        let columns = &COLUMNS[..];
        let mut widths = [0.0, 82.0, 60.0, 76.0, 88.0, 84.0, 84.0, 96.0];
        widths[0] = (ui.available_width()
            - widths.iter().sum::<f32>()
            - gap * (columns.len() - 1) as f32
            - 16.0)
            .max(140.0);
        let height = (ui.ctx().content_rect().height() * 0.45).clamp(140.0, 520.0);
        egui::ScrollArea::horizontal()
            .id_salt("process-columns")
            .show(ui, |ui| {
                let header = ui.horizontal(|ui| {
                    ui.spacing_mut().button_padding.x = 0.0;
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
                            .add_sized(
                                [width, 24.0],
                                egui::Button::selectable(selected, (label, egui::Atom::grow())),
                            )
                            .clicked()
                        {
                            self.ascending = if selected {
                                !self.ascending
                            } else {
                                matches!(column, Column::Pid | Column::Process | Column::Group)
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
                let colors = design::palette(ui);
                let stripe = if ui.visuals().dark_mode {
                    egui::Color32::from_rgb(41, 46, 53)
                } else {
                    egui::Color32::from_rgb(229, 235, 241)
                };
                let body = scroll.show_rows(ui, 24.0, rows.len(), |ui, range| {
                    for i in range {
                        let row = rows[i];
                        let key = row.totals.map(|totals| (row.pid, totals.identity));
                        let selected = key.is_some() && self.selected == key;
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
                                if selected { colors.selected } else { stripe },
                            );
                            if selected {
                                ui.painter().rect_stroke(
                                    rect,
                                    0.0,
                                    egui::Stroke::new(1.0, colors.green),
                                    egui::StrokeKind::Inside,
                                );
                            }
                        }
                        let cells = ui.horizontal(|ui| {
                            for ((column, _), width) in
                                columns.iter().copied().zip(widths.iter().copied())
                            {
                                let text = RichText::new(column.value(row));
                                table_label(
                                    ui,
                                    width,
                                    match column {
                                        Column::Process | Column::Group => text,
                                        _ => text.monospace(),
                                    },
                                );
                            }
                        });
                        let response = ui.interact(
                            cells.response.rect,
                            ui.make_persistent_id(("process-row", row.pid, &row.name)),
                            egui::Sense::click(),
                        );
                        if response.clicked() {
                            self.selected = if selected { None } else { key };
                        }
                        response.context_menu(|ui| {
                            if ui
                                .add_enabled(key.is_some(), egui::Button::new("Inspect process"))
                                .clicked()
                            {
                                self.selected = key;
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
                let divider = egui::Stroke::new(1.0, colors.line.lerp_to_gamma(colors.muted, 0.4));
                let mut x = header.response.rect.left();
                for width in &widths[..widths.len() - 1] {
                    x += width + gap;
                    ui.painter().vline(
                        x - gap * 0.5,
                        header.response.rect.top()..=body.inner_rect.bottom(),
                        divider,
                    );
                }
            });
        let Some((pid, identity)) = self.selected else {
            return;
        };
        let Some((row, totals)) = rows
            .iter()
            .find(|r| r.pid == pid)
            .and_then(|r| Some((r, r.totals?)))
            .filter(|(_, t)| t.identity == identity)
        else {
            self.selected = None;
            return;
        };
        ui.add_space(8.0);
        design::card(ui.ctx()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(&row.name);
                ui.weak("Since process start");
                if ui.small_button("Close").clicked() {
                    self.selected = None;
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("CPU time  {:.1} s", totals.cpu_time.as_secs_f64()));
                if let Some(read) = totals.bytes_read {
                    ui.label(format!("Disk read  {}", bytes(read as f64)));
                }
                if let Some(written) = totals.bytes_written {
                    ui.label(format!("Disk written  {}", bytes(written as f64)));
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
                ui.label(design::heading(
                    crate::desktop_menu::model::ACTIVITY_MONITOR_TITLE,
                    24.0,
                ));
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
                ui.add_space(8.0);
                ui.add_space(12.0);
                egui::ScrollArea::vertical()
                    .id_salt("resources-page")
                    .show(ui, |ui| {
                        let columns = match ui.available_width() {
                            w if w >= 900.0 => 4,
                            w if w >= 440.0 => 2,
                            _ => 1,
                        };
                        let cards = [0, 1, 2, 3];
                        for group in cards.chunks(columns) {
                            ui.columns(group.len(), |cols| {
                                for (&index, col) in group.iter().zip(cols) {
                                    metric_card(col, monitor, index);
                                }
                            });
                            ui.add_space(12.0);
                        }
                        if let Some(error) = &monitor.error {
                            design::error_notice(ui, "Metrics unavailable", error);
                        }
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
    use smol_studio::resource_monitor::ProcessGroup;

    #[test]
    fn large_process_list_filters_and_renders_only_the_visible_rows() {
        let processes: Vec<_> = (1..=1000)
            .map(|pid| Attribution {
                totals: None,
                group: if pid % 2 == 0 {
                    ProcessGroup::Studio
                } else {
                    ProcessGroup::Linux
                },
                pid,
                name: format!("worker-{pid}"),
                kind: "Machine".into(),
                network: None,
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
    fn utilization_headers_groups_and_values_share_the_left_edge() {
        let ctx = egui::Context::default();
        let mut view = View::default();
        let row = Attribution {
            totals: None,
            group: ProcessGroup::Linux,
            name: "left-edge-test".into(),
            kind: "Machine".into(),
            pid: 4321,
            cpu: Some(22.5),
            memory: Some(1024),
            read: None,
            write: None,
            network: None,
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200., 600.),
                )),
                ..Default::default()
            },
            |ui| view.process_list(ui, std::slice::from_ref(&row)),
        );
        output.textures_delta.clear();
        let left = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == label => {
                        Some(t.visual_bounding_rect().left())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let dividers: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { points: [a, b], .. }
                    if a.x == b.x && b.y - a.y >= 48.0 =>
                {
                    Some(a.x)
                }
                _ => None,
            })
            .collect();
        assert_eq!(dividers.len(), COLUMNS.len() - 1);
        for (x, pair) in dividers.iter().zip(COLUMNS.windows(2)) {
            let header_left = |name| left(if name == "CPU" { "CPU ↓" } else { name });
            assert!(header_left(pair[0].1) < *x && *x < header_left(pair[1].1));
        }
        for (header, value) in [
            ("Group", "Linux"),
            ("Process", "left-edge-test"),
            ("PID", "4321"),
            ("CPU ↓", "22.5%"),
        ] {
            assert!(
                (left(header) - left(value)).abs() <= 2.0,
                "{header} at {}, {value} at {}",
                left(header),
                left(value)
            );
        }
    }

    #[test]
    fn secondary_click_opens_actions_for_the_process_under_the_pointer() {
        let rows = vec![Attribution {
            totals: Some(smol_studio::resource_monitor::ProcessTotals {
                identity: 1,
                cpu_time: Duration::from_secs(3),
                bytes_read: Some(1024),
                bytes_written: Some(2048),
            }),
            group: ProcessGroup::Linux,
            name: "dev".into(),
            kind: "Machine".into(),
            pid: 42,
            cpu: Some(11.0),
            memory: Some(512),
            network: None,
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
            click(pos, egui::PointerButton::Primary, true),
        ]);
        frame(vec![click(pos, egui::PointerButton::Primary, false)]);
        let opened = frame(vec![]);
        assert!(locate(&opened, "Since process start").unwrap().y > pos.y);
        assert!(locate(&opened, "Disk written  2.0 KiB").is_some());
        frame(vec![
            egui::Event::PointerMoved(pos),
            click(pos, egui::PointerButton::Primary, true),
        ]);
        frame(vec![click(pos, egui::PointerButton::Primary, false)]);
        assert!(locate(&frame(vec![]), "Since process start").is_none());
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
                    usage: Default::default(),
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
