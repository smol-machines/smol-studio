use crate::model::{Machine, Operation, parse_machines};
use std::{
    ffi::OsString,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const INVENTORY_LIMIT: u64 = 4 * 1024 * 1024;
const LOG_LIMIT: u64 = 256 * 1024;
const ERROR_LIMIT: u64 = 64 * 1024;

// The selected CLI/engine supplies its matching assets. A Studio launched from
// a development shell must not combine that installation with another engine's
// boot binary, libraries or guest filesystem. Data/config and SSH settings stay.
pub(crate) const ENGINE_ASSET_OVERRIDES: &[&str] = &[
    "SMOLVM",
    "SMOLVM_BOOT_BINARY",
    "SMOLVM_LIB_DIR",
    "SMOLVM_AGENT_ROOTFS",
    "SMOLVM_AGENT_ROOTFS_TAR",
];

pub(crate) fn clear_engine_overrides(command: &mut Command) {
    for key in ENGINE_ASSET_OVERRIDES {
        command.env_remove(key);
    }
}

#[cfg(test)]
mod access_tests;
#[cfg(test)]
mod checkpoint_import_tests;
mod file_download;
mod folder_download;
#[cfg(all(test, unix))]
mod folder_upload_live_tests;
#[cfg(all(test, unix))]
mod setup_live_tests;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Runtime {
    pub executable: PathBuf,
    pub state_dir: Option<PathBuf>,
}

impl Runtime {
    /// Container activation belongs to the native engine; the SDK's internal
    /// machine commands intentionally expose only part of the engine CLI.
    pub(crate) fn engine_command(&self, args: &[&str]) -> Result<Command, String> {
        self.engine()
            .command_args(args.iter().map(Into::into).collect())
    }

    fn engine(&self) -> Self {
        let name = if cfg!(windows) {
            "smolvm.exe"
        } else {
            "smolvm"
        };
        let cli = self
            .executable
            .canonicalize()
            .unwrap_or_else(|_| self.executable.clone());
        let paired = cli
            .parent()
            .into_iter()
            .flat_map(|parent| [parent.join(name), parent.join("../engine").join(name)])
            .find(|path| path.is_file());
        Self {
            executable: paired.unwrap_or_else(|| find_tool(name)),
            state_dir: self.state_dir.clone(),
        }
    }

    pub fn discover() -> Self {
        let executable = std::env::var_os("SMOL_STUDIO_CLI")
            .map(PathBuf::from)
            .unwrap_or_else(|| find_tool(executable_name()));
        Self {
            executable,
            // Commands inherit this override; durable app/transfer identities
            // must retain the same root instead of recording the default one.
            state_dir: std::env::var_os("SMOLVM_DATA_DIR").map(PathBuf::from),
        }
    }

    pub fn args(&self, op: &Operation) -> Result<Vec<OsString>, String> {
        let mut args: Vec<OsString> = Vec::new();
        // The SDK documents this engine entry point for introspection that
        // the public machine noun does not expose without starting a guest.
        if matches!(
            op,
            Operation::Logs(_)
                | Operation::Stats(_)
                | Operation::ListFiles { .. }
                | Operation::TransferFile { .. }
                | Operation::SaveFolder { .. }
                | Operation::UploadFolder { .. }
        ) {
            args.push("_engine".into());
        }
        if matches!(
            op,
            Operation::Access { .. } | Operation::ConsoleExec { .. } | Operation::SecretExec { .. }
        ) || matches!(op, Operation::Create(m) if m.rosetta || !m.credentials.is_empty())
        {
            args.push("_engine".into());
        }
        args.push("machine".into());
        match op {
            Operation::ListFiles { name, path } => {
                crate::files::validate_path(path)?;
                args.extend([
                    "files".into(),
                    "--name".into(),
                    name.into(),
                    "list".into(),
                    path.into(),
                    "--json".into(),
                ]);
            }
            Operation::TransferFile {
                name,
                guest,
                local,
                upload,
            } => {
                crate::files::validate_path(guest)?;
                if !local.is_absolute() {
                    return Err("Choose an absolute local file path.".into());
                }
                args.extend(["files".into(), "--name".into(), name.into()]);
                if *upload {
                    args.extend(["upload".into(), local.as_os_str().to_owned(), guest.into()]);
                } else {
                    args.extend([
                        "download".into(),
                        guest.into(),
                        local.as_os_str().to_owned(),
                    ]);
                }
            }
            Operation::UploadFolder { name, guest, local } => {
                crate::files::validate_path(guest)?;
                if !local.is_absolute() || !local.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    return Err("Choose an existing local folder; symbolic links are not supported as the source folder.".into());
                }
                args.extend([
                    "files".into(),
                    "--name".into(),
                    name.into(),
                    "upload-folder".into(),
                    local.as_os_str().to_owned(),
                    guest.into(),
                ]);
            }
            Operation::SaveFolder { name, guest, local } => {
                crate::files::validate_path(guest)?;
                if !local.is_absolute() {
                    return Err("Choose an absolute local folder path.".into());
                }
                args.extend([
                    "files".into(),
                    "--name".into(),
                    name.into(),
                    "archive".into(),
                    guest.into(),
                    local.as_os_str().to_owned(),
                ]);
            }
            Operation::Access { name, action } => {
                use crate::machine_access::Access::*;
                match action {
                    Folders => args.extend(["mount".into(), "ls".into(), "--json".into()]),
                    Share(folder) => {
                        if !std::path::Path::new(&folder.host).is_dir()
                            || !std::path::Path::new(&folder.host).is_absolute()
                        {
                            return Err("Choose an existing host folder.".into());
                        }
                        crate::files::validate_path(&folder.guest)?;
                        if folder.guest.contains(':') || folder.guest.contains(['\n', '\r']) {
                            return Err(
                                "Enter a guest folder path without colons or line breaks.".into()
                            );
                        }
                        args.extend([
                            "mount".into(),
                            "add".into(),
                            "--volume".into(),
                            format!(
                                "{}:{}:{}",
                                folder.host,
                                folder.guest,
                                if folder.read_only { "ro" } else { "rw" }
                            )
                            .into(),
                        ]);
                    }
                    Unshare(target) => args.extend([
                        "mount".into(),
                        "remove".into(),
                        "--target".into(),
                        target.into(),
                    ]),
                    RefreshCredentials => args.extend(["credentials".into(), "refresh".into()]),
                }
                args.extend(["--name".into(), name.into()]);
            }
            Operation::ReadSettings(name) => args.extend([
                "status".into(),
                "--local".into(),
                "--name".into(),
                name.into(),
                "--json".into(),
            ]),
            Operation::UpdateSettings { original, updated } => {
                args.extend([
                    "update".into(),
                    "--local".into(),
                    "--name".into(),
                    original.name.clone().into(),
                ]);
                let changes = original.update_args(updated)?;
                if changes.is_empty() {
                    return Err("No settings have changed.".into());
                }
                args.extend(changes);
            }
            Operation::Resume(name) => args.extend([
                "resume".into(),
                "--local".into(),
                "--name".into(),
                name.into(),
            ]),
            Operation::Pause(name) => args.extend([
                "pause".into(),
                "--local".into(),
                "--name".into(),
                name.into(),
            ]),
            Operation::Stats(name) => args.extend([
                "stats".into(),
                "--name".into(),
                name.into(),
                "--json".into(),
            ]),
            Operation::Exec { name, command }
            | Operation::ConsoleExec { name, command }
            | Operation::SecretExec { name, command, .. } => {
                if command.trim().is_empty() || command.contains('\0') {
                    return Err("Enter a shell command.".into());
                }
                args.push("exec".into());
                let sdk_exec = matches!(op, Operation::Exec { .. });
                if sdk_exec {
                    args.push("--local".into());
                }
                args.extend([
                    "--name".into(),
                    name.into(),
                    "--stream".into(),
                    "--timeout".into(),
                    if sdk_exec { "60" } else { "60s" }.into(),
                ]);
                if let Operation::SecretExec { variable, file, .. } = op {
                    if !crate::machine_access::variable_name(variable) {
                        return Err("Enter a variable name, such as API_TOKEN.".into());
                    }
                    if !file.is_empty() && !std::path::Path::new(file).is_absolute() {
                        return Err("Enter an absolute path to the secret file.".into());
                    }
                    let (flag, source) = if file.is_empty() {
                        ("--secret-env", variable)
                    } else {
                        ("--secret-file", file)
                    };
                    args.extend([flag.into(), format!("{variable}={source}").into()]);
                }
                args.extend(["--".into(), "/bin/sh".into(), "-lc".into(), command.into()]);
            }
            Operation::Refresh => args.extend(["ls".into(), "--local".into(), "--json".into()]),
            Operation::Logs(name) => args.extend([
                "logs".into(),
                "--name".into(),
                name.into(),
                "--tail".into(),
                "200".into(),
            ]),
            Operation::Start(name) => args.extend([
                "start".into(),
                "--local".into(),
                "--name".into(),
                name.into(),
            ]),
            Operation::ForceStop { name, pid } => args.extend([
                "stop".into(),
                "--force".into(),
                "--name".into(),
                name.into(),
                "--pid".into(),
                pid.filter(|pid| *pid > 1)
                    .ok_or("Refresh the machine to verify its process before powering off.")?
                    .to_string()
                    .into(),
            ]),
            Operation::Stop(name) => args.extend([
                "stop".into(),
                "--local".into(),
                "--name".into(),
                name.into(),
            ]),
            Operation::Delete(name) => args.extend([
                "rm".into(),
                "--local".into(),
                "--name".into(),
                name.into(),
                "--yes".into(),
            ]),
            Operation::ImportCheckpoint {
                name,
                path,
                transfer_id,
                ports,
            } => {
                crate::machine_transfer::validate_name(name)?;
                if !path.is_absolute() {
                    return Err("The saved execution must have an absolute local path.".into());
                }
                if !transfer_id.starts_with("return-")
                    || transfer_id.len() > 128
                    || !transfer_id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err("Invalid return transfer identity.".into());
                }
                args.extend([
                    "create".into(),
                    "--local".into(),
                    "--name".into(),
                    name.into(),
                    "--from".into(),
                    path.as_os_str().to_owned(),
                    "--label".into(),
                    format!("smol.studio.transfer={transfer_id}").into(),
                ]);
                let mut seen = std::collections::HashSet::new();
                for port in ports {
                    if port.host == 0
                        || port.guest == 0
                        || !matches!(port.protocol.as_str(), "tcp" | "udp")
                        || !seen.insert((port.host, &port.protocol))
                    {
                        return Err(
                            "Review the local app ports: use unique nonzero TCP or UDP mappings."
                                .into(),
                        );
                    }
                    args.extend([
                        "--port".into(),
                        format!("{}:{}/{}", port.host, port.guest, port.protocol).into(),
                    ]);
                }
                // The checkpoint supplies devices, resources and outbound
                // policy. Passing normal create defaults would replace or
                // conflict with its captured execution.
            }
            Operation::Create(m) => {
                m.validate_local()?;
                args.extend(["create".into()]);
                if m.rosetta {
                    args.push("--rosetta".into());
                }
                if m.credentials.is_empty() && !m.rosetta {
                    args.push("--local".into());
                } else {
                    for c in &m.credentials {
                        args.extend([
                            "--credential".into(),
                            format!("{0}={0}@{1}", c.variable, c.host).into(),
                        ]);
                    }
                }
                args.extend([
                    "--name".into(),
                    m.name.clone().into(),
                    "--cpus".into(),
                    m.cpus.to_string().into(),
                    "--mem".into(),
                    m.memory_mib.to_string().into(),
                ]);
                if m.gpu {
                    args.push("--gpu".into());
                    if let Some(memory) = m.gpu_vram_mib {
                        args.extend(["--gpu-vram".into(), memory.to_string().into()]);
                    }
                }
                if !m.image.trim().is_empty() {
                    args.extend(["--image".into(), m.image.trim().into()]);
                }
                if m.network || !m.ports.is_empty() {
                    args.push("--net".into());
                }
                if m.ssh_agent {
                    args.push("--ssh-agent".into());
                }
                if !m.init_script.trim().is_empty() {
                    args.push(format!("--init={}", m.init_script).into());
                }
                for folder in &m.folders {
                    args.extend([
                        "--volume".into(),
                        format!(
                            "{}:{}:{}",
                            folder.host,
                            folder.guest,
                            if folder.read_only { "ro" } else { "rw" }
                        )
                        .into(),
                    ]);
                }
                for port in &m.ports {
                    args.extend(["--port".into(), port.argument().into()]);
                }
            }
        }
        Ok(args)
    }

    pub(crate) fn command(&self, op: &Operation) -> Result<Command, String> {
        let args = self.args(op)?;
        if matches!(op, Operation::ForceStop { .. }) {
            self.engine().command_args(args)
        } else {
            self.command_args(args)
        }
    }

    pub(crate) fn command_args(&self, args: Vec<OsString>) -> Result<Command, String> {
        #[cfg(windows)]
        if self
            .executable
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("exe"))
        {
            return Err("Choose smol.exe; script launchers are not supported.".into());
        }
        let mut command = Command::new(&self.executable);
        clear_engine_overrides(&mut command);
        if let Some(path) = &self.state_dir {
            command.env("SMOLVM_DATA_DIR", path);
            // Released 1.35 CLIs predate the data-root entry-point fix.
            // XDG paths also isolate those builds on Linux.
            #[cfg(target_os = "linux")]
            command
                .env("XDG_DATA_HOME", path.join("data"))
                .env("XDG_CONFIG_HOME", path.join("config"))
                .env("XDG_CACHE_HOME", path.join("cache"));
        }
        command
            .args(args)
            .env("NO_COLOR", "1")
            .env("RUST_LOG", "error");
        // Do not flash a console window for each inventory refresh on Windows.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        Ok(command)
    }

    pub(crate) fn execute(&self, op: &Operation, shutdown: &AtomicBool) -> Result<Payload, String> {
        self.execute_reporting(op, shutdown, None)
    }

    fn execute_reporting(
        &self,
        op: &Operation,
        shutdown: &AtomicBool,
        progress: Option<&crate::command_progress::Progress>,
    ) -> Result<Payload, String> {
        if let Operation::ForceStop { name, pid } = op {
            let Payload::Machines(machines) = self.execute(&Operation::Refresh, shutdown)? else {
                return Err("Could not verify the machine state.".into());
            };
            let machine = machines
                .iter()
                .find(|m| &m.name == name)
                .ok_or("This machine is no longer available.")?;
            if machine.state == "stopped" {
                return if machine.pid.is_none() {
                    Ok(Payload::Completed)
                } else {
                    Err("The runtime reports stopped but still lists a process. Power-off could not be verified.".into())
                };
            }
            if machine.pid != *pid || !machine.can_stop() {
                return Err("The machine changed. Select it again before force stopping.".into());
            }
        }
        if let Operation::Start(name) | Operation::Resume(name) = op {
            crate::machine_transfer::retained::check_local_start(self, name, shutdown)?;
        }
        if let Operation::UpdateSettings { original, .. } = op {
            let Payload::Settings(current) =
                self.execute(&Operation::ReadSettings(original.name.clone()), shutdown)?
            else {
                return Err("Cannot recheck the machine's current settings.".into());
            };
            if current.as_ref() != original.as_ref() {
                return Err("This machine changed since you opened its settings. Reload before applying changes.".into());
            }
        }
        let limit = match op {
            Operation::Refresh | Operation::ReadSettings(_) | Operation::ListFiles { .. } => {
                INVENTORY_LIMIT
            }
            Operation::Logs(_) | Operation::Exec { .. } | Operation::ConsoleExec { .. } => {
                LOG_LIMIT
            }
            _ => ERROR_LIMIT,
        };
        let timeout = if op.is_mutation() {
            Duration::from_secs(600)
        } else {
            Duration::from_secs(15)
        };
        if let Operation::SaveFolder { name, guest, local } = op {
            folder_download::download(self, name, guest, local, shutdown)?;
            return Ok(Payload::Completed);
        }
        if let Operation::TransferFile {
            name,
            guest,
            local,
            upload: false,
        } = op
        {
            file_download::download(self, name, guest, local, shutdown)?;
            return Ok(Payload::Completed);
        }
        if let Operation::SecretExec { name, .. } = op {
            // Guest output can contain the secret. Never publish it to the progress log.
            let result = capture_controlled(
                &mut self.command(op)?,
                Duration::from_secs(75),
                ERROR_LIMIT,
                shutdown,
                OutputMode::Discard,
            )?;
            let status = result
                .code
                .map_or_else(|| "interrupted".to_string(), |code| code.to_string());
            return Ok(Payload::Output {
                name: name.clone(),
                text: format!("Exit status: {status} (secret command output hidden)"),
            });
        }
        if let Operation::Exec { name, .. } | Operation::ConsoleExec { name, .. } = op {
            let fallback = crate::command_progress::Progress::new(|| {});
            let report = progress.unwrap_or(&fallback);
            report.begin(format!("Command in {name}"));
            let result = self.command(op).and_then(|command| {
                report.capture_exit(command, Duration::from_secs(75), shutdown)
            });
            report.finish(matches!(result, Ok(0)));
            let snapshot = report
                .snapshot_after(0)
                .expect("command report initialized");
            let outcome = match result {
                Ok(code) => format!("Exit status: {code}"),
                Err(error) => format!("Command error: {error}"),
            };
            return Ok(Payload::Output {
                name: name.clone(),
                text: format!(
                    "{}{}\n{outcome}",
                    if snapshot.discarded {
                        "Recent output only; older output was discarded.\n\n"
                    } else {
                        ""
                    },
                    snapshot.text
                ),
            });
        }
        let mut command = self.command(op)?;
        let output = capture(&mut command, timeout, limit, shutdown)?;
        match op {
            Operation::ForceStop { name, .. } => {
                let Payload::Machines(rows) = self.execute(&Operation::Refresh, shutdown)? else {
                    return Err("Could not verify the machine after power-off.".into());
                };
                match rows.iter().find(|m| &m.name == name) {
                    Some(m) if m.state == "stopped" && m.pid.is_none() => Ok(Payload::Completed),
                    Some(m) => Err(format!(
                        "After power-off, the runtime reports {name} as {} (PID {:?}). Refresh to review its current execution.",
                        m.state, m.pid
                    )),
                    None => Err(format!(
                        "{name} disappeared from the inventory during power-off."
                    )),
                }
            }
            Operation::Access {
                name,
                action: crate::machine_access::Access::Folders,
            } => {
                let folders = serde_json::from_slice(&output)
                    .map_err(|e| format!("Cannot read live folders: {e}"))?;
                Ok(Payload::LiveFolders {
                    name: name.clone(),
                    folders,
                })
            }
            Operation::Refresh => parse_machines(&output).map(Payload::Machines),
            Operation::ListFiles { name, path } => {
                crate::files::Listing::parse(&output, path).map(|listing| Payload::Files {
                    name: name.clone(),
                    listing,
                })
            }
            Operation::ReadSettings(name) => {
                crate::machine_settings::Settings::parse(&output, name)
                    .map(|settings| Payload::Settings(Box::new(settings)))
            }
            Operation::Stats(name) => {
                let value: serde_json::Value = serde_json::from_slice(&output)
                    .map_err(|e| format!("Cannot read machine statistics: {e}"))?;
                Ok(Payload::Output {
                    name: name.clone(),
                    text: serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?,
                })
            }
            Operation::Logs(name) => Ok(Payload::Logs {
                name: name.clone(),
                text: String::from_utf8_lossy(&output).into_owned(),
            }),
            _ => Ok(Payload::Completed),
        }
    }
}

