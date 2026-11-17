//! Per-user Linux installation, with stable version paths for running workloads.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
    path::{Component, Path, PathBuf},
};

const MANIFEST: &str = "install-manifest.json";
const DESKTOP: &str = "com.smolmachines.studio.desktop";

#[derive(Clone, Debug)]
pub struct InstalledVersion {
    pub id: String,
    pub version: String,
    pub installed: Option<std::time::SystemTime>,
}

#[derive(Debug)]
pub struct InstalledVersions {
    pub current: String,
    pub versions: Vec<InstalledVersion>,
    pub warnings: Vec<String>,
}

/// Bind a reviewed selection to the installation the user actually saw.
#[derive(Clone, Debug)]
pub struct RestoreRequest {
    pub current: String,
    pub target: String,
}

fn version_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn user_data() -> io::Result<PathBuf> {
    if unsafe { libc::geteuid() } == 0 {
        return Err(invalid("Manage Studio as your desktop user, without sudo"));
    }
    directories::BaseDirs::new()
        .map(|dirs| dirs.data_dir().to_owned())
        .ok_or_else(|| invalid("Cannot locate your data directory"))
}

pub fn installed_versions() -> io::Result<InstalledVersions> {
    versions_in(&user_data()?)
}

pub fn restore_version(request: &RestoreRequest) -> io::Result<PathBuf> {
    restore_in(&user_data()?, request)
}

fn installed_root(data: &Path) -> io::Result<PathBuf> {
    let root = data.canonicalize()?.join("smol-studio/application");
    for path in [
        root.parent().unwrap().to_owned(),
        root.clone(),
        root.join("versions"),
    ] {
        if !fs::symlink_metadata(&path)?.is_dir() {
            return Err(invalid(
                "Managed installation directory must not be a symlink",
            ));
        }
    }
    Ok(root)
}

fn bounded_read(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Installation metadata must be a regular file"));
    }
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("Installation metadata is too large"));
    }
    Ok(bytes)
}

fn versions_in(data: &Path) -> io::Result<InstalledVersions> {
    let root = installed_root(data)?;
    let current = existing_pointer(&root)?.ok_or_else(|| {
        invalid("Studio has no selected installed version; install a release first")
    })?;
    let current = current.file_name().unwrap().to_string_lossy().into_owned();
    let mut result = InstalledVersions {
        current,
        versions: Vec::new(),
        warnings: Vec::new(),
    };
    for entry in fs::read_dir(root.join("versions"))? {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        if !version_id(&id) {
            continue;
        }
        let read = (|| -> io::Result<InstalledVersion> {
            if !entry.file_type()?.is_dir() {
                return Err(invalid("Version must be a directory"));
            }
            let manifest = bounded_read(&entry.path().join(MANIFEST), 16 * 1024 * 1024)?;
            if format!("{:x}", Sha256::digest(&manifest)) != id {
                return Err(invalid("Version manifest has changed"));
            }
            let manifest: Manifest = serde_json::from_slice(&manifest)?;
            if manifest.version != 1 {
                return Err(invalid("Unsupported installation manifest version"));
            }
            let build = bounded_read(&entry.path().join("build.json"), 64 * 1024)?;
            let Some(Entry::File { sha256, .. }) = manifest.entries.get("build.json") else {
                return Err(invalid("Missing build metadata"));
            };
            if format!("{:x}", Sha256::digest(&build)) != *sha256 {
                return Err(invalid("Build metadata has changed"));
            }
            let build: serde_json::Value = serde_json::from_slice(&build)?;
            let version = build["studioVersion"].as_str().unwrap_or("Unknown version");
            Ok(InstalledVersion {
                id: id.clone(),
                version: version.into(),
                installed: entry.metadata()?.modified().ok(),
            })
        })();
        match read {
            Ok(version) => result.versions.push(version),
            Err(error) => result.warnings.push(format!("{}: {error}", &id[..12])),
        }
    }
    result
        .versions
        .sort_by(|a, b| b.installed.cmp(&a.installed).then_with(|| a.id.cmp(&b.id)));
    Ok(result)
}

