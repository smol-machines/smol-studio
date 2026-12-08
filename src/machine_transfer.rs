//! Local-to-cloud transfer identity and durable, credential-free progress.
mod history;
pub(crate) mod retained;
pub(crate) use history::history_in;
pub use history::{History, HistoryEntry, TransferRecord};

use crate::{
    model::Operation,
    runtime::{Runtime, capture},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Source {
    pub name: String,
    pub created_at: u64,
    pub pid: Option<u32>,
    pub state: String,
    pub cpus: u16,
    pub memory_mib: u64,
    pub branchable: bool,
    pub mounts: usize,
    pub image: Option<String>,
    #[serde(default)]
    pub port_mappings: Vec<crate::model::MachinePort>,
}

/// Read-only engine observation, including the host process incarnation.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct CheckpointRequirements {
    name: String,
    created_at: u64,
    pid: Option<u32>,
    pid_start_time: Option<u64>,
    architecture: String,
    engine_version: String,
    format_version: u32,
    device_profile: String,
    cpus: u16,
    memory_mib: u64,
}

impl CheckpointRequirements {
    /// What a cloud worker must match to restore this machine, in words.
    pub fn reader(&self) -> String {
        format!("{} machines saved by smolvm {}", self.architecture, self.engine_version)
    }
    pub fn cloud(&self) -> smol_cloud::types::CheckpointRequirements {
        smol_cloud::types::CheckpointRequirements {
            architecture: self.architecture.clone(),
            engine_version: self.engine_version.clone(),
            format_version: self.format_version,
            device_profile: self.device_profile.clone(),
        }
    }
}

