//! Per-user Docker executables and shell registration, invoked by explicit setup.
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

fn bin(home: &Path) -> PathBuf {
    home.join(".smol/bin")
}

fn binaries(bundle: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).map_err(|e| e.to_string())?)
            .map_err(|_| "The bundled Docker tools manifest is invalid.")?;
    let entries = manifest["artifacts"]
        .as_array()
        .ok_or("Missing bundled Docker tools.")?;
    ["docker", "credentials"]
        .into_iter()
        .map(|role| {
            let entry = entries
                .iter()
                .find(|e| e["name"] == role)
                .ok_or("Missing bundled Docker executable.")?;
            let name = entry["destination"]
                .as_str()
                .and_then(|s| s.strip_prefix("bin/"))
                .filter(|s| {
                    !s.is_empty()
                        && !s.contains(['/', '\\', ':', '\0', '\n', '\r'])
                        && *s != "."
                        && *s != ".."
                })
                .ok_or("Invalid bundled Docker executable path.")?;
            let hash = entry["installed_sha256"]
                .as_str()
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or("Invalid bundled Docker executable checksum.")?;
            Ok((bundle.join("bin").join(name), hash.into()))
        })
        .collect()
}

pub(crate) fn needs_install(bundle: &Path, home: &Path) -> Result<bool, String> {
    let directory = bin(home);
    if fs::read(directory.join(".smol-studio-path"))
        .ok()
        .as_deref()
        != Some(b"1\n")
    {
        return Ok(true);
    }
    for (source, expected) in binaries(bundle)? {
        let name = source.file_name().unwrap();
        if !directory.join(name).is_file() {
            return Ok(true);
        }
        let marker = directory.join(format!(".smol-studio-{}.json", name.to_string_lossy()));
        if marker.exists() {
            let record: serde_json::Value =
                serde_json::from_slice(&fs::read(marker).map_err(|e| e.to_string())?)
                    .map_err(|_| "The Docker tools ownership record is invalid.")?;
            if record["sha256"].as_str() != Some(&expected) || !record["previous_sha256"].is_null()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn install_binaries(bundle: &Path, home: &Path) -> Result<(), String> {
    let directory = bin(home);
    if directory.is_symlink() {
        return Err("The Smol executable directory is a symlink; it has been preserved.".into());
    }
    fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let lock_path = directory.join(".smol-studio-tools.lock");
    if lock_path.is_symlink() {
        return Err("The Docker tools setup lock must not be a symlink.".into());
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|e| e.to_string())?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .map_err(|_| "Docker tools setup is already running.")?;
    for (source, expected) in binaries(bundle)? {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        std::io::copy(
            &mut fs::File::open(&source).map_err(|e| e.to_string())?,
            &mut hash,
        )
        .map_err(|e| e.to_string())?;
        if format!("{:x}", hash.finalize()) != expected {
            return Err(
                "A bundled Docker executable failed checksum verification; reinstall Studio."
                    .into(),
            );
        }
        crate::docker_tools::install_owned_tool(&source, &directory)?;
    }
    Ok(())
}

pub(crate) fn install(bundle: &Path, home: &Path) -> Result<(), String> {
    // Validate shell support before installing files or modifying startup files.
    #[cfg(unix)]
    let plan = unix::plan(home, &bin(home))?;
    install_binaries(bundle, home)?;
    #[cfg(unix)]
    for (path, snippet) in plan {
        unix::register(&path, &snippet)?;
    }
    #[cfg(windows)]
    windows::register(&bin(home))?;
    let directory = bin(home);
    let mut marker = tempfile::NamedTempFile::new_in(&directory).map_err(|e| e.to_string())?;
    marker.write_all(b"1\n").map_err(|e| e.to_string())?;
    marker.as_file().sync_all().map_err(|e| e.to_string())?;
    marker
        .persist(directory.join(".smol-studio-path"))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(root: &Path) -> PathBuf {
        use sha2::{Digest, Sha256};
        let bundle = root.join("bundle");
        fs::create_dir_all(bundle.join("bin")).unwrap();
        let mut artifacts = Vec::new();
        for (name, file) in [
            ("docker", "docker"),
            ("credentials", "docker-credential-fixture"),
        ] {
            fs::write(bundle.join("bin").join(file), name.as_bytes()).unwrap();
            artifacts.push(serde_json::json!({"name": name, "destination": format!("bin/{file}"), "installed_sha256": format!("{:x}", Sha256::digest(name.as_bytes()))}));
        }
        fs::write(
            bundle.join("manifest.json"),
            serde_json::to_vec(&serde_json::json!({"artifacts": artifacts})).unwrap(),
        )
        .unwrap();
        bundle
    }

    #[test]
    fn corrupted_bundled_cli_is_rejected_before_installation() {
        let root = tempfile::tempdir().unwrap();
        let bundle = fixture(root.path());
        fs::write(bundle.join("bin/docker"), b"changed download").unwrap();
        assert!(
            install_binaries(&bundle, root.path())
                .unwrap_err()
                .contains("checksum")
        );
        assert!(!bin(root.path()).join("docker").exists());
        assert!(needs_install(&bundle, root.path()).unwrap());
    }

    #[test]
    fn user_installed_cli_is_preserved_and_path_setup_is_not_claimed_early() {
        let root = tempfile::tempdir().unwrap();
        let bundle = fixture(root.path());
        let directory = bin(root.path());
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("docker"), b"user managed CLI").unwrap();
        install_binaries(&bundle, root.path()).unwrap();
        assert_eq!(
            fs::read(directory.join("docker")).unwrap(),
            b"user managed CLI"
        );
        assert!(needs_install(&bundle, root.path()).unwrap());
        fs::write(directory.join(".smol-studio-path"), b"1\n").unwrap();
        assert!(!needs_install(&bundle, root.path()).unwrap());
    }
    #[test]
    #[ignore = "requires SMOL_STUDIO_DOCKER_TOOLS; installs into a private directory without changing HOME, profiles or the real user registry"]
    fn real_bundled_cli_is_available_from_a_clean_shell_path() {
        let bundle = PathBuf::from(
            std::env::var_os("SMOL_STUDIO_DOCKER_TOOLS").expect("verified tool bundle"),
        );
        let root = tempfile::tempdir().unwrap();
        install_binaries(&bundle, root.path()).unwrap();
        install_binaries(&bundle, root.path()).unwrap();
        let directory = bin(root.path());
        #[cfg(unix)]
        let output = {
            let profile = root.path().join("owned-profile");
            unix::register(&profile, &unix::snippet(&directory, false).unwrap()).unwrap();
            std::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    ". \"$1\"; command -v docker; docker --version",
                    "studio-fixture",
                ])
                .arg(&profile)
                .env("PATH", "")
                .env_remove("BASH_ENV")
                .output()
                .unwrap()
        };
        #[cfg(windows)]
        let output = std::process::Command::new(
            PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                .join("System32")
                .join("cmd.exe"),
        )
        .args(["/d", "/c", "docker --version"])
        .env("PATH", &directory)
        .output()
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("Docker version"));
        for (source, _) in binaries(&bundle).unwrap() {
            if source
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("docker-credential-")
            {
                let helper =
                    std::process::Command::new(directory.join(source.file_name().unwrap()))
                        .arg("version")
                        .output()
                        .unwrap();
                assert!(
                    helper.status.success(),
                    "{}",
                    String::from_utf8_lossy(&helper.stderr)
                );
            }
        }
        assert!(!root.path().join(".smol/bin/.smol-studio-path").exists());
    }
}
