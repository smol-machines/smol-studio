//! Saved Linux machine attachments to local Smol volume folders.
use crate::{
    machine_settings::{Folder, FolderMode},
    model::{Machine, Operation},
    runtime::{Payload, Runtime, capture},
};
use serde::Deserialize;
use std::{path::Path, sync::atomic::AtomicBool, time::Duration};

#[derive(Clone, Debug)]
pub struct Target {
    pub name: String,
    pub created_at: u64,
    pub state: String,
    pub mounts: Vec<Mount>,
}

#[derive(Clone, Debug)]
pub struct Mount {
    pub guest: String,
    pub mode: String,
    pub exact: bool,
}

#[derive(Clone, Debug)]
pub struct Attachment {
    pub volume: String,
    pub volume_created: String,
    pub machine: String,
    pub machine_created: u64,
    pub guest: String,
    pub read_only: bool,
}

pub(crate) fn inspect(
    runtime: &Runtime,
    folder: &Path,
    stop: &AtomicBool,
) -> Result<Vec<Target>, String> {
    #[derive(Deserialize)]
    struct Row {
        created_at: u64,
        #[serde(flatten)]
        machine: Machine,
    }
    let bytes = capture(
        &mut runtime.command(&Operation::Refresh)?,
        Duration::from_secs(15),
        8 * 1024 * 1024,
        stop,
    )?;
    let rows: Vec<Row> = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Cannot read local machine attachments: {e}"))?;
    let folder = folder
        .canonicalize()
        .map_err(|e| format!("Cannot resolve the volume directory: {e}"))?;
    let mut targets = Vec::new();
    for Row {
        created_at,
        machine,
    } in rows
    {
        if !machine.visible_machine() {
            continue;
        }
        let folders = machine
            .shared_folders
            .ok_or("The runtime did not report saved machine mounts.")?;
        if machine.mounts != folders.len() {
            return Err("The runtime returned incomplete machine mounts.".into());
        }
        let mounts = folders
            .into_iter()
            .filter(|f| {
                let host = Path::new(&f.host);
                host.starts_with(&folder)
                    || host.canonicalize().is_ok_and(|p| p.starts_with(&folder))
            })
            .map(|f| Mount {
                exact: Path::new(&f.host).canonicalize().is_ok_and(|p| p == folder),
                guest: f.guest,
                mode: f.mode,
            })
            .collect();
        targets.push(Target {
            name: machine.name,
            state: machine.state,
            created_at,
            mounts,
        });
    }
    targets.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(targets)
}

pub(crate) fn set_attachment(
    runtime: &Runtime,
    request: &Attachment,
    attach: bool,
    stop: &AtomicBool,
) -> Result<(), String> {
    let host = crate::volume_files::resolve(&request.volume, &request.volume_created, stop)?;
    let host = host
        .to_str()
        .filter(|p| !p.contains(':'))
        .ok_or("This volume path cannot be used as a shared folder.")?;
    let Payload::Settings(original) =
        runtime.execute(&Operation::ReadSettings(request.machine.clone()), stop)?
    else {
        return Err("Could not verify this machine.".into());
    };
    if !original.editable() || original.created_at != request.machine_created {
        return Err("The machine changed. Refresh the volume and select the machine again.".into());
    }
    let guest = request.guest.trim();
    if !guest.starts_with('/') || guest == "/" {
        return Err("Enter an absolute mount path below the guest root.".into());
    }
    let mut updated = original.clone();
    if attach {
        updated.shared_folders.push(Folder {
            host: host.to_owned(),
            guest: guest.to_owned(),
            mode: if request.read_only {
                FolderMode::ReadOnly
            } else {
                FolderMode::ReadWrite
            },
        });
    } else {
        let index = updated
            .shared_folders
            .iter()
            .position(|f| {
                f.guest == guest
                    && Path::new(&f.host)
                        .canonicalize()
                        .is_ok_and(|p| p == Path::new(host))
            })
            .ok_or("This volume is no longer attached at the selected path.")?;
        updated.shared_folders.remove(index);
    }
    runtime.execute(&Operation::UpdateSettings { original, updated }, stop)?;
    Ok(())
}