/// GUI launches often have a minimal PATH, especially from Finder on macOS.
pub fn find_tool(name: &str) -> PathBuf {
    let mut candidates = Vec::new();
    if let Some(parent) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
    {
        candidates.push(parent.join(name));
        candidates.push(parent.join("runtime").join(name));
        #[cfg(target_os = "macos")]
        if let Some(contents) = parent.parent() {
            candidates.push(contents.join("Resources/runtime").join(name));
        }

        candidates.push(parent.join("runtime/bin").join(name));
        candidates.push(parent.join("engine").join(name));
        #[cfg(target_os = "macos")]
        if let Some(contents) = parent.parent() {
            candidates.push(contents.join("Resources/engine").join(name));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|p| p.join(name)));
    }
    if let Some(base) = directories::BaseDirs::new() {
        for relative in [".smolvm", ".local/bin", ".docker/bin", ".smol/bin"] {
            candidates.push(base.home_dir().join(relative).join(name));
        }
    }
    #[cfg(unix)]
    for directory in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        candidates.push(PathBuf::from(directory).join(name));
    }
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("ProgramFiles") {
        candidates.push(
            PathBuf::from(path)
                .join("Docker/Docker/resources/bin")
                .join(name),
        );
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| name.into())
}

fn executable_name() -> &'static str {
    if cfg!(windows) { "smol.exe" } else { "smol" }
}

