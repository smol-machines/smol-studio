//! Explicit migration from Docker Desktop's helper to the bundled native store.
mod config;
mod helper;

use config::Config;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registry {
    pub server: String,
    pub username: String,
    source_server: String,
}

/// Review metadata contains no passwords, tokens, or raw Docker configuration.
#[derive(Clone, Debug)]
pub struct Plan {
    pub registries: Vec<Registry>,
    pub native_store: String,
    pub switches_default: bool,
    pub desktop_overrides: usize,
    config_path: PathBuf,
    config_target: PathBuf,
    config_hash: String,
    source: PathBuf,
    source_hash: Option<String>,
    destination: PathBuf,
    destination_hash: String,
}
impl Plan {
    pub fn needed(&self) -> bool {
        self.switches_default || self.desktop_overrides > 0
    }
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Credential {
    #[serde(rename = "ServerURL", default)]
    server: String,
    #[serde(rename = "Username")]
    username: String,
    #[serde(rename = "Secret")]
    secret: String,
}
impl Drop for Credential {
    fn drop(&mut self) {
        self.username.zeroize();
        self.secret.zeroize();
    }
}

fn native_store() -> &'static str {
    if cfg!(target_os = "macos") {
        "osxkeychain"
    } else if cfg!(windows) {
        "wincred"
    } else {
        "secretservice"
    }
}
fn helper_name(store: &str) -> String {
    format!(
        "docker-credential-{store}{}",
        if cfg!(windows) { ".exe" } else { "" }
    )
}
fn hash(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path).map_err(|_| "A credential helper is unavailable.")?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).map_err(|_| "Cannot verify the credential helper.")?;
    Ok(format!("{:x}", hash.finalize()))
}
fn config_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("DOCKER_CONFIG").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(path).join("config.json"));
    }
    Ok(directories::BaseDirs::new()
        .ok_or("Cannot locate Docker's configuration.")?
        .home_dir()
        .join(".docker/config.json"))
}
fn desktop_helper() -> Result<PathBuf, String> {
    let path = crate::docker_cli::helper_path(&crate::docker_cli::executable())
        .ok_or("Docker Desktop's credential helper could not be found.")?;
    std::env::split_paths(&path).filter(|p| p.is_absolute()).map(|p| p.join(helper_name("desktop"))).find(|p| p.is_file())
        .ok_or_else(|| "Docker Desktop's credential helper could not be found. Keep Docker Desktop installed until sign-ins are migrated.".into())
}
fn list(path: &Path, stop: &AtomicBool) -> Result<BTreeMap<String, String>, String> {
    let output = helper::exchange(path, "list", Zeroizing::new(Vec::new()), stop)?;
    let entries: BTreeMap<String, String> = serde_json::from_slice(&output)
        .map_err(|_| "The credential helper returned an invalid registry list.")?;
    if entries.len() > 256
        || entries.iter().any(|(server, user)| {
            server.is_empty()
                || server.len() > 4096
                || server.chars().any(char::is_control)
                || user.len() > 1024
                || user.chars().any(char::is_control)
        })
    {
        return Err("The credential helper returned an unsupported registry list.".into());
    }
    Ok(entries)
}
fn get(path: &Path, server: &str, stop: &AtomicBool) -> Result<Credential, String> {
    get_optional(path, server, stop)?
        .ok_or_else(|| "The credential store no longer has the reviewed sign-in.".into())
}

fn get_optional(
    path: &Path,
    server: &str,
    stop: &AtomicBool,
) -> Result<Option<Credential>, String> {
    let Some(output) = helper::get(path, Zeroizing::new(server.as_bytes().to_vec()), stop)? else {
        return Ok(None);
    };
    let mut credential: Credential = serde_json::from_slice(&output)
        .map_err(|_| "The credential helper returned an invalid sign-in.")?;
    if credential.username.is_empty()
        || credential.username.len() > 1024
        || credential.secret.is_empty()
        || credential.secret.len() > 65536
    {
        return Err("The credential helper returned an unsupported sign-in.".into());
    }
    credential.server = server.into();
    Ok(Some(credential))
}

