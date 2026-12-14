use super::*;
use smol_studio::{
    machine_transfer::{self, History, Plan, Record, Recovery},
    runtime::Runtime,
};

#[cfg(test)]
#[path = "transfer/connect_tests.rs"]
mod connect_tests;

#[derive(Default)]
pub(super) struct View {
    pub open: bool,
    connect_source: Option<(Runtime, String)>,
    pub busy: bool,
    pub plan: Option<Plan>,
    pub record: Option<Record>,
    pub recovery: Option<Recovery>,
    pub stage: String,
    pub upload_progress: Option<(u64, u64)>,
    pub error: Option<String>,
    pub history_open: bool,
    pub history: Option<History>,
    pub stop_requested: bool,
    pub confirm_remove: bool,
    pub confirm_backup: bool,
    revealed_error: Option<String>,
}
impl View {
    pub fn restore() -> Self {
        match machine_transfer::latest() {
            Ok(record) => Self::from_saved(record),
            Err(error) => Self {
                open: true,
                error: Some(format!("Cannot read the last transfer: {error}")),
                ..Self::default()
            },
        }
    }

    fn from_saved(record: Option<Record>) -> Self {
        Self {
            open: record
                .as_ref()
                .is_some_and(|r| !r.complete && !recovered_locally(r)),
            record,
            ..Self::default()
        }
    }
}
impl CloudView {
    pub fn prepare_move(&mut self, runtime: Runtime, name: String) {
        if !self.can_prepare_move() {
            return;
        }
        if !self.can_create() {
            self.transfer = View {
                open: true,
                connect_source: Some((runtime, name)),
                ..View::default()
            };
            return;
        }
        self.transfer = View {
            open: true,
            stage: "Checking source and destination…".into(),
            ..View::default()
        };
        self.send(Action::PrepareMove {
            runtime,
            name,
            tenant: self.tenant.clone(),
        });
    }
    pub fn transfer_status_button(&mut self, ui: &mut egui::Ui) {
        if ui
            .add_enabled(!self.pending, egui::Button::new("Transfers"))
            .clicked()
        {
            self.transfer.open = true;
            self.show_transfer_history(0);
        }
    }
    pub(super) fn show_transfer_history(&mut self, offset: usize) {
        self.transfer.connect_source = None;
        self.transfer.history_open = true;
        self.transfer.error = None;
        self.transfer.stage = "Loading saved transfers…".into();
        self.send(Action::ListMoves(offset));
    }
    pub(super) fn transfer_dialog(&mut self, ctx: &egui::Context) {
        if !self.transfer.open {
            return;
        }
        // Signing in only resumes the review; the user still explicitly
        // confirms the destination and pause before any workload is moved.
        if self.can_create()
            && let Some((runtime, name)) = self.transfer.connect_source.take()
        {
            self.prepare_move(runtime, name);
        }
        let mut view = std::mem::take(&mut self.transfer);
        let mut open = true;
        let mut begin = false;
        let mut close = false;
        let mut recovery_action = None;
        let mut history_page = None;
        let mut stop = false;
        let error = (!view.busy)
            .then(|| {
                view.error
                    .as_ref()
                    .or_else(|| view.record.as_ref().and_then(|r| r.error.as_ref()))
            })
            .flatten()
            .cloned();
        let reveal_error = error.is_some() && view.revealed_error != error;
        view.revealed_error = error;
        let mut window = egui::Window::new(if view.history_open {
            "Transfers"
        } else if view.record.as_ref().is_some_and(|r| r.kept_local) {
            "Local recovery"
        } else {
            "Move to cloud"
        })
        .id(egui::Id::unique("machine-transfer"))
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .default_width(480.0)
        .resizable(false)
        .collapsible(false);
        if !view.busy {
            window = window.open(&mut open);
        }
        window.show(ctx, |ui| {
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .id_salt((
                    "transfer-review",
                    view.history_open,
                    view.history.as_ref().map(|h| h.offset),
                    view.record.as_ref().map(|r| r.id.clone()),
                ))
                .max_height((ctx.content_rect().height() - 260.0).max(180.0))
                .show(ui, |ui| {
                    if let Some((_, name)) = &view.connect_source {
                        ui.label(design::heading(&format!("Move {name} to cloud"), 20.0));
                        ui.label("Continue working in the cloud to free resources on this computer.");
                        ui.label("Connect an account to review the destination and what will move.");
                        if self.signed_in() && self.valid && !self.pending {
                            ui.add_space(8.0);
                            ui.label("Choose an account with permission to create cloud machines.");
                        }
                        ui.add_space(16.0);
                        self.account_ui(ui);
                    } else if view.history_open {
                        if let Some(history) = &view.history
                            && let Some(id) = draw_history(ui, history, !self.pending)
                        {
                            recovery_action = Some(Action::LoadMove(id));
                        }
                    } else {
                        let has_record = view.record.is_some();
                        let explanation = plan_explanation(view.record.as_ref());
                        if let Some(plan) = view
                            .plan
                            .as_mut()
                            .or_else(|| view.record.as_mut().map(|r| &mut r.plan))
                        {
                            draw_plan(ui, plan, has_record, view.busy, explanation);
                        }
                        if let Some(record) = &view.record {
                            draw_record(ui, record);
                            if record.complete && let Some(id) = &record.machine_id {
                                let requests = record.plan.source.cloud_ports().unwrap_or_default().into_iter().map(|guest| smol_studio::app_routes::Request::Cloud {
                                    tenant: Some(record.plan.account.clone()),
                                    id: id.clone(),
                                    guest,
                                }).collect::<Vec<_>>();
                                if !requests.is_empty() {
                                    let available = self.transfer_account_matches(&record.plan.endpoint, &record.plan.account);
                                    self.transfer_app_access(ui, requests, available);
                                    if !available {
                                        ui.label(format!("Connect the original {} account to open these cloud apps.", record.plan.account_label));
                                    }
                                }
                            }
                            if reveal_error && record.error.is_some() {
                                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                            }
                            if record.can_remove_upload() && !view.busy {
                                ui.add_space(8.0);
                                if view.confirm_remove {
                                    design::card(ui.ctx()).show(ui, |ui| {
                                        ui.label("Remove this saved cloud upload?");
                                        ui.label("Its cloud checkpoint will be deleted. The local machine will not be changed.");
                                        ui.horizontal(|ui| {
                                            if ui.add_enabled(!self.pending && self.signed_in(), egui::Button::new("Remove upload")).clicked() {
                                                recovery_action = Some(Action::RemoveMoveUpload(record.id.clone()));
                                            }
                                            if ui.button("Keep upload").clicked() { view.confirm_remove = false; }
                                        });
                                    });
                                } else if ui.add_enabled(!self.pending && self.signed_in(), egui::Button::new("Remove upload")).clicked() {
                                    view.confirm_remove = true;
                                }
                            }
                        }
                        if let Some(recovery) = &view.recovery {
                            draw_recovery(ui, recovery);
                        }
                    }
                    if view.busy {
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(if view.stop_requested {
                                if view.stage == "Uploading saved execution" {
                                    "Stopping upload…"
                                } else {
                                    "Stopping move…"
                                }
                            } else {
                                &view.stage
                            });
                        });
                        if view.stage == "Uploading saved execution"
                            && let Some((bytes, total)) = view.upload_progress
                            && total > 0
                        {
                            ui.add(egui::ProgressBar::new((bytes as f64 / total as f64).clamp(0.0, 1.0) as f32)
                                .text(format!("{:.1} / {:.1} MiB", bytes as f64 / 1_048_576.0, total as f64 / 1_048_576.0)));
                        }
                    }
                    if let Some(error) = &view.error {
                        ui.push_id("transfer-request-error", |ui| {
                            design::error_notice(
                                ui,
                                if view.history_open {
                                    "Cannot load saved transfers."
                                } else {
                                    "Cannot complete this transfer request."
                                },
                                error,
                            )
                        });
                        if reveal_error {
                            ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        }
                    }
                });
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            if !view.history_open && !view.busy && let Some(record) = &view.record {
                let keep_local = record.can_keep_local() && !record.recovered_local_backup && !recovered_locally(record);
                let continue_cloud = view.recovery.as_ref().is_some_and(|r| r.continuation.is_some());
                let backup = view.recovery.as_ref().is_some_and(|r| r.can_recover_local_backup)
                    || record.recovered_local_backup && !recovered_locally(record);
                if backup {
                    recovery_action = backup_recovery_controls(ui, record, &mut view.confirm_backup,
                        !self.pending && (record.recovered_local_backup || self.signed_in()));
                    ui.add_space(8.0);
                }
                if keep_local || continue_cloud {
                    ui.horizontal(|ui| {
                        if keep_local && ui.add_enabled(!self.pending, egui::Button::new("Keep running locally"))
                            .on_hover_text("Abandon this cloud move, resume the original machine and restore its app addresses. Any cloud upload is kept for separate cleanup.")
                            .clicked() {
                            recovery_action = Some(Action::KeepMoveLocal(record.id.clone()));
                        }
                        // A restore whose receipt is missing is sent again only when the user chooses it.
                        let resend = record.stage == "Restoring in cloud";
                        let button = if resend { egui::Button::new("Send restore again") } else { design::primary(ui, "Continue in cloud") };
                        if continue_cloud && ui.add_enabled(!self.pending && self.signed_in(), button).clicked() {
                            recovery_action = Some(Action::ContinueMove(record.id.clone()));
                        }
                    });
                    ui.add_space(8.0);
                }
            }
            ui.horizontal(|ui| {
                if !view.history_open
                    && view.connect_source.is_none()
                    && view.plan.is_none()
                    && ui
                        .add_enabled(!self.pending, egui::Button::new("All transfers"))
                        .clicked()
                {
                    history_page = Some(0);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if view.busy && matches!(view.stage.as_str(), "Preparing move…" | "Preparing move to cloud" | "Uploading saved execution") {
                        stop = ui
                            .add_enabled(!view.stop_requested, egui::Button::new(if view.stage == "Uploading saved execution" { "Stop upload" } else { "Cancel move" }))
                            .clicked();
                        return;
                    }
                    if view.history_open {
                        close = ui
                            .add_enabled(!view.busy, egui::Button::new("Done"))
                            .clicked();
                        if ui
                            .add_enabled(!self.pending, egui::Button::new("Refresh"))
                            .clicked()
                        {
                            history_page = Some(0);
                        }
                        if let Some(history) = &view.history {
                            if ui
                                .add_enabled(
                                    !self.pending && history.next().is_some(),
                                    egui::Button::new("Next"),
                                )
                                .clicked()
                            {
                                history_page = history.next();
                            }
                            if ui
                                .add_enabled(
                                    !self.pending && history.previous().is_some(),
                                    egui::Button::new("Previous"),
                                )
                                .clicked()
                            {
                                history_page = history.previous();
                            }
                        }
                        return;
                    }
                    if view.record.is_none() && view.plan.is_some() {
                        let valid = view.plan.as_ref().is_some_and(|p| {
                            machine_transfer::validate_name(&p.cloud_name).is_ok()
                        });
                        begin = ui
                            .add_enabled(
                                !self.pending && valid,
                                design::primary(ui, "Pause and move"),
                            )
                            .clicked();
                    }
                    if let Some(record) = &view.record
                        && check_status_button(ui, record, self.pending, self.signed_in())
                            .clicked()
                    {
                        recovery_action = Some(Action::InspectMove(record.id.clone()));
                    }
                    close = ui
                        .add_enabled(
                            !view.busy,
                            egui::Button::new(if view.record.is_some() {
                                "Done"
                            } else {
                                "Cancel"
                            }),
                        )
                        .clicked();
                });
            });
        });
        view.open = open && !close;
        if !view.open {
            view.connect_source = None;
        }
        if stop {
            view.stop_requested = true;
            self.worker.stop_transfer_upload();
        }
        self.transfer = view;
        if let Some(offset) = history_page {
            self.show_transfer_history(offset);
        } else if let Some(action) = recovery_action {
            self.transfer.error = None;
            self.transfer.stage = "Checking the saved transfer…".into();
            self.send(action);
        } else if begin && let Some(plan) = self.transfer.plan.clone() {
            self.transfer.error = None;
            self.transfer.stage = "Preparing move…".into();
            self.send(Action::Move(Box::new(plan)));
        }
    }
}