fn restore_in(data: &Path, request: &RestoreRequest) -> io::Result<PathBuf> {
    if !version_id(&request.current) || !version_id(&request.target) {
        return Err(invalid("Choose an installed version from the version list"));
    }
    let root = installed_root(data)?;
    let source = root.join("versions").join(&request.target);
    if !fs::symlink_metadata(&source)?.is_dir() {
        return Err(invalid("Installed version must not be a symlink"));
    }
    install_reviewed(&source, data, Some(request))
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Entry {
    File { mode: u32, sha256: String },
    Directory { mode: u32 },
    Link { target: String },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    entries: BTreeMap<String, Entry>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn digest(path: &Path) -> io::Result<String> {
    let mut source = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn inventory(root: &Path, dir: &Path, entries: &mut BTreeMap<String, Entry>) -> io::Result<()> {
    for item in fs::read_dir(dir)? {
        let path = item?.path();
        let relative = path
            .strip_prefix(root)
            .map_err(|e| invalid(e.to_string()))?;
        if relative == Path::new(MANIFEST) {
            continue;
        }
        let name = relative
            .to_str()
            .ok_or_else(|| invalid("Installation paths must be UTF-8"))?
            .to_owned();
        let metadata = fs::symlink_metadata(&path)?;
        let mode = metadata.permissions().mode() & 0o7777;
        let entry = if metadata.is_symlink() {
            Entry::Link {
                target: fs::read_link(&path)?
                    .to_str()
                    .ok_or_else(|| invalid("Installation links must be UTF-8"))?
                    .to_owned(),
            }
        } else if metadata.is_dir() {
            inventory(root, &path, entries)?;
            Entry::Directory { mode }
        } else if metadata.is_file() {
            Entry::File {
                mode,
                sha256: digest(&path)?,
            }
        } else {
            return Err(invalid(format!("Unsupported installation asset: {name}")));
        };
        entries.insert(name, entry);
    }
    Ok(())
}

enum Contents {
    Extracted,
    Installed,
}

fn verify(root: &Path, manifest: &Manifest, contents: Contents) -> io::Result<()> {
    let mut actual = BTreeMap::new();
    inventory(root, root, &mut actual)?;
    if matches!(contents, Contents::Extracted) {
        // Archive managers and restrictive umasks may alter permissions during
        // extraction. Verify bytes, types and links here; copying restores the
        // manifest's exact modes before the strict installed-version check.
        for (name, entry) in &mut actual {
            let modes = match (entry, manifest.entries.get(name)) {
                (Entry::File { mode, .. }, Some(Entry::File { mode: expected, .. }))
                | (Entry::Directory { mode }, Some(Entry::Directory { mode: expected })) => {
                    Some((mode, expected))
                }
                _ => None,
            };
            if let Some((mode, expected)) = modes {
                if *mode & !0o777 != 0 {
                    return Err(invalid(
                        "Extracted assets must not have special permission bits",
                    ));
                }
                *mode = *expected;
            }
        }
    }
    if actual != manifest.entries {
        return Err(invalid(
            "Package contents do not match install-manifest.json; extract a fresh verified release",
        ));
    }
    Ok(())
}

fn read_manifest(source: &Path) -> io::Result<(Vec<u8>, Manifest)> {
    let bytes = bounded_read(&source.join(MANIFEST), 16 * 1024 * 1024)?;
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    let boundary = source.canonicalize()?;
    if manifest.version != 1 {
        return Err(invalid("Unsupported installation manifest version"));
    }
    for (name, entry) in &manifest.entries {
        let path = Path::new(name);
        if name.is_empty()
            || path == Path::new(MANIFEST)
            || !path.components().all(|p| matches!(p, Component::Normal(_)))
        {
            return Err(invalid("Unsafe installation asset path"));
        }
        for parent in path
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            if !matches!(
                manifest.entries.get(parent.to_str().unwrap()),
                Some(Entry::Directory { .. })
            ) {
                return Err(invalid(
                    "Installation assets must not pass through symlinks",
                ));
            }
        }
        match entry {
            Entry::Link { target }
                if !relative_link_stays_inside(path, Path::new(target))
                    || !source.join(path).canonicalize()?.starts_with(&boundary) =>
            {
                return Err(invalid(
                    "Host runtime links must stay inside the packaged application",
                ));
            }
            Entry::File { mode, .. } | Entry::Directory { mode } if mode & !0o777 != 0 => {
                return Err(invalid(
                    "Installation assets must not have special permission bits",
                ));
            }
            _ => {}
        }
    }
    for name in [
        "smol-studio",
        "smol-studio.svg",
        "build.json",
        "runtime/smol",
        "engine/smolvm",
        "docker/bin/docker",
    ] {
        if !matches!(manifest.entries.get(name), Some(Entry::File { .. })) {
            return Err(invalid(format!("Packaged application is missing {name}")));
        }
    }
    for name in [
        "smol-studio",
        "runtime/smol",
        "engine/smolvm",
        "docker/bin/docker",
    ] {
        if !matches!(manifest.entries.get(name), Some(Entry::File { mode, .. }) if mode & 0o111 != 0)
        {
            return Err(invalid(format!(
                "Packaged command is not executable: {name}"
            )));
        }
    }
    verify(source, &manifest, Contents::Extracted)?;
    Ok((bytes, manifest))
}

fn relative_link_stays_inside(path: &Path, target: &Path) -> bool {
    let mut depth = path.parent().map_or(0, |p| p.components().count());
    for component in target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}

fn value(path: &Path) -> io::Result<String> {
    let value = path
        .to_str()
        .ok_or_else(|| invalid("Desktop paths must be UTF-8"))?;
    if value.contains(['\n', '\r', '\t']) {
        return Err(invalid("Desktop paths cannot contain control characters"));
    }
    Ok(value.replace('\\', "\\\\"))
}

fn desktop_entry(root: &Path) -> io::Result<String> {
    let executable = root.join("current/smol-studio");
    if executable.as_os_str().as_encoded_bytes().contains(&b'=') {
        return Err(invalid("Linux desktop executable paths cannot contain '='"));
    }
    let mut quoted = String::new();
    for ch in executable
        .to_str()
        .ok_or_else(|| invalid("Desktop paths must be UTF-8"))?
        .chars()
    {
        match ch {
            '\\' => quoted.push_str("\\\\\\\\"),
            '"' | '$' | '`' => {
                quoted.push_str("\\\\");
                quoted.push(ch);
            }
            '%' => quoted.push_str("%%"),
            '\n' | '\r' | '\t' => {
                return Err(invalid("Desktop paths cannot contain control characters"));
            }
            _ => quoted.push(ch),
        }
    }
    // GIO checks the executable before expanding %% field escapes. Put the
    // installation path in argv so a literal percent in the home path works;
    // env replaces itself with Studio, without a shell or persistent helper.
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Smol Studio\nComment=Local and cloud development with Smol Machines\nExec=/usr/bin/env -- \"{quoted}\"\nIcon={}\nTerminal=false\nCategories=Development;System;\nStartupWMClass=com.smolmachines.studio\n",
        value(&root.join("current/smol-studio.svg"))?
    ))
}