/// File captures avoid pipe-reader threads and inherited pipes held open by
/// long-lived VMM children. Only bounded output is ever loaded into memory.
/// Files are anonymous/owner-only and removed when the command completes.
pub(crate) struct Captured {
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) code: Option<i32>,
    pub(crate) success: bool,
}
pub(crate) fn capture(
    command: &mut Command,
    timeout: Duration,
    limit: u64,
    shutdown: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let output = capture_process(command, timeout, limit, shutdown)?;
    if !output.success {
        return Err(runtime_error(&output.stderr, output.code));
    }
    Ok(output.stdout)
}
pub(crate) fn capture_process(
    command: &mut Command,
    timeout: Duration,
    limit: u64,
    shutdown: &AtomicBool,
) -> Result<Captured, String> {
    capture_controlled(command, timeout, limit, shutdown, OutputMode::Capture)
}

/// The public CLI watches stdin EOF to cancel its nested operation cleanly.
pub(crate) fn capture_cooperative(
    command: &mut Command,
    timeout: Duration,
    limit: u64,
    shutdown: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let output = capture_controlled(command, timeout, limit, shutdown, OutputMode::Cooperative)?;
    if !output.success {
        return Err(runtime_error(&output.stderr, output.code));
    }
    Ok(output.stdout)
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum OutputMode {
    Capture,
    Progress,
    Cooperative,
    Discard,
}

pub(crate) fn capture_controlled(
    command: &mut Command,
    timeout: Duration,
    limit: u64,
    shutdown: &AtomicBool,
    mode: OutputMode,
) -> Result<Captured, String> {
    // Buildx writes its ordinary progress transcript to stderr.
    let stderr_limit = if mode == OutputMode::Progress {
        limit
    } else {
        ERROR_LIMIT
    };
    let cooperative = mode == OutputMode::Cooperative;
    let mut stdout = tempfile::tempfile().map_err(|e| e.to_string())?;
    let mut stderr = tempfile::tempfile().map_err(|e| e.to_string())?;
    command
        .stdin(if cooperative {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(if mode == OutputMode::Discard {
            Stdio::null()
        } else {
            stdout.try_clone().map_err(|e| e.to_string())?.into()
        })
        .stderr(if mode == OutputMode::Discard {
            Stdio::null()
        } else {
            stderr.try_clone().map_err(|e| e.to_string())?.into()
        });
    let mut child = command.spawn().map_err(|e| {
        format!(
            "Cannot launch {}: {e}. Check the installed executable and Settings.",
            command.get_program().to_string_lossy()
        )
    })?;
    let mut control = child.stdin.take();
    let mut stopping = None;
    let start = Instant::now();
    let outcome = loop {
        let reason = if shutdown.load(Ordering::Relaxed) {
            Some("Studio closed; the command was interrupted. Check machine state before retrying.")
        } else if start.elapsed() >= timeout {
            Some(
                "The runtime command timed out. Its operation may have partially completed; refresh machine state before retrying.",
            )
        } else if stdout.metadata().map(|m| m.len() > limit).unwrap_or(true)
            || stderr
                .metadata()
                .map(|m| m.len() > stderr_limit)
                .unwrap_or(true)
        {
            Some(
                "Runtime output exceeded Studio's display limit. Use the CLI to inspect the full output.",
            )
        } else {
            None
        };
        if let Some(reason) = reason {
            let (_, since) = stopping.get_or_insert((reason, Instant::now()));
            control = None;
            if !cooperative
                || since.elapsed() >= Duration::from_secs(5)
                || stdout.metadata().map(|m| m.len() > limit).unwrap_or(true)
                || stderr
                    .metadata()
                    .map(|m| m.len() > stderr_limit)
                    .unwrap_or(true)
            {
                let _ = child.kill();
                let _ = child.wait();
                break Err(reason.to_string());
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                break match stopping {
                    Some((reason, _)) => Err(reason.to_string()),
                    None => Ok(status),
                };
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("Could not wait for the runtime: {e}"));
            }
        }
    }?;
    drop(control);
    Ok(Captured {
        stdout: read_limited(&mut stdout, limit)?,
        stderr: read_limited(&mut stderr, stderr_limit)?,
        code: outcome.code(),
        success: outcome.success(),
    })
}

fn read_limited(file: &mut std::fs::File, limit: u64) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("Runtime output exceeded Studio's display limit.".into());
    }
    Ok(bytes)
}

