use super::*;
use crate::{app_routes::Resource, model::Operation, runtime::capture};
use std::sync::atomic::AtomicBool;

impl Backend {
    /// A later return or move may hold newer work than this earlier copy.
    pub(super) fn check_backup_history(&self, record: &Record) -> Result<()> {
        let id = record
            .machine_id
            .as_deref()
            .ok_or("Missing cloud machine identity.")?;
        if let Some(later) = transfer::retained::cloud_sources(
            &self.transfer_root,
            &record.plan.endpoint,
            Some(&record.plan.account),
            id,
        )?
        .first()
        {
            return Err(format!(
                "This environment already has return transfer {} to {}. Open that transfer to recover its latest work instead of this earlier backup.",
                later.id, later.plan.local_name
            ));
        }
        if let Some(later) = transfer::retained::local_sources(
            &self.transfer_root,
            &record.plan.runtime,
            &record.plan.source.name,
        )?
        .iter()
        .find(|other| {
            other.id != record.id && other.plan.source.created_at == record.plan.source.created_at
        }) {
            return Err(format!(
                "Another move ({}) owns this local environment. Open that transfer before recovering an earlier copy.",
                later.id
            ));
        }
        Ok(())
    }

    fn verify_missing_backup_destination(&mut self, record: &Record) -> Result<()> {
        if record.kept_local || !record.has_local_backup() {
            return Err("Only a move that reached the cloud with its original saved execution can recover a local backup. Check this transfer's status first.".into());
        }
        if self.endpoint != record.plan.endpoint {
            return Err(
                "Connect the original cloud endpoint before recovering this backup.".into(),
            );
        }
        let identity: Identity =
            decode(&self.request(Method::GET, "/v1/me", Some(&record.plan.account), None)?)?;
        if identity.tenant_id.as_deref() != Some(&record.plan.account)
            || !identity.allows("machine:read")
        {
            return Err(
                "Connect the original account with permission to inspect its machines.".into(),
            );
        }
        match self.transfer_client(&record.plan)?.machine(record.machine_id.as_deref().unwrap()) {
            Err(error) if error.status() == Some(404) => {},
            Err(error) => return Err(cloud_error(error)),
            Ok(_) => return Err("The cloud machine still exists. Use Move to this computer to bring back its latest work.".into()),
        }
        self.confirm_backup_destination_deleted(record)?;
        let path = record.checkpoint_file.as_deref().unwrap();
        if !path.is_file() {
            return Err("The original local checkpoint is no longer available.".into());
        }
        transfer::parse_boot_id(record.boot_id.as_deref().unwrap().as_bytes())?;
        transfer::ensure_paused(&record.plan, path)
    }

    pub(super) fn confirm_backup_destination_deleted(&mut self, record: &Record) -> Result<()> {
        let id = record
            .machine_id
            .as_deref()
            .ok_or("Missing cloud machine identity.")?;
        let proof = self.transfer_client(&record.plan)?.deletion_status(id)
            .map_err(|error| format!("Cloud has not confirmed that its execution is gone. Keep the local backup paused and check again. {}", cloud_error(error)))?;
        if proof.machine_id != id {
            return Err("Cloud returned deletion confirmation for a different machine.".into());
        }
        if !proof.execution_gone {
            return Err("The cloud machine is still shutting down. Keep the local backup paused and check again.".into());
        }
        Ok(())
    }

    pub(in crate::cloud) fn recover_local_backup(&mut self, id: &str) -> Result<Event> {
        let (journal, mut record) = Journal::load(self.transfer_root.clone(), id)?;
        self.check_backup_history(&record)?;
        if record.recovered_local_backup {
            if !record.has_local_backup() || !record.kept_local || record.complete {
                return Err(
                    "The saved backup recovery is inconsistent; inspect it before continuing."
                        .into(),
                );
            }
        } else {
            self.verify_missing_backup_destination(&record)?;
            // Save the terminal cloud-abandonment decision before resuming,
            // including when the resume reply is lost.
            record.recovered_local_backup = true;
            record.kept_local = true;
            record.complete = false;
            record.stopped = true;
            record.stage = "Recovering local backup".into();
            record.error = None;
            journal.save(&record)?;
        }
        self.announce_transfer(
            transfer::TransferRecord::ToCloud(Box::new(record.clone())),
            "Recovering local backup",
        );
        if let Err(error) = self.keep_local_stages(&journal, &mut record) {
            record.error = Some(error);
            if let Err(save) = journal.save(&record) {
                record.error = Some(format!(
                    "{}\nCould not save recovery: {save}",
                    record.error.as_deref().unwrap()
                ));
            }
        }
        Ok(Event::MoveFinished(Box::new(record)))
    }

    pub(super) fn hold_backup_apps(&self, record: &Record) -> Result<()> {
        self.apps()?.hold(&backup_cloud(record)?, &record.id)
    }

    pub(super) fn finish_backup_apps(&self, record: &Record, local: &Resource) -> Result<()> {
        self.apps()?
            .hand_off(&backup_cloud(record)?, local, &record.id)
    }

    pub(super) fn activate_backup_apps(&self, record: &Record, local: &Resource) -> Result<()> {
        let ports = self.apps()?.ports(local);
        if ports.is_empty() {
            return Ok(());
        }
        let actual = transfer::source(&record.plan.runtime, &record.plan.source.name)?;
        if actual.created_at != record.plan.source.created_at {
            return Err("The local machine changed before reconnecting its apps.".into());
        }
        let pid = actual
            .pid
            .filter(|pid| *pid > 0)
            .ok_or("The recovered machine has no running process identity.")?;
        let mut apps = self.apps()?;
        for guest in ports {
            let port = actual.port_mappings.iter().find(|p| p.guest == guest && p.protocol.eq_ignore_ascii_case("tcp") && p.host != 0)
                .ok_or("A saved app port is no longer published by the recovered machine. Review its ports before retrying recovery.")?;
            apps.local(local, guest, port.host, pid)?;
        }
        Ok(())
    }
}

fn backup_cloud(record: &Record) -> Result<Resource> {
    Ok(Resource::Cloud {
        endpoint: record.plan.endpoint.clone(),
        account: record.plan.account.clone(),
        id: record
            .machine_id
            .clone()
            .ok_or("Missing original cloud machine identity.")?,
    })
}

pub(super) fn verify_backup_execution(record: &Record) -> Result<()> {
    let expected = record
        .boot_id
        .as_deref()
        .ok_or("Missing original guest identity.")?;
    let bytes = capture(
        &mut record.plan.runtime.command(&Operation::Exec {
            name: record.plan.source.name.clone(),
            command: "cat /proc/sys/kernel/random/boot_id".into(),
        })?,
        Duration::from_secs(20),
        4096,
        &AtomicBool::new(false),
    )?;
    if transfer::parse_boot_id(&bytes)? != transfer::parse_boot_id(expected.as_bytes())? {
        return Err("The local machine has a different guest identity. Its app addresses remain suspended; recovery will not claim this is the original backup.".into());
    }
    Ok(())
}
