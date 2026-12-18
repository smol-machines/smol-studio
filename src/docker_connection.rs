//! Bounded connection checks and upgrade reconciliation for the selected local engine.
use crate::runtime::capture;
use serde::Deserialize;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock, atomic::AtomicBool},
    time::{Duration, SystemTime},
};

#[derive(Hash, PartialEq, Eq)]
struct PreparedLocal {
    engine: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
    state_dir: Option<PathBuf>,
    endpoint: String,
}
static PREPARED: OnceLock<Mutex<HashSet<PreparedLocal>>> = OnceLock::new();

fn preparation_key(runtime: &crate::runtime::Runtime, endpoint: &str) -> Option<PreparedLocal> {
    let command = runtime.engine_command(&[]).ok()?;
    let launcher = Path::new(command.get_program()).canonicalize().ok()?;
    let binary = launcher.with_file_name("smolvm-bin");
    let engine = if binary.is_file() { binary } else { launcher };
    let metadata = engine.metadata().ok()?;
    Some(PreparedLocal {
        engine,
        modified: metadata.modified().ok(),
        size: metadata.len(),
        state_dir: runtime.state_dir.clone(),
        endpoint: endpoint.into(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Ready,
    MissingCli,
    MissingContext,
    MissingTools,
    Unavailable,
    WrongEngine,
}
#[derive(Clone, Debug)]
pub struct Connection {
    pub state: State,
    pub shared_vm: bool,
    pub terminal_tools_installed: bool,
    pub cli: String,
    pub endpoint: Option<String>,
    pub engine: Option<String>,
    pub api: Option<String>,
    pub detail: Option<String>,
}
impl Connection {
    pub fn title(&self) -> &'static str {
        match self.state {
            State::Ready => "Connected to Smol",
            State::MissingCli => "Bundled container tools are missing",
            State::MissingContext => "Local engine is not prepared",
            State::MissingTools => "Bundled plugins need attention",
            State::Unavailable => "Smol could not be reached",
            State::WrongEngine => "The smol context points to another engine",
        }
    }
    pub fn description(&self) -> &'static str {
        match self.state {
            State::Ready if self.shared_vm => "Containers run in one shared Smol Linux VM.",
            State::Ready => {
                "Studio runs containers on local Smol machines using the smol Docker context."
            }
            State::MissingCli => "Reinstall Studio to restore its included container tools.",
            State::MissingContext => "Retry to let Studio prepare its local engine automatically.",
            State::MissingTools => {
                "Retry to prepare the Compose and Buildx plugins included with Studio."
            }
            State::Unavailable => "Retry to restore Studio’s local engine connection.",
            State::WrongEngine => {
                "The existing smol Docker context targets another engine and has been left unchanged."
            }
        }
    }
    pub fn diagnostics(&self) -> String {
        format!(
            "{}\nDocker CLI: {}\nContext: smol\nEndpoint: {}\nEngine: {}\nAPI: {}\n{}",
            self.title(),
            self.cli,
            self.endpoint.as_deref().unwrap_or("Not configured"),
            self.engine.as_deref().unwrap_or("Not reported"),
            self.api.as_deref().unwrap_or("Not reported"),
            self.detail.as_deref().unwrap_or("")
        )
    }
}
#[derive(Deserialize)]
struct Context {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "DockerEndpoint")]
    endpoint: String,
}
fn endpoint(bytes: &[u8]) -> Result<Option<String>, String> {
    for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        let context: Context =
            serde_json::from_slice(line).map_err(|_| "Docker returned an invalid context list.")?;
        if context.name == "smol" {
            return Ok(Some(context.endpoint));
        }
    }
    Ok(None)
}
fn server(report: &mut Connection, bytes: &[u8]) -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "Docker returned an invalid engine version.")?;
    let platform = value["Platform"]["Name"]
        .as_str()
        .ok_or("The engine did not identify its platform.")?;
    report.engine = Some(platform.into());
    report.api = value["ApiVersion"].as_str().map(str::to_owned);
    report.state = if platform == "smolvm" || platform.starts_with("smolvm ") {
        State::Ready
    } else {
        State::WrongEngine
    };
    Ok(())
}
fn command(cli: &Path) -> Command {
    crate::docker_cli::with_executable(cli)
}

