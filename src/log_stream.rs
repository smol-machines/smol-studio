//! Bounded local-machine and Docker output readers owned by visible desktop views.
use std::{
    collections::VecDeque,
    io::{self, Read},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};

const MAX_BYTES: usize = 256 * 1024;
const MAX_LINES: usize = 2000;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Following,
    Finished(i32),
    Failed(String),
}

pub(crate) struct Activity {
    pub revision: u64,
    pub has_output: bool,
    pub status: Status,
}

pub struct Snapshot {
    pub revision: u64,
    pub text: String,
    pub status: Status,
    pub discarded: bool,
}

struct State {
    bytes: VecDeque<u8>,
    lines: usize,
    revision: u64,
    status: Status,
    discarded: bool,
}
impl State {
    fn new() -> Self {
        Self {
            bytes: VecDeque::with_capacity(MAX_BYTES),
            lines: 0,
            revision: 1,
            status: Status::Following,
            discarded: false,
        }
    }
    fn remove_front(&mut self) {
        if self.bytes.pop_front() == Some(b'\n') {
            self.lines -= 1;
        }
        self.discarded = true;
    }
    fn append(&mut self, chunk: &[u8]) {
        for &byte in chunk {
            if self.bytes.len() == MAX_BYTES {
                self.remove_front();
            }
            self.bytes.push_back(byte);
            self.lines += usize::from(byte == b'\n');
            while self.lines > MAX_LINES {
                self.remove_front();
            }
        }
        // Byte eviction can cut a UTF-8 character; never leave its continuation
        // bytes at the beginning of an otherwise valid text stream.
        if self.discarded {
            while self.bytes.front().is_some_and(|b| b & 0xc0 == 0x80) {
                self.remove_front();
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }
}

pub struct LogStream {
    state: Arc<Mutex<State>>,
    child: Arc<Mutex<OwnedChild>>,
}

struct OwnedChild {
    child: Child,
    finished: bool,
}

impl LogStream {
    pub fn machine(
        runtime: &crate::runtime::Runtime,
        name: &str,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let mut command = runtime.command(&crate::model::Operation::Logs(name.to_owned()))?;
        command.arg("--follow");
        Self::spawn(command, wake)
    }

    pub fn container(id: &str, wake: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        crate::docker::validate_container_id(id)?;
        let mut command = crate::docker_cli::command();
        command.args([
            "--context",
            "smol",
            "container",
            "logs",
            "--follow",
            "--tail",
            "200",
            id,
        ]);
        command.env_remove("DOCKER_HOST");
        command.env_remove("DOCKER_CONTEXT");
        command.env("NO_COLOR", "1");
        Self::spawn(command, wake)
    }

    pub fn project(
        name: &str,
        service: Option<&str>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::spawn(project_command(name, service)?, wake)
    }

    pub(crate) fn spawn(
        command: Command,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::spawn_with_input(command, Stdio::null(), wake)
    }

    pub(crate) fn spawn_with_input(
        command: Command,
        input: Stdio,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::spawn_with_io(command, input, None, wake)
    }

    pub(crate) fn spawn_with_io(
        mut command: Command,
        input: Stdio,
        output: Option<std::fs::File>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        command
            .stdin(input)
            .stdout(output.map(Stdio::from).unwrap_or_else(Stdio::piped))
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("Cannot start log reader: {e}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take().expect("piped log stderr");
        let state = Arc::new(Mutex::new(State::new()));
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let out = stdout.map(|stdout| read_pipe(stdout, state.clone(), wake.clone()));
        let err = read_pipe(stderr, state.clone(), wake.clone());
        let child = Arc::new(Mutex::new(OwnedChild {
            child,
            finished: false,
        }));
        let monitor = child.clone();
        let view = state.clone();
        thread::spawn(move || {
            let observed = wait_for_exit(&monitor);
            if observed.is_err() {
                cancel(&mut monitor.lock().unwrap());
            }
            // Drain both streams before marking completion, including the last
            // bytes written just before a normal process exit. Keep the child
            // unreaped while draining: dropping the view can still kill its
            // group if a descendant inherited an output pipe.
            if let Some(out) = out {
                let _ = out.join();
            }
            let _ = err.join();
            let status = {
                let mut child = monitor.lock().unwrap();
                let status = child.child.wait();
                // Reaping and disabling cancellation share the same lock. No
                // later view drop can signal a reused process/group ID.
                child.finished = true;
                observed.and(status)
            };
            let mut state = view.lock().unwrap();
            if !matches!(state.status, Status::Failed(_)) {
                state.status = match status {
                    Ok(status) => Status::Finished(status.code().unwrap_or(-1)),
                    Err(error) => Status::Failed(format!("Log connection failed: {error}")),
                };
            }
            state.revision = state.revision.wrapping_add(1);
            drop(state);
            wake();
        });
        Ok(Self { state, child })
    }

    /// Event observers need a change signal, without copying the retained text.
    pub(crate) fn activity_after(&self, revision: u64) -> Option<Activity> {
        let state = self.state.lock().unwrap();
        (state.revision != revision).then(|| Activity {
            revision: state.revision,
            has_output: !state.bytes.is_empty(),
            status: state.status.clone(),
        })
    }

    /// Unchanged output incurs no text allocation on a UI repaint.
    pub fn snapshot_after(&self, revision: u64) -> Option<Snapshot> {
        let mut state = self.state.lock().unwrap();
        if state.revision == revision {
            return None;
        }
        Some(Snapshot {
            revision: state.revision,
            status: state.status.clone(),
            discarded: state.discarded,
            text: String::from_utf8_lossy(state.bytes.make_contiguous()).into_owned(),
        })
    }
}

fn project_command(name: &str, service: Option<&str>) -> Result<Command, String> {
    crate::compose::validate_name(name)?;
    let mut command = crate::docker::docker_command();
    command.args([
        "--context",
        "smol",
        "compose",
        "--project-name",
        name,
        "--ansi",
        "never",
        "logs",
        "--follow",
        "--tail",
        "200",
        "--no-color",
    ]);
    // An explicit project name and no files selects current containers by label;
    // reading logs must not depend on local config or inherited Compose settings.
    for key in [
        "COMPOSE_FILE",
        "COMPOSE_PROJECT_NAME",
        "COMPOSE_PROFILES",
        "COMPOSE_ENV_FILES",
        "COMPOSE_DISABLE_ENV_FILE",
        "COMPOSE_PATH_SEPARATOR",
    ] {
        command.env_remove(key);
    }
    if let Some(service) = service {
        if service.is_empty() || service.chars().any(char::is_control) {
            return Err("Invalid Compose service name.".into());
        }
        command.args(["--", service]);
    }
    Ok(command)
}

fn read_pipe(
    reader: impl Read + Send + 'static,
    state: Arc<Mutex<State>>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = reader;
        let mut bytes = [0u8; 8192];
        let mut pending_utf8 = Vec::with_capacity(8196);
        loop {
            match reader.read(&mut bytes) {
                Ok(0) => {
                    if !pending_utf8.is_empty() {
                        state.lock().unwrap().append("�".as_bytes());
                        wake();
                    }
                    break;
                }
                Ok(n) => {
                    append_utf8(&mut state.lock().unwrap(), &mut pending_utf8, &bytes[..n]);
                    wake();
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    let mut state = state.lock().unwrap();
                    state.status = Status::Failed(format!("Cannot read log output: {error}"));
                    state.revision = state.revision.wrapping_add(1);
                    drop(state);
                    wake();
                    break;
                }
            }
        }
    })
}

// Each pipe keeps its own incomplete character so stderr cannot be inserted
// between the bytes of a Unicode character being read from stdout.
fn append_utf8(state: &mut State, pending: &mut Vec<u8>, chunk: &[u8]) {
    pending.extend_from_slice(chunk);
    let mut consumed = 0;
    while consumed < pending.len() {
        match std::str::from_utf8(&pending[consumed..]) {
            Ok(_) => {
                state.append(&pending[consumed..]);
                consumed = pending.len();
            }
            Err(error) => {
                let end = consumed + error.valid_up_to();
                if end > consumed {
                    state.append(&pending[consumed..end]);
                }
                match error.error_len() {
                    Some(length) => {
                        state.append("�".as_bytes());
                        consumed = end + length;
                    }
                    None => {
                        consumed = end;
                        break;
                    }
                }
            }
        }
    }
    pending.drain(..consumed);
}

fn wait_for_exit(child: &Mutex<OwnedChild>) -> io::Result<()> {
    #[cfg(unix)]
    {
        let pid = child.lock().unwrap().child.id();
        loop {
            let mut status = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
            // SAFETY: this PID belongs to our unreaped child. Cancellation
            // never reaps it; WNOWAIT reserves the PID until the monitor takes
            // the child lock and disables cancellation while reaping.
            if unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid,
                    status.as_mut_ptr(),
                    libc::WEXITED | libc::WNOWAIT,
                )
            } == 0
            {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
        }
        let handle = child.lock().unwrap().child.as_raw_handle();
        // SAFETY: the monitor retains the owned Child and its handle for this
        // entire wait. Drop can terminate it but cannot close or replace it.
        match unsafe { WaitForSingleObject(handle, u32::MAX) } {
            0 => Ok(()),
            u32::MAX => Err(io::Error::last_os_error()),
            status => Err(io::Error::other(format!(
                "Unexpected process wait result: {status}"
            ))),
        }
    }
}

