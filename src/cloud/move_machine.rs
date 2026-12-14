mod cleanup;
mod keep_local;
mod local_backup;
mod ports;
mod recovery;

use super::*;
use crate::machine_transfer::{self as transfer, Journal, Plan, Record};

impl Backend {
    fn wait_move_ready(&mut self, record: &Record) -> Result<()> {
        let id = record
            .machine_id
            .as_deref()
            .ok_or("Missing cloud machine ID.")?;
        let client = self.transfer_client(&record.plan)?;
        let deadline = Instant::now() + Duration::from_secs(600);
        loop {
            // The SDK's general readiness fallback can exec and auto-start.
            // Transfers only observe; starting or resuming requires a receipt.
            let machine = client.machine(id).map_err(cloud_error)?;
            if machine.id != id {
                return Err("Cloud returned a different machine while checking readiness.".into());
            }
            require_move_idle_pause(machine.idle_action.as_deref())?;
            match machine.state.as_str() {
                "started" | "running" if machine.ready == Some(true) => return Ok(()),
                "started" | "running" | "creating" | "starting" => {},
                "paused" | "pausing" => return Err("Cloud paused before the move finished. Check transfer status, then continue to resume its saved execution.".into()),
                _ => return Err(format!("Cloud entered {} before the move finished. Check transfer status before continuing.", machine.state)),
            }
            if Instant::now() >= deadline {
                return Err("Cloud did not become ready before the transfer deadline. Check transfer status before continuing.".into());
            }
            thread::sleep(Duration::from_millis(500));
        }
    }
    fn verify_move_execution(&mut self, record: &Record) -> Result<()> {
        let expected = record.boot_id.as_deref().ok_or("This older transfer has no saved guest identity; preserved execution cannot be verified.")?;
        let checkpoint = record
            .checkpoint_id
            .as_deref()
            .ok_or("Missing checkpoint ID.")?;
        let key = record
            .restore_request_id
            .as_deref()
            .ok_or("Missing restore recovery key.")?;
        let observed = self
            .transfer_client(&record.plan)?
            .checkpoint_execution(checkpoint, key)
            .map_err(cloud_error)?;
        require_move_idle_pause(observed.idle_action.as_deref())?;
        if Some(&observed.machine_id) != record.machine_id.as_ref() {
            return Err("Cloud returned a different machine during execution verification.".into());
        }
        if transfer::parse_boot_id(observed.boot_id.as_bytes())?
            != transfer::parse_boot_id(expected.as_bytes())?
        {
            return Err("The cloud machine has a different guest boot identity. The saved execution was not preserved; both copies and app addresses have been kept for inspection.".into());
        }
        Ok(())
    }
    fn start_move_execution(&mut self, record: &Record) -> Result<()> {
        self.continue_move_execution(record, None)
    }
    fn resume_move_execution(&mut self, record: &Record, checkpoint: &str) -> Result<()> {
        self.continue_move_execution(record, Some(checkpoint))
    }
    fn continue_move_execution(
        &mut self,
        record: &Record,
        paused_checkpoint: Option<&str>,
    ) -> Result<()> {
        let checkpoint = record
            .checkpoint_id
            .as_deref()
            .ok_or("Missing checkpoint ID.")?;
        let request = record.restore_request_id.as_deref().ok_or("This older transfer has no restore recovery key; it cannot be started safely by recovery.")?;
        let id = record
            .machine_id
            .as_deref()
            .ok_or("Missing cloud machine ID.")?;
        let client = self.transfer_client(&record.plan)?;
        let machine = match paused_checkpoint {
            Some(saved) => client.resume_checkpoint_restore(checkpoint, request, saved),
            None => client.start_checkpoint_restore(checkpoint, request),
        }
        .map_err(cloud_error)?;
        if machine.id != id {
            return Err(
                "Cloud returned a different machine after starting the saved execution.".into(),
            );
        }
        require_move_idle_pause(machine.idle_action.as_deref())
    }
    pub(super) fn transfer_client(&mut self, plan: &Plan) -> Result<smol_cloud::blocking::Client> {
        if self.endpoint != plan.endpoint {
            return Err("The cloud endpoint changed. Review the move again.".into());
        }
        let credentials = match &self.cli {
            Some(cli) => cli.clone(),
            None => Credentials::new(self.endpoint.clone(), self.token(false)?),
        };
        smol_cloud::blocking::Client::new(credentials)
            .and_then(|c| c.with_tenant(&plan.account))
            .map_err(cloud_error)
    }
    pub(super) fn prepare_move(
        &mut self,
        runtime: crate::runtime::Runtime,
        name: String,
        tenant: Option<String>,
    ) -> Result<Event> {
        let identity: Identity =
            decode(&self.request(Method::GET, "/v1/me", tenant.as_deref(), None)?)?;
        if tenant.is_some() && tenant != identity.tenant_id {
            return Err("Cloud returned a different destination account.".into());
        }
        if !identity.allows("machine:create")
            || !identity.allows("machine:read")
            || !identity.allows("machine:exec")
        {
            return Err("This account does not allow machine transfers.".into());
        }
        require_move_protocol(&identity)?;
        transfer::retained::check_local_start_in(
            &self.transfer_root,
            &runtime,
            &name,
            &std::sync::atomic::AtomicBool::new(false),
        )?;
        let account = identity
            .tenant_id
            .clone()
            .ok_or("This sign-in has no destination account.")?;
        transfer::check_cli(&runtime, &name)?;
        let source = transfer::source(&runtime, &name)?;
        let plan = Plan {
            runtime,
            source,
            account,
            account_label: identity.label().into(),
            endpoint: self.endpoint.clone(),
            cloud_name: name,
            outbound: false,
        };
        self.check_move_destination(&plan, &smol_cloud::blocking::StreamCancel::new())?;
        Ok(Event::MovePrepared(Box::new(plan)))
    }