fn registry_key(server: &str) -> Result<String, String> {
    let text = if server.contains("://") {
        server.to_owned()
    } else {
        format!("https://{server}")
    };
    let url = reqwest::Url::parse(&text)
        .map_err(|_| "The credential store returned an invalid registry address.")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("The credential store returned an unsupported registry address.".into());
    }
    // Preserve explicit ports; URL normalization otherwise removes :443/:80.
    let authority = text
        .split_once("://")
        .unwrap()
        .1
        .split('/')
        .next()
        .unwrap()
        .to_ascii_lowercase();
    if matches!(authority.as_str(), "docker.io" | "index.docker.io")
        && matches!(url.path(), "" | "/" | "/v1" | "/v1/")
    {
        return Ok("https://index.docker.io/v1/".into());
    }
    if !matches!(url.path(), "" | "/") {
        return Err(
            "A saved registry address has an unsupported path; helper settings were preserved."
                .into(),
        );
    }
    Ok(authority)
}

fn source_credential(
    plan: &Plan,
    registry: &Registry,
    stop: &AtomicBool,
) -> Result<Credential, String> {
    let mut credential = get(&plan.source, &registry.source_server, stop)?;
    credential.server.clone_from(&registry.server);
    Ok(credential)
}

pub fn review(stop: &AtomicBool) -> Result<Plan, String> {
    let bundle = crate::docker_cli::bundled_directory()
        .ok_or("This Studio installation does not include credential tools.")?;
    let native = native_store();
    let path = config_path()?;
    let config = Config::read(&path)?;
    let needed = config.value["credsStore"] == "desktop"
        || config.value["credHelpers"]
            .as_object()
            .is_some_and(|m| m.values().any(|v| *v == "desktop"));
    if !needed {
        return review_with(
            &path,
            Path::new(""),
            &bundle.join("bin").join(helper_name(native)),
            native,
            stop,
        );
    }
    let home = directories::BaseDirs::new().ok_or("Cannot locate your terminal tools.")?;
    let destination = home.home_dir().join(".smol/bin").join(helper_name(native));
    if crate::shell_tools::removed(home.home_dir())
        || crate::shell_tools::needs_install(&bundle, home.home_dir())?
        || hash(&destination)? != hash(&bundle.join("bin").join(helper_name(native)))?
    {
        return Err("Install Studio's terminal tools from Docker connection before migrating sign-ins; the native helper must remain available after Docker Desktop is removed.".into());
    }
    review_with(&path, &desktop_helper()?, &destination, native, stop)
}
fn review_with(
    config_path: &Path,
    source: &Path,
    destination: &Path,
    native: &str,
    stop: &AtomicBool,
) -> Result<Plan, String> {
    let config = Config::read(config_path)?;
    let switches_default = config.value["credsStore"] == "desktop";
    let overrides = config.value["credHelpers"].as_object();
    let desktop_overrides =
        overrides.map_or(0, |m| m.values().filter(|v| **v == "desktop").count());
    let registries = if switches_default || desktop_overrides > 0 {
        let entries = list(source, stop)?;
        let mut registries = BTreeMap::new();
        for (source_server, username) in entries {
            let server = registry_key(&source_server)?;
            if config.source_for(&server) != Some("desktop") {
                continue;
            }
            if registries
                .insert(
                    server.clone(),
                    Registry {
                        server,
                        username,
                        source_server,
                    },
                )
                .is_some()
            {
                return Err("Docker Desktop reports multiple sign-ins for the same registry. Resolve those aliases before migrating.".into());
            }
        }
        registries.into_values().collect()
    } else {
        Vec::new()
    };
    Ok(Plan {
        registries,
        native_store: native.into(),
        switches_default,
        desktop_overrides,
        config_path: config.path,
        config_target: config.target,
        config_hash: config.hash,
        source: source.into(),
        source_hash: if switches_default || desktop_overrides > 0 {
            Some(hash(source)?)
        } else {
            None
        },
        destination: destination.into(),
        destination_hash: hash(destination)?,
    })
}

