use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;
#[cfg(unix)]
#[path = "unix_config.rs"]
mod unix;
#[cfg(windows)]
#[path = "windows_config.rs"]
mod windows;

pub(super) struct Config {
    pub path: PathBuf,
    pub target: PathBuf,
    pub hash: String,
    pub value: serde_json::Value,
    permissions: fs::Permissions,
    #[cfg(unix)]
    access: unix::Access,
    #[cfg(windows)]
    access: Vec<u8>,
}

impl Config {
    pub fn read(path: &Path) -> Result<Self, String> {
        let target = path
            .canonicalize()
            .map_err(|_| "Docker's config.json could not be opened.")?;
        let file =
            fs::File::open(&target).map_err(|_| "Docker's configuration could not be read.")?;
        let metadata = file
            .metadata()
            .map_err(|_| "Cannot inspect Docker's configuration.")?;
        if !metadata.is_file() || metadata.len() > 1024 * 1024 {
            return Err("Docker's configuration is not a supported regular file.".into());
        }
        #[cfg(unix)]
        let access = unix::Access::read(&file)?;
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot read Docker's configuration.")?;
        if bytes.len() > 1024 * 1024 {
            return Err("Docker's configuration is too large.".into());
        }
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| "Docker's config.json is invalid; it has been preserved.")?;
        if !value.is_object() {
            return Err("Docker's config.json must contain an object.".into());
        }
        if value.get("credsStore").is_some_and(|v| !v.is_string())
            || value.get("credHelpers").is_some_and(|v| {
                v.as_object()
                    .is_none_or(|m| m.values().any(|v| !v.is_string()))
            })
        {
            return Err(
                "Docker's credential helper settings are invalid; they have been preserved.".into(),
            );
        }
        #[cfg(windows)]
        let access = windows::access(&target)?;
        Ok(Self {
            path: path.into(),
            target,
            hash: format!("{:x}", Sha256::digest(&*bytes)),
            value,
            permissions: metadata.permissions(),
            #[cfg(unix)]
            access,
            #[cfg(windows)]
            access,
        })
    }

    pub fn source_for(&self, registry: &str) -> Option<&str> {
        self.value["credHelpers"][registry]
            .as_str()
            .or_else(|| self.value["credsStore"].as_str())
    }

    pub fn unchanged(&self) -> Result<(), String> {
        let current = Self::read(&self.path)?;
        #[cfg(any(unix, windows))]
        if current.access != self.access {
            return Err("Docker's configuration access rules changed. Review again.".into());
        }
        if current.target != self.target
            || current.hash != self.hash
            || current.permissions != self.permissions
        {
            return Err(
                "Docker's configuration changed. Review the sign-ins again before migrating."
                    .into(),
            );
        }
        Ok(())
    }

    pub fn save(&self, native: &str) -> Result<(), String> {
        let mut value = self.value.clone();
        if value["credsStore"] == "desktop" {
            value["credsStore"] = native.into();
        }
        if let Some(helpers) = value
            .get_mut("credHelpers")
            .and_then(serde_json::Value::as_object_mut)
        {
            for helper in helpers.values_mut() {
                if *helper == "desktop" {
                    *helper = native.into();
                }
            }
        }
        let bytes = Zeroizing::new(
            serde_json::to_vec_pretty(&value)
                .map_err(|_| "Cannot encode Docker's configuration.")?,
        );
        let mut stage = tempfile::NamedTempFile::new_in(self.target.parent().unwrap())
            .map_err(|_| "Cannot stage Docker's configuration.")?;
        #[cfg(unix)]
        self.access.apply(stage.as_file(), &self.permissions)?;
        #[cfg(not(unix))]
        stage
            .as_file()
            .set_permissions(self.permissions.clone())
            .map_err(|_| "Cannot preserve Docker's configuration permissions.")?;
        #[cfg(windows)]
        windows::protect_stage(stage.path(), &self.access)?;
        stage
            .write_all(&bytes)
            .and_then(|_| stage.write_all(b"\n"))
            .and_then(|_| stage.as_file().sync_all())
            .map_err(|_| "Cannot write Docker's configuration.")?;
        self.unchanged()?;
        #[cfg(windows)]
        windows::replace(stage, &self.target)?;
        #[cfg(not(windows))]
        stage.persist(&self.target).map_err(
            |_| "Cannot replace Docker's configuration; previous helper settings remain in place.",
        )?;
        Ok(())
    }
}
