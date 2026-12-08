//! One foreground CLI observer per selected runtime; no detached service.
use super::*;
use serde::Deserialize;
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Stdio},
    time::Instant,
};

const LIMIT: u64 = 4 * 1024 * 1024;
const STALE: Duration = Duration::from_secs(7);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    version: u32,
    name: String,
    sequence: u64,
    snapshot: Option<Snapshot>,
    error: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    machine: serde_json::Value,
}
#[derive(Default)]
struct Machine {
    sequence: u64,
    value: Option<Arc<serde_json::Value>>,
    checked: Option<Instant>,
    error: Option<String>,
}
#[derive(Default)]
struct Latest {
    revision: u64,
    machines: std::collections::BTreeMap<String, Machine>,
    error: Option<String>,
}
impl Latest {
    fn new(names: &[String]) -> Self {
        Self {
            revision: 0,
            machines: names
                .iter()
                .map(|name| (name.clone(), Machine::default()))
                .collect(),
            error: None,
        }
    }
    fn accept(&mut self, bytes: &[u8]) -> Result<()> {
        let frame: Frame = serde_json::from_slice(bytes)
            .map_err(|_| "Invalid local machine observation.".to_owned())?;
        if frame.version != 1
            || frame.sequence == 0
            || (frame.snapshot.is_some() && frame.error.is_some())
        {
            return Err("Unsupported local machine observation format.".into());
        }
        let machine = self
            .machines
            .get_mut(&frame.name)
            .ok_or("Local machine observation changed its scope.")?;
        if frame.snapshot.is_some() || frame.error.is_some() {
            if machine.sequence.checked_add(1) != Some(frame.sequence) {
                return Err("Local machine observation lost its sequence.".into());
            }
            let value = frame.snapshot.map(|s| s.machine).filter(|v| !v.is_null());
            if value
                .as_ref()
                .is_some_and(|v| v["name"].as_str() != Some(frame.name.as_str()))
            {
                return Err("Local machine observation changed its identity.".into());
            }
            machine.sequence = frame.sequence;
            machine.value = value.map(Arc::new);
            machine.error = frame.error;
        } else if machine.sequence == 0 || frame.sequence != machine.sequence {
            return Err("Local machine observation lost its snapshot.".into());
        }
        machine.checked = Some(Instant::now());
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }
}

type MachineStatus = Result<(Settings, Option<u32>)>;

pub(super) struct Stream {
    pub runtime: Runtime,
    pub scope: Option<PathBuf>,
    pub epoch: u64,
    pub names: Vec<String>,
    started: Instant,
    child: Child,
    latest: Arc<Mutex<Latest>>,
    reader: Option<thread::JoinHandle<()>>,
}
impl Stream {
    pub fn start(
        runtime: Runtime,
        scope: Option<PathBuf>,
        epoch: u64,
        names: Vec<String>,
        shared: Shared,
    ) -> Result<Self> {
        if names.is_empty() {
            return Err("No local apps need observation.".into());
        }
        let mut args: Vec<std::ffi::OsString> = ["machine", "ls", "--local", "--json", "--watch"]
            .into_iter()
            .map(Into::into)
            .collect();
        for name in &names {
            args.extend(["--name".into(), name.into()]);
        }
        // Pin the observer to the verified directory. A selected symlink can
        // change between periodic reconciliations; it must not redirect a
        // running observer into another machine store.
        let pinned = Runtime {
            state_dir: scope.clone(),
            ..runtime.clone()
        };
        let mut command = pinned.command_args(args)?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("Cannot observe local machines: {e}"))?;
        let output = child.stdout.take().expect("piped machine observer");
        let latest = Arc::new(Mutex::new(Latest::new(&names)));
        let updates = latest.clone();
        let reader = thread::spawn(move || {
            let result = read_frames(output, &updates, || shared.wake_local());
            {
                let mut latest = updates.lock().unwrap();
                latest.error = Some(result.err().unwrap_or_else(|| {
                    "Local app updates stopped. Retry app access; if this persists, update Smol Studio.".into()
                }));
                latest.revision = latest.revision.wrapping_add(1);
            }
            shared.wake_local();
        });
        Ok(Self {
            runtime,
            scope,
            epoch,
            names,
            started: Instant::now(),
            child,
            latest,
            reader: Some(reader),
        })
    }

    pub fn revision(&self) -> u64 {
        self.latest.lock().unwrap().revision
    }

    /// Pending/failed observations are per machine; a broken stream is global.
    /// Never wait here: a slow peer must not delay reconciliation of ready apps.
    pub fn status(&self, name: &str, stop: &AtomicBool) -> Result<Option<MachineStatus>> {
        if stop.load(Ordering::Acquire) {
            return Err("Studio is closing.".into());
        }
        let latest = self.latest.lock().unwrap();
        if let Some(error) = &latest.error {
            return Err(error.clone());
        }
        let machine = latest
            .machines
            .get(name)
            .ok_or("This machine is not being observed.")?;
        let Some(checked) = machine.checked else {
            return Ok((self.started.elapsed() >= STATUS_TIMEOUT)
                .then(|| Err("Local machine observation did not become ready.".into())));
        };
        if checked.elapsed() > STALE {
            return Ok(Some(Err(
                "Local machine observation stopped updating.".into()
            )));
        }
        if let Some(error) = &machine.error {
            return Ok(Some(Err(error.clone())));
        }
        Ok(Some(
            machine
                .value
                .as_ref()
                .ok_or_else(|| "This machine is no longer available.".to_owned())
                .and_then(|value| status(value, name)),
        ))
    }
}