pub fn checkpoint_requirements(
    runtime: &Runtime,
    source: &Source,
) -> Result<CheckpointRequirements> {
    let bytes = capture(
        &mut runtime.command_args([
            "machine", "checkpoint-requirements", "--local", "--name", &source.name,
        ].into_iter().map(Into::into).collect())?,
        Duration::from_secs(10),
        64 * 1024,
        &AtomicBool::new(false),
    ).map_err(|error| format!("Cannot check whether this environment can move to Cloud. Update the bundled Smol runtime if needed. Local work is still running.\n{error}"))?;
    let requirements: CheckpointRequirements = serde_json::from_slice(&bytes).map_err(
        |_| "The runtime did not return checkpoint requirements. Local work is still running.",
    )?;
    if requirements.name != source.name
        || requirements.created_at != source.created_at
        || requirements.pid != source.pid
        || requirements.pid.is_none_or(|pid| pid == 0)
        || requirements.pid_start_time.is_none_or(|start| start == 0)
        || requirements.cpus != source.cpus
        || requirements.memory_mib != source.memory_mib
        || requirements.format_version == 0
        || !matches!(requirements.architecture.as_str(), "arm64" | "amd64")
        || requirements.engine_version.is_empty()
        || requirements.device_profile.is_empty()
    {
        return Err("The local environment changed or its checkpoint requirements could not be verified. Review the move again; local work has not been paused.".into());
    }
    Ok(requirements)
}
impl Source {
    pub fn cloud_ports(&self) -> Result<Vec<u16>> {
        let mut ports = Vec::new();
        for port in &self.port_mappings {
            if !port.protocol.eq_ignore_ascii_case("tcp") || port.guest == 0 {
                return Err("Cloud moves support published TCP ports only. Review this machine's port settings before moving it.".into());
            }
            if !ports.contains(&port.guest) {
                ports.push(port.guest);
            }
        }
        if ports.len() > 32 {
            return Err("Cloud moves support at most 32 published app ports.".into());
        }
        Ok(ports)
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plan {
    pub runtime: Runtime,
    pub source: Source,
    pub account: String,
    pub account_label: String,
    pub endpoint: String,
    pub cloud_name: String,
    pub outbound: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Record {
    #[serde(default)]
    pub id: String,
    pub plan: Plan,
    pub stage: String,
    pub checkpoint_file: Option<PathBuf>,
    pub checkpoint_id: Option<String>,
    pub machine_id: Option<String>,
    /// Persisted before restore submission; absent on older transfer journals.
    #[serde(default)]
    pub restore_request_id: Option<String>,
    /// Guest boot identity captured before pausing; absent in older journals.
    #[serde(default)]
    pub boot_id: Option<String>,
    pub complete: bool,
    #[serde(default)]
    pub stopped: bool,
    #[serde(default)]
    pub upload_removed: bool,
    /// Durable abandonment, saved before resuming the source. Never continue
    /// this record in cloud, even when a resume reply or app update is lost.
    #[serde(default)]
    pub kept_local: bool,
    /// The completed destination was verified absent before explicitly
    /// recovering the earlier local checkpoint; historical cloud IDs remain.
    #[serde(default)]
    pub recovered_local_backup: bool,
    #[serde(default)]
    pub ports_configured: bool,
    #[serde(default)]
    pub app_url: Option<String>,
    pub error: Option<String>,
}
impl Record {
    pub fn new(plan: Plan) -> Self {
        Self {
            id: String::new(),
            plan,
            stage: "Preparing".into(),
            checkpoint_file: None,
            checkpoint_id: None,
            machine_id: None,
            restore_request_id: None,
            boot_id: None,
            complete: false,
            stopped: false,
            upload_removed: false,
            kept_local: false,
            recovered_local_backup: false,
            ports_configured: false,
            app_url: None,
            error: None,
        }
    }
}
impl Record {
    /// Abandonment is terminal for cloud recovery. Otherwise only stages
    /// before cloud allocation can be inspected without cloud access.
    pub fn can_inspect_locally(&self) -> bool {
        self.kept_local
            || (!self.complete
                && self.machine_id.is_none()
                && self.restore_request_id.is_none()
                && self.checkpoint_id.is_none()
                && matches!(self.stage.as_str(), "Preparing" | "Pausing local execution"))
    }

    pub fn can_keep_local(&self) -> bool {
        !self.complete
            && (self.machine_id.is_none() || self.recovered_local_backup && self.kept_local)
            && (self.kept_local
                || matches!(
                    self.stage.as_str(),
                    "Preparing"
                        | "Pausing local execution"
                        | "Allocating cloud checkpoint"
                        | "Uploading saved execution"
                        | "Validating cloud checkpoint"
                ))
    }

    pub fn has_local_backup(&self) -> bool {
        (self.complete || self.recovered_local_backup && self.kept_local)
            && self.machine_id.is_some()
            && self.restore_request_id.is_some()
            && self.boot_id.is_some()
            && self.checkpoint_file.is_some()
    }

    pub fn can_remove_upload(&self) -> bool {
        !self.complete
            && !self.upload_removed
            && self.machine_id.is_none()
            && self.checkpoint_id.is_some()
            && (self.kept_local
                || matches!(
                    self.stage.as_str(),
                    "Uploading saved execution" | "Validating cloud checkpoint"
                ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Continuation {
    Restore,
    Start,
    Resume { checkpoint_id: String },
    Observe,
}

#[derive(Clone, Debug)]
pub struct Recovery {
    pub record: Record,
    pub local: String,
    pub cloud: String,
    pub checkpoint: String,
    pub continuation: Option<Continuation>,
    pub can_recover_local_backup: bool,
    pub detail: String,
}

pub fn source(runtime: &Runtime, name: &str) -> Result<Source> {
    let bytes = capture(
        &mut runtime.command(&Operation::ReadSettings(name.into()))?,
        Duration::from_secs(20),
        4 * 1024 * 1024,
        &AtomicBool::new(false),
    )?;
    parse_source(&bytes, name)
}
fn parse_source(bytes: &[u8], name: &str) -> Result<Source> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "Cannot read the local machine profile.")?;
    let machine: crate::model::Machine = serde_json::from_value(value.clone())
        .map_err(|_| "Cannot verify the local machine's ownership.")?;
    if machine.owner_label().is_some() {
        return Err("Studio cannot move Exo-managed sandboxes to the cloud.".into());
    }
    if !machine.visible_machine() {
        return Err("Container, builder and Kubernetes infrastructure cannot be moved as standalone machines.".into());
    }
    let port_count = value.get("ports").map(|n| n.as_u64());
    let source: Source = serde_json::from_value(value)
        .map_err(|_| "Update the Smol CLI to read this machine's transfer profile.")?;
    if port_count.is_some_and(|count| count != Some(source.port_mappings.len() as u64)) {
        return Err(
            "The CLI returned incomplete app port details. Update it before moving this machine."
                .into(),
        );
    }
    source.cloud_ports()?;
    if source.name != name {
        return Err("The CLI returned a different machine.".into());
    }
    if source.state != "running" {
        return Err("Start the local machine before moving it.".into());
    }
    // Branch-source RAM backing is separate from durable checkpoint capture.
    // The engine's pause preflight validates the running machine's control
    // channel and device profile before it changes execution state.
    if source.mounts != 0 {
        return Err("This machine uses host folders. Copy required files onto its own disk and remove the host mounts before moving it.".into());
    }
    Ok(source)
}
pub fn check_cli(runtime: &Runtime, name: &str) -> Result<()> {
    let bytes = capture(
        runtime
            .command(&Operation::Pause(name.into()))?
            .arg("--help"),
        Duration::from_secs(15),
        64 * 1024,
        &AtomicBool::new(false),
    )?;
    if !String::from_utf8_lossy(&bytes).contains("--json") {
        return Err("Update the Smol CLI: this version cannot return the saved execution needed for a Studio transfer.".into());
    }
    Ok(())
}
pub fn execution_identity(plan: &Plan) -> Result<String> {
    if source(&plan.runtime, &plan.source.name)? != plan.source {
        return Err("The source machine changed after review. Review the move again.".into());
    }
    let bytes = capture(
        &mut plan.runtime.command(&Operation::Exec {
            name: plan.source.name.clone(),
            command:
                "IFS= read -r boot < /proc/sys/kernel/random/boot_id && printf '%s\n' \"$boot\""
                    .into(),
        })?,
        Duration::from_secs(20),
        4096,
        &AtomicBool::new(false),
    )?;
    parse_boot_id(&bytes)
}
pub(crate) fn parse_boot_id(bytes: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "Cannot read guest boot identity.")?
        .trim();
    if text.len() != 36
        || !text.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        || !text.bytes().any(|b| b.is_ascii_hexdigit() && b != b'0')
    {
        return Err(
            "Cannot read guest boot identity. The transfer cannot verify preserved execution."
                .into(),
        );
    }
    Ok(text.to_ascii_lowercase())
}

pub fn pause(plan: &Plan) -> Result<PathBuf> {
    if source(&plan.runtime, &plan.source.name)? != plan.source {
        return Err("The source machine changed after review. Review the move again.".into());
    }
    let bytes = capture(
        plan.runtime
            .command(&Operation::Pause(plan.source.name.clone()))?
            .arg("--json"),
        Duration::from_secs(1800),
        64 * 1024,
        &AtomicBool::new(false),
    )?;
    #[derive(Deserialize)]
    struct Paused {
        name: String,
        created_at: u64,
        state: String,
        checkpoint: PathBuf,
    }
    let saved: Paused = serde_json::from_slice(&bytes)
        .map_err(|_| "Cannot read the pause result. Check the local machine before retrying.")?;
    if saved.name != plan.source.name
        || saved.created_at != plan.source.created_at
        || saved.state != "paused"
        || !saved.checkpoint.is_absolute()
        || !saved.checkpoint.is_file()
    {
        return Err("The pause result does not identify the reviewed machine and its checkpoint. Inspect the local machine before continuing.".into());
    }
    Ok(saved.checkpoint)
}
pub fn ensure_paused(plan: &Plan, checkpoint: &Path) -> Result<()> {
    let bytes = capture(
        &mut plan
            .runtime
            .command(&Operation::ReadSettings(plan.source.name.clone()))?,
        Duration::from_secs(20),
        4 * 1024 * 1024,
        &AtomicBool::new(false),
    )?;
    let v: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "Cannot verify local pause state.")?;
    if v["name"].as_str() != Some(&plan.source.name)
        || v["created_at"].as_u64() != Some(plan.source.created_at)
        || v["state"].as_str() != Some("paused")
        || !v["pid"].is_null()
        || v["running"].as_bool() != Some(false)
        || v["paused_checkpoint"].as_str().map(Path::new) != Some(checkpoint)
    {
        return Err(
            "The local machine changed or resumed. Inspect both copies before continuing.".into(),
        );
    }
    Ok(())
}
pub fn validate_name(name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 63
        || !bytes[0].is_ascii_alphanumeric()
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        || name.ends_with('-')
        || name.contains("--")
    {
        return Err("Use 1–63 letters, numbers or single dashes for the cloud name.".into());
    }
    Ok(())
}
pub fn registry_image(image: Option<&str>) -> Option<&str> {
    image.filter(|s| {
        !s.starts_with(['/', '.'])
            && *s != "-"
            && ![".tar", ".tar.gz", ".tgz"]
                .iter()
                .any(|ext| s.ends_with(ext))
    })
}

pub struct Journal {
    directory: PathBuf,
    root: PathBuf,
}
impl Journal {
    pub fn create(record: &mut Record) -> Result<Self> {
        Self::create_in(crate::preferences::directory()?.join("transfers"), record)
    }
    pub(crate) fn create_in(root: PathBuf, record: &mut Record) -> Result<Self> {
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let directory = tempfile::Builder::new()
            .prefix("move-")
            .tempdir_in(&root)
            .map_err(|e| e.to_string())?
            .keep();
        let journal = Self { directory, root };
        record.id = journal
            .directory
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        journal.save(record)?;
        atomic_json(
            &journal.root,
            "latest.json",
            &journal.directory.file_name().unwrap().to_string_lossy(),
        )?;
        Ok(journal)
    }
    pub fn save(&self, record: &Record) -> Result<()> {
        if self.directory.file_name().and_then(|s| s.to_str()) != Some(&record.id) {
            return Err("The transfer record does not belong to this journal.".into());
        }
        atomic_json(&self.directory, "record.json", record)
    }
    pub(crate) fn load(root: PathBuf, id: &str) -> Result<(Self, Record)> {
        if !id.starts_with("move-")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("Invalid saved transfer location.".into());
        }
        let journal = Self {
            directory: root.join(id),
            root,
        };
        let mut record: Record =
            serde_json::from_slice(&read_small(&journal.directory.join("record.json"))?)
                .map_err(|e| e.to_string())?;
        if !record.id.is_empty() && record.id != id {
            return Err("The saved transfer identity does not match its journal.".into());
        }
        // Older journals predate the explicit ID; their directory already
        // provides the same durable identity without replaying any operation.
        record.id = id.into();
        Ok((journal, record))
    }
}
pub(crate) fn atomic_json(directory: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    file.write_all(&serde_json::to_vec(value).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist(directory.join(name))
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    fs::File::open(directory)
        .and_then(|d| d.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(())
}
pub fn latest() -> Result<Option<Record>> {
    latest_in(&crate::preferences::directory()?.join("transfers"))
}
fn latest_in(root: &Path) -> Result<Option<Record>> {
    let path = root.join("latest.json");
    if !path.exists() {
        return Ok(None);
    }
    let directory: String =
        serde_json::from_slice(&read_small(&path)?).map_err(|e| e.to_string())?;
    Journal::load(root.to_owned(), &directory).map(|(_, record)| Some(record))
}
pub(crate) fn read_small(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(64 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 64 * 1024 {
        return Err("Saved transfer exceeds the size limit.".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "creates an isolated local VM; requires SMOL_STUDIO_SETTINGS_CLI and a working hypervisor"]
    fn live_boot_identity_survives_pause_but_changes_after_cold_start() {
        let root = tempfile::Builder::new()
            .prefix("ss-boot-")
            .tempdir_in("/tmp")
            .unwrap();
        let runtime = Runtime {
            executable: std::env::var_os("SMOL_STUDIO_SETTINGS_CLI")
                .expect("public CLI")
                .into(),
            state_dir: Some(root.path().join("state")),
        };
        let name = "studio-boot-owned".to_string();
        let stopped = AtomicBool::new(false);
        struct Cleanup(Runtime, String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let stop = AtomicBool::new(false);
                for operation in [
                    Operation::Stop(self.1.clone()),
                    Operation::Delete(self.1.clone()),
                ] {
                    if let Ok(mut command) = self.0.command(&operation) {
                        let _ = capture(&mut command, Duration::from_secs(60), 64 * 1024, &stop);
                    }
                }
            }
        }
        let cleanup = Cleanup(runtime.clone(), name.clone());
        capture(
            runtime
                .command(&Operation::Create(crate::model::NewMachine {
                    name: name.clone(),
                    cpus: 1,
                    memory_mib: 512,
                    ..Default::default()
                }))
                .unwrap()
                .args(["--storage", "1", "--overlay", "1"]),
            Duration::from_secs(120),
            64 * 1024,
            &stopped,
        )
        .unwrap();
        let start = || {
            capture(
                &mut runtime.command(&Operation::Start(name.clone())).unwrap(),
                Duration::from_secs(120),
                64 * 1024,
                &stopped,
            )
            .unwrap()
        };
        start();
        let mut plan = Plan {
            runtime: runtime.clone(),
            source: source(&runtime, &name).unwrap(),
            account: "owned-test".into(),
            account_label: "Owned test".into(),
            endpoint: "https://unused.invalid".into(),
            cloud_name: name.clone(),
            outbound: false,
        };
        assert!(
            !plan.source.branchable,
            "Exercise an ordinary machine start"
        );
        let original = execution_identity(&plan).unwrap();
        let checkpoint = pause(&plan).unwrap();
        ensure_paused(&plan, &checkpoint).unwrap();
        capture(
            &mut runtime.command(&Operation::Resume(name.clone())).unwrap(),
            Duration::from_secs(120),
            64 * 1024,
            &stopped,
        )
        .unwrap();
        plan.source = source(&runtime, &name).unwrap();
        let resumed = execution_identity(&plan).unwrap();
        assert_eq!(resumed, original);
        capture(
            &mut runtime.command(&Operation::Stop(name.clone())).unwrap(),
            Duration::from_secs(120),
            64 * 1024,
            &stopped,
        )
        .unwrap();
        start();
        plan.source = source(&runtime, &name).unwrap();
        let restarted = execution_identity(&plan).unwrap();
        assert_ne!(restarted, original);
        println!("original={original} resumed={resumed} cold={restarted}");
        drop(cleanup);
        let inventory = capture(
            &mut runtime.command(&Operation::Refresh).unwrap(),
            Duration::from_secs(20),
            64 * 1024,
            &stopped,
        )
        .unwrap();
        let inventory: serde_json::Value = serde_json::from_slice(&inventory).unwrap();
        assert!(
            !inventory.to_string().contains(&name),
            "owned VM must be removed: {inventory}"
        );
    }

    fn fixture() -> serde_json::Value {
        serde_json::json!({"name":"dev","created_at":12,"pid":42,"state":"running","cpus":2,"memory_mib":512,"branchable":true,"mounts":0,"image":null})
    }
    #[test]
    fn infrastructure_is_rejected_by_transfer_preflight() {
        for labels in [
            serde_json::json!({"smolvm.engine.builder":"buildkit"}),
            serde_json::json!({"smolvm.engine/container":"a".repeat(64)}),
            serde_json::json!({"smolvm.engine/base":"base","smolvm.engine/base-engine":"engine"}),
            serde_json::json!({"smol.workload":"kubernetes","smol.kubernetes.name":"dev","smol.kubernetes.format":"1"}),
        ] {
            let mut value = fixture();
            value["name"] = serde_json::json!("smol-k8s-dev");
            value["labels"] = labels;
            assert!(
                parse_source(&serde_json::to_vec(&value).unwrap(), "smol-k8s-dev")
                    .unwrap_err()
                    .contains("infrastructure")
            );
        }
        let mut value = fixture();
        value["name"] = serde_json::json!("smol-k8s-dev");
        assert!(
            parse_source(&serde_json::to_vec(&value).unwrap(), "smol-k8s-dev").is_ok(),
            "a name alone must not imply infrastructure ownership"
        );
    }
    #[test]
    fn source_review_does_not_require_branch_mode() {
        let mut value = fixture();
        for branchable in [false, true] {
            value["branchable"] = branchable.into();
            let source = parse_source(&serde_json::to_vec(&value).unwrap(), "dev").unwrap();
            assert_eq!(source.branchable, branchable);
        }
        value["state"] = "paused".into();
        assert!(parse_source(&serde_json::to_vec(&value).unwrap(), "dev").is_err());
    }
    #[test]
    fn source_review_refuses_owner_mounts_and_changed_identity() {
        let mut v = fixture();
        assert!(parse_source(&serde_json::to_vec(&v).unwrap(), "other").is_err());
        v["labels"] = serde_json::json!({"exo.sandbox.key":"secret-test"});
        assert!(
            parse_source(&serde_json::to_vec(&v).unwrap(), "dev")
                .unwrap_err()
                .contains("Exo")
        );
        v.as_object_mut().unwrap().remove("labels");
        v["mounts"] = 1.into();
        assert!(
            parse_source(&serde_json::to_vec(&v).unwrap(), "dev")
                .unwrap_err()
                .contains("host folders")
        );
    }
    #[test]
    fn source_review_requires_complete_supported_port_details() {
        let mut v = fixture();
        v["ports"] = serde_json::json!(1);
        assert!(
            parse_source(&serde_json::to_vec(&v).unwrap(), "dev")
                .unwrap_err()
                .contains("incomplete")
        );
        v["port_mappings"] = serde_json::json!([{"host":18080,"guest":8080,"protocol":"udp"}]);
        assert!(
            parse_source(&serde_json::to_vec(&v).unwrap(), "dev")
                .unwrap_err()
                .contains("TCP")
        );
        v["port_mappings"][0]["protocol"] = serde_json::json!("tcp");
        let original = parse_source(&serde_json::to_vec(&v).unwrap(), "dev").unwrap();
        assert_eq!(original.cloud_ports().unwrap(), vec![8080]);
        v["port_mappings"][0]["guest"] = serde_json::json!(8081);
        assert_ne!(
            original,
            parse_source(&serde_json::to_vec(&v).unwrap(), "dev").unwrap()
        );
    }
    #[test]
    fn journal_survives_restart_without_losing_resource_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let plan = Plan {
            runtime: Runtime {
                executable: "/bin/smol".into(),
                state_dir: None,
            },
            source: parse_source(&serde_json::to_vec(&fixture()).unwrap(), "dev").unwrap(),
            account: "tenant-a".into(),
            account_label: "Team".into(),
            endpoint: "https://api.smolmachines.com".into(),
            cloud_name: "dev".into(),
            outbound: false,
        };
        let mut record = Record::new(plan);
        let journal = Journal::create_in(temp.path().to_owned(), &mut record).unwrap();
        record.checkpoint_id = Some("ckpt-owned".into());
        record.stage = "Restoring in cloud".into();
        journal.save(&record).unwrap();
        drop(journal);
        let loaded = latest_in(temp.path()).unwrap().unwrap();
        assert_eq!(loaded.checkpoint_id.as_deref(), Some("ckpt-owned"));
        assert_eq!(loaded.plan.account, "tenant-a");
        assert!(!loaded.complete);
        fs::write(temp.path().join("latest.json"), b"\"../outside\"").unwrap();
        assert!(latest_in(temp.path()).is_err());
    }
}
