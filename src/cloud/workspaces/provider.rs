//! The signed app carries the native executable. Extract on first use only.
//! Never select a different executable from PATH in a bundled build.
use std::path::PathBuf;
#[cfg(any(test, bundled_mighty))]
use std::{fs, io, path::Path};

#[cfg(not(bundled_mighty))]
pub(super) fn path() -> Result<Option<PathBuf>, String> {
    Ok(None)
}

#[cfg(bundled_mighty)]
const MIGHTY: &[u8] = include_bytes!(env!("MIGHTY_EMBED_PATH"));

#[cfg(bundled_mighty)]
pub(super) fn path() -> Result<Option<PathBuf>, String> {
    let root = crate::preferences::directory()?.join("providers");
    install(&root, MIGHTY)
        .map(Some)
        .map_err(|e| format!("Cannot prepare the bundled Mighty provider. {e}"))
}

#[cfg(any(test, bundled_mighty))]
fn install(root: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let dir = root.join(format!("{:x}", Sha256::digest(bytes)));
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir)?;
    if fs::symlink_metadata(&dir)?.file_type().is_symlink() {
        return Err(io::Error::other("Unexpected provider directory link"));
    }
    for (name, contents) in [
        (
            "NOTICE",
            include_bytes!("../../../packaging/mighty-NOTICE").as_slice(),
        ),
        (
            "LICENSE",
            include_bytes!("../../../packaging/mighty-LICENSE").as_slice(),
        ),
    ] {
        materialize(&dir, name, contents, false)?;
    }
    materialize(
        &dir,
        if cfg!(windows) {
            "mighty.exe"
        } else {
            "mighty"
        },
        bytes,
        true,
    )
}

#[cfg(any(test, bundled_mighty))]
fn materialize(dir: &Path, name: &str, contents: &[u8], executable: bool) -> io::Result<PathBuf> {
    use std::io::Write;
    let path = dir.join(name);
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if !meta.file_type().is_file() {
            return Err(io::Error::other("Unexpected provider file type"));
        }
        #[cfg(unix)]
        let mode_ok = {
            use std::os::unix::fs::PermissionsExt;
            !executable || meta.permissions().mode() & 0o7777 == 0o700
        };
        #[cfg(not(unix))]
        let mode_ok = true;
        if mode_ok && meta.len() == contents.len() as u64 && fs::read(&path)? == contents {
            return Ok(path);
        }
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(contents)?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    temp.as_file().sync_all()?;
    temp.persist(&path).map_err(|e| e.error)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repairs_modified_binary_and_preserves_older_versions() {
        let root = tempfile::tempdir().unwrap();
        let path = install(root.path(), b"version1").unwrap();
        fs::write(&path, b"altered!").unwrap();
        assert_eq!(path, install(root.path(), b"version1").unwrap());
        assert_ne!(path, install(root.path(), b"version2").unwrap());
        assert_eq!(fs::read(path).unwrap(), b"version1");
    }
    #[cfg(bundled_mighty)]
    #[test]
    fn embedded_provider_starts_without_an_installation() {
        let root = tempfile::tempdir().unwrap();
        let path = install(root.path(), MIGHTY).unwrap();
        let output = std::process::Command::new(&path)
            .arg("--version")
            .env("PATH", "")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stdout.starts_with(b"mighty "));
        // With no grant supplied the embedded binary must speak the supervised
        // protocol and stop before accessing storage.
        let output = std::process::Command::new(&path)
            .args(["managed", "test", "empty", "32MiB"])
            .env("PATH", "")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "grant");
    }
}