fn check_status_button(
    ui: &mut egui::Ui,
    record: &Record,
    pending: bool,
    signed_in: bool,
) -> egui::Response {
    ui.add_enabled(
        !pending && (signed_in || record.can_inspect_locally()) && !record.id.is_empty(),
        egui::Button::new("Check status"),
    )
    .on_disabled_hover_text("Connect a cloud account in Machines, then reopen this transfer.")
}

fn draw_history(ui: &mut egui::Ui, history: &History, enabled: bool) -> Option<String> {
    let mut selected = None;
    if history.total == 0 {
        ui.label(design::heading("No transfers yet", 16.0));
        design::note(
            ui,
            "Move machines between this computer and the cloud from Machines. Saved transfers will appear here.",
        );
        return None;
    }
    ui.label(format!(
        "{}–{} of {} transfers · Most recently updated first",
        history.offset + 1,
        history.offset + history.entries.len(),
        history.total
    ));
    design::note(
        ui,
        "Saved history from this computer. Check status to see where work is running now.",
    );
    ui.add_space(8.0);
    for entry in &history.entries {
        ui.push_id(&entry.id, |ui| {
            design::card(ui.ctx()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match &entry.record {
                    Ok(record) => {
                        use smol_studio::machine_transfer::TransferRecord;
                        let (name, direction, destination, complete, status) = match record {
                            TransferRecord::ToCloud(r) => (
                                &r.plan.source.name,
                                "This computer → Cloud",
                                r.plan.account_label.as_str(),
                                r.complete,
                                r.stage.as_str(),
                            ),
                            TransferRecord::ToLocal(r) => (
                                &r.plan.source.name,
                                "Cloud → This computer",
                                r.plan.local_name.as_str(),
                                r.phase == smol_studio::machine_return::Phase::Complete,
                                r.phase.label(),
                            ),
                        };
                        ui.horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add_enabled(enabled, egui::Button::new("Open")).clicked()
                                    {
                                        selected = Some(entry.id.clone());
                                    }
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(design::heading(name, 14.0))
                                                    .wrap(),
                                            );
                                        },
                                    );
                                },
                            );
                        });
                        ui.label(format!("{direction} · {destination}"));
                        ui.label(match record {
                            TransferRecord::ToCloud(r)
                                if r.recovered_local_backup && recovered_locally(r) =>
                            {
                                "Local backup recovered"
                            }
                            TransferRecord::ToCloud(r) if r.recovered_local_backup => {
                                "Local backup recovery incomplete"
                            }
                            TransferRecord::ToCloud(r) if recovered_locally(r) => "Kept locally",
                            TransferRecord::ToCloud(r) if r.kept_local => {
                                "Local recovery incomplete"
                            }
                            TransferRecord::ToCloud(r) if r.upload_removed => {
                                "Cloud upload removed"
                            }
                            TransferRecord::ToCloud(r) if r.stopped => "Transfer stopped",
                            TransferRecord::ToLocal(r) if r.stopped => "Transfer stopped",
                            _ if complete => "Transfer completed",
                            _ => "Needs attention",
                        });
                        if !complete {
                            ui.label(format!("Last saved step: {status}"));
                        }
                        ui.label(
                            RichText::new(&entry.id)
                                .size(11.0)
                                .color(design::palette(ui).muted),
                        );
                    }
                    Err(error) => {
                        ui.label(&entry.id);
                        design::error_notice(ui, "This transfer record could not be read.", error);
                    }
                }
            });
        });
        ui.add_space(8.0);
    }
    selected
}