fn read_frames(output: impl Read, latest: &Mutex<Latest>, wake: impl Fn()) -> Result<()> {
    let mut reader = BufReader::new(output);
    loop {
        let mut line = Vec::new();
        let size = reader
            .by_ref()
            .take(LIMIT + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| "Cannot read local machine observation.".to_owned())?;
        if size == 0 {
            return Ok(());
        }
        if size as u64 > LIMIT || line.last() != Some(&b'\n') {
            return Err(
                "Local machine observation exceeded its frame limit or ended early.".into(),
            );
        }
        latest.lock().unwrap().accept(&line)?;
        wake();
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.child.stdin.take();
        // This child has never been reaped, so its PID cannot have been reused.
        // Cancel the owned group too if a launcher inherited the output pipe.
        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(self.child.id()) {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn status(row: &serde_json::Value, name: &str) -> MachineStatus {
    let bytes = serde_json::to_vec(row).map_err(|e| e.to_string())?;
    let settings = Settings::parse(&bytes, name)?;
    let pid = row["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok());
    Ok((settings, pid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame(name: &str, sequence: u64, machine: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(
            &json!({"version":1,"name":name,"sequence":sequence,"snapshot":{"machine":machine}}),
        )
        .unwrap()
    }
    #[cfg(unix)]
    fn wait(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !ready() {
            assert!(Instant::now() < deadline, "observer did not become ready");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn heartbeat_and_failure_only_update_the_named_machine() {
        let mut latest = Latest::new(&["app".into(), "peer".into()]);
        assert!(
            latest
                .accept(br#"{"version":1,"name":"app","sequence":1}"#)
                .is_err()
        );
        latest
            .accept(&frame("app", 1, json!({"name":"app"})))
            .unwrap();
        latest
            .accept(&frame("peer", 1, json!({"name":"peer"})))
            .unwrap();
        let value = latest.machines["app"].value.clone().unwrap();
        let checked = Instant::now() - STALE - Duration::from_secs(1);
        latest.machines.get_mut("peer").unwrap().checked = Some(checked);
        latest
            .accept(br#"{"version":1,"name":"app","sequence":1}"#)
            .unwrap();
        assert!(Arc::ptr_eq(
            &value,
            latest.machines["app"].value.as_ref().unwrap()
        ));
        assert_eq!(
            latest.machines["peer"].checked,
            Some(checked),
            "another machine's heartbeat refreshed stale data"
        );
        latest
            .accept(br#"{"version":1,"name":"peer","sequence":2,"error":"cannot observe"}"#)
            .unwrap();
        assert_eq!(
            latest.machines["peer"].error.as_deref(),
            Some("cannot observe")
        );
        assert!(latest.machines["app"].error.is_none());
        latest
            .accept(&frame("peer", 3, serde_json::Value::Null))
            .unwrap();
        assert!(latest.machines["peer"].error.is_none());
        assert!(latest.machines["peer"].value.is_none());
        assert!(
            latest
                .accept(&frame("app", 3, json!({"name":"app"})))
                .is_err()
        );
        assert!(
            latest
                .accept(&frame("unrequested", 1, json!({"name":"unrequested"})))
                .is_err()
        );
        assert!(
            latest
                .accept(&frame("app", 2, json!({"name":"different"})))
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn slow_peer_is_nonblocking_stale_is_per_machine_and_drop_reaps_reader() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("smol");
        let data = String::from_utf8(frame("dev", 1, json!({"name":"dev","state":"running","pid":42,"created_at":17,"cpus":1,"memory_mib":512,"network":true,"mounts":0,"ports":0,"shared_folders":[],"port_mappings":[]}))).unwrap();
        crate::test_support::write_executable(
            &executable,
            format!("#!/bin/sh\nprintf '%s\\n' '{data}'\nexec sleep 60\n"),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let stream = Stream::start(
            Runtime {
                executable,
                state_dir: Some(root.path().into()),
            },
            Some(root.path().into()),
            1,
            vec!["dev".into(), "slow".into()],
            Shared::default(),
        )
        .unwrap();
        let stop = AtomicBool::new(false);
        let start = Instant::now();
        assert!(stream.status("slow", &stop).unwrap().is_none());
        assert!(start.elapsed() < Duration::from_millis(100));
        wait(|| {
            stream.latest.lock().unwrap().machines["dev"]
                .checked
                .is_some()
        });
        assert!(stream.status("dev", &stop).unwrap().unwrap().is_ok());
        stream
            .latest
            .lock()
            .unwrap()
            .machines
            .get_mut("slow")
            .unwrap()
            .checked = Some(Instant::now() - STALE - Duration::from_secs(1));
        assert!(
            stream
                .status("slow", &stop)
                .unwrap()
                .unwrap()
                .unwrap_err()
                .contains("stopped updating")
        );
        assert!(stream.status("dev", &stop).unwrap().unwrap().is_ok());
        let pid = stream.child.id();
        let start = Instant::now();
        drop(stream);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(
            unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[cfg(unix)]
    #[test]
    fn selected_symlink_cannot_redirect_an_existing_observer() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let other = root.path().join("other");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(first.join("row"), r#"{"name":"first"}"#).unwrap();
        fs::write(other.join("row"), r#"{"name":"other"}"#).unwrap();
        let link = root.path().join("selected");
        symlink(&first, &link).unwrap();
        let executable = root.path().join("smol");
        crate::test_support::write_executable(&executable, r#"#!/bin/sh
sequence=0
while :; do
 sequence=$((sequence + 1))
 printf '{"version":1,"name":"first","sequence":%s,"snapshot":{"machine":%s}}\n' "$sequence" "$(cat "$SMOLVM_DATA_DIR/row")"
 sleep 0.02
done
"#).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let stream = Stream::start(
            Runtime {
                executable,
                state_dir: Some(link.clone()),
            },
            Some(first),
            1,
            vec!["first".into()],
            Shared::default(),
        )
        .unwrap();
        wait(|| {
            stream.latest.lock().unwrap().machines["first"]
                .checked
                .is_some()
        });
        fs::remove_file(&link).unwrap();
        symlink(&other, &link).unwrap();
        let sequence = stream.latest.lock().unwrap().machines["first"].sequence;
        wait(|| stream.latest.lock().unwrap().machines["first"].sequence >= sequence + 2);
        assert_eq!(
            stream.latest.lock().unwrap().machines["first"]
                .value
                .as_ref()
                .unwrap()["name"],
            "first"
        );
    }

    #[test]
    fn partial_and_oversized_frames_cannot_be_accepted() {
        let latest = Mutex::new(Latest::new(&["app".into()]));
        for bytes in [
            frame("app", 1, json!({"name":"app"})),
            vec![b' '; LIMIT as usize + 1],
        ] {
            assert!(read_frames(&bytes[..], &latest, || {}).is_err());
            assert!(latest.lock().unwrap().machines["app"].checked.is_none());
        }
    }
}
