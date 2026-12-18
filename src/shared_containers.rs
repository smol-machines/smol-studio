//! Provision the Linux VM that owns the container daemon and its persistent disks.
use crate::{
    model::Machine,
    runtime::{Runtime, capture, capture_process},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub(crate) const NAME: &str = "smol-studio-containers";
pub(crate) const LABEL: &str = "studio.smolmachines.com/containers";
// Multi-platform manifest of the Docker 29 dind distribution.
const IMAGE: &str = include_str!("../packaging/container-engine-image.txt");

/// macOS's per-user temporary folders (`$TMPDIR` lives under `/var/folders`),
/// shared at the path tools pass to Docker. This leaves the guest's `/tmp`
/// untouched.
#[cfg(target_os = "macos")]
const MAC_TEMP_SHARE: &str = "/private/var/folders:/var/folders";
#[cfg(target_os = "macos")]
const MAC_TEMP_GUEST: &str = "/var/folders";

/// Whether the shared machine already has the macOS temporary folders.
#[cfg(target_os = "macos")]
fn shares_mac_temp(machine: &Machine) -> bool {
    machine
        .shared_folders
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|f| f.guest == MAC_TEMP_GUEST)
}

pub(crate) fn owns(machine: &Machine) -> bool {
    machine.name == NAME
        && machine
            .labels
            .as_ref()
            .and_then(|l| l.get(LABEL))
            .is_some_and(|v| v == "1")
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Identity {
    pub(crate) endpoint: String,
    daemon: String,
}

impl Identity {
    pub(crate) fn matches(&self, host: &str, daemon: &str) -> bool {
        self.endpoint == host && !daemon.is_empty() && self.daemon == daemon
    }

    fn path() -> Result<PathBuf, String> {
        Ok(crate::docker_tools::config_directory()?.join("smol-studio-engine.json"))
    }

    pub(crate) fn load() -> Result<Option<Self>, String> {
        match fs::read(Self::path()?) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| format!("Cannot read the shared engine identity: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn save(&self) -> Result<(), String> {
        let path = Self::path()?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        file.write_all(&serde_json::to_vec(self).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        file.persist(path).map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// An older engine rejects options Studio relies on; name the engine instead of relaying its usage text.
fn explain_outdated_engine(error: String, engine: &std::ffi::OsStr) -> String {
    let option = error
        .split("unexpected argument '")
        .nth(1)
        .and_then(|rest| rest.split('\'').next());
    match option {
        Some(option) => format!(
            "The smolvm engine at {} does not support {option}, which this version of Studio requires. Update smolvm, or install the Smol CLI and engine that match this Studio.",
            Path::new(engine).display()
        ),
        None => error,
    }
}

pub(crate) fn prepare(
    runtime: &Runtime,
    cli: &Path,
    existing: Option<&str>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let run = |args: &[&str], seconds| {
        capture(
            &mut runtime.engine_command(args)?,
            Duration::from_secs(seconds),
            8 << 20,
            stop,
        )
    };
    let inventory = run(&["machine", "ls", "--json"], 30)?;
    let machines: Vec<Machine> = serde_json::from_slice(&inventory)
        .map_err(|e| format!("Cannot read the local machine inventory: {e}"))?;
    let machine = machines.iter().find(|m| m.name == NAME);
    let rosetta = cfg!(all(target_os = "macos", target_arch = "aarch64"))
        && Path::new("/Library/Apple/usr/libexec/oah/RosettaLinux/rosetta").is_file();
    let mut created = false;
    if let Some(machine) = machine {
        if !owns(machine) {
            return Err(format!(
                "A machine named {NAME} already exists and is not managed by Studio."
            ));
        }
    } else {
        if existing.is_some() {
            return Err("The shared container machine is missing. Restore it to reconnect its existing context.".into());
        }
        let home = directories::BaseDirs::new()
            .ok_or("Cannot locate the home directory for project bind mounts.")?;
        let home = home
            .home_dir()
            .to_str()
            .filter(|s| !s.contains(':'))
            .ok_or("The home directory cannot be shared at its host path.")?;
        let mut system = sysinfo::System::new();
        system.refresh_memory_specifics(sysinfo::MemoryRefreshKind::nothing().with_ram());
        let memory_mib = (system.total_memory() / (2 * 1024 * 1024)).clamp(256, 4096);
        let label = format!("{LABEL}=1");
        let cpus = crate::model::NewMachine::local_cpu_limit()
            .min(4)
            .to_string();
        let memory = memory_mib.to_string();
        let mount = format!("{home}:{home}");
        let archive = crate::docker_cli::bundled_directory()
            .map(|directory| directory.join("engine-image.tar"))
            .filter(|path| path.is_file());
        created = true;
        let image = match archive.as_deref() {
            Some(path) => path.to_str().ok_or("Invalid bundled engine image path.")?,
            None => IMAGE.trim(),
        };
        let mut args = vec![
            "machine",
            "create",
            "--name",
            NAME,
            "--label",
            &label,
            "--image",
            image,
            "--net",
            "--net-backend",
            "virtio-net",
            "--auto-ports",
            "--docker-socket",
            "--cpus",
            &cpus,
            "--mem",
            &memory,
            "--storage",
            "64",
            "-v",
            "/var/lib/docker",
            "-v",
            "/var/lib/containerd",
            "-v",
            &mount,
        ];
        #[cfg(target_os = "macos")]
        args.extend(["-v", MAC_TEMP_SHARE]);
        if rosetta {
            args.extend(["--rosetta", "--oci-platform", "linux/arm64"]);
        }
        args.extend([
            "--",
            "dockerd-entrypoint.sh",
            "dockerd",
            "--host=unix:///var/run/docker.sock",
        ]);
        run(&args, 120).map_err(|error| {
            let engine = runtime
                .engine_command(&[])
                .map(|c| c.get_program().to_owned());
            explain_outdated_engine(error, engine.as_deref().unwrap_or("smolvm".as_ref()))
        })?;
    }
    let dir = run(&["machine", "data-dir", "--name", NAME], 15)?;
    let dir = std::str::from_utf8(&dir)
        .map_err(|_| "Invalid shared machine directory.")?
        .trim();
    if !Path::new(dir).is_absolute() || dir.contains(['\n', '\r']) {
        return Err("Invalid shared machine directory.".into());
    }
    let endpoint = format!("unix://{dir}/docker.sock");
    if existing.is_some_and(|e| e != endpoint) {
        return Err("The selected runtime does not own this container workspace.".into());
    }
    if machine.is_some_and(|m| m.state == "stopped") && rosetta {
        run(&["machine", "update", "--name", NAME, "--rosetta"], 30)?;
    }
    // Machines made before the temporary folders were shared get them on their
    // next start, as Rosetta above: a container mounting `$TMPDIR` (test
    // containers, `go test`, Python's tempfile) otherwise saw an empty folder.
    #[cfg(target_os = "macos")]
    if machine.is_some_and(|m| m.state == "stopped" && !shares_mac_temp(m)) {
        run(
            &["machine", "update", "--name", NAME, "-v", MAC_TEMP_SHARE],
            30,
        )?;
    }
    if !machine.is_some_and(|m| m.state == "running") {
        // The engine otherwise snapshots the entire home tree before guest boot.
        // Studio watches the active Docker bind sources once the daemon is ready.
        let mut start = runtime.engine_command(&["machine", "start", "--name", NAME])?;
        start.env("SMOL_NO_HOT_RELOAD", "1");
        // Studio creates one shared daemon. A reusable image seed would boot a
        // second VM and unpack the same image before the real VM starts.
        if created {
            start.env("SMOLVM_IMAGE_SEEDS", "0");
        }
        capture(&mut start, Duration::from_secs(600), 8 << 20, stop)?;
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    let identity = loop {
        let outcome = capture_process(
            crate::docker_cli::with_executable(cli)
                .args(["--host", &endpoint, "info", "--format", "{{.ID}}"]),
            Duration::from_secs(8),
            64 << 10,
            stop,
        )?;
        let daemon = String::from_utf8_lossy(&outcome.stdout).trim().to_owned();
        if outcome.success && !daemon.is_empty() {
            break Identity { endpoint, daemon };
        }
        if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
            return Err(format!(
                "Docker did not become ready inside {NAME}. {}",
                String::from_utf8_lossy(&outcome.stderr).trim()
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    if existing.is_some()
        && !Identity::load()?
            .is_some_and(|known| known.matches(&identity.endpoint, &identity.daemon))
    {
        return Err("The shared machine returned a different Docker daemon identity.".into());
    }
    if existing.is_none() {
        identity.save()?;
        capture(
            crate::docker_cli::with_executable(cli).args([
                "context",
                "create",
                "smol",
                "--description",
                "Smol Studio shared container VM",
                "--docker",
                &format!("host={}", identity.endpoint),
            ]),
            Duration::from_secs(15),
            64 << 10,
            stop,
        )?;
    }
    crate::docker_tools::prepare_plugins()
}

/// Ports the engine's `--auto-ports` left unpublished on this computer, and why, as its
/// machine list reports them. A failed read reports none: this only explains, never blocks.
pub(crate) fn skipped_ports(runtime: &Runtime, stop: &AtomicBool) -> Vec<(u16, String)> {
    runtime
        .engine_command(&["machine", "ls", "--json"])
        .and_then(|mut command| capture(&mut command, Duration::from_secs(4), 8 << 20, stop))
        .map(|inventory| skipped_in(&inventory))
        .unwrap_or_default()
}

fn skipped_in(inventory: &[u8]) -> Vec<(u16, String)> {
    let machines: Vec<serde_json::Value> = serde_json::from_slice(inventory).unwrap_or_default();
    machines
        .iter()
        .find(|m| m["name"] == NAME && m["labels"][LABEL] == "1")
        .and_then(|m| m["auto_ports"]["skipped"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some((
                s["port"].as_u64()?.try_into().ok()?,
                s["reason"].as_str()?.into(),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{explain_outdated_engine, skipped_in};

    #[test]
    fn only_the_shared_engines_skipped_ports_are_reported() {
        let taken = "host port unavailable: Address already in use (os error 48)";
        let inventory = serde_json::json!([
            {"name":"dev","labels":{},"auto_ports":{"skipped":[{"port":3000,"reason":taken}]}},
            {"name":"smol-studio-containers","labels":{"studio.smolmachines.com/containers":"1"},
             "auto_ports":{"exclude":[],"ports":[],"skipped":[
                {"port":18086,"reason":taken},
                {"port":80,"reason":"below 1024; publish it with -p HOST:80"}]}}
        ]);
        assert_eq!(
            skipped_in(&serde_json::to_vec(&inventory).unwrap()),
            [
                (18086, taken.to_owned()),
                (80, "below 1024; publish it with -p HOST:80".to_owned())
            ]
        );
    }

    #[test]
    fn an_engine_that_rejects_a_required_option_is_named_and_other_errors_are_kept() {
        let usage = "error: unexpected argument '--auto-ports' found\n\n  tip: a similar argument exists: '--auto-graph'\n\nUsage: smolvm machine create --name <NAME>";
        let message = explain_outdated_engine(usage.into(), "/opt/old/smolvm".as_ref());
        assert!(message.contains("/opt/old/smolvm") && message.contains("--auto-ports"));
        assert!(!message.contains("Usage:"));
        assert_eq!(
            explain_outdated_engine("image pull failed".into(), "smolvm".as_ref()),
            "image pull failed"
        );
    }
}
