use super::{Problem, Running, Wake};
use crate::app_gateway::{
    certificates::{Authority, NativeStore},
    engine::Client,
    proxy::{Gateway, Listener},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    net::TcpListener,
    os::{
        fd::AsRawFd,
        unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const INSTALLED: &str = "/Library/PrivilegedHelperTools/com.smolmachines.studio.socket-helper";
type ReservedSockets = Result<Vec<TcpListener>, String>;
static SOCKETS: OnceLock<Mutex<Option<ReservedSockets>>> = OnceLock::new();

mod acl;
use super::identity::Access;

/// Must run in main before eframe, native credential stores or other workers.
/// Darwin cannot atomically set CLOEXEC on SCM_RIGHTS descriptors. All four
/// sockets are therefore received and sealed before any other thread can spawn.
pub fn reserve_before_threads() {
    let result = (|| {
        let source = bundled_helper()?;
        if !installed_matches(&source)? {
            return Err("Local app addresses need setup.".into());
        }
        reserve()
    })();
    let _ = SOCKETS.set(Mutex::new(Some(result)));
}
fn bundled_helper() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let macos = executable
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "MacOS"))
        .ok_or("Local app addresses require the packaged Smol Studio app.")?;
    let path = macos
        .parent()
        .unwrap()
        .join("Helpers/smol-studio-socket-helper");
    if !path.is_file() || path.is_symlink() {
        return Err("The bundled local app helper is missing. Reinstall Studio.".into());
    }
    Ok(path)
}
fn hash(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", hash.finalize()))
}
fn installed_matches(source: &Path) -> Result<bool, String> {
    for path in [
        Path::new("/Library"),
        Path::new("/Library/PrivilegedHelperTools"),
    ] {
        let metadata = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.to_string()),
        };
        if !metadata.is_dir()
            || metadata.uid() != 0
            || metadata.mode() & 0o022 != 0
            || acl::has_entries(path).map_err(|e| e.to_string())?
        {
            return Err("The system helper directory has unexpected permissions.".into());
        }
    }
    let metadata = match fs::symlink_metadata(INSTALLED) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.to_string()),
    };
    if !metadata.is_file() || metadata.uid() != 0 {
        return Err("The installed app helper has unexpected permissions.".into());
    }
    if metadata.mode() & 0o7777 != 0o4755
        || acl::has_entries(Path::new(INSTALLED)).map_err(|e| e.to_string())?
    {
        return Ok(false);
    }
    Ok(hash(Path::new(INSTALLED))? == hash(source)?)
}
fn reserve() -> Result<Vec<TcpListener>, String> {
    let (parent, child) = UnixStream::pair().map_err(|e| e.to_string())?;
    let inherited = child.as_raw_fd();
    let mut command = Command::new(INSTALLED);
    command
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Only async-signal-safe descriptor operations run between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if inherited != 3 && libc::dup2(inherited, 3) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(3, libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut process = command.spawn().map_err(|e| e.to_string())?;
    drop(child);
    let result = smol_studio_socket_helper::receive(&parent);
    let deadline = Instant::now() + Duration::from_secs(3);
    let success = loop {
        match process.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = process.kill();
                let _ = process.wait();
                break false;
            }
        }
    };
    if !success {
        return Err(
            "Ports 80 and 443 could not be reserved. Quit the app using them, then restart Studio."
                .into(),
        );
    }
    result
        .map(Vec::from)
        .map_err(|_| "The local app socket handoff failed. Restart Studio.".into())
}

