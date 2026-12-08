//! Fixtures for tests that share one process with tests spawning children.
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