fn recovered_locally(record: &Record) -> bool {
    record.kept_local && record.stage == "Running locally" && record.error.is_none()
}

fn backup_recovery_controls(
    ui: &mut egui::Ui,
    record: &Record,
    confirm: &mut bool,
    enabled: bool,
) -> Option<Action> {
    let mut action = None;
    if record.recovered_local_backup {
        if ui
            .add_enabled(enabled, egui::Button::new("Retry local backup recovery"))
            .clicked()
        {
            action = Some(Action::RecoverLocalBackup(record.id.clone()));
        }
    } else if *confirm {
        design::card(ui.ctx()).show(ui, |ui| {
            ui.label(design::heading("Recover the earlier local copy?", 14.0));
            ui.label(format!("{} will resume from the checkpoint taken before this move. Changes made later in cloud are not included.", record.plan.source.name));
            design::note(ui, "Studio will confirm that cloud execution has ended before recovering this copy and its saved app addresses.");
            ui.horizontal(|ui| {
                if ui.add_enabled(enabled, design::primary(ui, "Recover local backup")).clicked() {
                    action = Some(Action::RecoverLocalBackup(record.id.clone()));
                    *confirm = false;
                }
                if ui.button("Cancel").clicked() { *confirm = false; }
            });
        });
    } else if ui
        .add_enabled(enabled, egui::Button::new("Recover local backup"))
        .clicked()
    {
        *confirm = true;
    }
    action
}