pub(super) struct Platform {
    sockets: ReservedSockets,
    identity: Access,
    authorize_next: bool,
}
impl Platform {
    pub fn new() -> Self {
        Self {
            sockets: SOCKETS
                .get()
                .and_then(|s| s.lock().unwrap().take())
                .unwrap_or_else(|| Err("Restart Studio to activate local app addresses.".into())),
            identity: Access::default(),
            authorize_next: false,
        }
    }
    fn identity(&mut self, authorize: bool) -> Result<(), Problem> {
        // Native-store calls stay on the setup worker, including rare renewal.
        self.identity
            .open(time::OffsetDateTime::now_utc().unix_timestamp(), || {
                Authority::open(if authorize {
                    NativeStore::authorized()?
                } else {
                    NativeStore::new()?
                })
            })?;
        Ok(())
    }
    fn trusted(&self, cancel: &AtomicBool) -> Result<bool, Problem> {
        let identity = self.identity.current();
        let ca = certificate_file(&identity.ca)?;
        let leaf = certificate_file(&identity.probe)?;
        let mut command = Command::new("/usr/bin/security");
        command
            .args([
                "verify-cert",
                "-L",
                "-q",
                "-p",
                "ssl",
                "-n",
                "trust-check.smol.localhost",
                "-c",
            ])
            .arg(leaf.path())
            .arg("-c")
            .arg(ca.path());
        crate::runtime::capture_process(&mut command, Duration::from_secs(10), 65536, cancel)
            .map(|r| r.success)
            .map_err(Into::into)
    }
}
impl super::Platform for Platform {
    fn retry_credentials(&mut self) {
        self.identity.retry();
        self.authorize_next = true;
    }
    fn start(
        &mut self,
        client: Client,
        cancel: &AtomicBool,
        wake: Wake,
    ) -> Result<Running, Problem> {
        let authorize = std::mem::take(&mut self.authorize_next);
        let source = bundled_helper()?;
        if !installed_matches(&source)? {
            return Err(Problem::Setup);
        }
        if let Err(error) = &self.sockets {
            return Err(Problem::Failure(error.clone()));
        }
        self.identity(authorize)?;
        if !self.trusted(cancel)? {
            return Err(Problem::Setup);
        }
        if cancel.load(Ordering::Acquire) {
            return Err("App startup was cancelled.".to_owned().into());
        }
        let listeners = self
            .sockets
            .as_ref()
            .unwrap()
            .iter()
            .map(|socket| {
                Ok(Listener {
                    socket: socket.try_clone()?,
                    tls: socket.local_addr()?.port() == 443,
                })
            })
            .collect::<io::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?;
        let signer = self.identity.current().signer.clone();
        let (gateway, session) =
            Gateway::start_local_with_signer(listeners, client, signer, move || wake())
                .map_err(|e| e.to_string())?;
        Ok(Running {
            _gateway: gateway,
            session,
        })
    }
    fn setup(&mut self, cancel: &AtomicBool) -> Result<(), Problem> {
        let source = bundled_helper()?;
        if !installed_matches(&source)? {
            let script = super::install_script(&source, &hash(&source)?)?;
            let mut command = Command::new("/usr/bin/osascript");
            command.arg("-e").arg("on run argv\ndo shell script (\"/usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin /bin/sh -c \" & quoted form of (item 1 of argv)) with administrator privileges\nend run").arg(script);
            crate::runtime::capture(&mut command, Duration::from_secs(180), 65536, cancel)?;
            if !installed_matches(&source)? {
                return Err("The app helper installation could not be verified."
                    .to_owned()
                    .into());
            }
        }
        self.identity(true)?;
        if !self.trusted(cancel)? {
            let certificate = certificate_file(&self.identity.current().ca)?;
            let home = directories::BaseDirs::new()
                .ok_or_else(|| Problem::Failure("Cannot locate your login keychain.".into()))?
                .home_dir()
                .to_path_buf();
            let mut command = Command::new("/usr/bin/security");
            command
                .args(["add-trusted-cert", "-r", "trustRoot", "-p", "ssl", "-k"])
                .arg(home.join("Library/Keychains/login.keychain-db"))
                .arg(certificate.path());
            crate::runtime::capture(&mut command, Duration::from_secs(180), 65536, cancel)?;
            if !self.trusted(cancel)? {
                return Err("macOS did not enable trust for local app certificates."
                    .to_owned()
                    .into());
            }
        }
        Ok(())
    }
}
fn certificate_file(bytes: &[u8]) -> Result<tempfile::NamedTempFile, Problem> {
    let mut file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_gateway::certificates::{Error, SecretStore};
    use zeroize::Zeroizing;

    #[derive(Default)]
    struct Memory(Mutex<Option<Zeroizing<Vec<u8>>>>);
    impl SecretStore for Memory {
        fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn save(&self, value: &[u8]) -> Result<(), Error> {
            *self.0.lock().unwrap() = Some(Zeroizing::new(value.to_vec()));
            Ok(())
        }
    }

    #[test]
    fn native_tls_policy_requires_trust_and_checks_the_hostname() {
        // No Keychain writes, helper installation or system trust changes.
        let mut identity = Access::default();
        identity
            .open(0, || Authority::open(Memory::default()))
            .unwrap();
        let ca = certificate_file(&identity.current().ca).unwrap();
        let leaf = certificate_file(&identity.current().probe).unwrap();
        let platform = Platform {
            authorize_next: false,
            sockets: Err("unused in certificate policy test".into()),
            identity,
        };
        let cancel = AtomicBool::new(false);
        assert!(!platform.trusted(&cancel).unwrap());
        for (name, expected) in [
            ("trust-check.smol.localhost", true),
            ("wrong.example", false),
        ] {
            let mut command = Command::new("/usr/bin/security");
            command
                .args(["verify-cert", "-L", "-q", "-p", "ssl", "-n", name, "-r"])
                .arg(ca.path())
                .arg("-c")
                .arg(leaf.path());
            let result = crate::runtime::capture_process(
                &mut command,
                Duration::from_secs(10),
                65536,
                &cancel,
            )
            .unwrap();
            assert_eq!(
                result.success,
                expected,
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
}
