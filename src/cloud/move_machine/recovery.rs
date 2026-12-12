use super::*;
use transfer::{Continuation, Recovery};

impl Backend {
    pub(in crate::cloud) fn inspect_move(&mut self, id: &str) -> Result<Event> {
        let (_, record) = Journal::load(self.transfer_root.clone(), id)?;
        self.inspect_move_record(record)
            .map(|state| Event::MoveInspected(Box::new(state)))
    }

    fn inspect_move_record(&mut self, mut record: Record) -> Result<Recovery> {
        if record.can_inspect_locally() {
            if (record.machine_id.is_some()
                || record.restore_request_id.is_some()
                || record.complete)
                && !(record.recovered_local_backup
                    && record.kept_local
                    && !record.complete
                    && record.has_local_backup())
            {
                return Err("This abandoned transfer also records cloud execution. Inspect both copies; this move cannot continue automatically.".into());
            }
            // Read current local state even after a failed resume. A durable
            // abandonment decision alone does not prove that the VM is running.
            let observed = super::keep_local::local_state(&mut record).and_then(|running| {
                if running && record.recovered_local_backup {
                    super::local_backup::verify_backup_execution(&record)?;
                }
                Ok(running)
            });
            let (local, detail) = match observed {
                Ok(running) => (
                    if running { "Running locally" } else { "Paused locally" },
                    if record.recovered_local_backup {
                        "This recovers the local checkpoint from before the cloud move; later cloud changes are not included. Retry local recovery if it still needs attention."
                    } else if record.kept_local {
                        "This cloud move was abandoned and cannot continue in cloud. Use Keep running locally if local recovery still needs attention."
                    } else {
                        "Cloud restore was not attempted. Keep running locally abandons this move and restores the original machine's app addresses."
                    }.to_string(),
                ),
                Err(error) => ("Needs inspection", error),
            };
            return Ok(Recovery {
                local: local.into(),
                cloud: if record.recovered_local_backup {
                    "Cloud execution was confirmed gone before recovery"
                } else {
                    "Restore was not attempted"
                }
                .into(),
                checkpoint: if record.upload_removed {
                    "Removed"
                } else if record.checkpoint_id.is_some() {
                    "Previously allocated; not checked offline"
                } else {
                    "Not allocated"
                }
                .into(),
                record,
                continuation: None,
                can_recover_local_backup: false,
                detail,
            });
        }
        if self.endpoint != record.plan.endpoint {
            return Err(
                "Sign in at the original cloud endpoint before recovering this transfer.".into(),
            );
        }
        let identity: Identity =
            decode(&self.request(Method::GET, "/v1/me", Some(&record.plan.account), None)?)?;
        if identity.tenant_id.as_deref() != Some(&record.plan.account)
            || !identity.allows("machine:read")
        {
            return Err("This sign-in cannot inspect the transfer's original account.".into());
        }
        let local = record.checkpoint_file.as_deref()
            .ok_or_else(|| "No local checkpoint path was recorded; inspect the local machine before continuing.".to_string())
            .and_then(|path| transfer::ensure_paused(&record.plan, path));
        let client = self.transfer_client(&record.plan)?;
        let receipt = if !record.complete
            && let (Some(checkpoint), Some(key)) =
                (&record.checkpoint_id, &record.restore_request_id)
        {
            match client.checkpoint_restore(checkpoint, key) {
                Ok(receipt) => {
                    if record
                        .machine_id
                        .as_ref()
                        .is_some_and(|id| *id != receipt.machine_id)
                    {
                        return Err(
                            "The restore receipt identifies a different cloud machine.".into()
                        );
                    }
                    if record.machine_id.is_none() {
                        record.machine_id = Some(receipt.machine_id.clone());
                        // Persist the recovered identity before presenting or performing
                        // any continuation; a later crash must not lose ownership again.
                        Journal::load(self.transfer_root.clone(), &record.id)?
                            .0
                            .save(&record)?;
                    }
                    Some(receipt)
                }
                Err(e) if e.status() == Some(404) => None,
                Err(e) => return Err(cloud_error(e)),
            }
        } else {
            None
        };
        let machine = if let Some(id) = &record.machine_id {
            match client.machine(id) {
                Ok(machine) if machine.id == *id => Some(machine),
                Ok(_) => return Err("Cloud returned a different machine identity.".into()),
                Err(e) if e.status() == Some(404) => None,
                Err(e) => return Err(cloud_error(e)),
            }
        } else {
            None
        };
        let checkpoint = if let Some(id) = &record.checkpoint_id {
            match client.get_checkpoint(id) {
                Ok(checkpoint) if checkpoint.id == *id => Some(checkpoint),
                Ok(_) => return Err("Cloud returned a different checkpoint identity.".into()),
                Err(e) if e.status() == Some(404) => None,
                Err(e) => return Err(cloud_error(e)),
            }
        } else {
            None
        };
        let (mut continuation, mut detail) = if record.upload_removed {
            (
                None,
                "The cloud upload was removed; the local saved execution was kept.".into(),
            )
        } else if record.complete {
            (None, "This transfer already completed; use the machine's normal controls for later lifecycle changes.".to_string())
        } else if let Some(machine) = &machine {
            match machine.state.as_str() {
                "paused" | "error" if receipt.as_ref().and_then(|r| r.paused_checkpoint_id.as_ref()).is_some() => (Some(Continuation::Resume { checkpoint_id: receipt.as_ref().unwrap().paused_checkpoint_id.clone().unwrap() }), "Continue by resuming the cloud machine's current saved execution, then verifying it before reconnecting app addresses.".into()),
                "stopped" | "error" if receipt.as_ref().is_some_and(|r| r.pending_checkpoint_id == record.checkpoint_id) => (Some(Continuation::Start), "Continue by starting the restored cloud machine from its saved execution; no second machine will be created.".into()),
                "stopped" | "error" => (None, "Cloud has not confirmed that this machine still holds the saved execution. It will not be started as a fresh machine; check again or inspect it in Machines.".into()),
                _ if record.restore_request_id.is_some() && receipt.is_none() => (None, "Cloud has not confirmed the restore receipt yet. Check again; recovery will not create another machine or resume the local source.".into()),
                "started" | "starting" | "creating" => (Some(Continuation::Observe), "Continue by checking readiness of the recorded cloud machine; its start request will not be repeated.".into()),
                _ => (None, "The cloud machine is changing state or needs a different lifecycle action; check again or inspect it in Machines.".into()),
            }
        } else if record.machine_id.is_some() {
            (None, "The recorded cloud machine no longer exists; recovery will not replace it automatically.".into())
        } else if matches!(
            record.stage.as_str(),
            "Uploading saved execution" | "Validating cloud checkpoint"
        ) && checkpoint.as_ref().is_some_and(|c| c.status == "available")
        {
            (Some(Continuation::Restore), "The checkpoint is available and no restore was attempted; continue by creating and starting the cloud machine.".into())
        } else if record.stage == "Restoring in cloud" {
            (None, if record.restore_request_id.is_some() {
                "Cloud has not confirmed the restore receipt yet. Check again; the original request may still finish, so recovery will not create another machine or resume the local source."
            } else {
                "The restore reply was lost before its machine ID was saved, and this older transfer has no recovery key. Recovery cannot safely identify its machine."
            }.into())
        } else {
            (None, "The upload or pause did not reach a recoverable step; the saved IDs remain available for inspection and cleanup.".into())
        };
        if let Err(error) = &local {
            continuation = None;
            detail = error.clone();
        } else if !record.complete && record.boot_id.is_none() {
            continuation = None;
            detail = "This older transfer has no saved guest identity. Preserved execution cannot be verified; inspect both copies before continuing.".into();
        } else if !identity.allows("machine:create") || !identity.allows("machine:exec") {
            continuation = None;
            detail = "This account allows inspection but not continuing a transfer.".into();
        }
        if continuation.is_some()
            && let Some(machine) = &machine
            && let Err(error) = require_move_idle_pause(machine.idle_action.as_deref())
        {
            continuation = None;
            detail = error;
        }
        let ports = record.plan.source.cloud_ports()?;
        if !record.complete
            && !ports.is_empty()
            && let Some(machine) = &machine
            && (record.ports_configured || !machine.ports.is_empty())
            && !super::ports::same_ports(machine, &ports)
        {
            continuation = None;
            detail = "The cloud machine's app ports changed. Inspect its configuration before continuing the transfer.".into();
        }
        let mut can_recover_local_backup = false;
        if record.complete
            && record.has_local_backup()
            && machine.is_none()
            && local.is_ok()
            && record.checkpoint_file.as_ref().is_some_and(|p| p.is_file())
            && record
                .boot_id
                .as_deref()
                .is_some_and(|id| transfer::parse_boot_id(id.as_bytes()).is_ok())
        {
            match self
                .check_backup_history(&record)
                .and_then(|()| self.confirm_backup_destination_deleted(&record))
            {
                Ok(()) => {
                    can_recover_local_backup = true;
                    detail = "The cloud execution is confirmed gone. You can recover the original local checkpoint; changes made later in cloud will not be included.".into();
                }
                Err(error) => detail = error,
            }
        }
        Ok(Recovery {
            local: if local.is_ok() {
                "Paused at the saved checkpoint"
            } else {
                "Needs inspection"
            }
            .into(),
            cloud: machine
                .as_ref()
                .map(|m| m.state.clone())
                .unwrap_or_else(|| {
                    if record.machine_id.is_some() {
                        "Not found"
                    } else {
                        "No ID recorded"
                    }
                    .into()
                }),
            checkpoint: checkpoint
                .as_ref()
                .map(|c| c.status.clone())
                .unwrap_or_else(|| {
                    if record.checkpoint_id.is_some() {
                        "Not found"
                    } else {
                        "No ID recorded"
                    }
                    .into()
                }),
            record,
            continuation,
            can_recover_local_backup,
            detail,
        })
    }

