//! Credential-helper traffic stays in bounded memory, never command arguments or logs.
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use subprocess::{Exec, InputData, Redirection};
use zeroize::Zeroizing;

const LIMIT: usize = 1024 * 1024;

pub(super) fn exchange(
    path: &Path,
    action: &str,
    input: Zeroizing<Vec<u8>>,
    stop: &AtomicBool,
) -> Result<Zeroizing<Vec<u8>>, String> {
    exchange_with_timeout(path, action, input, stop, Duration::from_secs(30))
}

fn exchange_with_timeout(
    path: &Path,
    action: &str,
    input: Zeroizing<Vec<u8>>,
    stop: &AtomicBool,
    timeout: Duration,
) -> Result<Zeroizing<Vec<u8>>, String> {
    exchange_optional(path, action, input, stop, timeout, false)?
        .ok_or_else(|| "The credential helper did not return a sign-in.".into())
}

pub(super) fn get(
    path: &Path,
    input: Zeroizing<Vec<u8>>,
    stop: &AtomicBool,
) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    exchange_optional(path, "get", input, stop, Duration::from_secs(30), true)
}

fn exchange_optional(
    path: &Path,
    action: &str,
    input: Zeroizing<Vec<u8>>,
    stop: &AtomicBool,
    timeout: Duration,
    allow_missing: bool,
) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    if stop.load(Ordering::Acquire) {
        return Err("Registry sign-in migration stopped.".into());
    }
    if input.len() > LIMIT {
        return Err("Credential input exceeds the supported size.".into());
    }
    let mut command = Exec::cmd(path)
        .arg(action)
        .stdin(InputData::from_bytes(input))
        .stdout(Redirection::Pipe)
        .stderr(Redirection::Pipe);
    if let Some(path) = crate::docker_cli::helper_path(&crate::docker_cli::executable()) {
        command = command.env("PATH", path);
    }
    #[cfg(windows)]
    {
        use subprocess::ExecExt;
        command = command.creation_flags(0x0800_0000);
    }
    let mut job = command.start().map_err(|error| format!("The credential helper could not start ({}). Check that Docker Desktop and Studio's terminal tools are installed.", error.kind()))?;
    let result = (|| {
        let mut io = job
            .communicate()
            .map_err(|_| "Cannot connect to the credential helper.")?
            .limit_time(Duration::from_millis(100))
            .limit_size(LIMIT + 1);
        let mut output = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
        let mut errors = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
        let start = Instant::now();
        let mut eof = false;
        loop {
            if stop.load(Ordering::Acquire) {
                return Err("Registry sign-in migration stopped.".into());
            }
            if start.elapsed() >= timeout {
                return Err(
                    "The credential helper timed out. Unlock your credential store and try again."
                        .into(),
                );
            }
            if !eof {
                let result = io.read_to(&mut *output, &mut *errors);
                if output.len() + errors.len() > LIMIT {
                    return Err("The credential helper returned too much data.".into());
                }
                match result {
                    Ok(()) => eof = true,
                    Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
                    Err(_) => {
                        return Err("The credential helper could not complete the request.".into());
                    }
                }
            }
            if eof
                && let Some(status) = job
                    .wait_timeout(Duration::from_millis(100))
                    .map_err(|_| "Cannot wait for the credential helper.")?
            {
                if !status.success() {
                    if allow_missing
                        && output.trim_ascii() == b"credentials not found in native keychain"
                    {
                        return Ok(None);
                    }
                    if output.trim_ascii() == b"Keychain Error. (-61)" {
                        return Err("macOS denied a credential-store write. Check write access to your login keychain; Docker's helper settings have not changed.".into());
                    }
                    return Err("The credential helper declined the request. Open Docker Desktop or unlock your credential store, then try again.".into());
                }
                return Ok(Some(output));
            }
        }
    })();
    if result.is_err() {
        let _ = job.kill();
        if !matches!(job.wait_timeout(Duration::from_secs(2)), Ok(Some(_))) {
            job.detach();
        }
    }
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn helper(script: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("helper");
        crate::test_support::write_executable(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        (root, path)
    }
    #[test]
    fn errors_never_include_helper_output() {
        let (_root, path) = helper("printf secret-token; printf secret-token >&2; exit 1");
        let error = exchange(
            &path,
            "get",
            Zeroizing::new(Vec::new()),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(!error.contains("secret-token"));
    }
    #[test]
    fn bidirectional_input_is_not_an_argument() {
        let (_root, path) = helper("[ \"$#\" = 1 ] && [ \"$1\" = store ] || exit 2\ncat");
        let output = exchange(
            &path,
            "store",
            Zeroizing::new(b"fixture-secret".to_vec()),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(&*output, b"fixture-secret");
    }
    #[test]
    fn stalled_and_excessive_helpers_are_bounded() {
        for script in [
            "exec sleep 60",
            "while :; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'; done",
        ] {
            let (_root, path) = helper(script);
            let start = Instant::now();
            assert!(
                exchange_with_timeout(
                    &path,
                    "list",
                    Zeroizing::new(Vec::new()),
                    &AtomicBool::new(false),
                    Duration::from_millis(150)
                )
                .is_err()
            );
            assert!(start.elapsed() < Duration::from_secs(4));
        }
    }
}