/// Give this project's builds an explicit local destination without changing
/// the user's selected Buildx builder or starting a builder while browsing.
pub(crate) fn prepare_project_builder(
    shutdown: &AtomicBool,
) -> Result<Option<&'static str>, String> {
    let report = check(shutdown);
    if report.state != State::Ready {
        return Err(report
            .detail
            .unwrap_or_else(|| "Local workloads are not ready yet. Try again.".into()));
    }
    if report.shared_vm {
        return Ok(Some("smol"));
    }
    let Some(endpoint) = report.endpoint.filter(|s| s.starts_with("unix:///")) else {
        return Ok(None);
    };
    let socket =
        Path::new(endpoint.strip_prefix("unix://").unwrap()).with_extension("buildkit.sock");
    let endpoint = format!("unix://{}", socket.display());
    ensure_project_builder(&crate::docker_cli::executable(), &endpoint, shutdown)?;
    Ok(Some("smol-studio"))
}

fn ensure_project_builder(cli: &Path, endpoint: &str, shutdown: &AtomicBool) -> Result<(), String> {
    let existing = crate::runtime::capture_process(
        command(cli).args(["buildx", "inspect", "smol-studio"]),
        Duration::from_secs(15),
        256 * 1024,
        shutdown,
    )?;
    if existing.success {
        let output = String::from_utf8_lossy(&existing.stdout);
        let fields: Vec<_> = output
            .lines()
            .filter_map(|line| line.split_once(':'))
            .map(|(key, value)| (key.trim(), value.trim()))
            .collect();
        let drivers: Vec<_> = fields
            .iter()
            .filter(|(key, _)| *key == "Driver")
            .map(|(_, value)| *value)
            .collect();
        let endpoints: Vec<_> = fields
            .iter()
            .filter(|(key, _)| *key == "Endpoint")
            .map(|(_, value)| *value)
            .collect();
        if drivers != ["remote"] || endpoints != [endpoint] {
            return Err("A different builder named smol-studio already exists; it has been preserved. Review it in Tools & diagnostics.".into());
        }
    } else {
        capture(
            command(cli).args([
                "buildx",
                "create",
                "--name",
                "smol-studio",
                "--driver",
                "remote",
                "--driver-opt",
                "default-load=true",
                endpoint,
            ]),
            Duration::from_secs(20),
            256 * 1024,
            shutdown,
        )?;
    }
    Ok(())
}

pub fn check(shutdown: &AtomicBool) -> Connection {
    check_with(&crate::docker_cli::executable(), shutdown)
}

/// Prepare local workloads without selecting a global context or installing
/// terminal tools. Existing contexts are inspected before any engine changes.
pub fn prepare(
    runtime: &crate::runtime::Runtime,
    shutdown: &AtomicBool,
) -> Result<Connection, String> {
    let connection = prepare_with(runtime, &crate::docker_cli::executable(), shutdown)?;
    #[cfg(unix)]
    if connection.state == State::Ready && connection.shared_vm {
        let socket = connection
            .endpoint
            .as_deref()
            .and_then(|v| v.strip_prefix("unix://"))
            .ok_or("Invalid shared container socket.")?;
        crate::container_mount_watch::ensure(runtime, Path::new(socket), shutdown)?;
    }
    Ok(connection)
}