    fn check_move_destination(
        &mut self,
        plan: &Plan,
        cancel: &smol_cloud::blocking::StreamCancel,
    ) -> Result<transfer::CheckpointRequirements> {
        if cancel.is_cancelled() {
            return Err("Move stopped. Local work has not been paused.".into());
        }
        if transfer::source(&plan.runtime, &plan.source.name)? != plan.source {
            return Err("The source machine changed after review. Review the move again.".into());
        }
        let requirements = transfer::checkpoint_requirements(&plan.runtime, &plan.source)?;
        self.transfer_client(plan)?
            .check_checkpoint_format_cancellable(&requirements.cloud(), cancel)
            .map_err(|error| {
                let reason = match error.status() {
                    Some(404 | 405 | 501) => "This cloud service does not support checking environment transfers yet. Try again after the cloud service is updated.".to_owned(),
                    // The cloud explains a refusal in its own words: transfers switched off
                    // during an update, or no worker that can read this machine.
                    Some(503) => format!("Smol Cloud cannot accept this move right now: {}.", refusal(error.message())),
                    _ => "Cloud could not confirm it can restore this environment.".to_owned(),
                };
                format!("{reason} Local work has not been paused.\n{}", cloud_error(error))
            })?;
        if cancel.is_cancelled() {
            return Err("Move stopped. Local work has not been paused.".into());
        }
        if transfer::checkpoint_requirements(&plan.runtime, &plan.source)? != requirements {
            return Err(
                "The source machine changed during the compatibility check. Review the move again."
                    .into(),
            );
        }
        Ok(requirements)
    }
    #[cfg(all(test, unix))]
    pub(super) fn move_machine(
        &mut self,
        plan: Plan,
        report: &mut dyn FnMut(String),
    ) -> Result<Event> {
        self.move_machine_cancellable(
            plan,
            report,
            &mut |_, _| {},
            &smol_cloud::blocking::StreamCancel::new(),
        )
    }
    pub(super) fn move_machine_cancellable(
        &mut self,
        plan: Plan,
        report: &mut dyn FnMut(String),
        upload_progress: &mut dyn FnMut(u64, u64),
        cancel: &smol_cloud::blocking::StreamCancel,
    ) -> Result<Event> {
        transfer::validate_name(&plan.cloud_name)?;
        plan.source.cloud_ports()?;
        transfer::retained::check_local_start_in(
            &self.transfer_root,
            &plan.runtime,
            &plan.source.name,
            &std::sync::atomic::AtomicBool::new(false),
        )?;
        let identity: Identity =
            decode(&self.request(Method::GET, "/v1/me", Some(&plan.account), None)?)?;
        if identity.tenant_id.as_deref() != Some(&plan.account)
            || !identity.allows("machine:create")
            || !identity.allows("machine:read")
            || !identity.allows("machine:exec")
        {
            return Err("Destination account access changed. Review the move again.".into());
        }
        require_move_protocol(&identity)?;
        let requirements = self.check_move_destination(&plan, cancel)?;
        if self
            .transfer_client(&plan)?
            .machines()
            .map_err(cloud_error)?
            .iter()
            .any(|m| m.name.as_deref() == Some(&plan.cloud_name))
        {
            return Err(
                "A machine with this cloud name already exists. Choose another name.".into(),
            );
        }
        let mut record = Record::new(plan);
        let journal = Journal::create_in(self.transfer_root.clone(), &mut record)?;
        self.announce_transfer(
            transfer::TransferRecord::ToCloud(Box::new(record.clone())),
            "Preparing move to cloud",
        );
        let result = self.move_stages(
            &mut record,
            &journal,
            report,
            upload_progress,
            cancel,
            &requirements,
        );
        if let Err(error) = result {
            record.error = Some(error);
            if let Err(save) = journal.save(&record) {
                record.error = Some(format!(
                    "{}\nCould not save the final transfer result: {save}",
                    record.error.as_deref().unwrap()
                ));
            }
        }
        Ok(Event::MoveFinished(Box::new(record)))
    }
    fn release_rejected_pause_apps(&self, record: &Record) -> Result<()> {
        if record.plan.source.pid.is_none_or(|pid| pid == 0) {
            return Err("The original running process could not be verified.".into());
        }
        let boot = transfer::execution_identity(&record.plan)?;
        if record.boot_id.as_deref() != Some(boot.as_str()) {
            return Err("The guest execution changed during the move.".into());
        }
        // Exec never starts/resumes a VM. Recheck its profile after the guest
        // read as well, then let the route observer validate the current port.
        if transfer::source(&record.plan.runtime, &record.plan.source.name)? != record.plan.source {
            return Err("The source machine changed during recovery.".into());
        }
        let source = crate::app_routes::Resource::local(
            &record.plan.runtime,
            &record.plan.source.name,
            record.plan.source.created_at,
        )?;
        self.apps()?.release(&source, &record.id)
    }

