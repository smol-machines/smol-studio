use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Receipt {
    pub version: u32,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub preserved_profiles: Vec<PathBuf>,
    #[serde(default)]
    pub windows_path: Option<WindowsPath>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Profile {
    pub path: PathBuf,
    pub target: PathBuf,
    pub addition: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct RawPath {
    pub bytes: Vec<u8>,
    pub kind: u32,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct WindowsPath {
    pub entry: String,
    pub before: Option<RawPath>,
    pub after: RawPath,
}

pub(super) fn path(home: &Path) -> PathBuf {
    super::bin(home).join(".smol-studio-shell.json")
}

pub(super) fn load(path: &Path) -> Result<Receipt, String> {
    if path.is_symlink() {
        return Err("The shell setup record is a symlink; it has been preserved.".into());
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Receipt {
                version: 1,
                ..Default::default()
            });
        }
        Err(error) => return Err(error.to_string()),
    };
    let value: Receipt =
        serde_json::from_slice(&bytes).map_err(|_| "The shell setup record is invalid.")?;
    if value.version != 1 {
        return Err("This shell setup record requires a newer version of Studio.".into());
    }
    Ok(value)
}

pub(super) fn save(path: &Path, value: &Receipt) -> Result<(), String> {
    if path.is_symlink() {
        return Err("The shell setup record changed; it has been preserved.".into());
    }
    let mut staged =
        tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing setup directory")?)
            .map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut staged, value).map_err(|e| e.to_string())?;
    staged.flush().map_err(|e| e.to_string())?;
    staged.as_file().sync_all().map_err(|e| e.to_string())?;
    staged.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