pub(crate) fn runtime_error(bytes: &[u8], code: Option<i32>) -> String {
    let text = String::from_utf8_lossy(bytes);
    // Structured errors may follow tracing/provisioning output on stderr.
    for line in text.lines().rev() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
            && let Some(message) = v["error"]["message"].as_str()
        {
            return message.to_owned();
        }
    }
    if text.trim().is_empty() {
        format!("SmolVM exited unsuccessfully (code {code:?}).")
    } else {
        text.trim().chars().take(4096).collect()
    }
}

#[derive(Debug)]
pub enum Payload {
    LiveFolders {
        name: String,
        folders: Vec<crate::machine_access::LiveFolder>,
    },
    Machines(Vec<Machine>),
    Files {
        name: String,
        listing: crate::files::Listing,
    },
    Settings(Box<crate::machine_settings::Settings>),
    Logs {
        name: String,
        text: String,
    },
    Output {
        name: String,
        text: String,
    },
    Completed,
}

pub struct Completion {
    pub operation: Operation,
    pub elapsed: Duration,
    pub result: Result<Payload, String>,
    pub cancelled: bool,
}

pub struct Worker {
    requests: Option<mpsc::SyncSender<Work>>,
    pub responses: mpsc::Receiver<Completion>,
    pub console: crate::command_progress::Progress,
    shutdown: Arc<AtomicBool>,
    active: Arc<Mutex<Option<Cancellation>>>,
    thread: Option<thread::JoinHandle<()>>,
}

struct Work {
    runtime: Runtime,
    operation: Operation,
    interrupted: Arc<AtomicBool>,
    app_hold: Option<crate::app_routes::LocalHold>,
}
struct Cancellation {
    interrupted: Arc<AtomicBool>,
    transfer: bool,
    graceful_stop: bool,
}

