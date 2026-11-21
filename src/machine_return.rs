//! Durable state for moving saved cloud execution onto this computer.
pub(crate) mod ports;
use crate::{
    model::MachinePort,
    model::Operation,
    runtime::{Runtime, capture},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub arch: String,
    pub cpus: u16,
    pub memory_mib: u64,
    pub ports: Vec<u16>,
}
impl Source {
    pub(crate) fn read(value: &serde_json::Value, id: &str) -> Result<Self> {
        let text = |key: &str| {
            value[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| format!("Cloud did not report the machine's {key}."))
        };
        let actual = text("id")?;
        if actual != id {
            return Err("Cloud returned a different machine.".into());
        }
        if value["labels"]["exo.sandbox.key"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        {
            return Err("Studio cannot move Exo-managed sandboxes to this computer.".into());
        }
        if !value["cacheDisk"].is_null() {
            return Err("Detach the cloud cache disk before returning this machine.".into());
        }
        let cpus = value["resources"]["cpus"]
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or("Cloud did not report a valid CPU count.")?;
        let memory_mib = value["resources"]["memoryMb"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or("Cloud did not report a valid memory size.")?;
        let ports = value["ports"]
            .as_array()
            .ok_or("Cloud did not report app ports.")?
            .iter()
            .map(|p| {
                p["port"]
                    .as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .ok_or_else(|| "Cloud returned an invalid app port.".to_string())
            })
            .collect::<Result<Vec<_>>>()?;
        if ports.len() > 32
            || ports.iter().collect::<std::collections::HashSet<_>>().len() != ports.len()
        {
            return Err("Cloud returned an unsupported app port configuration.".into());
        }
        Ok(Self {
            id: actual,
            name: value["name"].as_str().unwrap_or(id).into(),
            created_at: text("createdAt")?,
            arch: text("arch")?,
            cpus,
            memory_mib,
            ports,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plan {
    pub runtime: Runtime,
    pub source: Source,
    pub account: String,
    pub account_label: String,
    pub endpoint: String,
    pub local_name: String,
    pub ports: Vec<MachinePort>,
}
impl Plan {
    pub fn validate(&self) -> Result<()> {
        crate::machine_transfer::validate_name(&self.local_name)?;
        // Saved execution must match the native host; instruction emulation
        // cannot translate a running VM's registers and device state.
        let native_arch = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => "amd64",
            ("macos", "aarch64") => "arm64",
            _ => {
                return Err(
                    "Returning saved cloud execution is not yet supported on this computer.".into(),
                );
            }
        };
        if self.source.arch != native_arch {
            return Err(format!(
                "This computer can restore {native_arch} execution, but the cloud machine is {}. Saved execution requires a computer with the same architecture.",
                self.source.arch
            ));
        }
        let mut guests = self.ports.iter().map(|p| p.guest).collect::<Vec<_>>();
        let mut expected = self.source.ports.clone();
        guests.sort_unstable();
        expected.sort_unstable();
        if guests != expected || self.ports.iter().any(|p| p.protocol != "tcp") {
            return Err(
                "Keep the cloud machine's guest ports; only their local port numbers can change."
                    .into(),
            );
        }
        self.runtime.args(&Operation::ImportCheckpoint {
            name: self.local_name.clone(),
            path: std::env::temp_dir().join("checkpoint"),
            transfer_id: "return-review".into(),
            ports: self.ports.clone(),
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Phase {
    Reviewed,
    Pausing,
    Waiting,
    Downloading,
    Downloaded,
    Importing,
    Imported,
    Starting,
    Verifying,
    Complete,
}
impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Reviewed => "Preparing return",
            Self::Pausing => "Pausing cloud execution",
            Self::Waiting => "Waiting for saved execution",
            Self::Downloading => "Downloading saved execution",
            Self::Downloaded => "Saved execution downloaded",
            Self::Importing => "Importing local machine",
            Self::Imported => "Local machine created",
            Self::Starting => "Starting local machine",
            Self::Verifying => "Checking restored execution",
            Self::Complete => "Running on this computer",
        }
    }
}

// Deliberately excludes download URLs, environment variables and account tokens.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Checkpoint {
    pub id: String,
    pub created_at: String,
    pub arch: String,
    pub size_bytes: u64,
}
impl From<&smol_cloud::types::Checkpoint> for Checkpoint {
    fn from(c: &smol_cloud::types::Checkpoint) -> Self {
        Self {
            id: c.id.clone(),
            created_at: c.created_at.clone(),
            arch: c.arch.clone(),
            size_bytes: c.size_bytes,
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Record {
    pub id: String,
    pub plan: Plan,
    pub phase: Phase,
    pub checkpoint: Option<Checkpoint>,
    pub sha256: Option<String>,
    pub local_created_at: Option<u64>,
    pub local_pid: Option<u32>,
    pub boot_id: Option<String>,
    pub stopped: bool,
    pub error: Option<String>,
}
impl Record {
    pub fn new(plan: Plan) -> Self {
        Self {
            id: String::new(),
            plan,
            phase: Phase::Reviewed,
            checkpoint: None,
            sha256: None,
            local_created_at: None,
            local_pid: None,
            boot_id: None,
            stopped: false,
            error: None,
        }
    }
}

pub(crate) struct Journal {
    directory: PathBuf,
}
impl Journal {
    pub fn create(root: &Path, record: &mut Record) -> Result<Self> {
        fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let directory = tempfile::Builder::new()
            .prefix("return-")
            .tempdir_in(root)
            .map_err(|e| e.to_string())?
            .keep();
        record.id = directory
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let journal = Self { directory };
        journal.save(record)?;
        Ok(journal)
    }
    pub fn load(root: &Path, id: &str) -> Result<(Self, Record)> {
        if !id.starts_with("return-")
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("Invalid return transfer identity.".into());
        }
        let directory = root.join(id);
        if !fs::symlink_metadata(&directory)
            .map_err(|e| e.to_string())?
            .is_dir()
        {
            return Err("The saved transfer location is not a regular folder.".into());
        }
        let record: Record = serde_json::from_slice(&crate::machine_transfer::read_small(
            &directory.join("record.json"),
        )?)
        .map_err(|e| e.to_string())?;
        if record.id != id {
            return Err("The return record belongs to another transfer.".into());
        }
        Ok((Self { directory }, record))
    }
    pub fn save(&self, record: &Record) -> Result<()> {
        if self.directory.file_name().and_then(|s| s.to_str()) != Some(&record.id) {
            return Err("The return record belongs to another transfer.".into());
        }
        crate::machine_transfer::atomic_json(&self.directory, "record.json", record)
    }
    pub fn artifact(&self) -> PathBuf {
        self.directory.join("execution.smolcheckpoint")
    }
}

pub(crate) fn local_record(plan: &Plan) -> Result<serde_json::Value> {
    let bytes = run(
        &plan.runtime,
        &Operation::ReadSettings(plan.local_name.clone()),
        Duration::from_secs(20),
    )?;
    serde_json::from_slice(&bytes)
        .map_err(|_| "Cannot read the returned machine's identity.".into())
}
pub(crate) fn owned(record: &Record, value: &serde_json::Value) -> Result<u64> {
    if value["name"].as_str() != Some(&record.plan.local_name)
        || value["labels"]["smol.studio.transfer"].as_str() != Some(&record.id)
    {
        return Err("This local machine does not belong to the return transfer.".into());
    }
    let created = value["created_at"]
        .as_u64()
        .ok_or("Local machine has no creation identity.")?;
    if record
        .local_created_at
        .is_some_and(|expected| expected != created)
    {
        return Err("The returned local machine was replaced.".into());
    }
    let ports: Vec<MachinePort> = serde_json::from_value(value["port_mappings"].clone())
        .map_err(|_| "Cannot verify local app ports.")?;
    if ports != record.plan.ports {
        return Err("Local app ports changed after review.".into());
    }
    Ok(created)
}
pub(crate) fn run(runtime: &Runtime, operation: &Operation, timeout: Duration) -> Result<Vec<u8>> {
    capture(
        &mut runtime.command(operation)?,
        timeout,
        4 * 1024 * 1024,
        &AtomicBool::new(false),
    )
}
pub(crate) fn digest(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut bytes = [0; 64 * 1024];
    loop {
        let n = file.read(&mut bytes).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&bytes[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn source_profile_requires_actual_identity_and_excludes_private_fields() {
        let mut v = json!({"id":"machine","name":"work","createdAt":"original","arch":"amd64","resources":{"cpus":1,"memoryMb":512},"ports":[],"env":{"SECRET":"do-not-save"},"source":{"arch":"arm64"}});
        let source = Source::read(&v, "machine").unwrap();
        assert_eq!(source.arch, "amd64");
        assert!(
            !serde_json::to_string(&source)
                .unwrap()
                .contains("do-not-save")
        );
        assert!(Source::read(&v, "another").is_err());
        v["arch"] = serde_json::Value::Null;
        assert!(Source::read(&v, "machine").is_err());
        v["arch"] = "amd64".into();
        v["cacheDisk"] = json!({"id":"disk"});
        assert!(Source::read(&v, "machine").is_err());
    }
    #[test]
    fn ownership_requires_transfer_label_creation_identity_and_reviewed_ports() {
        let root = tempfile::tempdir().unwrap();
        let plan = Plan {
            runtime: Runtime {
                executable: "unused".into(),
                state_dir: None,
            },
            source: Source {
                id: "mach".into(),
                name: "work".into(),
                created_at: "original".into(),
                arch: "amd64".into(),
                cpus: 1,
                memory_mib: 512,
                ports: vec![],
            },
            account: "team".into(),
            account_label: "Team".into(),
            endpoint: "https://example.invalid".into(),
            local_name: "work".into(),
            ports: vec![],
        };
        let mut record = Record::new(plan);
        let journal = Journal::create(root.path(), &mut record).unwrap();
        record.local_created_at = Some(42);
        journal.save(&record).unwrap();
        let mut local = json!({"name":"work","created_at":42,"port_mappings":[],"labels":{"smol.studio.transfer":record.id}});
        assert_eq!(owned(&record, &local).unwrap(), 42);
        local["created_at"] = 43.into();
        assert!(owned(&record, &local).is_err());
        local["created_at"] = 42.into();
        local["labels"] = json!({});
        assert!(owned(&record, &local).is_err());
        assert!(Journal::load(root.path(), "return-../another").is_err());
        let (_, loaded) = Journal::load(root.path(), &record.id).unwrap();
        assert_eq!(loaded.local_created_at, Some(42));
    }
}
