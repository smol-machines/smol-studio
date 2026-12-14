//! Fixtures for tests that share one process with tests spawning children.
#[cfg(unix)]
use std::{
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
};

/// Write a file that a test is about to execute, without this process ever
/// holding it open for writing. A child that another test thread is spawning
/// holds a copy of every open descriptor until it execs, and the kernel
/// refuses to execute a file that any process has open for writing ("Text
/// file busy"). Callers set the mode afterwards as they would after `fs::write`.
#[cfg(unix)]
pub(crate) fn write_executable(
    path: impl AsRef<Path>,
    contents: impl AsRef<[u8]>,
) -> io::Result<()> {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"cat > "$0""#])
        .arg(path.as_ref())
        .stdin(Stdio::piped())
        .spawn()?;
    let written = writer
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(contents.as_ref());
    let status = writer.wait()?;
    written?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "cannot write {}: {status}",
            path.as_ref().display()
        )))
    }
}

/// A candidate local port that the system never assigns by itself. A port the
/// system chose, once released, can be given to a listener in a parallel test,
/// so a test that closes a port and expects to find it free again, as after a
/// restart, takes it from below the range the system assigns from. Each call
/// returns a different port; the caller still has to find it free.
#[allow(dead_code)] // The desktop binary's tests reserve no ports themselves.
pub(crate) fn unassigned_port() -> u16 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // Spread processes that run at the same time across the range.
    let start = std::process::id().wrapping_mul(7919);
    20_000 + (start.wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed)) % 10_000) as u16
}