impl Worker {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let wake = Arc::new(wake);
        let report_wake = wake.clone();
        let console = crate::command_progress::Progress::new(move || report_wake());
        let report = console.clone();
        let (requests, incoming) = mpsc::sync_channel::<Work>(1);
        let (outgoing, responses) = mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop = shutdown.clone();
        let active = Arc::new(Mutex::new(None));
        let current = active.clone();
        let thread = thread::spawn(move || {
            while let Ok(Work {
                runtime,
                operation,
                interrupted,
                app_hold,
            }) = incoming.recv()
            {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let started = Instant::now();
                let result = if interrupted.load(Ordering::Acquire) {
                    Err("Transfer stopped before it started.".into())
                } else {
                    runtime.execute_reporting(&operation, &interrupted, Some(&report))
                };
                let cancelled = result.is_err() && interrupted.load(Ordering::Acquire);
                drop(app_hold);
                *current.lock().unwrap() = None;
                if outgoing
                    .send(Completion {
                        operation,
                        elapsed: started.elapsed(),
                        result,
                        cancelled,
                    })
                    .is_err()
                {
                    break;
                }
                wake();
            }
        });
        Self {
            requests: Some(requests),
            responses,
            console,
            shutdown,
            active,
            thread: Some(thread),
        }
    }

    pub fn submit(&self, runtime: Runtime, operation: Operation) -> Result<(), String> {
        self.submit_with_app_hold(runtime, operation, None)
    }

    pub fn submit_with_app_hold(
        &self,
        runtime: Runtime,
        operation: Operation,
        app_hold: Option<crate::app_routes::LocalHold>,
    ) -> Result<(), String> {
        let mut active = self.active.lock().unwrap();
        if active.is_some() {
            return Err("The runtime is busy. Wait for the current operation.".into());
        }
        let interrupted = Arc::new(AtomicBool::new(false));
        let graceful_stop = matches!(&operation, Operation::Stop(_));
        let transfer = matches!(
            operation,
            Operation::TransferFile { .. }
                | Operation::SaveFolder { .. }
                | Operation::UploadFolder { .. }
        );
        self.requests
            .as_ref()
            .ok_or("Runtime worker is closed")?
            .try_send(Work {
                runtime,
                operation,
                interrupted: interrupted.clone(),
                app_hold,
            })
            .map_err(|_| "The runtime is busy. Wait for the current operation.".to_string())?;
        *active = Some(Cancellation {
            interrupted,
            graceful_stop,
            transfer,
        });
        Ok(())
    }

    pub fn interrupt_graceful_stop(&self) {
        if let Some(active) = self
            .active
            .lock()
            .unwrap()
            .as_ref()
            .filter(|a| a.graceful_stop)
        {
            active.interrupted.store(true, Ordering::Release);
        }
    }

    pub fn transfer_cancellation(&self) -> Option<Arc<AtomicBool>> {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .filter(|active| active.transfer)
            .map(|active| active.interrupted.clone())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(active) = self.active.lock().unwrap().as_ref() {
            active.interrupted.store(true, Ordering::Release);
        }
        self.requests.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    #[ignore = "requires SMOL_STUDIO_BUNDLE_CLI and a working local hypervisor"]
    fn selected_bundle_boots_with_unrelated_inherited_engine_assets() {
        const CHILD: &str = "SMOL_STUDIO_BUNDLE_ENV_TEST";
        let Some(root) = std::env::var_os(CHILD) else {
            let root = tempfile::Builder::new()
                .prefix("sse-")
                .tempdir_in("/tmp")
                .unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "runtime::tests::selected_bundle_boots_with_unrelated_inherited_engine_assets",
                    "--ignored",
                    "--nocapture",
                ])
                .env(CHILD, root.path())
                .env("SMOLVM_CONFIG", root.path().join("config.toml"));
            for key in [
                "SMOLVM",
                "SMOLVM_BOOT_BINARY",
                "SMOLVM_LIB_DIR",
                "SMOLVM_AGENT_ROOTFS",
                "SMOLVM_AGENT_ROOTFS_TAR",
            ] {
                child.env(key, "/another-installation/fixture");
            }
            let output = child.output().unwrap();
            if !output.status.success() {
                let preserved = root.keep();
                panic!(
                    "Owned test state preserved at {}: {}\n{}",
                    preserved.display(),
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            return;
        };
        let runtime = Runtime {
            executable: std::env::var_os("SMOL_STUDIO_BUNDLE_CLI")
                .expect("SMOL_STUDIO_BUNDLE_CLI")
                .into(),
            state_dir: Some(PathBuf::from(root).join("state")),
        };
        let stop = AtomicBool::new(false);
        let name = "studio-env-owned".to_owned();
        assert!(
            matches!(runtime.execute(&Operation::Refresh, &stop).unwrap(), Payload::Machines(ref m) if m.is_empty())
        );
        let result = (|| -> Result<(), String> {
            runtime.execute(
                &Operation::Create(NewMachine {
                    name: name.clone(),
                    cpus: 1,
                    memory_mib: 256,
                    ..Default::default()
                }),
                &stop,
            )?;
            runtime.execute(&Operation::Start(name.clone()), &stop)?;
            let output = runtime.execute(
                &Operation::Exec {
                    name: name.clone(),
                    command: "printf selected-engine".into(),
                },
                &stop,
            )?;
            if !matches!(output, Payload::Output { ref text, .. } if text.contains("selected-engine"))
            {
                return Err("Selected bundle did not execute the command.".into());
            }
            let terminal = crate::terminal::Terminal::start(runtime.clone(), name.clone(), || {});
            // Interactive startup flushes queued host input when switching to
            // raw mode. Wait for the bare guest's prompt before typing.
            let ready_deadline = Instant::now() + Duration::from_secs(15);
            loop {
                let state = terminal.state.lock().unwrap();
                if state.exited {
                    return Err(format!("Selected bundle terminal failed: {}", state.status));
                }
                if state.parser.screen().contents().trim_end().ends_with('#') {
                    break;
                }
                if Instant::now() >= ready_deadline {
                    return Err(format!(
                        "Selected bundle terminal not ready: {}",
                        state.status
                    ));
                }
                drop(state);
                thread::sleep(Duration::from_millis(10));
            }
            terminal.input(b"printf 'selected-pty\\n'; exit\r".to_vec())?;
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                let state = terminal.state.lock().unwrap();
                if state.exited && state.status != "Shell exited (0)" {
                    return Err(format!("Selected bundle terminal failed: {}", state.status));
                }
                // The child can be reaped before the PTY reader drains its output.
                // Require a separate output line, not the echoed input command.
                if state.exited
                    && state
                        .parser
                        .screen()
                        .contents()
                        .lines()
                        .any(|line| line.trim() == "selected-pty")
                {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "Selected bundle terminal timed out: {}; screen: {:?}",
                        state.status,
                        state.parser.screen().contents()
                    ));
                }
                drop(state);
                thread::sleep(Duration::from_millis(10));
            }
            runtime.execute(&Operation::Stop(name.clone()), &stop)?;
            Ok(())
        })();
        // Clean up the owned record even when boot/exec/terminal validation fails.
        if let Payload::Machines(machines) = runtime.execute(&Operation::Refresh, &stop).unwrap() {
            for machine in machines {
                assert_eq!(machine.name, name);
                runtime
                    .execute(&Operation::Delete(name.clone()), &stop)
                    .unwrap();
            }
        }
        assert!(
            matches!(runtime.execute(&Operation::Refresh, &stop).unwrap(), Payload::Machines(ref m) if m.is_empty())
        );
        result.unwrap();
    }

    #[test]
    fn discovered_data_root_keeps_saved_machine_identity_scoped() {
        const CHILD: &str = "SMOL_STUDIO_DATA_ROOT_TEST";
        let Some(root) = std::env::var_os(CHILD) else {
            let root = tempfile::tempdir().unwrap();
            let mut identities = Vec::new();
            for name in ["first", "second"] {
                let directory = root.path().join(name);
                std::fs::create_dir(&directory).unwrap();
                let output = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "runtime::tests::discovered_data_root_keeps_saved_machine_identity_scoped",
                        "--nocapture",
                    ])
                    .env(CHILD, &directory)
                    .env("SMOLVM_DATA_DIR", &directory)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                identities.push(std::fs::read(directory.join("identity.json")).unwrap());
            }
            assert_ne!(
                identities[0], identities[1],
                "Same-named machines in different data roots must not share app or transfer identities"
            );
            return;
        };
        let root = PathBuf::from(root);
        let runtime = Runtime::discover();
        assert_eq!(runtime.state_dir.as_ref(), Some(&root));
        // A durable transfer record must retain its original root after restart.
        let restored: Runtime =
            serde_json::from_slice(&serde_json::to_vec(&runtime).unwrap()).unwrap();
        let command = restored.command_args(Vec::new()).unwrap();
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "SMOLVM_DATA_DIR" && value == Some(root.as_os_str()))
        );
        let identity = crate::app_routes::Resource::local(&restored, "same-name", 1).unwrap();
        std::fs::write(
            root.join("identity.json"),
            serde_json::to_vec(&identity).unwrap(),
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn selected_runtime_and_terminal_ignore_inherited_engine_assets() {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "SMOL_STUDIO_RUNTIME_ENV_TEST";
        let Some(root) = std::env::var_os(CHILD) else {
            let root = tempfile::tempdir().unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "runtime::tests::selected_runtime_and_terminal_ignore_inherited_engine_assets",
                    "--nocapture",
                ])
                .env(CHILD, root.path())
                .env("SMOLVM_CONFIG", root.path().join("chosen-config"))
                .env("SSH_AUTH_SOCK", root.path().join("chosen-agent"));
            for key in [
                "SMOLVM",
                "SMOLVM_BOOT_BINARY",
                "SMOLVM_LIB_DIR",
                "SMOLVM_AGENT_ROOTFS",
                "SMOLVM_AGENT_ROOTFS_TAR",
            ] {
                child.env(key, "/another-installation/fixture");
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        let root = PathBuf::from(root);
        let executable = root.join("chosen smol");
        crate::test_support::write_executable(&executable, r#"#!/bin/sh
if [ -n "${SMOLVM+x}${SMOLVM_BOOT_BINARY+x}${SMOLVM_LIB_DIR+x}${SMOLVM_AGENT_ROOTFS+x}${SMOLVM_AGENT_ROOTFS_TAR+x}" ]; then
  echo 'runtime override leaked' >&2; exit 7
fi
[ "$SMOLVM_DATA_DIR" = "$SMOL_STUDIO_RUNTIME_ENV_TEST/state" ] || exit 8
[ "$SMOLVM_CONFIG" = "$SMOL_STUDIO_RUNTIME_ENV_TEST/chosen-config" ] || exit 9
[ "$SSH_AUTH_SOCK" = "$SMOL_STUDIO_RUNTIME_ENV_TEST/chosen-agent" ] || exit 10
case "$*" in
  'machine ls --local --json') printf '[]\n' ;;
  '_engine machine exec --name env-fixture -it -- /bin/sh -l') printf 'selected terminal\n' ;;
  *) exit 11 ;;
