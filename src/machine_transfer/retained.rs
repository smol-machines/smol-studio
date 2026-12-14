//! Ordinary start actions must not revive the retained source of a handoff.
//! Recovery uses the transfer worker, which verifies the other copy first.

use super::*;

fn visit(root: &Path, prefix: &str, mut inspect: impl FnMut(&str) -> Result<()>) -> Result<()> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "Cannot check saved transfers: {error}. Open Transfers before starting this copy."
            ));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if id.starts_with(prefix) {
            if !entry
                .file_type()
                .map_err(|error| error.to_string())?
                .is_dir()
            {
                return Err(format!(
                    "Saved transfer {id} is not a regular folder. Open Transfers before starting this copy."
                ));
            }
            inspect(&id).map_err(|error| format!("Cannot check saved transfer {id}: {error}"))?;
        }
    }
    Ok(())
}

fn same_state(a: &Runtime, b: &Runtime) -> bool {
    if a.state_dir == b.state_dir {
        return true;
    }
    match (&a.state_dir, &b.state_dir) {
        (Some(a), Some(b)) => match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        },
        _ => false,
    }
}

pub(crate) fn check_local_start(runtime: &Runtime, name: &str, cancel: &AtomicBool) -> Result<()> {
    check_local_start_in(
        &crate::preferences::directory()?.join("transfers"),
        runtime,
        name,
        cancel,
    )
}

pub(crate) fn check_local_start_in(
    root: &Path,
    runtime: &Runtime,
    name: &str,
    cancel: &AtomicBool,
) -> Result<()> {
    let candidates = local_sources(root, runtime, name)?;
    if candidates.is_empty() {
        return Ok(());
    }
    check_local_identity(runtime, name, cancel, &candidates)
}

pub(crate) fn local_sources(root: &Path, runtime: &Runtime, name: &str) -> Result<Vec<Record>> {
    let mut candidates = Vec::new();
    visit(root, "move-", |id| {
        let (_, record) = Journal::load(root.to_owned(), id)?;
        if !record.kept_local
            // Without a durable upload/restore receipt this journal cannot
            // start cloud execution. A rejected pause must not prevent later
            // local starts after the user stops the unchanged machine.
            && (record.checkpoint_id.is_some()
                || record.restore_request_id.is_some()
                || record.machine_id.is_some())
            && record.plan.source.name == name
            && same_state(runtime, &record.plan.runtime)
        {
            candidates.push(record);
        }
        Ok(())
    })?;
    Ok(candidates)
}

fn check_local_identity(
    runtime: &Runtime,
    name: &str,
    cancel: &AtomicBool,
    candidates: &[Record],
) -> Result<()> {
    // Read current identity only when history names this source. Renaming or
    // replacing a machine must not inherit another machine's retained state.
    let bytes = capture(
        &mut runtime.command(&Operation::ReadSettings(name.into()))?,
        Duration::from_secs(20),
        4 * 1024 * 1024,
        cancel,
    )?;
    let status: serde_json::Value = serde_json::from_slice(&bytes).map_err(
        |_| "Cannot verify the retained local machine. Open Transfers before starting it.",
    )?;
    if status["name"].as_str() != Some(name) || status["created_at"].as_u64().is_none() {
        return Err(
            "Cannot verify the retained local machine. Open Transfers before starting it.".into(),
        );
    }
    if let Some(record) = candidates
        .iter()
        .find(|record| status["created_at"].as_u64() == Some(record.plan.source.created_at))
    {
        return Err(format!(
            "This is the local copy retained by transfer {} to {}. Starting it could run an older copy alongside your cloud work. Open Transfers and check this move: Keep running locally or Recover local backup resumes this copy once the cloud cannot run it, and Move to this computer on the cloud environment brings back its latest work.",
            record.id, record.plan.account_label,
        ));
    }
    Ok(())
}

pub(crate) fn cloud_sources(
    root: &Path,
    endpoint: &str,
    account: Option<&str>,
    id: &str,
) -> Result<Vec<crate::machine_return::Record>> {
    let mut candidates = Vec::new();
    visit(root, "return-", |transfer| {
        let (_, record) = crate::machine_return::Journal::load(root, transfer)?;
        if record.phase != crate::machine_return::Phase::Reviewed
            && record.plan.endpoint == endpoint
            && account.is_none_or(|account| account == record.plan.account)
            && record.plan.source.id == id
        {
            candidates.push(record);
        }
        Ok(())
    })?;
    Ok(candidates)
}

#[cfg(all(test, unix))]
mod tests;