fn existing_pointer(root: &Path) -> io::Result<Option<PathBuf>> {
    let path = root.join("current");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(meta) if meta.is_symlink() => {
            let target = fs::read_link(path)?;
            let parts: Vec<_> = target.components().collect();
            if parts.len() != 2
                || parts[0] != Component::Normal("versions".as_ref())
                || !target.file_name().is_some_and(|name| {
                    name.as_encoded_bytes().len() == 64
                        && name.as_encoded_bytes().iter().all(u8::is_ascii_hexdigit)
                })
            {
                return Err(invalid(
                    "Existing installation points outside managed versions",
                ));
            }
            Ok(Some(target))
        }
        Ok(_) => Err(invalid(
            "Existing installation path is not a managed symlink",
        )),
    }
}

fn managed_directory(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(path)?.is_dir() {
                Ok(())
            } else {
                Err(invalid(format!(
                    "Managed installation directory is not a directory: {}",
                    path.display()
                )))
            }
        }
        Err(error) => Err(error),
    }
}

// TempDir cannot remove files inside a source directory copied with mode 0555.
// This only visits a newly allocated private stage, never a published version.
const STAGE_MARKER: &str = "smol-studio-install-stage-v1";
struct Stage {
    directory: tempfile::TempDir,
    payload: PathBuf,
}
struct InstallLock(File);
impl Drop for InstallLock {
    fn drop(&mut self) {
        // Release explicitly: a concurrent fork can retain this open-file
        // description until exec even though Rust sets CLOEXEC on the fd.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}
impl Stage {
    fn new(versions: &Path) -> io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix(".stage-")
            .tempdir_in(versions)?;
        fs::write(directory.path().join("owner"), STAGE_MARKER)?;
        let payload = directory.path().join("payload");
        fs::create_dir(&payload)?;
        Ok(Self { directory, payload })
    }
    fn path(&self) -> &Path {
        &self.payload
    }
}
fn writable_directories(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(metadata.permissions().mode() | 0o700),
        )?;
        for item in fs::read_dir(path)? {
            writable_directories(&item?.path())?;
        }
    }
    Ok(())
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = writable_directories(self.directory.path());
    }
}
fn clean_interrupted_stages(versions: &Path) -> io::Result<()> {
    // The caller holds the installation lock, so no other installer can still
    // own a marked stage. Leave unrecognized paths and all version data alone.
    for item in fs::read_dir(versions)? {
        let item = item?;
        if !item.file_name().as_encoded_bytes().starts_with(b".stage-")
            || !item.file_type()?.is_dir()
        {
            continue;
        }
        let path = item.path();
        let owner = path.join("owner");
        if fs::symlink_metadata(&owner).is_ok_and(|m| m.is_file())
            && fs::read(&owner).ok().as_deref() == Some(STAGE_MARKER.as_bytes())
        {
            writable_directories(&path)?;
            fs::remove_dir_all(path)?;
        }
    }
    Ok(())
}