    pub(in crate::cloud) fn continue_move(
        &mut self,
        id: &str,
        report: &mut dyn FnMut(String),
    ) -> Result<Event> {
        // The UI supplies only a journal ID. Re-read durable ownership and
        // current account, source and cloud state; never trust stale UI advice.
        let (journal, record) = Journal::load(self.transfer_root.clone(), id)?;
        let recovery = self.inspect_move_record(record)?;
        let Some(continuation) = recovery.continuation else {
            return Ok(Event::MoveInspected(Box::new(recovery)));
        };
        let mut record = recovery.record;
        record.error = None;
        record.stopped = false;
        self.announce_transfer(
            transfer::TransferRecord::ToCloud(Box::new(record.clone())),
            "Checking cloud recovery",
        );
        let result = self.continue_move_stages(&mut record, &journal, continuation, report);
        if let Err(error) = result {
            record.error = Some(error);
            if let Err(save) = journal.save(&record) {
                record.error = Some(format!(
                    "{}\nCould not save the recovery result: {save}",
                    record.error.as_deref().unwrap()
                ));
            }
        }
        Ok(Event::MoveFinished(Box::new(record)))
    }

    fn continue_move_stages(
        &mut self,
        record: &mut Record,
        journal: &Journal,
        continuation: Continuation,
        report: &mut dyn FnMut(String),
    ) -> Result<()> {
        let path = record
            .checkpoint_file
            .clone()
            .ok_or("Missing local checkpoint path.")?;
        transfer::ensure_paused(&record.plan, &path)?;
        self.hold_move_apps(record)?;
        if continuation == Continuation::Restore {
            let client = self.transfer_client(&record.plan)?;
            if client
                .machines()
                .map_err(cloud_error)?
                .iter()
                .any(|m| m.name.as_deref() == Some(&record.plan.cloud_name))
            {
                return Err(
                    "A cloud machine now uses this name; inspect it before continuing.".into(),
                );
            }
            stage_restore(record, journal, report)?;
            let checkpoint = record
                .checkpoint_id
                .as_deref()
                .ok_or("Missing checkpoint ID.")?;
            let network = smol_cloud::types::Network {
                mode: Some(
                    if record.plan.outbound {
                        "open"
                    } else {
                        "blocked"
                    }
                    .into(),
                ),
                hosts: vec![],
                cidrs: vec![],
            };
            let machine = client
                .restore_checkpoint_tracked_with_idle_action(
                    checkpoint,
                    &record.plan.cloud_name,
                    &network,
                    record
                        .restore_request_id
                        .as_deref()
                        .ok_or("Missing restore recovery key.")?,
                    smol_cloud::types::IdleAction::Pause,
                )
                .map_err(restore_error)?;
            record.machine_id = Some(machine.id);
            journal.save(record)?;
            require_move_idle_pause(machine.idle_action.as_deref())?;
        }
        record
            .machine_id
            .as_ref()
            .ok_or("Missing cloud machine ID.")?;
        journal.save(record)?;
        self.configure_move_ports(record, journal, report)?;
        if continuation != Continuation::Observe {
            stage(
                record,
                journal,
                report,
                if matches!(continuation, Continuation::Resume { .. }) {
                    "Resuming cloud machine"
                } else {
                    "Starting cloud machine"
                },
            )?;
            transfer::ensure_paused(&record.plan, &path)?;
            match continuation {
                Continuation::Resume { checkpoint_id } => {
                    self.resume_move_execution(record, &checkpoint_id)?
                }
                _ => self.start_move_execution(record)?,
            }
        }
        stage(record, journal, report, "Checking cloud readiness")?;
        self.wait_move_ready(record)?;
        stage(record, journal, report, "Verifying saved execution")?;
        self.verify_move_execution(record)?;
        self.capture_move_app(record)?;
        transfer::ensure_paused(&record.plan, &path)?;
        self.finish_move_apps(record)?;
        record.complete = true;
        stage(record, journal, report, "Running in cloud")
    }
}