fn plan_explanation(record: Option<&Record>) -> &'static str {
    match record {
        Some(record) if record.recovered_local_backup => {
            "This recovery uses the local checkpoint saved before the cloud move; later cloud changes are not included."
        }
        Some(record) if record.kept_local => {
            "This move was abandoned and cannot start a cloud machine."
        }
        Some(record) if record.can_inspect_locally() => {
            "This move did not reach cloud execution. Check status to see whether the local machine is running or paused."
        }
        Some(_) => "Keep the local copy paused during cloud work.",
        None => {
            "The local machine pauses with its execution saved. Work continues in the cloud; the local copy stays paused."
        }
    }
}

fn draw_plan(ui: &mut egui::Ui, plan: &mut Plan, recorded: bool, busy: bool, explanation: &str) {
    design::card(ui.ctx()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        design::property(ui, "From", &format!("{} · This computer", plan.source.name));
        design::property(ui, "To", &format!("{} · Smol Cloud", plan.account_label));
        if !recorded {
            design::property(ui, "When cloud idles", "Save memory and pause");
        }
        let cpu = if plan.source.cpus == 1 { "CPU" } else { "CPUs" };
        design::property(
            ui,
            "Resources",
            &format!(
                "{} {cpu} · {}",
                plan.source.cpus,
                design::memory(plan.source.memory_mib)
            ),
        );
        if let Ok(ports) = plan.source.cloud_ports()
            && !ports.is_empty()
        {
            let ports = ports
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            design::property(ui, "App ports", &format!("{ports} · TCP"));
        }
        ui.add_space(8.0);
        design::note(ui, explanation);
    });
    if !recorded {
        ui.add_space(12.0);
        ui.add_enabled_ui(!busy, |ui| {
            ui.label("Cloud machine name");
            ui.add(egui::TextEdit::singleline(&mut plan.cloud_name).desired_width(f32::INFINITY));
            ui.add_space(8.0);
            ui.add(design::Checkbox::new(
                &mut plan.outbound,
                "Allow outbound network access in the cloud",
            ));
        });
        design::note(
            ui,
            "Cloud resources are billed to this account. Saved Studio app URLs reconnect after the cloud machine is ready. Direct localhost port mappings stop while the local copy is paused.",
        );
        if let Err(error) = machine_transfer::validate_name(&plan.cloud_name) {
            ui.label(RichText::new(error).color(design::palette(ui).red));
        }
    }
}
fn draw_record(ui: &mut egui::Ui, record: &Record) {
    ui.add_space(12.0);
    ui.label(design::heading(
        if record.recovered_local_backup && recovered_locally(record) {
            "Local backup recovered"
        } else if record.recovered_local_backup {
            "Local backup recovery needs attention"
        } else if recovered_locally(record) {
            "Kept locally"
        } else if record.kept_local {
            "Local recovery incomplete"
        } else if record.upload_removed {
            "Cloud upload removed"
        } else if record.complete {
            "Move completed"
        } else if record.stopped {
            "Transfer stopped"
        } else {
            "Transfer needs attention"
        },
        16.0,
    ));
    if !record.complete {
        ui.label(format!("Last saved step: {}", record.stage));
    }
    if record.kept_local {
        ui.label(if record.recovered_local_backup && !recovered_locally(record) {
            "Local backup recovery did not finish. Check status, then retry local backup recovery."
        } else if recovered_locally(record) {
            "Local recovery completed. Check status for the machine's current state."
        } else {
            "The cloud move was abandoned, but local recovery did not finish. Check status, then retry Keep running locally."
        });
        if record.can_remove_upload() {
            design::note(ui, "The saved cloud upload remains available for removal.");
        }
    } else if record.upload_removed {
        ui.label("The local saved execution was kept. Choose Keep running locally to resume it and restore its app addresses.");
    } else if record.stopped {
        ui.label("Saved resources are retained. Check status before continuing or removing the cloud upload.");
    }
    if let Some(id) = &record.machine_id {
        design::property(ui, "Cloud machine", id);
    }
    if let Some(id) = &record.checkpoint_id {
        design::property(ui, "Saved checkpoint", id);
    }
    if let Some(error) = &record.error {
        let title = if record.kept_local {
            "Local recovery needs attention."
        } else if record.complete {
            "The machine reached cloud readiness, but its transfer record could not be saved."
        } else {
            "Transfer did not finish."
        };
        ui.push_id("saved-transfer-error", |ui| {
            design::error_notice(ui, title, error)
        });
    }
}
fn draw_recovery(ui: &mut egui::Ui, recovery: &Recovery) {
    ui.add_space(12.0);
    ui.label(design::heading("Current status", 16.0));
    design::card(ui.ctx()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        design::property(ui, "Local machine", &recovery.local);
        design::property(ui, "Cloud machine", &recovery.cloud);
        design::property(ui, "Cloud checkpoint", &recovery.checkpoint);
        ui.add_space(8.0);
        ui.label(&recovery.detail);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_backup_recovery_requires_review_and_an_explicit_click() {
        let record: Record = serde_json::from_value(serde_json::json!({
            "id":"move-owned", "plan": {
                "runtime":{"executable":"unused-cli","state_dir":null},
                "source":{"name":"dev","created_at":42,"pid":17,"state":"running","cpus":1,"memory_mib":512,"branchable":false,"mounts":0,"image":null},
                "account":"team","account_label":"Team","endpoint":"https://unused.invalid","cloud_name":"dev","outbound":false
            },"stage":"Running in cloud","checkpoint_file":null,"checkpoint_id":"ckpt-owned","machine_id":"mach-owned","complete":true,"error":null
        })).unwrap();
        let ctx = egui::Context::default();
        let mut confirm = false;
        let frame = |confirm: &mut bool, enabled, events| {
            let mut action = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 480.0),
                    )),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        ui.set_max_width(480.0);
                        action = backup_recovery_controls(ui, &record, confirm, enabled);
                    });
                },
            );
            output.textures_delta.clear();
            fn texts(shape: &egui::Shape, rows: &mut Vec<(String, egui::Pos2)>) {
                match shape {
                    egui::Shape::Text(s) => {
                        rows.push((s.galley.job.text.clone(), s.pos + s.galley.size() / 2.0))
                    }
                    egui::Shape::Vec(shapes) => {
                        for s in shapes {
                            texts(s, rows)
                        }
                    }
                    _ => {}
                }
            }
            let mut rows = vec![];
            for shape in output.shapes {
                texts(&shape.shape, &mut rows);
            }
            (action, rows)
        };
        let click = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let (_, rows) = frame(&mut confirm, true, vec![]);
        let initial = rows
            .iter()
            .find(|(text, _)| text == "Recover local backup")
            .unwrap()
            .1;
        assert!(frame(&mut confirm, true, click(initial)).0.is_none());
        assert!(confirm);
        let (_, rows) = frame(&mut confirm, true, vec![]);
        assert!(
            rows.iter()
                .any(|(text, _)| text.contains("Changes made later in cloud are not included"))
        );
        let recover = rows
            .iter()
            .find(|(text, _)| text == "Recover local backup")
            .unwrap()
            .1;
        assert!(frame(&mut confirm, false, click(recover)).0.is_none());
        assert!(confirm);
        // Publish the enabled hit-test region before the next input frame.
        frame(&mut confirm, true, vec![]);
        let (action, _) = frame(&mut confirm, true, click(recover));
        assert!(matches!(action,Some(Action::RecoverLocalBackup(id)) if id=="move-owned"));
        assert!(!confirm);
    }

    #[test]
    fn signed_out_local_status_is_clickable_and_failed_recovery_is_not_shown_as_complete() {
        let mut record: Record = serde_json::from_value(serde_json::json!({
            "id":"move-owned", "plan": {
                "runtime":{"executable":"unused-cli","state_dir":null},
                "source":{"name":"dev","created_at":42,"pid":17,"state":"running","cpus":1,"memory_mib":512,"branchable":false,"mounts":0,"image":null},
                "account":"team","account_label":"Team","endpoint":"https://unused.invalid",
                "cloud_name":"dev","outbound":false
            },
            "stage":"Resuming locally","checkpoint_file":null,"checkpoint_id":null,
            "machine_id":null,"complete":false,"kept_local":true,"error":"Resume failed"
        })).unwrap();
        let ctx = egui::Context::default();
        let frame = |record: &Record, pending, events| {
            let mut button = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 640.0),
                    )),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        ui.set_max_width(480.0);
                        let mut plan = record.plan.clone();
                        draw_plan(ui, &mut plan, true, false, plan_explanation(Some(record)));
                        draw_record(ui, record);
                        button = Some(check_status_button(ui, record, pending, false));
                    });
                },
            );
            output.textures_delta.clear();
            (output, button.unwrap())
        };
        let (output, button) = frame(&record, false, vec![]);
        assert!(button.enabled());
        assert!(
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 640.0))
                .contains_rect(button.rect)
        );
        fn text(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(s) => out.push(s.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        text(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut labels = vec![];
        for shape in &output.shapes {
            text(&shape.shape, &mut labels);
        }
        assert!(labels.iter().any(|s| s == "Local recovery incomplete"));
        assert!(!labels.iter().any(|s| s == "Kept locally"));
        let pos = button.rect.center();
        let events = vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        assert!(frame(&record, false, events).1.clicked());
        assert!(!frame(&record, true, vec![]).1.enabled());
        record.stage = "Running locally".into();
        assert!(View::from_saved(Some(record.clone())).open);
        assert!(!recovered_locally(&record));
        record.error = None;
        assert!(!View::from_saved(Some(record.clone())).open);
        record.kept_local = false;
        record.stage = "Pausing local execution".into();
        assert!(frame(&record, false, vec![]).1.enabled());
        assert!(!plan_explanation(Some(&record)).contains("Keep the local copy paused"));
        record.stage = "Restoring in cloud".into();
        assert!(!frame(&record, false, vec![]).1.enabled());
    }
}