/// Install the release beside this executable; no shell profile or service changes.
pub fn install_current() -> io::Result<PathBuf> {
    if unsafe { libc::geteuid() } == 0 {
        return Err(invalid("Run --install as your desktop user, without sudo"));
    }
    let source = std::env::current_exe()?
        .parent()
        .ok_or_else(|| invalid("Cannot locate the packaged application"))?
        .to_owned();
    let dirs =
        directories::BaseDirs::new().ok_or_else(|| invalid("Cannot locate your data directory"))?;
    install(&source, dirs.data_dir())
}

fn install(source: &Path, data: &Path) -> io::Result<PathBuf> {
    install_reviewed(source, data, None)
}

fn install_reviewed(
    source: &Path,
    data: &Path,
    review: Option<&RestoreRequest>,
) -> io::Result<PathBuf> {
    let (bytes, manifest) = read_manifest(source)?;
    let id = format!("{:x}", Sha256::digest(&bytes));
    if review.is_some_and(|r| r.target != id) {
        return Err(invalid(
            "The selected version has changed; refresh the version list",
        ));
    }
    let data = if data.is_absolute() {
        data.to_owned()
    } else {
        return Err(invalid("The data directory must be absolute"));
    };
    fs::create_dir_all(&data)?;
    let data = data.canonicalize()?;
    managed_directory(&data.join("smol-studio"))?;
    let root = data.join("smol-studio/application");
    managed_directory(&root)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join("install.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .map_err(|_| invalid("Another Studio installation is running"))?;
    let _lock = InstallLock(lock);
    let previous = existing_pointer(&root)?;
    if review.is_some_and(|r| {
        previous.as_deref() != Some(Path::new("versions").join(&r.current).as_path())
    }) {
        return Err(invalid(
            "The installation changed; refresh the version list before restoring",
        ));
    }
    let desktop = desktop_entry(&root)?;
    let applications = data.join("applications");
    fs::create_dir_all(&applications)?;
    let desktop_path = applications.join(DESKTOP);
    let desktop_exists = match fs::symlink_metadata(&desktop_path) {
        Ok(metadata) if metadata.is_file() && fs::read(&desktop_path)? == desktop.as_bytes() => {
            true
        }
        Ok(_) => {
            return Err(invalid(
                "An existing desktop entry is not managed by this installation",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    let versions = root.join("versions");
    managed_directory(&versions)?;
    clean_interrupted_stages(&versions)?;
    let version = versions.join(&id);
    if version.try_exists()? {
        if fs::symlink_metadata(&version)?.is_symlink() {
            return Err(invalid("Managed version must not be a symlink"));
        }
        if fs::read(version.join(MANIFEST))? != bytes {
            return Err(invalid(
                "Existing version has a different installation manifest",
            ));
        }
        verify(&version, &manifest, Contents::Installed)?;
    } else {
        let stage = Stage::new(&versions)?;
        for (name, entry) in &manifest.entries {
            let target = stage.path().join(name);
            match entry {
                Entry::Directory { .. } => fs::create_dir(&target)?,
                Entry::File { mode, .. } => {
                    let mut input = OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NOFOLLOW)
                        .open(source.join(name))?;
                    let mut output = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&target)?;
                    io::copy(&mut input, &mut output)?;
                    output.set_permissions(fs::Permissions::from_mode(*mode))?;
                    output.sync_all()?;
                }
                Entry::Link { target: link } => symlink(link, target)?,
            }
        }
        fs::write(stage.path().join(MANIFEST), &bytes)?;
        File::open(stage.path().join(MANIFEST))?.sync_all()?;
        for (name, entry) in manifest.entries.iter().rev() {
            if let Entry::Directory { mode } = entry {
                fs::set_permissions(stage.path().join(name), fs::Permissions::from_mode(*mode))?;
                File::open(stage.path().join(name))?.sync_all()?;
            }
        }
        verify(stage.path(), &manifest, Contents::Installed)?;
        File::open(stage.path())?.sync_all()?;
        fs::rename(stage.path(), &version)?;
        File::open(&versions)?.sync_all()?;
    }
    let target = PathBuf::from("versions").join(&id);
    let transaction = tempfile::Builder::new()
        .prefix(".switch-")
        .tempdir_in(&root)?;
    symlink(&target, transaction.path().join("current"))?;
    if existing_pointer(&root)? != previous {
        return Err(invalid("Installation changed while preparing the update"));
    }
    // Only the final symlink switch changes the selected version. Older
    // version paths remain valid for live VMs and for an explicit rollback.
    let publication = (|| -> io::Result<()> {
        if !desktop_exists {
            let mut staged = tempfile::NamedTempFile::new_in(&applications)?;
            staged.write_all(desktop.as_bytes())?;
            staged
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o644))?;
            staged.as_file().sync_all()?;
            staged
                .persist_noclobber(&desktop_path)
                .map_err(|e| e.error)?;
            File::open(&applications)?.sync_all()?;
        }
        fs::rename(transaction.path().join("current"), root.join("current"))?;
        File::open(&root)?.sync_all()?;
        Ok(())
    })();
    if let Err(error) = publication {
        // Do not leave a new menu entry pointing nowhere after a failed first
        // publication, or remove one that another process has modified.
        if !desktop_exists
            && existing_pointer(&root).ok() == Some(previous)
            && fs::symlink_metadata(&desktop_path).is_ok_and(|m| m.is_file())
            && fs::read(&desktop_path).ok().as_deref() == Some(desktop.as_bytes())
        {
            let _ = fs::remove_file(&desktop_path);
        }
        return Err(error);
    }
    Ok(root.join("current/smol-studio"))
}

#[cfg(test)]
mod tests;