    fn move_stages(
        &mut self,
        record: &mut Record,
        journal: &Journal,
        report: &mut dyn FnMut(String),
        upload_progress: &mut dyn FnMut(u64, u64),
        cancel: &smol_cloud::blocking::StreamCancel,
        requirements: &transfer::CheckpointRequirements,
    ) -> Result<()> {
        if stop_requested(record, journal, cancel)? {
            return Ok(());
        }
        record.boot_id = Some(transfer::execution_identity(&record.plan)?);
        if stop_requested(record, journal, cancel)? {
            return Ok(());
        }
        if transfer::checkpoint_requirements(&record.plan.runtime, &record.plan.source)?
            != *requirements
        {
            return Err("The source machine changed before pausing. Review the move again.".into());
        }
        journal.save(record)?;
        stage(record, journal, report, "Pausing local execution")?;
        if stop_requested(record, journal, cancel)? {
            return Ok(());
        }
        self.hold_move_apps(record)?;
        let path = match transfer::pause(&record.plan) {
            Ok(path) => path,
            Err(error) => {
                // No cloud allocation or restore has been attempted. A pause
                // rejection must not strand apps on the unchanged running VM,
                // but a lost reply may also mean that pause actually succeeded.
                return Err(match self.release_rejected_pause_apps(record) {
                    Ok(()) => error,
                    Err(recovery) => {
                        format!("{error}\nLocal app addresses remain suspended: {recovery}")
                    }
                });
            }
        };
        record.checkpoint_file = Some(path.clone());
        journal.save(record)?;
        if stop_requested(record, journal, cancel)? {
            return Ok(());
        }
        stage(record, journal, report, "Allocating cloud checkpoint")?;
        let upload = self
            .transfer_client(&record.plan)?
            .begin_checkpoint_upload(
                &path,
                transfer::registry_image(record.plan.source.image.as_deref()),
            )
            .map_err(cloud_error)?;
        record.checkpoint_id = Some(upload.checkpoint.id.clone());
        // Never send file data until the allocation ID has reached disk.
        stage(record, journal, report, "Uploading saved execution")?;
        let mut last_progress = None;
        let upload_result = self
            .transfer_client(&record.plan)?
            .send_checkpoint_upload_cancellable(
                &path,
                &upload,
                &mut |bytes, total| {
                    // The SDK samples at 250 ms; unchanged observations should
                    // not wake the desktop or accumulate redundant UI events.
                    if last_progress != Some((bytes, total)) {
                        last_progress = Some((bytes, total));
                        upload_progress(bytes, total);
                    }
                },
                cancel,
            );
        if stop_requested(record, journal, cancel)? {
            return Ok(());
        }
        upload_result.map_err(cloud_error)?;
        stage(record, journal, report, "Validating cloud checkpoint")?;
        self.transfer_client(&record.plan)?
            .complete_checkpoint_upload(&upload.checkpoint.id)
            .map_err(cloud_error)?;
        if stop_requested(record, journal, cancel)? {
            return Ok(());
        }
        stage_restore(record, journal, report)?;
        let machine = restore(
            &self.transfer_client(&record.plan)?,
            record,
            journal,
            &upload.checkpoint.id,
        )?;
        record.machine_id = Some(machine.id.clone());
        // Save ownership before any port mutation, including its progress event.
        journal.save(record)?;
        require_move_idle_pause(machine.idle_action.as_deref())?;
        if stop_requested(record, journal, cancel)? {
            return Ok(());
        }
        self.configure_move_ports(record, journal, report)?;
        stage(record, journal, report, "Starting cloud machine")?;
        if stop_requested(record, journal, cancel)? {
            return Ok(());
        }
        transfer::ensure_paused(&record.plan, &path)?;
        self.start_move_execution(record)?;
        self.wait_move_ready(record)?;
        stage(record, journal, report, "Verifying saved execution")?;
        self.verify_move_execution(record)?;
        self.capture_move_app(record)?;
        transfer::ensure_paused(&record.plan, &path)?;
        self.finish_move_apps(record)?;
        record.complete = true;
        stage(record, journal, report, "Running in cloud")?;
        Ok(())
    }
}
fn require_move_idle_pause(action: Option<&str>) -> Result<()> {
    if action != Some("pause") {
        return Err("Cloud has not confirmed that this machine will save its memory when it idles. The transfer remains incomplete; its saved execution and app addresses have been kept.".into());
    }
    Ok(())
}