fn cancel(child: &mut OwnedChild) {
    // Only the monitor reaps the child, under this same lock. Keeping a zombie
    // unreaped until then also lets cancellation kill its remaining group.
    if !child.finished {
        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(child.child.id()) {
            // SAFETY: process_group(0) assigned this child its own group.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let _ = child.child.kill();
    }
}

impl Drop for LogStream {
    fn drop(&mut self) {
        // Kill synchronously, reap on the monitor: leaving the view does not
        // block on pipe readers or leave a log CLI alive on application exit.
        cancel(&mut self.child.lock().unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn fixture_command(mode: &str) -> Command {
        // Exercise process waiting and pipe draining without including a shell
        // runtime's startup in the deadline on a busy CI worker.
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            "log_stream::tests::log_reader_fixture",
            "--ignored",
            "--nocapture",
        ]);
        command.env("SMOL_STUDIO_LOG_TEST_CHILD", mode);
        command
    }

    #[test]
    #[ignore = "child process fixture invoked by the log reader tests"]
    fn log_reader_fixture() {
        use std::io::Write;

        match std::env::var("SMOL_STUDIO_LOG_TEST_CHILD")
            .expect("fixture requires an explicit mode")
            .as_str()
        {
            "exit" => {
                std::io::stdout().write_all(b"final-output").unwrap();
                std::io::stdout().flush().unwrap();
                std::io::stderr().write_all(b"final-error").unwrap();
                std::io::stderr().flush().unwrap();
                std::process::exit(7);
            }
            "follow" => {
                std::io::stdout().write_all(b"fixture-ready").unwrap();
                std::io::stdout().flush().unwrap();
                thread::sleep(Duration::from_secs(60));
            }
            mode => panic!("Unknown log reader fixture mode: {mode}"),
        }
    }

    #[test]
    fn process_wait_drains_output_and_retains_exit_status() {
        let command = fixture_command("exit");
        let stream = LogStream::spawn(command, || {}).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut revision = 0;
        loop {
            if let Some(snapshot) = stream.snapshot_after(revision) {
                revision = snapshot.revision;
                match snapshot.status {
                    Status::Finished(code) => {
                        assert_eq!(code, 7);
                        assert!(snapshot.text.contains("final-output"));
                        assert!(snapshot.text.contains("final-error"));
                        break;
                    }
                    Status::Failed(error) => panic!("Process wait failed: {error}"),
                    Status::Following => {}
                }
            }
            assert!(Instant::now() < deadline, "Log reader did not complete");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn project_reader_pins_identity_without_loading_files_or_inheriting_overrides() {
        let command = project_command("studio-shop", Some("--literal-service")).unwrap();
        let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "--context",
                "smol",
                "compose",
                "--project-name",
                "studio-shop",
                "--ansi",
                "never",
                "logs",
                "--follow",
                "--tail",
                "200",
                "--no-color",
                "--",
                "--literal-service"
            ]
        );
        for key in [
            "DOCKER_HOST",
            "DOCKER_CONTEXT",
            "COMPOSE_FILE",
            "COMPOSE_PROJECT_NAME",
            "COMPOSE_PROFILES",
            "COMPOSE_ENV_FILES",
            "COMPOSE_DISABLE_ENV_FILE",
            "COMPOSE_PATH_SEPARATOR",
        ] {
            assert!(
                command
                    .get_envs()
                    .any(|(name, value)| name == key && value.is_none()),
                "{key} must not override the selected project"
            );
        }
        assert!(project_command("--invalid", None).is_err());
        assert!(project_command("studio-shop", Some("")).is_err());
        assert!(project_command("studio-shop", Some("web\nworker")).is_err());
    }

    #[test]
    fn retention_is_bounded_for_lines_and_unterminated_output() {
        let mut state = State::new();
        for _ in 0..MAX_LINES + 50 {
            state.append(b"old\n");
        }
        assert_eq!(state.lines, MAX_LINES);
        assert!(state.discarded);
        state.append(&vec![b'x'; MAX_BYTES * 3]);
        assert_eq!(state.bytes.len(), MAX_BYTES);
        assert_eq!(state.lines, 0);
        assert!(state.bytes.iter().all(|b| *b == b'x'));
    }

    #[test]
    fn split_unicode_reassembles_and_eviction_preserves_character_boundaries() {
        let mut state = State::new();
        state.append(&[0xe2, 0x82]);
        state.append(&[0xac, b'\n']);
        assert_eq!(
            std::str::from_utf8(state.bytes.make_contiguous()).unwrap(),
            "€\n"
        );
        for _ in 0..MAX_BYTES / 3 + 5 {
            state.append("€".as_bytes());
        }
        assert!(state.bytes.len() <= MAX_BYTES);
        assert!(std::str::from_utf8(state.bytes.make_contiguous()).is_ok());
    }

    #[test]
    fn interleaved_streams_do_not_split_unicode_characters() {
        let mut state = State::new();
        let mut stdout = vec![];
        let mut stderr = vec![];
        append_utf8(&mut state, &mut stdout, &[0xe2, 0x82]);
        append_utf8(&mut state, &mut stderr, b"diagnostic\n");
        append_utf8(&mut state, &mut stdout, &[0xac, b'\n']);
        assert_eq!(
            std::str::from_utf8(state.bytes.make_contiguous()).unwrap(),
            "diagnostic\n€\n"
        );
        assert!(stdout.is_empty());
        append_utf8(&mut state, &mut stdout, &[0xff, b'x']);
        assert!(
            std::str::from_utf8(state.bytes.make_contiguous())
                .unwrap()
                .ends_with("�x")
        );
    }

    #[cfg(unix)]
    #[test]
    fn incremental_output_drains_both_streams_and_records_exit() {
        let directory = tempfile::tempdir().unwrap();
        let signal = directory.path().join("continue");
        let mut command = Command::new("sh");
        command.env("STUDIO_LOG_TEST_SIGNAL", &signal);
        command.args(["-c", "printf first; while [ ! -f \"$STUDIO_LOG_TEST_SIGNAL\" ]; do sleep 0.01; done; printf second; printf diagnostic >&2; exit 7"]);
        let stream = LogStream::spawn(command, || {}).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut revision = 0;
        let mut saw_first_while_running = false;
        loop {
            if let Some(snapshot) = stream.snapshot_after(revision) {
                revision = snapshot.revision;
                if snapshot.text == "first" && snapshot.status == Status::Following {
                    saw_first_while_running = true;
                    std::fs::write(&signal, b"continue").unwrap();
                }
                if snapshot.status == Status::Finished(7) {
                    assert!(saw_first_while_running);
                    assert!(snapshot.text.contains("first"));
                    assert!(snapshot.text.contains("second"));
                    assert!(snapshot.text.contains("diagnostic"));
                    assert!(stream.snapshot_after(revision).is_none());
                    break;
                }
            }
            assert!(Instant::now() < deadline, "log process did not complete");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn machine_reader_uses_selected_cli_state_and_literal_name() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("chosen smol");
        crate::test_support::write_executable(
            &executable,
            "#!/bin/sh\nprintf '[%s]\\n' \"$@\" \"$SMOLVM_DATA_DIR\" \"$NO_COLOR\" \"$RUST_LOG\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let state_dir = directory.path().join("chosen state");
        let runtime = crate::runtime::Runtime {
            executable,
            state_dir: Some(state_dir.clone()),
        };
        let stream = LogStream::machine(&runtime, "literal; echo unsafe", || {}).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut revision = 0;
        loop {
            if let Some(snapshot) = stream.snapshot_after(revision) {
                revision = snapshot.revision;
                if snapshot.status == Status::Finished(0) {
                    assert_eq!(
                        snapshot.text,
                        format!(
                            "[_engine]\n[machine]\n[logs]\n[--name]\n[literal; echo unsafe]\n[--tail]\n[200]\n[--follow]\n[{}]\n[1]\n[error]\n",
                            state_dir.display()
                        )
                    );
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "machine log reader did not complete"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn dropping_a_live_reader_kills_and_reaps_its_process() {
        #[cfg(unix)]
        {
            let mut command = Command::new("sh");
            command.args(["-c", "echo fixture-ready; sleep 60"]);
            assert_reader_cancelled(command);
        }
        assert_reader_cancelled(fixture_command("follow"));
    }

    fn assert_reader_cancelled(command: Command) {
        let stream = LogStream::spawn(command, || {}).unwrap();
        let child = stream.child.clone();
        let state = stream.state.clone();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !stream
            .snapshot_after(0)
            .is_some_and(|snapshot| snapshot.text.contains("fixture-ready"))
        {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        let start = Instant::now();
        drop(stream);
        assert!(start.elapsed() < Duration::from_secs(1));
        loop {
            if matches!(state.lock().unwrap().status, Status::Finished(_)) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "log reader did not drain after cancellation"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(child.lock().unwrap().child.try_wait().unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn dropping_after_launcher_exit_closes_inherited_output_pipes() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 10 & printf ready; exit 0"]);
        let stream = LogStream::spawn(command, || {}).unwrap();
        let child = stream.child.clone();
        let pid = child.lock().unwrap().child.id();
        let state = stream.state.clone();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut status = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
            // Observe the fixture leader without reaping; its descendant still
            // owns both output pipes, so cancellation must remain available.
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid,
                    status.as_mut_ptr(),
                    libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
                )
            };
            assert_eq!(result, 0, "launcher was reaped before output drained");
            if unsafe { status.assume_init().si_pid() } == pid as i32 {
                break;
            }
            assert!(Instant::now() < deadline, "launcher did not exit");
            thread::sleep(Duration::from_millis(5));
        }
        let start = Instant::now();
        drop(stream);
        assert!(start.elapsed() < Duration::from_secs(1));
        loop {
            if state.lock().unwrap().status == Status::Finished(0) {
                break;
            }
            assert!(Instant::now() < deadline, "inherited pipes did not close");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(child.lock().unwrap().finished);
    }

    #[cfg(unix)]
    #[test]
    fn dropping_immediately_races_safely_with_exit_and_wait_registration() {
        for _ in 0..40 {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 0"]);
            let stream = LogStream::spawn(command, || {}).unwrap();
            let state = stream.state.clone();
            drop(stream);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match &state.lock().unwrap().status {
                    Status::Finished(_) => break,
                    Status::Failed(error) => panic!("concurrent cancellation failed: {error}"),
                    Status::Following => {}
                }
                assert!(Instant::now() < deadline, "child was not reaped");
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}
