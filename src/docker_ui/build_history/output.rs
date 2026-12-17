use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Step {
    name: String,
    lines: Vec<String>,
    result: String,
    seconds: Option<f64>,
    failure: Option<String>,
}

pub(super) struct Output {
    steps: BTreeMap<u32, Step>,
    raw: String,
    line_starts: Vec<usize>,
    failure: Option<build_history::Failure>,
}

impl Output {
    pub(super) fn from_details(details: build_history::Details) -> Self {
        let mut output = Self::parse(details.logs);
        output.failure = details.failure;
        output
    }

    pub(super) fn parse(raw: String) -> Self {
        let mut steps = BTreeMap::new();
        for line in raw.lines() {
            let Some((prefix, text)) = line.split_once(' ') else {
                continue;
            };
            let Some(number) = prefix.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            let step = steps.entry(number).or_insert_with(Step::default);
            if step.name.is_empty() {
                step.name = text.to_owned();
            } else if let Some(reason) = text.strip_prefix("ERROR: ") {
                step.failure = Some(reason.to_owned());
                step.result = "Failed".into();
            } else if let Some(duration) = text.strip_prefix("DONE ") {
                step.result = duration.into();
                step.seconds = duration.strip_suffix('s').and_then(|s| s.parse().ok());
            } else if text == "CACHED" {
                step.result = "Cached".into();
            } else if text == "CANCELED" {
                step.result = "Canceled".into();
            } else if text != step.name {
                step.lines.push(text.into());
            }
        }
        let mut line_starts = Vec::new();
        let mut offset = 0;
        for line in raw.split_inclusive('\n') {
            line_starts.push(offset);
            offset += line.len();
        }
        line_starts.push(offset);
        Self {
            steps,
            raw,
            line_starts,
            failure: None,
        }
    }

    pub(super) fn show(
        &self,
        ui: &mut egui::Ui,
        build: &Build,
        raw: &mut bool,
        slowest: &mut bool,
    ) {
        let failed_step = self.steps.values().find(|s| s.failure.is_some());
        let diagnostic = self.failure.as_ref();
        if failed_step.is_some() || diagnostic.is_some() {
            let title = diagnostic
                .map(|f| f.step.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| failed_step.map(|s| s.name.as_str()))
                .unwrap_or("Build failed");
            let reason = failed_step
                .and_then(|s| s.failure.as_deref())
                .or_else(|| diagnostic.map(|f| f.message.as_str()))
                .unwrap_or_default();
            let location = diagnostic.map(|f| f.location.as_str()).unwrap_or_default();
            let lines = self
                .steps
                .values()
                .find(|s| s.name == title)
                .or(failed_step)
                .map(|s| s.lines.as_slice())
                .unwrap_or_default();
            let colors = design::palette(ui);
            egui::Frame::new()
                .fill(colors.error_background)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if !location.is_empty() {
                        ui.label(RichText::new(location).small().color(colors.muted));
                    }
                    ui.label(RichText::new(title).strong().color(colors.red));
                    for line in lines.iter().skip(lines.len().saturating_sub(3)) {
                        ui.monospace(line);
                    }
                    ui.label(reason);
                    if ui.add(design::copy_button("Copy failure")).clicked() {
                        let mut report = vec![display_name(build).to_owned()];
                        if !location.is_empty() {
                            report.push(location.to_owned());
                        }
                        report.push(title.to_owned());
                        report.extend_from_slice(&lines[lines.len().saturating_sub(20)..]);
                        report.push(reason.to_owned());
                        ui.ctx().copy_text(report.join("\n"));
                    }
                });
            ui.add_space(8.0);
        }
        ui.horizontal_wrapped(|ui| {
            design::segmented(ui, raw, &[(false, "Steps"), (true, "Full log")]);
            if *raw {
                if !self.raw.is_empty() && ui.add(design::copy_button("Copy log")).clicked() {
                    ui.ctx().copy_text(self.raw.clone());
                }
            } else {
                ui.add(design::Checkbox::new(slowest, "Slowest first"));
            }
        });
        ui.add_space(8.0);
        if *raw {
            if self.raw.is_empty() {
                ui.label("No output recorded.");
            } else {
                // Plain text is preserved for copying. Paint only visible log lines.
                let lines = self.line_starts.len() - 1;
                let height = ui.text_style_height(&egui::TextStyle::Monospace);
                egui::ScrollArea::both()
                    .id_salt("build-transcript")
                    .auto_shrink([false, true])
                    .max_height(ui.available_height().max(120.0))
                    .show_rows(ui, height, lines, |ui, range| {
                        for index in range {
                            let line = self.raw
                                [self.line_starts[index]..self.line_starts[index + 1]]
                                .trim_end_matches(['\n', '\r']);
                            ui.add(egui::Label::new(RichText::new(line).monospace()).extend());
                        }
                    });
            }
            return;
        }
        let cached = self.steps.values().filter(|s| s.result == "Cached").count();
        ui.label(design::caption(
            ui,
            format!("{} steps · {cached} cached", self.steps.len()),
        ));
        let mut rows: Vec<_> = self.steps.iter().collect();
        if *slowest {
            rows.sort_by(|(_, a), (_, b)| {
                b.seconds
                    .unwrap_or(0.0)
                    .total_cmp(&a.seconds.unwrap_or(0.0))
            });
        }
        for (id, step) in rows {
            let label = format!("{}   {}", step.name, step.result);
            // The header lays its text out unwrapped, so a long step name is cut here instead.
            let width = ui.available_width() - ui.spacing().indent;
            let text = egui::WidgetText::from(label.as_str()).into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                width,
                egui::TextStyle::Button,
            );
            egui::CollapsingHeader::new(text)
                .id_salt(id)
                .show(ui, |ui| {
                    if step.lines.is_empty() && step.failure.is_none() {
                        ui.label("No step output.");
                    }
                    for line in &step.lines {
                        ui.monospace(line);
                    }
                    if let Some(reason) = &step.failure {
                        ui.monospace(reason);
                    }
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interleaved_logs_keep_errors_cache_and_duration_with_their_step() {
        let log = "#1 COPY src /src\n#2 RUN test\n#3 RUN compile\n#2 0.1 assertion failed\n#1 CACHED\n#3 DONE 3.5s\n#2 ERROR: exit code 1\n";
        let output = Output::parse(log.into());
        assert_eq!(output.steps[&1].result, "Cached");
        assert_eq!(output.steps[&2].lines, ["0.1 assertion failed"]);
        assert_eq!(output.steps[&2].failure.as_deref(), Some("exit code 1"));
        assert_eq!(output.steps[&3].seconds, Some(3.5));
        assert_eq!(output.raw, log);
    }
}