fn stage_restore(
    record: &mut Record,
    journal: &Journal,
    report: &mut dyn FnMut(String),
) -> Result<()> {
    if record.restore_request_id.is_none() {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| "Cannot allocate a restore recovery key.")?;
        record.restore_request_id = Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect());
    }
    stage(record, journal, report, "Restoring in cloud")
}

/// Restore `checkpoint` under the move's recovery key. A restore the cloud
/// refused and holds no receipt for created nothing, so the move returns to
/// its validated checkpoint, where it can be kept local or continued.
pub(super) fn restore(
    client: &smol_cloud::blocking::Client,
    record: &mut Record,
    journal: &Journal,
    checkpoint: &str,
) -> Result<smol_cloud::types::Machine> {
    let key = record
        .restore_request_id
        .clone()
        .ok_or("Missing restore recovery key.")?;
    let network = smol_cloud::types::Network {
        mode: Some(
            if record.plan.outbound {
                "open"
            } else {
                "blocked"
            }
            .into(),
        ),
        hosts: Vec::new(),
        cidrs: Vec::new(),
    };
    client
        .restore_checkpoint_tracked_with_idle_action(
            checkpoint,
            &record.plan.cloud_name,
            &network,
            &key,
            smol_cloud::types::IdleAction::Pause,
        )
        .or_else(|error| {
            if matches!(error.status(), Some(400 | 402 | 403 | 404 | 422))
                && client
                    .checkpoint_restore(checkpoint, &key)
                    .is_err_and(|lookup| lookup.status() == Some(404))
            {
                record.restore_request_id = None;
                record.stage = "Validating cloud checkpoint".into();
                journal.save(record)?;
            }
            Err(restore_error(error))
        })
}

fn stop_requested(
    record: &mut Record,
    journal: &Journal,
    cancel: &smol_cloud::blocking::StreamCancel,
) -> Result<bool> {
    if !cancel.is_cancelled() {
        return Ok(false);
    }
    record.stopped = true;
    journal.save(record)?;
    Ok(true)
}
fn stage(
    record: &mut Record,
    journal: &Journal,
    report: &mut dyn FnMut(String),
    name: &str,
) -> Result<()> {
    record.stage = name.into();
    journal.save(record)?;
    report(name.into());
    Ok(())
}

fn require_move_protocol(identity: &Identity) -> Result<()> {
    if identity.checkpoint_restore_version != 1 {
        return Err("This cloud deployment does not support this version of saved-execution transfers. The local machine has not been paused.".into());
    }
    Ok(())
}

/// The cloud's one-line reason for a refusal, bounded for display.
fn refusal(message: &str) -> String {
    let line: String = message.split_whitespace().collect::<Vec<_>>().join(" ");
    // The client prefixes the request and status line; keep the cloud's sentence.
    let line = line
        .split_once('→')
        .and_then(|(_, status)| status.split_once(": "))
        .map_or(line.as_str(), |(_, sentence)| sentence)
        .trim_end_matches('.');
    line.chars().take(240).collect()
}

/// The restore request is a control-plane call, not an object-store one, so its refusal (such
/// as the account's machine limit) carries the cloud's own reason and no presigned URL.
fn restore_error(error: smol_cloud::Error) -> String {
    match error.status() {
        Some(422) => format!(
            "Smol Cloud refused to restore this machine: {}.\n{}",
            refusal(error.message()),
            cloud_error(error)
        ),
        _ => cloud_error(error),
    }
}

pub(super) fn cloud_error(error: smol_cloud::Error) -> String {
    // Object-store errors can contain presigned URLs; do not persist them or
    // expose them through the desktop event stream.
    match error.status() {
        Some(status) => format!("{} ({})", status_error(status), error.kind().code()),
        None => format!(
            "Cloud transfer failed ({}). Check the destination account and connection before continuing.",
            error.kind().code()
        ),
    }
}

#[cfg(all(test, unix))]
mod tests;