pub fn apply(plan: &Plan, stop: &AtomicBool) -> Result<String, String> {
    // Own setup is serialized; external edits are rechecked before publication.
    let lock_path = plan
        .config_target
        .with_file_name(".smol-studio-registry.lock");
    if lock_path.is_symlink() {
        return Err("The registry setup lock is a symlink; configuration was preserved.".into());
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|_| "Cannot lock Docker's configuration.")?;
    let _lock = crate::shell_tools::LockedFile::new(
        file,
        "Another registry migration is already running.",
    )?;
    let config = Config::read(&plan.config_path)?;
    if config.hash != plan.config_hash || config.target != plan.config_target {
        return Err("Docker's configuration changed. Review the sign-ins again.".into());
    }
    if !plan.needed() {
        return Ok("Registry sign-ins already use a helper independent of Docker Desktop.".into());
    }
    if Some(hash(&plan.source)?) != plan.source_hash {
        return Err(
            "Docker Desktop's credential helper changed. Review the sign-ins again.".into(),
        );
    }
    if hash(&plan.destination)? != plan.destination_hash {
        return Err("The native credential helper changed. Review the sign-ins again.".into());
    }
    let fresh = review_with(
        &plan.config_path,
        &plan.source,
        &plan.destination,
        &plan.native_store,
        stop,
    )?;
    if fresh.registries != plan.registries {
        return Err("Docker Desktop's sign-ins changed. Review them again.".into());
    }
    let mut credentials = Vec::new();
    for registry in &plan.registries {
        let source = source_credential(plan, registry, stop)?;
        if source.username != registry.username {
            return Err("A registry account changed. Review the sign-ins again.".into());
        }
        if get_optional(&plan.destination, &registry.server, stop)?
            .is_some_and(|existing| existing != source)
        {
            return Err("The native store already has a different sign-in for a selected registry. Existing credentials and helper settings were preserved.".into());
        }
        credentials.push(source);
    }
    for credential in &credentials {
        config.unchanged()?;
        if stop.load(Ordering::Acquire) {
            return Err("Registry migration stopped; helper settings remain unchanged.".into());
        }
        // Recheck before writing so edits made since preflight are not knowingly overwritten.
        if let Some(existing) = get_optional(&plan.destination, &credential.server, stop)? {
            if existing != *credential {
                return Err("The native sign-in changed during migration; helper settings remain unchanged.".into());
            }
        } else {
            let input = Zeroizing::new(
                serde_json::to_vec(credential).map_err(|_| "Cannot encode the sign-in.")?,
            );
            helper::exchange(&plan.destination, "store", input, stop)?;
        }
        if get(&plan.destination, &credential.server, stop)? != *credential {
            return Err("The native store did not verify the copied sign-in; helper settings remain unchanged.".into());
        }
    }
    // Desktop may have received new credentials while copying; do not orphan those.
    let final_review = review_with(
        &plan.config_path,
        &plan.source,
        &plan.destination,
        &plan.native_store,
        stop,
    )?;
    if final_review.registries != plan.registries {
        return Err(
            "Docker Desktop's sign-ins changed during migration; helper settings remain unchanged."
                .into(),
        );
    }
    for (credential, registry) in credentials.iter().zip(&plan.registries) {
        if source_credential(plan, registry, stop)? != *credential
            || get(&plan.destination, &credential.server, stop)? != *credential
        {
            return Err(
                "A sign-in changed during verification; helper settings remain unchanged.".into(),
            );
        }
    }
    if stop.load(Ordering::Acquire) {
        return Err("Registry migration stopped; helper settings remain unchanged.".into());
    }
    config.save(&plan.native_store)?;
    Ok(format!(
        "{} registry sign-ins verified in the native credential store. Docker's helper settings were updated for all contexts; source credentials were retained.",
        credentials.len()
    ))
}

#[cfg(test)]
mod tests;