fn prepare_with(
    runtime: &crate::runtime::Runtime,
    cli: &Path,
    shutdown: &AtomicBool,
) -> Result<Connection, String> {
    if !cli.is_file() {
        return Err(
            "Studio’s container tools are missing. Reinstall Studio to restore them.".into(),
        );
    }
    // The desktop and its agent can prepare the same context at the same time.
    static SETUP: Mutex<()> = Mutex::new(());
    let _setup = SETUP.lock().unwrap_or_else(|e| e.into_inner());
    let contexts = capture(
        command(cli).args(["context", "ls", "--format", "{{json .}}"]),
        Duration::from_secs(10),
        256 * 1024,
        shutdown,
    )?;
    let existing = endpoint(&contexts)?;
    if cfg!(any(target_os = "macos", target_os = "linux"))
        && (existing.is_none()
            || crate::shared_containers::Identity::load()?
                .is_some_and(|id| Some(&id.endpoint) == existing.as_ref()))
    {
        crate::shared_containers::prepare(runtime, cli, existing.as_deref(), shutdown)?;
        return Ok(check_with(cli, shutdown));
    }
    let prepared = PREPARED.get_or_init(|| Mutex::new(HashSet::new()));
    if existing.is_some() {
        let report = check_with(cli, shutdown);
        if report.state == State::Ready
            && (existing
                .as_ref()
                .is_some_and(|e| !e.starts_with("unix:///"))
                || existing
                    .as_deref()
                    .and_then(|e| preparation_key(runtime, e))
                    .is_some_and(|key| {
                        prepared
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .contains(&key)
                    }))
        {
            return Ok(report);
        }
        if report.state == State::MissingTools {
            crate::docker_tools::prepare_plugins()?;
        }
        if report.state == State::WrongEngine {
            return Ok(report);
        }
    }
    let engine = |args: &[&str]| runtime.engine_command(args);
    let status = capture(
        &mut engine(&["engine", "status", "--json"])?,
        Duration::from_secs(15),
        256 * 1024,
        shutdown,
    )?;
    let status: serde_json::Value = serde_json::from_slice(&status)
        .map_err(|_| "Studio could not determine where to start local workloads.")?;
    let socket = status["socket"]
        .as_str()
        .filter(|s| Path::new(s).is_absolute() && !s.contains(['\n', '\r']))
        .ok_or("The local engine did not report a valid socket.")?;
    let local = format!("unix://{socket}");
    if existing.as_ref().is_some_and(|endpoint| endpoint != &local) {
        // An unavailable remote or independently configured context is not ours to replace.
        return Ok(check_with(cli, shutdown));
    }
    capture(
        &mut engine(&["engine", "register"])?,
        Duration::from_secs(45),
        256 * 1024,
        shutdown,
    )?;
    // A responding adapter may still carry assets from the previous app bundle.
    // Reconcile its registration once per selected engine, never on idle polls.
    if let Some(key) = preparation_key(runtime, &local) {
        let mut prepared = prepared.lock().unwrap_or_else(|e| e.into_inner());
        if prepared.len() >= 64 {
            prepared.clear();
        }
        prepared.insert(key);
    }
    if existing.is_none() {
        capture(
            command(cli).args([
                "context",
                "create",
                "smol",
                "--description",
                "Smol local workloads",
                "--docker",
                &format!("host={local}"),
            ]),
            Duration::from_secs(15),
            256 * 1024,
            shutdown,
        )?;
    }
    crate::docker_tools::prepare_plugins()?;
    Ok(check_with(cli, shutdown))
}
fn check_with(cli: &Path, shutdown: &AtomicBool) -> Connection {
    let mut report = Connection {
        state: State::Unavailable,
        shared_vm: false,
        terminal_tools_installed: directories::BaseDirs::new().is_some_and(|base| {
            !crate::shell_tools::removed(base.home_dir())
                && crate::docker_cli::bundled_directory().is_some_and(|bundle| {
                    crate::shell_tools::needs_install(&bundle, base.home_dir()) == Ok(false)
                })
        }),
        cli: cli.display().to_string(),
        endpoint: None,
        engine: None,
        api: None,
        detail: None,
    };
    if !cli.is_file() {
        report.state = State::MissingCli;
        return report;
    }
    let check = (|| {
        let bytes = capture(
            command(cli).args(["context", "ls", "--format", "{{json .}}"]),
            Duration::from_secs(10),
            256 * 1024,
            shutdown,
        )?;
        report.endpoint = endpoint(&bytes)?;
        if report.endpoint.is_none() {
            report.state = State::MissingContext;
            return Ok(());
        }
        let bytes = capture(
            command(cli).args([
                "--context",
                "smol",
                "version",
                "--format",
                "{{json .Server}}",
            ]),
            Duration::from_secs(15),
            256 * 1024,
            shutdown,
        )?;
        server(&mut report, &bytes)?;
        if let Some(identity) = crate::shared_containers::Identity::load()?
            && Some(&identity.endpoint) == report.endpoint.as_ref()
        {
            report.state = State::WrongEngine;
            let id = capture(
                command(cli).args(["--host", &identity.endpoint, "info", "--format", "{{.ID}}"]),
                Duration::from_secs(15),
                64 << 10,
                shutdown,
            )?;
            if identity.matches(&identity.endpoint, String::from_utf8_lossy(&id).trim()) {
                report.state = State::Ready;
                report.shared_vm = true;
            }
        }
        if report.state == State::Ready {
            report.state = State::MissingTools;
            if !crate::docker_tools::needs_install()? {
                report.state = State::Ready;
            }
        }
        Ok(())
    })();
    if let Err(error) = check {
        report.detail = Some(error);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn local_fixture() -> (
        tempfile::TempDir,
        crate::runtime::Runtime,
        std::path::PathBuf,
    ) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("smolvm");
        let docker = dir.path().join("docker");
        crate::test_support::write_executable(
            &runtime,
            r#"#!/bin/sh
root=${0%/*}
[ "$SMOLVM_DATA_DIR" = "$root/state" ] || exit 90
case "$*" in
  'machine ls --json')
    if [ -f "$root/machine" ]; then
      printf '[{"name":"smol-studio-containers","state":"%s","labels":{"studio.smolmachines.com/containers":"1"},"cpus":4,"memory_mib":4096}]' "$(cat "$root/machine")"
    else echo '[]'; fi ;;
  'machine create --name smol-studio-containers '*)
    case " $* " in
      *' -v /private/var/folders:/var/folders '*) echo create >> "$root/mac-temp-changes" ;;
    esac
    echo created > "$root/machine"; echo create >> "$root/changes" ;;
  'machine update --name smol-studio-containers --rosetta') test "$(cat "$root/machine")" = stopped ;;
  'machine update --name smol-studio-containers -v /private/var/folders:/var/folders')
    test "$(cat "$root/machine")" = stopped || exit 96
    echo update >> "$root/mac-temp-changes" ;;
  'machine start --name smol-studio-containers')
    echo running > "$root/machine"; echo start >> "$root/changes" ;;
  'machine data-dir --name smol-studio-containers') echo "$root/shared" ;;
  'engine status --json') printf '{"socket":"%s/socket","ready":false}\n' "$root" ;;
  'engine register') printf 'register\n' >> "$root/changes"; touch "$root/registered" ;;
  *) exit 91 ;;
esac
"#,
        )
        .unwrap();
        crate::test_support::write_executable(&docker, r#"#!/bin/sh
root=${0%/*}
[ -z "$DOCKER_HOST" ] && [ -z "$DOCKER_CONTEXT" ] || exit 92
case "$1 $2 $3" in
  'context ls --format')
    if [ -f "$root/endpoint" ]; then printf '{"Name":"smol","DockerEndpoint":"%s"}\n' "$(cat "$root/endpoint")"; fi ;;
  'context create smol')
    [ ! -f "$root/endpoint" ] || exit 93
    printf '%s' "${7#host=}" > "$root/endpoint"
    printf 'context-create\n' >> "$root/changes" ;;
  "--host unix://$root/shared/docker.sock info") if [ -f "$root/replaced" ]; then echo another-daemon; else echo test-daemon-id; fi ;;
  '--context smol version')
    if [ -f "$root/machine" ]; then printf '{"Platform":{"Name":"Docker Engine - Community"}}';
    elif [ -f "$root/foreign" ]; then printf '{"Platform":{"Name":"Docker Desktop"}}';
    elif [ -f "$root/registered" ]; then printf '{"Platform":{"Name":"smolvm test"},"ApiVersion":"1.47"}';
    else exit 94; fi ;;
  *) exit 95 ;;
esac
"#).unwrap();
        for path in [&runtime, &docker] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let selected = crate::runtime::Runtime {
            executable: dir.path().join("smol"),
            state_dir: Some(dir.path().join("state")),
        };
        (dir, selected, docker)
    }

    #[cfg(unix)]
    #[test]
    fn first_open_prepares_local_workloads_once_without_selecting_a_default() {
        if std::env::var_os("STUDIO_FIRST_OPEN_CHILD").is_none() {
            let config = tempfile::tempdir().unwrap();
            assert!(Command::new(std::env::current_exe().unwrap())
                .args(["--exact","docker_connection::tests::first_open_prepares_local_workloads_once_without_selecting_a_default"])
                .env("STUDIO_FIRST_OPEN_CHILD","1").env("DOCKER_CONFIG",config.path())
                .status().unwrap().success());
            return;
        }
        let (dir, runtime, docker) = local_fixture();
        let cancel = AtomicBool::new(false);
        let temp_changes = dir.path().join("mac-temp-changes");
        std::fs::write(&temp_changes, "").unwrap();
        for _ in 0..2 {
            assert_eq!(
                prepare_with(&runtime, &docker, &cancel).unwrap().state,
                State::Ready
            );
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("changes")).unwrap(),
            "create\nstart\ncontext-create\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("endpoint")).unwrap(),
            format!("unix://{}/shared/docker.sock", dir.path().display())
        );
        std::fs::write(dir.path().join("machine"), "stopped").unwrap();
        assert!(prepare_with(&runtime, &docker, &cancel).unwrap().shared_vm);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("changes")).unwrap(),
            "create\nstart\ncontext-create\nstart\n"
        );
        assert_eq!(
            std::fs::read_to_string(&temp_changes).unwrap(),
            if cfg!(target_os = "macos") {
                "create\nupdate\n"
            } else {
                ""
            },
            "the macOS temporary folder share is macOS-only on create and update"
        );
        std::fs::write(dir.path().join("replaced"), "").unwrap();
        assert_eq!(check_with(&docker, &cancel).state, State::WrongEngine);
        assert!(prepare_with(&runtime, &docker, &cancel).is_err());
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires an empty Docker configuration and isolated smolvm state"]
    fn shared_vm_live_first_open() {
        assert!(std::env::var_os("STUDIO_TEST_SHARED_VM").is_some());
        let runtime = crate::runtime::Runtime::discover();
        assert!(runtime.state_dir.as_ref().unwrap().is_absolute());
        assert!(std::env::var_os("DOCKER_CONFIG").is_some());
        let stop = AtomicBool::new(false);
        for _ in 0..2 {
            let report = prepare(&runtime, &stop).unwrap();
            assert!(report.shared_vm, "{:?}", report.detail);
            assert_eq!(report.state, State::Ready);
            assert!(!crate::volume_files::is_local(&report));
            assert_eq!(prepare_project_builder(&stop).unwrap(), Some("smol"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn responding_local_engine_registration_is_refreshed_after_an_upgrade() {
        let (dir, runtime, docker) = local_fixture();
        std::fs::write(
            dir.path().join("endpoint"),
            format!("unix://{}/socket", dir.path().display()),
        )
        .unwrap();
        std::fs::write(dir.path().join("registered"), "old bundle assets").unwrap();
        let cancel = AtomicBool::new(false);
        for _ in 0..2 {
            assert_eq!(
                prepare_with(&runtime, &docker, &cancel).unwrap().state,
                State::Ready
            );
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("changes")).unwrap(),
            "register\n"
        );
        // Replacing the engine at the same location must invalidate preparation.
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(dir.path().join("smolvm"))
            .unwrap()
            .write_all(b"\n# upgraded\n")
            .unwrap();
        assert_eq!(
            prepare_with(&runtime, &docker, &cancel).unwrap().state,
            State::Ready
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("changes")).unwrap(),
            "register\nregister\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unavailable_local_registration_is_repaired_without_replacing_its_context() {
        let (dir, runtime, docker) = local_fixture();
        std::fs::write(
            dir.path().join("endpoint"),
            format!("unix://{}/socket", dir.path().display()),
        )
        .unwrap();
        assert_eq!(
            prepare_with(&runtime, &docker, &AtomicBool::new(false))
                .unwrap()
                .state,
            State::Ready
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("changes")).unwrap(),
            "register\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn responding_smolvm_on_another_endpoint_is_not_reregistered() {
        for endpoint in ["ssh://owned-host", "unix:///another-engine.sock"] {
            let (dir, runtime, docker) = local_fixture();
            std::fs::write(dir.path().join("endpoint"), endpoint).unwrap();
            std::fs::write(dir.path().join("registered"), "").unwrap();
            assert_eq!(
                prepare_with(&runtime, &docker, &AtomicBool::new(false))
                    .unwrap()
                    .state,
                State::Ready
            );
            assert!(!dir.path().join("changes").exists());
            assert_eq!(
                std::fs::read_to_string(dir.path().join("endpoint")).unwrap(),
                endpoint
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn automatic_preparation_preserves_remote_and_foreign_contexts() {
        for foreign in [false, true] {
            let (dir, runtime, docker) = local_fixture();
            std::fs::write(dir.path().join("endpoint"), "ssh://owned-host").unwrap();
            if foreign {
                std::fs::write(dir.path().join("foreign"), "").unwrap();
            }
            let report = prepare_with(&runtime, &docker, &AtomicBool::new(false)).unwrap();
            assert_eq!(
                report.state,
                if foreign {
                    State::WrongEngine
                } else {
                    State::Unavailable
                }
            );
            assert!(!dir.path().join("changes").exists());
            assert_eq!(
                std::fs::read_to_string(dir.path().join("endpoint")).unwrap(),
                "ssh://owned-host"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn project_builder_is_explicit_and_does_not_replace_another_builder() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("docker");
        crate::test_support::write_executable(&cli, r#"#!/bin/sh
root=${0%/*}
case "$1 $2 $3" in
 'buildx inspect smol-studio') [ -f "$root/builder" ] || exit 1; cat "$root/builder" ;;
 'buildx create --name')
   [ "$4 $5 $6 $7 $8 $9" = 'smol-studio --driver remote --driver-opt default-load=true unix:///studio.sock' ] || exit 98
   printf 'Driver: remote\nNodes:\nEndpoint: unix:///studio.sock\n' > "$root/builder" ;;
 *) exit 99 ;;
esac
"#).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        for _ in 0..2 {
            ensure_project_builder(&cli, "unix:///studio.sock", &AtomicBool::new(false)).unwrap();
        }
        std::fs::write(
            root.path().join("builder"),
            "Driver: remote\nEndpoint: unix:///someone-else.sock\n",
        )
        .unwrap();
        let before = std::fs::read(root.path().join("builder")).unwrap();
        assert!(
            ensure_project_builder(&cli, "unix:///studio.sock", &AtomicBool::new(false))
                .unwrap_err()
                .contains("preserved")
        );
        assert_eq!(std::fs::read(root.path().join("builder")).unwrap(), before);
    }
    #[test]
    fn context_and_server_are_explicit_and_unambiguous() {
        assert_eq!(
            endpoint(
                br#"{"Name":"desktop-linux","DockerEndpoint":"unix:///other"}
{"Name":"smol","DockerEndpoint":"unix:///smol"}"#
            )
            .unwrap()
            .as_deref(),
            Some("unix:///smol")
        );
        assert!(endpoint(b"not json").is_err());
        assert!(
            endpoint(br#"{"Name":"other","DockerEndpoint":"unix:///other"}"#)
                .unwrap()
                .is_none()
        );
        let mut report = check_with(
            Path::new("/no-such-studio-test-docker"),
            &AtomicBool::new(false),
        );
        assert_eq!(report.state, State::MissingCli);
        server(
            &mut report,
            br#"{"Platform":{"Name":"Docker Desktop"},"ApiVersion":"1.47"}"#,
        )
        .unwrap();
        assert_eq!(report.state, State::WrongEngine);
        server(
            &mut report,
            br#"{"Platform":{"Name":"smolvm 1.35.0"},"ApiVersion":"1.47"}"#,
        )
        .unwrap();
        assert_eq!(report.state, State::Ready);
        assert!(server(&mut report, b"null").is_err());
    }
    #[cfg(unix)]
    #[test]
    fn probe_uses_only_named_context_and_preserves_setup() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let cli = temp.path().join("docker");
        // Reject extra commands or ambient context/host leakage. No real Docker setup is touched.
        crate::test_support::write_executable(
            &cli,
            r#"#!/bin/sh
[ -z "$DOCKER_HOST" ] && [ -z "$DOCKER_CONTEXT" ] || exit 9
if [ "$1 $2 $3 $4" = 'context ls --format {{json .}}' ]; then
 echo '{"Name":"smol","DockerEndpoint":"unix:///fixture"}'
elif [ "$1 $2 $3 $4 $5" = '--context smol version --format {{json .Server}}' ]; then
 echo '{"Platform":{"Name":"smolvm test"},"ApiVersion":"1.47"}'
else exit 8; fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let report = check_with(&cli, &AtomicBool::new(false));
        assert_eq!(report.state, State::Ready, "{:?}", report.detail);
        assert_eq!(report.endpoint.as_deref(), Some("unix:///fixture"));
    }
}