esac
"#).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = Runtime {
            executable,
            state_dir: Some(root.join("state")),
        };
        let inventory = runtime.execute(&Operation::Refresh, &AtomicBool::new(false));
        let terminal = crate::terminal::Terminal::start(runtime, "env-fixture".into(), || {});
        let deadline = Instant::now() + Duration::from_secs(5);
        let terminal_ok = loop {
            let state = terminal.state.lock().unwrap();
            if state.exited {
                break state
                    .parser
                    .screen()
                    .contents()
                    .contains("selected terminal");
            }
            drop(state);
            assert!(Instant::now() < deadline, "fixture terminal did not exit");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(
            matches!(inventory, Ok(Payload::Machines(ref m)) if m.is_empty()) && terminal_ok,
            "selected runtime: {inventory:?}; selected terminal succeeded: {terminal_ok}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cooperative_cancellation_waits_for_the_cli_to_release_its_operation() {
        let directory = tempfile::tempdir().unwrap();
        let ready = directory.path().join("ready");
        let stopped = directory.path().join("stopped");
        let cancelled = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let observer = scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(5);
                while !ready.exists() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(10));
                }
                assert!(ready.exists(), "control pipe process did not start");
                cancelled.store(true, Ordering::Release);
            });
            let mut command = Command::new("sh");
            command
                .args([
                    "-c",
                    "touch \"$1\"; cat >/dev/null; printf cleaned > \"$2\"",
                    "control-test",
                ])
                .arg(&ready)
                .arg(&stopped);
            assert!(
                capture_cooperative(&mut command, Duration::from_secs(10), 1024, &cancelled)
                    .is_err()
            );
            observer.join().unwrap();
        });
        assert_eq!(std::fs::read_to_string(stopped).unwrap(), "cleaned");
    }
    use crate::model::NewMachine;

    #[test]
    #[ignore = "requires an updated public Smol CLI and a working local hypervisor"]
    fn live_machine_settings_preserve_data_and_reject_stale_edits() {
        use crate::machine_settings::{Folder, FolderMode, Port, Protocol, Settings};
        let executable =
            std::env::var_os("SMOL_STUDIO_SETTINGS_CLI").expect("SMOL_STUDIO_SETTINGS_CLI");
        // macOS's default temporary directory is too long for a nested vsock
        // socket; keep this isolated hypervisor fixture under the short /tmp.
        #[cfg(target_os = "macos")]
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        #[cfg(not(target_os = "macos"))]
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let host = temp.path().join("host folder with spaces");
        let staged = temp.path().join("staged folder");
        std::fs::create_dir_all(&host).unwrap();
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(host.join("input"), "host-input").unwrap();
        std::fs::write(staged.join("input"), "staged-input").unwrap();
        let runtime = Runtime {
            executable: executable.into(),
            state_dir: Some(state.clone()),
        };
        let name = "studio-settings-owned".to_string();
        let stop = AtomicBool::new(false);
        struct Cleanup(Runtime, String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let stop = AtomicBool::new(false);
                let _ = self.0.execute(&Operation::Stop(self.1.clone()), &stop);
                let _ = self.0.execute(&Operation::Delete(self.1.clone()), &stop);
            }
        }
        let read = |runtime: &Runtime| -> Settings {
            let Payload::Settings(settings) = runtime
                .execute(&Operation::ReadSettings(name.clone()), &stop)
                .unwrap()
            else {
                panic!("expected settings")
            };
            *settings
        };
        let mut create = Command::new(&runtime.executable);
        create
            .args(
                runtime
                    .args(&Operation::Create(NewMachine {
                        name: name.clone(),
                        cpus: 1,
                        memory_mib: 512,
                        folders: vec![crate::model::SharedFolder {
                            host: host.to_str().unwrap().into(),
                            guest: "/shared".into(),
                            read_only: true,
                        }],
                        ..Default::default()
                    }))
                    .unwrap(),
            )
            .args([
                "--storage",
                "1",
                "--overlay",
                "1",
                "--label",
                "studio-settings-kept=retained",
            ])
            .env("SMOLVM_DATA_DIR", &state);
        #[cfg(target_os = "linux")]
        create
            .env("XDG_DATA_HOME", state.join("data"))
            .env("XDG_CONFIG_HOME", state.join("config"))
            .env("XDG_CACHE_HOME", state.join("cache"));
        capture(&mut create, Duration::from_secs(120), ERROR_LIMIT, &stop).unwrap();
        let cleanup = Cleanup(runtime.clone(), name.clone());
        let labels = || {
            let mut status = Command::new(&runtime.executable);
            status
                .args(
                    runtime
                        .args(&Operation::ReadSettings(name.clone()))
                        .unwrap(),
                )
                .envs(
                    create
                        .get_envs()
                        .filter_map(|(key, value)| value.map(|value| (key, value))),
                );
            let bytes =
                capture(&mut status, Duration::from_secs(15), INVENTORY_LIMIT, &stop).unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["labels"].clone()
        };
        assert_eq!(labels()["studio-settings-kept"], "retained");
        runtime
            .execute(&Operation::Start(name.clone()), &stop)
            .unwrap();
        runtime
            .execute(
                &Operation::Exec {
                    name: name.clone(),
                    command: "printf before-growth > /workspace/before-growth".into(),
                },
                &stop,
            )
            .unwrap();
        runtime
            .execute(&Operation::Stop(name.clone()), &stop)
            .unwrap();
        let original = read(&runtime);
        assert_eq!(original.shared_folders[0].mode, FolderMode::ReadOnly);
        let mut updated = original.clone();
        updated.cpus = 2;
        updated.memory_mib = 768;
        updated.network = true;
        updated.storage_gb = Some(2);
        updated.overlay_gb = Some(2);
        updated.shared_folders[0].mode = FolderMode::ReadWrite;
        updated.shared_folders.push(Folder {
            host: std::fs::canonicalize(&staged)
                .unwrap()
                .to_str()
                .unwrap()
                .into(),
            guest: "/staged".into(),
            mode: FolderMode::Staged,
        });
        let (listener, udp, host_port) = (0..32)
            .find_map(|_| {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
                let port = listener.local_addr().ok()?.port();
                let udp = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, port)).ok()?;
                Some((listener, udp, port))
            })
            .expect("an unused TCP and UDP port");
        updated.port_mappings = vec![
            Port {
                host: host_port,
                guest: 8080,
                protocol: Protocol::Tcp,
            },
            Port {
                host: host_port,
                guest: 5353,
                protocol: Protocol::Udp,
            },
        ];
        runtime
            .execute(
                &Operation::UpdateSettings {
                    original: Box::new(original.clone()),
                    updated: Box::new(updated.clone()),
                },
                &stop,
            )
            .unwrap();
        assert_eq!(labels()["studio-settings-kept"], "retained");
        let saved = read(&runtime);
        assert_eq!(saved, updated);
        let error = runtime
            .execute(
                &Operation::UpdateSettings {
                    original: Box::new(original),
                    updated: Box::new(updated.clone()),
                },
                &stop,
            )
            .unwrap_err();
        assert!(error.contains("changed since"), "{error}");
        drop((listener, udp));
        runtime
            .execute(&Operation::Start(name.clone()), &stop)
            .unwrap();
        let error = runtime
            .execute(
                &Operation::UpdateSettings {
                    original: Box::new(updated.clone()),
                    updated: Box::new(updated.clone()),
                },
                &stop,
            )
            .unwrap_err();
        assert!(error.contains("changed since"), "{error}");
        let Payload::Output { text, .. } = runtime.execute(&Operation::Exec { name: name.clone(), command: "set -x; test \"$(cat /workspace/before-growth)\" = before-growth && test \"$(cat /shared/input)\" = host-input && test \"$(cat /staged/input)\" = staged-input && printf shared-write > /shared/output && printf staged-write > /staged/output && printf persistent-data > /workspace/settings-payload && printf settings-ok".into() }, &stop).unwrap() else { panic!("expected output") };
        assert!(text.contains("settings-ok"), "{text}");
        assert_eq!(
            std::fs::read_to_string(host.join("output")).unwrap(),
            "shared-write"
        );
        runtime
            .execute(&Operation::Stop(name.clone()), &stop)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(staged.join("output")).unwrap(),
            "staged-write"
        );
        let original = read(&runtime);
        let mut updated = original.clone();
        updated.shared_folders.clear();
        updated.port_mappings.clear();
        updated.network = false;
        runtime
            .execute(
                &Operation::UpdateSettings {
                    original: Box::new(original),
                    updated: Box::new(updated.clone()),
                },
                &stop,
            )
            .unwrap();
        assert_eq!(read(&runtime), updated);
        runtime
            .execute(&Operation::Start(name.clone()), &stop)
            .unwrap();
        let Payload::Output { text, .. } = runtime
            .execute(
                &Operation::Exec {
                    name: name.clone(),
                    command: "set -x; cat /workspace/settings-payload".into(),
                },
                &stop,
            )
            .unwrap()
        else {
            panic!("expected output")
        };
        assert!(text.contains("persistent-data"), "{text}");
        drop(cleanup);
        let Payload::Machines(machines) = runtime.execute(&Operation::Refresh, &stop).unwrap()
        else {
            panic!("expected inventory")
        };
        assert!(machines.is_empty());
    }

    #[test]
    #[ignore = "requires updated public Smol CLI, working hypervisor and registry access"]
    fn live_files_browse_transfer_and_preserve_failed_download() {
        let executable = std::env::var_os("SMOL_STUDIO_FILES_CLI").expect("SMOL_STUDIO_FILES_CLI");
        #[cfg(target_os = "macos")]
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        #[cfg(not(target_os = "macos"))]
        let temp = tempfile::tempdir().unwrap();
        let runtime = Runtime {
            executable: executable.into(),
            state_dir: Some(temp.path().join("state")),
        };
        let stop = AtomicBool::new(false);
        struct Cleanup(Runtime, String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let stop = AtomicBool::new(false);
                let _ = self.0.execute(&Operation::Stop(self.1.clone()), &stop);
                let _ = self.0.execute(&Operation::Delete(self.1.clone()), &stop);
            }
        }
        for (name, image) in [("files-bare", ""), ("files-image", "alpine:3.21")] {
            runtime
                .execute(
                    &Operation::Create(NewMachine {
                        name: name.into(),
                        image: image.into(),
                        network: !image.is_empty(),
                        cpus: 1,
                        memory_mib: 512,
                        ..Default::default()
                    }),
                    &stop,
                )
                .unwrap();
            let cleanup = Cleanup(runtime.clone(), name.into());
            let list = |path: &str| Operation::ListFiles {
                name: name.into(),
                path: path.into(),
            };
            assert!(runtime.execute(&list("/workspace"), &stop).is_err());
            let Payload::Machines(rows) = runtime.execute(&Operation::Refresh, &stop).unwrap()
            else {
                panic!("inventory")
            };
            assert_eq!(rows[0].state, "created");
            runtime
                .execute(&Operation::Start(name.into()), &stop)
                .unwrap();
            let Payload::Output { text, .. } = runtime.execute(&Operation::Exec { name: name.into(), command: "mkdir -p /workspace/folder; printf hidden > /workspace/.hidden; printf workload > /root/studio-file-probe; ln -s /missing /workspace/dangling; printf prepared".into() }, &stop).unwrap() else { panic!("output") };
            assert!(text.contains("prepared"), "{text}");
            let source = temp.path().join("payload ; $(true).bin");
            let payload: Vec<u8> = (0..18 * 1024 * 1024).map(|n| (n % 251) as u8).collect();
            std::fs::write(&source, &payload).unwrap();
            let guest = "/workspace/payload ; $(true).bin";
            let transfer = |guest: &str, local: &std::path::Path, upload| Operation::TransferFile {
                name: name.into(),
                guest: guest.into(),
                local: local.into(),
                upload,
            };
            runtime
                .execute(&transfer(guest, &source, true), &stop)
                .unwrap();
            let Payload::Files { listing, .. } =
                runtime.execute(&list("/workspace"), &stop).unwrap()
            else {
                panic!("listing")
            };
            assert!(
                listing
                    .entries
                    .iter()
                    .any(|e| e.name == "payload ; $(true).bin"
                        && e.kind == "file"
                        && e.size == payload.len() as u64)
            );
            assert!(listing.entries.iter().any(|e| e.name == ".hidden"));
            assert!(
                listing
                    .entries
                    .iter()
                    .any(|e| e.name == "dangling" && e.kind == "symlink")
            );
            assert!(
                listing
                    .entries
                    .iter()
                    .any(|e| e.name == "folder" && e.kind == "dir")
            );
            let Payload::Files { listing, .. } = runtime.execute(&list("/root"), &stop).unwrap()
            else {
                panic!("root listing")
            };
            assert!(
                listing
                    .entries
                    .iter()
                    .any(|e| e.name == "studio-file-probe")
            );
            let download = temp.path().join("download.bin");
            std::fs::write(&download, b"existing data").unwrap();
            assert!(
                runtime
                    .execute(&transfer("/workspace/missing", &download, false), &stop)
                    .is_err()
            );
            assert_eq!(std::fs::read(&download).unwrap(), b"existing data");
            runtime
                .execute(&transfer(guest, &download, false), &stop)
                .unwrap();
            assert_eq!(std::fs::read(&download).unwrap(), payload);
            assert!(
                runtime
                    .execute(
                        &transfer("/workspace/no-directory-upload", temp.path(), true),
                        &stop
                    )
                    .is_err()
            );
            assert!(!std::fs::read_dir(temp.path()).unwrap().any(|e| {
                e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".smol-download-")
            }));
            runtime
                .execute(&Operation::Stop(name.into()), &stop)
                .unwrap();
            assert!(runtime.execute(&list("/workspace"), &stop).is_err());
            drop(cleanup);
        }
        let Payload::Machines(rows) = runtime.execute(&Operation::Refresh, &stop).unwrap() else {
            panic!("inventory")
        };
        assert!(rows.is_empty());
    }

    #[test]
    fn vulkan_create_arguments_follow_local_settings() {
        let runtime = Runtime {
            executable: "smol".into(),
            state_dir: None,
        };
        let mut draft = NewMachine {
            name: "gpu-test".into(),
            ..Default::default()
        };
        let args = |m: &NewMachine| runtime.args(&Operation::Create(m.clone()));
        assert!(!args(&draft).unwrap().iter().any(|arg| arg == "--gpu"));
        draft.gpu_vram_mib = Some(512);
        assert!(args(&draft).is_err());
        draft.gpu = true;
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            let enabled = args(&draft).unwrap();
            assert!(
                enabled
                    .windows(3)
                    .any(|a| a == ["--gpu", "--gpu-vram", "512"])
            );
            draft.gpu_vram_mib = None;
            let default_memory = args(&draft).unwrap();
            assert!(default_memory.iter().any(|a| a == "--gpu"));
            assert!(!default_memory.iter().any(|a| a == "--gpu-vram"));
            draft.gpu_vram_mib = Some(0);
        }
        assert!(args(&draft).is_err());
    }

    #[test]
    fn arguments_preserve_spaces_and_metacharacters_without_shell() {
        let runtime = Runtime {
            executable: "/path with spaces/smolvm".into(),
            state_dir: Some("/state with spaces".into()),
        };
        let mut machine = NewMachine {
            name: "dev".into(),
            image: "/images/a $(touch bad).tar".into(),
            ..Default::default()
        };
        let args = runtime.args(&Operation::Create(machine.clone())).unwrap();
        assert!(args.contains(&"--local".into()));
        assert!(!args.contains(&"--state-dir".into()));
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--image" && pair[1] == machine.image.as_str())
        );
        assert!(args.iter().any(|a| a == "--net"));
        machine.network = false;
        let offline = runtime.args(&Operation::Create(machine)).unwrap();
        assert!(!offline.iter().any(|a| a == "--net"));
        let logs = runtime
            .args(&Operation::Logs("name; echo bad".into()))
            .unwrap();
        assert!(logs.iter().any(|a| a == "name; echo bad"));
        assert!(logs.ends_with(&["--tail".into(), "200".into()]));
    }

    #[test]
    fn structured_errors_survive_diagnostic_prefixes() {
        assert_eq!(runtime_error(b"diagnostic\n{\"error\":{\"code\":\"CONFLICT\",\"message\":\"Machine is busy\"}}\n", Some(1)), "Machine is busy");
    }

    #[cfg(unix)]
    fn fixture(body: &str) -> (tempfile::TempDir, Command) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime fixture");
        crate::test_support::write_executable(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Read fixture scripts through a stable interpreter: executing a newly
        // written temporary file is filesystem-dependent on CI runners.
        let mut command = Command::new("/bin/sh");
        command.arg(path);
        (dir, command)
    }

    #[cfg(unix)]
    #[test]
    fn command_deadlines_output_limits_and_failure_are_enforced() {
        let stop = AtomicBool::new(false);
        let (_dir, mut command) = fixture("exec sleep 10");
        let t = Instant::now();
        let error = capture(&mut command, Duration::from_millis(60), 1024, &stop).unwrap_err();
        assert!(
            error.contains("timed out"),
            "Unexpected deadline failure: {error}"
        );
        assert!(t.elapsed() < Duration::from_secs(2));
        let (_dir, mut command) = fixture("printf 'too much output'");
        assert!(capture(&mut command, Duration::from_secs(1), 4, &stop).is_err());
        let (_dir, mut command) =
            fixture("printf '%s' '{\"error\":{\"message\":\"denied\"}}' >&2; exit 1");
        assert_eq!(
            capture(&mut command, Duration::from_secs(1), 1024, &stop).unwrap_err(),
            "denied"
        );
        let (_dir, mut command) = fixture("printf '[]'");
        assert_eq!(
            capture(&mut command, Duration::from_secs(1), 1024, &stop).unwrap(),
            b"[]"
        );
    }

    #[cfg(unix)]
    #[test]
    fn close_cancels_an_inflight_read_without_waiting_for_deadline() {
        let (_dir, mut command) = fixture("exec sleep 10");
        let stop = AtomicBool::new(true);
        assert!(
            capture(&mut command, Duration::from_secs(10), 1024, &stop)
                .unwrap_err()
                .contains("interrupted")
        );
    }
    #[test]
    fn guest_shell_text_remains_one_argument_and_has_a_deadline() {
        let runtime = Runtime {
            executable: "smolvm".into(),
            state_dir: None,
        };
        let script = "printf '%s' '$HOME; $(touch /tmp/not-on-host)'";
        let args = runtime
            .args(&Operation::Exec {
                name: "dev".into(),
                command: script.into(),
            })
            .unwrap();
        assert_eq!(args.last().unwrap(), script);
        assert!(args.windows(2).any(|w| w == ["--timeout", "60"]));
        assert!(args.iter().any(|arg| arg == "--stream"));
    }
    #[test]
    #[cfg(unix)]
    fn unsuccessful_commands_preserve_both_output_streams_and_status() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "printf out; printf err >&2; exit 7"]);
        let result = capture_process(
            &mut cmd,
            Duration::from_secs(2),
            1024,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.stdout, b"out");
        assert_eq!(result.stderr, b"err");
        assert_eq!(result.code, Some(7));
        assert!(!result.success);
    }
    #[cfg(unix)]
    #[test]
    fn console_worker_streams_before_exit_and_retains_a_bounded_failure_tail() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("cli");
        crate::test_support::write_executable(&cli, "#!/bin/sh\ncd -- \"$(dirname -- \"$0\")\" || exit 2\nprintf 'early stdout\\n'\nprintf 'early stderr\\n' >&2\nwhile test ! -f release; do sleep .01; done\ni=0; while test $i -lt 9000; do printf 'verbose diagnostic abcdefghijklmnopqrstuvwxyz\\n' >&2; i=$((i+1)); done\nprintf 'last diagnostic\\n' >&2\nprintf completed > completed\nexit 7\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let worker = Worker::new(|| {});
        worker
            .submit(
                Runtime {
                    executable: cli,
                    state_dir: None,
                },
                Operation::Exec {
                    name: "fixture".into(),
                    command: "ignored by fixture".into(),
                },
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if worker
                .console
                .snapshot_after(0)
                .is_some_and(|s| s.text.contains("early stdout") && s.text.contains("early stderr"))
            {
                break;
            }
            assert!(Instant::now() < deadline, "output was buffered until exit");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(worker.responses.try_recv().is_err());
        std::fs::write(dir.path().join("release"), "").unwrap();
        let done = worker
            .responses
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let Payload::Output { name, text } = done.result.unwrap() else {
            panic!("console output")
        };
        assert_eq!(name, "fixture");
        assert!(
            text.contains("older output was discarded")
                && text.contains("last diagnostic")
                && text.contains("Exit status: 7")
        );
        assert!(text.len() < 257 * 1024);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("completed")).unwrap(),
            "completed"
        );
        assert_eq!(
            worker.console.snapshot_after(0).unwrap().status,
            crate::command_progress::Status::Failed
        );
    }

    #[test]
    #[ignore = "requires an isolated public CLI inventory with real container and user machines"]
    fn live_public_cli_inventory_ownership() {
        let runtime = Runtime {
            executable: std::env::var_os("SMOL_STUDIO_TEST_CLI")
                .expect("public CLI")
                .into(),
            state_dir: Some(
                std::env::var_os("SMOL_STUDIO_INVENTORY_ROOT")
                    .expect("isolated state")
                    .into(),
            ),
        };
        let expected: Vec<String> = serde_json::from_str(
            &std::env::var("SMOL_STUDIO_INVENTORY_NAMES").expect("expected user machines"),
        )
        .unwrap();
        let Payload::Machines(rows) = runtime
            .execute(&Operation::Refresh, &AtomicBool::new(false))
            .unwrap()
        else {
            panic!("expected inventory");
        };
        assert_eq!(
            rows.iter().map(|m| m.name.clone()).collect::<Vec<_>>(),
            expected
        );
        println!("Public CLI refresh preserves user machines and omits engine-owned VMs.");
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    #[ignore = "boots an Intel Linux image through the packaged CLI on Apple Silicon"]
    fn live_studio_rosetta_machine() {
        let executable = std::env::var_os("SMOL_STUDIO_TEST_CLI").expect("matching Smol CLI path");
        let directory = tempfile::Builder::new()
            .prefix("si")
            .tempdir_in("/tmp")
            .unwrap();
        let runtime = Runtime {
            executable: executable.into(),
            state_dir: Some(directory.path().into()),
        };
        let stop = AtomicBool::new(false);
        let name = "studio-intel".to_string();
        runtime
            .execute(
                &Operation::Create(NewMachine {
                    name: name.clone(),
                    image: "public.ecr.aws/docker/library/alpine:3.22".into(),
                    cpus: 1,
                    memory_mib: 512,
                    rosetta: true,
                    ..Default::default()
                }),
                &stop,
            )
            .unwrap();
        let result = (|| -> Result<(), String> {
            runtime.execute(&Operation::Start(name.clone()), &stop)?;
            let output = runtime.execute(
                &Operation::ConsoleExec {
                    name: name.clone(),
                    command: "test \"$(apk --print-arch)\" = x86_64 && uname -m".into(),
                },
                &stop,
            )?;
            if !matches!(output, Payload::Output { ref text, .. } if text.lines().any(|line| line.trim()=="x86_64"))
            {
                return Err(format!("Unexpected Intel guest output: {output:?}"));
            }
            Ok(())
        })();
        runtime
            .execute(&Operation::Stop(name.clone()), &stop)
            .unwrap();
        runtime.execute(&Operation::Delete(name), &stop).unwrap();
        result.unwrap();
    }

    #[test]
    #[ignore = "boots an isolated local VM through the Smol CLI"]
    fn live_public_smol_cli_lifecycle() {
        let executable = std::env::var_os("SMOL_STUDIO_TEST_CLI").expect("matching Smol CLI path");
        let directory = tempfile::tempdir().unwrap();
        let runtime = Runtime {
            executable: executable.into(),
            state_dir: Some(directory.path().into()),
        };
        let shutdown = AtomicBool::new(false);
        let rows = runtime.execute(&Operation::Refresh, &shutdown).unwrap();
        assert!(
            matches!(rows, Payload::Machines(rows) if rows.is_empty()),
            "Fixture must be isolated before any mutation"
        );
        let name = "studio-cli-smoke".to_string();
        let machine = NewMachine {
            name: name.clone(),
            image: "alpine:3.22".into(),
            cpus: 1,
            memory_mib: 512,
            ..Default::default()
        };
        runtime
            .execute(&Operation::Create(machine), &shutdown)
            .unwrap();
        let result: Result<(), String> = (|| {
            runtime.execute(&Operation::Logs(name.clone()), &shutdown)?;
            let rows = runtime.execute(&Operation::Refresh, &shutdown)?;
            if !matches!(rows, Payload::Machines(rows) if rows.len() == 1 && rows[0].state == "created")
            {
                return Err("Reading logs changed machine state".into());
            }
            runtime.execute(&Operation::Start(name.clone()), &shutdown)?;
            let output = runtime.execute(
                &Operation::Exec {
                    name: name.clone(),
                    command: "printf studio-cli-ok; exit 7".into(),
                },
                &shutdown,
            )?;
            if !matches!(output, Payload::Output { text, .. } if text.contains("studio-cli-ok") && text.contains("Exit status: 7"))
            {
                return Err("Unexpected command output".into());
            }
            runtime.execute(&Operation::Stats(name.clone()), &shutdown)?;
            runtime.execute(&Operation::Pause(name.clone()), &shutdown)?;
            runtime.execute(&Operation::Resume(name.clone()), &shutdown)?;
            runtime.execute(&Operation::Stop(name.clone()), &shutdown)?;
            runtime.execute(&Operation::Logs(name.clone()), &shutdown)?;
            Ok(())
        })();
        if let Err(error) = runtime.execute(&Operation::Delete(name), &shutdown) {
            let retained = directory.keep();
            panic!("Cleanup failed; retained {}: {error}", retained.display());
        }
        result.unwrap_or_else(|e| panic!("{e}"));
        assert!(
            matches!(runtime.execute(&Operation::Refresh, &shutdown).unwrap(), Payload::Machines(rows) if rows.is_empty())
        );
        println!(
            "Smol CLI create/start/exec/stats/pause/resume/stop/delete passed; logs did not start the guest."
        );
    }
}

#[cfg(test)]
#[path = "runtime/ports_tests.rs"]
mod ports_tests;
