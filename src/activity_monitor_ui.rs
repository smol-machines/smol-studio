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
    refresh_error: Option<String>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Column {
    Process,
    Group,
    Pid,
    Uptime,
    #[default]
    Cpu,
    Battery,
    Memory,
    Read,
    Write,
    Network,
}

/// Each width holds the column's longest value and its header with the sort
/// arrow, so only the process name is ever cut short.
const COLUMNS: &[(Column, &str, f32)] = &[
    (Column::Process, "Process", 0.0),
    (Column::Group, "Group", 96.0),
    (Column::Pid, "PID", 54.0),
    (Column::Cpu, "CPU", 54.0),
    (Column::Uptime, "Uptime", 62.0),
    (Column::Battery, "Battery equiv.", 92.0),
    (Column::Memory, "Memory", 76.0),
    (Column::Read, "Read/s", 76.0),
    (Column::Write, "Write/s", 76.0),
    (Column::Network, "Network/s", 76.0),
];

impl Column {
    fn value(self, row: &Attribution) -> String {
        match self {
            Self::Process => row.name.clone(),
            Self::Group => row.group.label().to_owned(),
            Self::Pid => row.pid.to_string(),
            Self::Uptime => row
                .totals
                .and_then(|t| t.uptime)
                .map(format_uptime)
                .unwrap_or_else(|| "—".into()),
            Self::Battery => number(row.battery_percent, |v| {
                if v > 0.0 && v < 0.001 {
                    "<0.001%".into()
                } else {
                    format!("{v:.3}%")
                }
            }),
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
            Self::Battery => row.battery_percent,
            Self::Cpu => row.cpu,
            Self::Uptime => row.totals.and_then(|t| t.uptime).map(|d| d.as_secs_f64()),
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

fn format_uptime(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        3600..86400 => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
        _ => format!("{}d {}h", seconds / 86400, seconds / 3600 % 24),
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
            && s.at.saturating_duration_since(at)
                < smol_studio::resource_monitor::BACKGROUND_INTERVAL + Duration::from_secs(15)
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
        ui.add_space(6.0);
        let (mut reset_scroll, mut rows) = ui
            .horizontal(|ui| {
                let width = (ui.available_width() - 110.0).clamp(120.0, 380.0);
                let changed = ui
                    .allocate_ui(egui::vec2(width, 34.0), |ui| {
                        design::workspace_search(
                            ui,
                            &mut self.query,
                            "Filter by process, group, type, or PID",
                        )
                        .changed()
                    })
                    .inner;
                let query = self.query.trim().to_lowercase();
                let total = processes.len();
                let rows: Vec<_> = processes
                    .iter()
                    .filter(|row| {
                        query.is_empty()
                            || row.name.to_lowercase().contains(&query)
                            || row.group.label().to_lowercase().contains(&query)
                            || row.kind.to_lowercase().contains(&query)
                            || row.pid.to_string().contains(&query)
                    })
                    .collect();
                let count = if query.is_empty() {
                    total.to_string()
                } else {
                    format!("{} of {total}", rows.len())
                };
                let noun = if total == 1 { "process" } else { "processes" };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!("{count} {noun}"));
                });
                (changed, rows)
            })
            .inner;
        ui.add_space(12.0);
        if rows.is_empty() {
            self.selected = None;
            ui.label(if self.query.trim().is_empty() {
                "No processes"
            } else {
                "No matching processes"
            });
            return;
        }
        let gap = 6.0;
        let columns = COLUMNS.iter().copied().filter(|(column, _, _)| {
            *column != Column::Battery || cfg!(all(target_os = "macos", target_arch = "aarch64"))
        });
        let fixed_width = columns.clone().map(|(_, _, width)| width).sum::<f32>()
            + gap * (columns.clone().count() - 1) as f32
            + 20.0;
        let name_width = (ui.available_width() - fixed_width).max(64.0);
        let table_width = name_width + fixed_width;
        let columns = columns.map(|(column, name, width)| {
            (
                column,
                name,
                if column == Column::Process {
                    name_width
                } else {
                    width
                },
            )
        });
        let height = (ui.ctx().content_rect().height() * 0.45).clamp(140.0, 520.0);
        egui::ScrollArea::horizontal()
            .id_salt("process-columns")
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let colors = design::palette(ui);
                design::table_row(ui, table_width, colors.surface, 6, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().button_padding.x = 0.0;
                        for (column, name, width) in columns.clone() {
                            let selected = self.sort == column;
                            let label = if selected {
                                format!("{name} {}", if self.ascending { "↑" } else { "↓" })
                            } else {
                                name.to_owned()
                            };
                            let header = ui
                                .add_sized(
                                    [width, 24.0],
                                    egui::Button::new((
                                        RichText::new(label).size(12.0).color(if selected {
                                            colors.ink
                                        } else {
                                            colors.muted
                                        }),
                                        egui::Atom::grow(),
                                    ))
                                    .frame(false),
                                );
                            if column == Column::Battery {
                                header.clone().on_hover_text("CPU energy since monitoring resumed, as a percentage of a full battery. Includes time on AC power.");
                            }
                            if header.clicked() {
                                self.ascending = if selected {
                                    !self.ascending
                                } else {
                                    matches!(column, Column::Pid | Column::Process | Column::Group)
                                };
                                self.sort = column;
                                reset_scroll = true;
                            }
                        }
                    })
                });
                rows.sort_unstable_by(|a, b| self.sort.compare(a, b, self.ascending));
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt("process-rows")
                    .max_height(height);
                if reset_scroll {
                    scroll = scroll.vertical_scroll_offset(0.0);
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                scroll.show_rows(ui, 34.0, rows.len(), |ui, range| {
                    for i in range {
                        let row = rows[i];
                        let key = row.totals.map(|totals| (row.pid, totals.identity));
                        let selected = key.is_some() && self.selected == key;
                        let fill = if selected {
                            colors.selected
                        } else if i % 2 == 1 {
                            colors.surface
                        } else {
                            colors.base
                        };
                        let cells = design::table_row(ui, table_width, fill, 5, |ui| {
                            ui.horizontal(|ui| {
                                for (column, _, width) in columns.clone() {
                                    let text = RichText::new(column.value(row));
                                    table_label(
                                        ui,
                                        width,
                                        match column {
                                            Column::Process => text.strong(),
                                            Column::Group => text.size(12.0).color(colors.muted),
                                            _ => text.monospace().size(12.5),
                                        },
                                    );
                                }
                            })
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
                if design::small_button(ui, "Close").clicked() {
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

    pub fn show(&mut self, ui: &mut egui::Ui, monitor: &mut Monitor) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(design::palette(ui).base)
                    .inner_margin(design::PAGE_MARGIN),
            )
            .show(ui, |ui| {
                ui.label(design::heading(
                    crate::desktop_menu::model::ACTIVITY_MONITOR_TITLE,
                    24.0,
                ));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let status =
                        if monitor.sampling == smol_studio::resource_monitor::Sampling::Paused {
                            "Paused".to_owned()
                        } else if let Some(last) = monitor.history.back() {
                            let time = last.sampled_at.time();
                            format!(
                                "Updated {:02}:{:02}:{:02}",
                                time.hour(),
                                time.minute(),
                                time.second()
                            )
                        } else {
                            "Measuring".to_owned()
                        };
                    ui.label(RichText::new(status).color(design::palette(ui).muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut seconds = monitor.refresh_seconds();
                        let mut unfocused = monitor.update_unfocused;
                        egui::ComboBox::from_id_salt("activity-refresh")
                            .selected_text(format!("{seconds} s"))
                            .show_ui(ui, |ui| {
                                for choice in smol_studio::resource_monitor::REFRESH_SECONDS {
                                    ui.selectable_value(
                                        &mut seconds,
                                        choice,
                                        format!("{choice} s"),
                                    );
                                }
                                ui.separator();
                                ui.add(design::Checkbox::new(
                                    &mut unfocused,
                                    "Keep updating while unfocused",
                                ));
                            });
                        ui.label("Refresh");
                        if seconds != monitor.refresh_seconds()
                            || unfocused != monitor.update_unfocused
                        {
                            monitor.update_unfocused = unfocused;
                            monitor.set_refresh_seconds(seconds);
                            self.refresh_error = smol_studio::preferences::Preferences::load()
                                .and_then(|mut preferences| {
                                    preferences.activity_refresh_seconds = Some(seconds);
                                    preferences.activity_refresh_unfocused = unfocused;
                                    preferences.save()
                                })
                                .err();
                            ui.ctx().request_repaint();
                        }
                    });
                });
                if let Some(error) = &self.refresh_error {
                    design::error_notice(ui, "Couldn’t save refresh interval", error);
                }
                let last = monitor.history.back();
                ui.add_space(12.0);
                let edge = design::reach_panel_edge(ui, design::PAGE_MARGIN);
                egui::ScrollArea::vertical()
                    .id_salt("resources-page")
                    .auto_shrink([false, false])
                    .content_margin(edge)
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
                    ProcessGroup::VirtualMachines
                },
                pid,
                name: format!("worker-{pid}"),
                kind: "Machine".into(),
                network: None,
                battery_percent: None,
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
            totals: Some(smol_studio::resource_monitor::ProcessTotals {
                identity: 1,
                uptime: Some(Duration::from_secs(3661)),
                cpu_time: Duration::ZERO,
                bytes_read: None,
                bytes_written: None,
            }),
            group: ProcessGroup::VirtualMachines,
            name: "left-edge-test".into(),
            kind: "Machine".into(),
            pid: 4321,
            cpu: Some(22.5),
            memory: Some(1024),
            read: None,
            write: None,
            network: None,
            battery_percent: Some(5.12),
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
        assert!(!output.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::LineSegment { points: [a, b], .. } if a.x == b.x && b.y - a.y >= 48.0
        )));
        for (header, value) in [
            ("Group", "Virtual Machines"),
            ("Process", "left-edge-test"),
            ("PID", "4321"),
            ("CPU ↓", "22.5%"),
            ("Uptime", "1h 1m"),
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            ("Battery equiv.", "5.120%"),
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
    fn utilization_columns_fit_the_default_window_and_never_cut_a_number() {
        let row = Attribution {
            totals: Some(smol_studio::resource_monitor::ProcessTotals {
                identity: 1,
                uptime: Some(Duration::from_secs(999 * 86400 + 23 * 3600)),
                cpu_time: Duration::ZERO,
                bytes_read: None,
                bytes_written: None,
            }),
            group: ProcessGroup::VirtualMachines,
            name: "com.apple.Virtualization.VirtualMachine".into(),
            kind: "Machine".into(),
            pid: 4194304,
            cpu: Some(1600.0),
            memory: Some(1023 * 1024 * 1024 * 1024),
            read: Some(1023.96 * 1024.0),
            write: Some(1023.96 * 1024.0 * 1024.0),
            network: Some(38.3 * 1024.0),
            battery_percent: Some(100.0),
        };
        let mut monitor = Monitor::new(|| {});
        monitor.history.push_back(Sample {
            sampled_at: time::OffsetDateTime::now_utc(),
            at: Instant::now(),
            usage: Default::default(),
            rows: vec![row.clone()],
            inventory_error: None,
        });
        let cells: Vec<_> = COLUMNS
            .iter()
            .map(|(column, _, _)| column.value(&row))
            .collect();
        // The default window less the sidebar and the 26 point status bar, then a narrower one.
        for (size, fits) in [
            (
                crate::DEFAULT_WINDOW_SIZE - egui::vec2(design::SIDEBAR_WIDTH, 26.0),
                true,
            ),
            (egui::vec2(640.0, 694.0), false),
        ] {
            let ctx = egui::Context::default();
            design::theme(&ctx);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ui| View::default().show(ui, &mut monitor),
            );
            output.textures_delta.clear();
            let mut drawn = 0;
            for shape in &output.shapes {
                let egui::Shape::Text(text) = &shape.shape else {
                    continue;
                };
                let label = text.galley.job.text.as_str();
                let header = COLUMNS.iter().any(|(_, name, _)| label.starts_with(name));
                if !header && !cells.iter().any(|cell| cell == label) {
                    continue;
                }
                drawn += 1;
                if label != row.name {
                    assert!(!text.galley.elided, "{label} cut short at {size:?}");
                }
                if fits {
                    assert!(
                        text.visual_bounding_rect().right() <= shape.clip_rect.right(),
                        "{label} past {:?} at {size:?}",
                        shape.clip_rect
                    );
                }
            }
            // Nine columns on every platform, ten with Battery; a narrow page scrolls to the rest.
            let least = if fits { 18 } else { 8 };
            assert!(
                drawn >= least,
                "{drawn} headers and cells drawn at {size:?}"
            );
        }
    }

    #[test]
    fn secondary_click_opens_actions_for_the_process_under_the_pointer() {
        let rows = vec![Attribution {
            totals: Some(smol_studio::resource_monitor::ProcessTotals {
                identity: 1,
                cpu_time: Duration::from_secs(3),
                uptime: Some(Duration::from_secs(3661)),
                bytes_read: Some(1024),
                bytes_written: Some(2048),
            }),
            group: ProcessGroup::VirtualMachines,
            name: "dev".into(),
            kind: "Machine".into(),
            pid: 42,
            cpu: Some(11.0),
            memory: Some(512),
            network: None,
            battery_percent: None,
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
                    sampled_at: time::OffsetDateTime::now_utc(),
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
