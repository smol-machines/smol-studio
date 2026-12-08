//! Durable app identities and scoped SDK listeners. The caller verifies the
//! machine's current identity and published port before activating a route.
use crate::app_gateway::{
    AppName,
    machines::{self, Destination, Feed, Lease},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use smolmachines::Tunnel;
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, MutexGuard},
};

pub(crate) mod local;

type Result<T> = std::result::Result<T, String>;
const MAX_APPS: usize = 128;
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Local {
        runtime: crate::runtime::Runtime,
        name: String,
        pid: Option<u32>,
        guest: u16,
    },
    Cloud {
        tenant: Option<String>,
        id: String,
        guest: u16,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub request: Request,
    pub url: String,
    pub error: Option<String>,
}

#[derive(Clone)]
pub(crate) struct SavedApp {
    pub resource: Resource,
    pub guest: u16,
    pub url: String,
    pub held: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "location", rename_all = "snake_case")]
pub enum Resource {
    Local {
        state_dir: Option<PathBuf>,
        name: String,
        created_at: u64,
    },
    Cloud {
        endpoint: String,
        account: String,
        id: String,
    },
}
impl Resource {
    pub fn local(runtime: &crate::runtime::Runtime, name: &str, created_at: u64) -> Result<Self> {
        let state_dir = runtime
            .state_dir
            .as_ref()
            .map(fs::canonicalize)
            .transpose()
            .map_err(|_| "Cannot identify the local machine directory.")?;
        Ok(Self::Local {
            state_dir,
            name: name.into(),
            created_at,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Saved {
    id: String,
    port: u16,
    guest: u16,
    resource: Resource,
    hold: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hostname: Option<String>,
}

#[derive(PartialEq)]
enum Active {
    Local(u16, u32),
    Cloud([u8; 32]),
}

pub struct Registry {
    path: PathBuf,
    saved: Vec<Saved>,
    listeners: HashMap<String, Tunnel>,
    active: HashMap<String, Active>,
    named: HashMap<String, (Arc<Destination>, Lease)>,
    named_feed: Feed,
}

#[derive(Default)]
struct State {
    registry: Option<Registry>,
    runtime: Option<crate::runtime::Runtime>,
    epoch: u64,
    local_holds: Vec<Resource>,
}
#[derive(Clone, Default)]
pub(crate) struct Shared {
    inner: Arc<Mutex<State>>,
    changed: Arc<Condvar>,
    named: Feed,
    /// Holders that keep the lock across cloud I/O, counted from before they take it.
    lasting: Arc<std::sync::atomic::AtomicUsize>,
}
pub(crate) struct Guard<'a>(MutexGuard<'a, State>, &'a Condvar, Option<Lasting>);
/// Announces a holder that keeps the routing lock across cloud I/O.
struct Lasting(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for Lasting {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}
impl std::ops::Deref for Guard<'_> {
    type Target = Registry;
    fn deref(&self) -> &Registry {
        self.0.registry.as_ref().unwrap()
    }
}
impl std::ops::DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Registry {
        self.0.registry.as_mut().unwrap()
    }
}
impl Guard<'_> {
    pub fn local(
        &mut self,
        resource: &Resource,
        guest: u16,
        host: u16,
        pid: u32,
    ) -> Result<String> {
        if self
            .0
            .local_holds
            .iter()
            .any(|scope| same_local_machine(scope, resource))
        {
            return Err(
                "This machine is changing. Its app address will resume after the operation.".into(),
            );
        }
        let registry = self.0.registry.as_mut().unwrap();
        let before = registry.saved.len();
        let result = registry.local(resource, guest, host, pid);
        // A listener may be saved even when activating its route fails. Wake
        // the observer so it can report the failure and retry that address.
        if registry.saved.len() != before {
            self.0.epoch = self.0.epoch.wrapping_add(1);
            self.1.notify_all();
        }
        result
    }
    pub fn hold(&mut self, resource: &Resource, transfer: &str) -> Result<()> {
        self.0.epoch = self.0.epoch.wrapping_add(1);
        self.1.notify_all();
        self.0.registry.as_mut().unwrap().hold(resource, transfer)
    }
    pub fn release(&mut self, resource: &Resource, transfer: &str) -> Result<()> {
        self.0.epoch = self.0.epoch.wrapping_add(1);
        self.1.notify_all();
        self.0
            .registry
            .as_mut()
            .unwrap()
            .release(resource, transfer)
    }
    pub fn hand_off(
        &mut self,
        source: &Resource,
        destination: &Resource,
        transfer: &str,
    ) -> Result<()> {
        self.0.epoch = self.0.epoch.wrapping_add(1);
        self.1.notify_all();
        self.0
            .registry
            .as_mut()
            .unwrap()
            .hand_off(source, destination, transfer)
    }
}

fn same_local_machine(a: &Resource, b: &Resource) -> bool {
    matches!((a, b), (Resource::Local {state_dir: a, name: x, ..}, Resource::Local {state_dir: b, name: y, ..}) if a == b && x == y)
}

/// Kept by the command worker, so hiding the UI cannot release a running
/// operation's routing hold. Dropping a queued/failed command releases it too.
pub struct LocalHold {
    shared: Shared,
    scope: Resource,
}
impl Drop for LocalHold {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.inner.lock() {
            if let Some(index) = state
                .local_holds
                .iter()
                .position(|scope| scope == &self.scope)
            {
                state.local_holds.remove(index);
            }
            state.epoch = state.epoch.wrapping_add(1);
            self.shared.changed.notify_all();
        }
    }
}
impl Shared {
    pub fn named_apps(&self) -> Feed {
        self.named.clone()
    }
    /// The observer and registrations take this lock for an instant many times
    /// a second, and a machine action takes its turn after them. A holder that
    /// keeps it across cloud I/O announces itself first, and the action asks
    /// the user to retry instead of waiting behind it.
    fn lock_for_action(&self) -> Result<MutexGuard<'_, State>> {
        loop {
            if self.lasting.load(std::sync::atomic::Ordering::Acquire) > 0 {
                return Err("App access is updating. Retry this machine action.".into());
            }
            match self.inner.try_lock() {
                Ok(state) => return Ok(state),
                Err(std::sync::TryLockError::WouldBlock) => std::thread::yield_now(),
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err("App routing is unavailable.".into());
                }
            }
        }
    }
    pub fn set_local_runtime(&self, runtime: crate::runtime::Runtime) -> Result<()> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "App routing is unavailable.")?;
        if state.runtime.as_ref() != Some(&runtime) {
            state.epoch = state.epoch.wrapping_add(1);
            if let Some(registry) = state.registry.as_mut() {
                registry
                    .suspend_matching(|row, _| matches!(row.resource, Resource::Local { .. }))?;
            }
            state.runtime = Some(runtime);
            self.changed.notify_all();
        }
        Ok(())
    }

    pub fn hold_local(&self, runtime: &crate::runtime::Runtime, name: &str) -> Result<LocalHold> {
        let scope = Resource::local(runtime, name, 0)?;
        let mut state = self.lock_for_action()?;
        state.epoch = state.epoch.wrapping_add(1);
        if let Some(registry) = state.registry.as_mut() {
            registry.suspend_matching(|row, _| same_local_machine(&row.resource, &scope))?;
        }
        state.local_holds.push(scope.clone());
        self.changed.notify_all();
        Ok(LocalHold {
            shared: self.clone(),
            scope,
        })
    }
    /// Load for work that keeps the lock across cloud I/O; machine actions do not wait for it.
    pub fn load_lasting(&self, path: PathBuf) -> Result<Guard<'_>> {
        self.lasting
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let lasting = Lasting(self.lasting.clone());
        let mut guard = self.load(path)?;
        guard.2 = Some(lasting);
        Ok(guard)
    }
    pub fn load(&self, path: PathBuf) -> Result<Guard<'_>> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| "App routing is unavailable.")?;
        if guard.registry.is_none() {
            let mut registry = Registry::load(path)?;
            registry.named_feed = self.named.clone();
            guard.registry = Some(registry);
        }
        Ok(Guard(guard, &self.changed, None))
    }
    pub fn suspend_cloud(&self) -> Result<()> {
        if let Some(registry) = self
            .inner
            .lock()
            .map_err(|_| "App routing is unavailable.")?
            .registry
            .as_mut()
        {
            registry.suspend_cloud()?;
        }
        Ok(())
    }
    pub fn suspend_cloud_machine(&self, endpoint: &str, id: &str) -> Result<()> {
        if let Some(registry) = self
            .inner
            .lock()
            .map_err(|_| "App routing is unavailable.")?
            .registry
            .as_mut()
        {
            registry.suspend_matching(|row, _| matches!(&row.resource, Resource::Cloud { endpoint: e, id: i, .. } if e == endpoint && i == id))?;
        }
        Ok(())
    }
    /// UI lifecycle changes take their turn after a momentary holder and never wait behind cloud I/O.
    pub fn suspend_local(&self, runtime: &crate::runtime::Runtime, name: &str) -> Result<()> {
        let mut guard = self.lock_for_action()?;
        guard.epoch = guard.epoch.wrapping_add(1);
        if let Some(registry) = guard.registry.as_mut() {
            let scope = Resource::local(runtime, name, 0)?;
            registry.suspend_matching(|row, _| matches!((&row.resource, &scope),
                (Resource::Local { state_dir: a, name: x, .. }, Resource::Local { state_dir: b, name: y, .. }) if a == b && x == y))?;
        }
        Ok(())
    }
    pub fn reconcile_local(
        &self,
        runtime: &crate::runtime::Runtime,
        machines: &[crate::model::Machine],
    ) -> Result<()> {
        let mut guard = self
            .inner
            .try_lock()
            .map_err(|_| "App access is updating.")?;
        if let Some(registry) = guard.registry.as_mut() {
            let previous_active = registry.active.len();
            let Resource::Local {
                state_dir: scope, ..
            } = Resource::local(runtime, "", 0)?
            else {
                unreachable!()
            };
            registry.suspend_matching(|row, active| {
                let (
                    Resource::Local {
                        state_dir, name, ..
                    },
                    Active::Local(host, pid),
                ) = (&row.resource, active)
                else {
                    return false;
                };
                state_dir == &scope
                    && !machines.iter().any(|m| {
                        m.name == *name
                            && m.state == "running"
                            && m.pid == Some(*pid)
                            && m.port_mappings
                                .as_deref()
                                .unwrap_or_default()
                                .iter()
                                .any(|p| {
                                    p.host == *host
                                        && p.guest == row.guest
                                        && p.protocol.eq_ignore_ascii_case("tcp")
                                })
                    })
            })?;
            if registry.active.len() != previous_active {
                guard.epoch = guard.epoch.wrapping_add(1);
            }
        }
        Ok(())
    }
}

impl Registry {
    pub fn load(path: PathBuf) -> Result<Self> {
        let saved: Vec<Saved> = match fs::File::open(&path) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(MAX_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| "Cannot read saved app addresses.")?;
                if bytes.len() as u64 > MAX_BYTES {
                    return Err("Saved app addresses exceed the size limit.".into());
                }
                serde_json::from_slice(&bytes)
                    .map_err(|_| "Saved app addresses are invalid; they were not replaced.")?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return Err("Cannot read saved app addresses.".into()),
        };
        if saved.len() > MAX_APPS
            || saved.iter().enumerate().any(|(index, row)| {
                row.id.len() != 32
                    || !row
                        .id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    || row.port == 0
                    || row.guest == 0
                    || row.hostname.as_ref().is_some_and(|name| {
                        AppName::parse(name).is_err()
                            || !name.ends_with(&format!(
                                ".{}.env.{}",
                                row.id,
                                crate::app_gateway::DOMAIN
                            ))
                    })
                    || saved[..index].iter().any(|other| {
                        other.id == row.id
                            || other.port == row.port
                            || (other.resource == row.resource && other.guest == row.guest)
                    })
            })
        {
            return Err("Saved app addresses contain invalid or conflicting identities.".into());
        }
        // Loading never connects to a stored destination or spends credentials.
        Ok(Self {
            path,
            saved,
            listeners: HashMap::new(),
            active: HashMap::new(),
            named: HashMap::new(),
            named_feed: Feed::default(),
        })
    }

    fn save(&self) -> Result<()> {
        let parent = self.path.parent().ok_or("Cannot locate app settings.")?;
        fs::create_dir_all(parent).map_err(|_| "Cannot create the app settings directory.")?;
        let mut file =
            tempfile::NamedTempFile::new_in(parent).map_err(|_| "Cannot save app addresses.")?;
        let bytes =
            serde_json::to_vec_pretty(&self.saved).map_err(|_| "Cannot encode app addresses.")?;
        file.write_all(&bytes)
            .map_err(|_| "Cannot save app addresses.")?;
        file.as_file()
            .sync_all()
            .map_err(|_| "Cannot save app addresses.")?;
        file.persist(&self.path)
            .map_err(|_| "Cannot replace saved app addresses.")?;
        Ok(())
    }

    fn listener(&mut self, resource: &Resource, guest: u16) -> Result<String> {
        if guest == 0 {
            return Err("Choose a published app port.".into());
        }
        let existing = self
            .saved
            .iter()
            .find(|row| &row.resource == resource && row.guest == guest)
            .cloned();
        let row = if let Some(row) = existing {
            if row.hold.is_some() {
                return Err("This app is paused for a machine transfer. Finish or recover the transfer first.".into());
            }
            row
        } else {
            if self.saved.len() >= MAX_APPS {
                return Err("The saved app address limit has been reached.".into());
            }
            let mut random = [0u8; 16];
            getrandom::fill(&mut random).map_err(|_| "Cannot allocate an app identity.")?;
            let id: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
            let listener =
                reserve(&format!("smol-{id}")).map_err(|_| "Cannot reserve an app address.")?;
            let row = Saved {
                id: id.clone(),
                port: listener.address().port(),
                guest,
                resource: resource.clone(),
                hold: None,
                hostname: Some(machines::address(resource, guest, &id).as_str().into()),
            };
            self.saved.push(row.clone());
            if let Err(error) = self.save() {
                self.saved.pop();
                return Err(error);
            }
            self.listeners.insert(id, listener);
            row
        };
        if !self.listeners.contains_key(&row.id) {
            let listener = Tunnel::bind_http(row.port, &format!("smol-{}", row.id))
                .map_err(|_| format!("The saved app port {} is busy. Close its other listener and retry; the app URL was not changed.", row.port))?;
            self.listeners.insert(row.id.clone(), listener);
        }
        Ok(row.id)
    }

    pub fn local(
        &mut self,
        resource: &Resource,
        guest: u16,
        host: u16,
        pid: u32,
    ) -> Result<String> {
        if !matches!(resource, Resource::Local { .. }) || host == 0 {
            return Err("Verify the local app's published TCP port before opening it.".into());
        }
        let id = self.listener(resource, guest)?;
        if self.active.get(&id) != Some(&Active::Local(host, pid)) || !self.named.contains_key(&id)
        {
            self.named.remove(&id);
            self.publish_named();
            let target = smolmachines::TunnelTarget::local(([127, 0, 0, 1], host).into())
                .map_err(|e| e.to_string())?;
            self.listeners
                .get_mut(&id)
                .unwrap()
                .route_local(([127, 0, 0, 1], host).into())
                .map_err(|e| e.to_string())?;
            self.active.insert(id.clone(), Active::Local(host, pid));
            self.named.insert(id.clone(), Destination::new(target));
            self.publish_named();
        }
        Ok(self
            .listeners
            .get(&id)
            .unwrap()
            .browser_url()
            .unwrap()
            .into())
    }

    pub fn cloud(
        &mut self,
        resource: &Resource,
        guest: u16,
        client: &smol_cloud::blocking::Client,
    ) -> Result<String> {
        let Resource::Cloud {
            endpoint,
            account,
            id,
        } = resource
        else {
            return Err("Verify the cloud app's identity before opening it.".into());
        };
        if client.credentials().base_url() != endpoint || client.tenant() != Some(account.as_str())
        {
            self.suspend_cloud()?;
            return Err("The app's cloud account changed; its address remains suspended.".into());
        }
        let key = self.listener(resource, guest)?;
        let fingerprint = Sha256::digest(client.credentials().api_key().as_bytes()).into();
        if self.active.get(&key) != Some(&Active::Cloud(fingerprint))
            || !self.named.contains_key(&key)
        {
            self.named.remove(&key);
            self.publish_named();
            let target =
                smolmachines::TunnelTarget::cloud(client, id, guest).map_err(|e| e.to_string())?;
            self.listeners
                .get_mut(&key)
                .unwrap()
                .route_cloud(client, id, guest)
                .map_err(|e| e.to_string())?;
            self.active.insert(key.clone(), Active::Cloud(fingerprint));
            self.named.insert(key.clone(), Destination::new(target));
            self.publish_named();
        }
        Ok(self
            .listeners
            .get(&key)
            .unwrap()
            .browser_url()
            .unwrap()
            .into())
    }

    /// Disconnect cloud apps before switching credentials or selected account.
    pub fn suspend_cloud(&mut self) -> Result<()> {
        let ids = self
            .saved
            .iter()
            .filter(|row| matches!(row.resource, Resource::Cloud { .. }))
            .map(|row| row.id.clone())
            .collect();
        self.suspend_ids(ids)
    }

    /// Persist the hold before pausing a transfer source, including across restart.
    pub fn hold(&mut self, source: &Resource, transfer: &str) -> Result<()> {
        if self.saved.iter().any(|row| {
            &row.resource == source && row.hold.as_deref().is_some_and(|id| id != transfer)
        }) {
            return Err("This app belongs to another unfinished transfer.".into());
        }
        let ids = self
            .saved
            .iter()
            .filter(|row| &row.resource == source)
            .map(|row| row.id.clone())
            .collect();
        self.suspend_ids(ids)?;
        let old = self.saved.clone();
        let mut changed = false;
        for row in &mut self.saved {
            if &row.resource == source {
                row.hold = Some(transfer.into());
                changed = true;
            }
        }
        if changed && let Err(error) = self.save() {
            self.saved = old;
            return Err(error);
        }
        self.publish_named();
        Ok(())
    }

    /// Release an abandoned transfer only after its source ownership has been
    /// verified. Idempotent after a lost reply; never release another transfer.
    /// Activation still requires a fresh running-machine/port check.
    pub fn release(&mut self, source: &Resource, transfer: &str) -> Result<()> {
        if self.saved.iter().any(|row| {
            &row.resource == source && row.hold.as_deref().is_some_and(|id| id != transfer)
        }) {
            return Err("This app belongs to another unfinished transfer.".into());
        }
        let old = self.saved.clone();
        let mut changed = false;
        for row in &mut self.saved {
            if &row.resource == source && row.hold.is_some() {
                row.hold = None;
                changed = true;
            }
        }
        if changed && let Err(error) = self.save() {
            self.saved = old;
            return Err(error);
        }
        Ok(())
    }

    /// The caller must verify completed transfer ownership before this step.
    /// Listeners stay suspended until the destination is separately activated.
    pub fn hand_off(
        &mut self,
        source: &Resource,
        destination: &Resource,
        transfer: &str,
    ) -> Result<()> {
        if self
            .saved
            .iter()
            .any(|row| &row.resource == source && row.hold.as_deref() != Some(transfer))
        {
            return Err("App routing does not match this transfer.".into());
        }
        if self.saved.iter().any(|row| {
            &row.resource == source
                && self
                    .saved
                    .iter()
                    .any(|other| &other.resource == destination && other.guest == row.guest)
        }) {
            return Err("The destination already owns an app address for this port; both saved addresses were kept.".into());
        }
        let old = self.saved.clone();
        let mut changed = false;
        for row in &mut self.saved {
            if &row.resource == source {
                if row.hostname.is_none() {
                    row.hostname = Some(
                        machines::address(&row.resource, row.guest, &row.id)
                            .as_str()
                            .into(),
                    );
                }
                row.resource = destination.clone();
                row.hold = None;
                changed = true;
            }
        }
        if changed && let Err(error) = self.save() {
            self.saved = old;
            return Err(error);
        }
        Ok(())
    }

    pub fn ports(&self, resource: &Resource) -> Vec<u16> {
        self.saved
            .iter()
            .filter(|row| &row.resource == resource)
            .map(|row| row.guest)
            .collect()
    }

    pub(crate) fn saved_apps(&self) -> Vec<SavedApp> {
        self.saved
            .iter()
            .map(|row| SavedApp {
                resource: row.resource.clone(),
                guest: row.guest,
                url: format!("http://smol-{}.localhost:{}/", row.id, row.port),
                held: row.hold.is_some(),
            })
            .collect()
    }

    pub(crate) fn suspend_app(&mut self, resource: &Resource, guest: u16) -> Result<()> {
        self.suspend_matching(|row, _| &row.resource == resource && row.guest == guest)
    }

    #[cfg(test)]
    pub(crate) fn bound_apps(&self) -> Vec<(Resource, u16)> {
        self.saved
            .iter()
            .filter(|row| self.listeners.contains_key(&row.id))
            .map(|row| (row.resource.clone(), row.guest))
            .collect()
    }

    fn suspend_matching(&mut self, matches: impl Fn(&Saved, &Active) -> bool) -> Result<()> {
        let ids = self
            .saved
            .iter()
            .filter(|row| {
                self.active
                    .get(&row.id)
                    .is_some_and(|active| matches(row, active))
            })
            .map(|row| row.id.clone())
            .collect();
        self.suspend_ids(ids)
    }

    fn suspend_ids(&mut self, ids: Vec<String>) -> Result<()> {
        // Revocation must cover every selected app even if an old compatibility
        // listener has already exited or fails to acknowledge suspension.
        for id in &ids {
            self.active.remove(id);
            self.named.remove(id);
        }
        self.publish_named();
        let mut failure = None;
        for id in ids {
            if let Some(listener) = self.listeners.get_mut(&id)
                && let Err(error) = listener.suspend()
            {
                failure.get_or_insert_with(|| error.to_string());
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn publish_named(&self) {
        let apps = self
            .saved
            .iter()
            .filter(|row| row.hold.is_none())
            .filter_map(|row| {
                let (destination, _) = self.named.get(&row.id)?;
                if !destination.live() {
                    return None;
                }
                Some(machines::App {
                    name: row
                        .hostname
                        .as_deref()
                        .map(|name| AppName::parse(name).expect("validated saved name"))
                        .unwrap_or_else(|| machines::address(&row.resource, row.guest, &row.id)),
                    resource: row.resource.clone(),
                    guest: row.guest,
                    destination: destination.clone(),
                    legacy_url: format!("http://smol-{}.localhost:{}/", row.id, row.port),
                })
            })
            .collect();
        self.named_feed.publish(apps);
    }
}

/// Reserve a new app address on a free port that the system chooses.
#[cfg(not(test))]
fn reserve(name: &str) -> smolmachines::Result<Tunnel> {
    Tunnel::bind_http(0, name)
}
#[cfg(test)]
use tests::reserve;

impl Drop for Registry {
    fn drop(&mut self) {
        self.named.clear();
        self.named_feed.publish(Vec::new());
        #[cfg(test)]
        tests::await_released(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::TcpListener,
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };

    pub(super) struct App {
        pub(super) port: u16,
        stop: Arc<AtomicBool>,
        worker: Option<std::thread::JoinHandle<()>>,
    }
    impl App {
        pub(super) fn start() -> Self {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = server.local_addr().unwrap().port();
            server.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let worker = std::thread::spawn(move || {
                while !stopped.load(Ordering::SeqCst) {
                    match server.accept() {
                        Ok((mut stream, _)) => {
                            // Accepted sockets inherit nonblocking mode on Windows
                            // and macOS; the fixture reads a complete HTTP request.
                            stream.set_nonblocking(false).unwrap();
                            stream
                                .set_read_timeout(Some(Duration::from_secs(1)))
                                .unwrap();
                            let mut bytes = Vec::new();
                            while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 32768 {
                                let mut byte = [0];
                                if stream.read_exact(&mut byte).is_err() {
                                    break;
                                }
                                bytes.push(byte[0]);
                            }
                            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\napp");
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2))
                        }
                        Err(e) => panic!("{e}"),
                    }
                }
            });
            Self {
                port,
                stop,
                worker: Some(worker),
            }
        }
    }
    impl Drop for App {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.worker.take().unwrap().join().unwrap();
        }
    }
    pub(super) fn fetch(url: &str) -> std::result::Result<String, reqwest::Error> {
        let parsed = reqwest::Url::parse(url).unwrap();
        reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .resolve(parsed.host_str().unwrap(), "127.0.0.1:0".parse().unwrap())
            .build()
            .unwrap()
            .get(url)
            .send()?
            .text()
    }
    fn local(name: &str, created_at: u64) -> Resource {
        Resource::Local {
            state_dir: None,
            name: name.into(),
            created_at,
        }
    }
    fn cloud() -> Resource {
        Resource::Cloud {
            endpoint: "https://cloud.example.invalid".into(),
            account: "owner".into(),
            id: "machine-owned".into(),
        }
    }

    #[test]
    fn signout_revokes_every_named_app_even_if_a_legacy_listener_has_exited() {
        let root = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(root.path().join("apps.json")).unwrap();
        let client = smol_cloud::blocking::Client::new(smol_cloud::Credentials::new(
            "https://cloud.example.invalid",
            "owned-test-token",
        ))
        .unwrap()
        .with_tenant("owner")
        .unwrap();
        registry.cloud(&cloud(), 8080, &client).unwrap();
        registry.cloud(&cloud(), 8081, &client).unwrap();
        let feed = registry.named_feed.subscribe();
        let before = feed.borrow().clone();
        assert_eq!(before.len(), 2);
        let first = registry.saved[0].id.clone();
        registry.listeners.get_mut(&first).unwrap().close();
        assert!(registry.suspend_cloud().is_err());
        assert!(registry.active.is_empty());
        assert!(feed.borrow().is_empty());
        assert!(before.iter().all(|app| !app.destination.live()));
    }

    #[test]
    fn named_identity_survives_local_cloud_and_return_while_old_destinations_are_revoked() {
        let root = tempfile::tempdir().unwrap();
        let app = App::start();
        let source = local("build-worker", 1);
        let destination = cloud();
        let client = smol_cloud::blocking::Client::new(smol_cloud::Credentials::new(
            "https://cloud.example.invalid",
            "owned-test-token",
        ))
        .unwrap()
        .with_tenant("owner")
        .unwrap();
        let mut registry = Registry::load(root.path().join("apps.json")).unwrap();
        let feed = registry.named_feed.subscribe();
        assert!(feed.borrow().is_empty());
        let legacy = registry.local(&source, 8080, app.port, 42).unwrap();
        let original = feed.borrow()[0].clone();
        assert!(original.url().starts_with("https://build-worker-8080."));
        assert!(original.destination.live());
        registry.local(&source, 8080, app.port, 42).unwrap();
        assert!(Arc::ptr_eq(
            &original.destination,
            &feed.borrow()[0].destination
        ));

        registry.hold(&source, "outbound").unwrap();
        assert!(
            !original.destination.live(),
            "a retained snapshot cannot preserve access during transfer"
        );
        assert!(feed.borrow().is_empty());
        registry
            .hand_off(&source, &destination, "outbound")
            .unwrap();
        assert_eq!(registry.cloud(&destination, 8080, &client).unwrap(), legacy);
        let moved = feed.borrow()[0].clone();
        assert_eq!(moved.name, original.name);
        assert_eq!(moved.resource, destination);
        registry.suspend_cloud().unwrap();
        assert!(
            !moved.destination.live(),
            "account sign-out revokes copied destinations immediately"
        );
        assert!(feed.borrow().is_empty());
        registry.cloud(&destination, 8080, &client).unwrap();
        let reconnected = feed.borrow()[0].clone();
        assert!(reconnected.destination.live());
        assert_eq!(reconnected.name, original.name);
        registry.hold(&destination, "returning").unwrap();
        assert!(!reconnected.destination.live());
        let returned = local("returned-worker", 2);
        registry
            .hand_off(&destination, &returned, "returning")
            .unwrap();
        assert_eq!(
            registry.local(&returned, 8080, app.port, 43).unwrap(),
            legacy
        );
        let restored = feed.borrow()[0].clone();
        assert_eq!(restored.name, original.name);
        assert!(restored.destination.live());
        drop(registry);
        assert!(!restored.destination.live());
        assert!(feed.borrow().is_empty());
    }

    #[test]
    fn legacy_saved_addresses_gain_stable_names_on_handoff_without_changing_the_old_url() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("apps.json");
        let id = "a".repeat(32);
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!([{
                "id": id, "port": 12345, "guest": 8080,
                "resource": local("Legacy_環境", 1), "hold": "owned-move"
            }]))
            .unwrap(),
        )
        .unwrap();
        let before = fs::read(&path).unwrap();
        let mut registry = Registry::load(path.clone()).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "loading never rewrites a legacy address"
        );
        let expected = machines::address(&local("Legacy_環境", 1), 8080, &id);
        let url = registry.saved_apps()[0].url.clone();
        registry
            .hand_off(&local("Legacy_環境", 1), &cloud(), "owned-move")
            .unwrap();
        assert_eq!(
            registry.saved[0].hostname.as_deref(),
            Some(expected.as_str())
        );
        drop(registry);
        let registry = Registry::load(path).unwrap();
        assert_eq!(registry.saved_apps()[0].url, url);
        assert_eq!(
            registry.saved[0].hostname.as_deref(),
            Some(expected.as_str())
        );
    }

    #[test]
    fn saved_address_survives_restart_and_port_collision_without_fallback() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("apps.json");
        let app = App::start();
        let source = local("dev", 1);
        let mut registry = Registry::load(path.clone()).unwrap();
        let url = registry.local(&source, 3000, app.port, 42).unwrap();
        assert_eq!(fetch(&url).unwrap(), "app");
        assert_eq!(registry.local(&source, 3000, app.port, 42).unwrap(), url);
        let saved = fs::read(&path).unwrap();
        // Keep the old listener alive while loading the saved registry: closing
        // and rebinding here races unrelated ephemeral-port allocations in the
        // parallel test suite. The collision itself must already be held.
        let id = registry.saved[0].id.clone();
        let occupied = registry.listeners.remove(&id).unwrap();
        drop(registry);
        let mut registry = Registry::load(path.clone()).unwrap();
        assert!(
            registry
                .local(&source, 3000, app.port, 42)
                .unwrap_err()
                .contains("busy")
        );
        assert_eq!(fs::read(&path).unwrap(), saved);
        drop(occupied);
        // A concurrent PTY fork can retain the old socket until the child
        // reaches exec, even after Tunnel::drop has joined its worker. Retry
        // only this saved address, as the app's route maintenance does.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            match registry.local(&source, 3000, app.port, 42) {
                Ok(reopened) => {
                    assert_eq!(reopened, url);
                    break;
                }
                Err(error) => {
                    assert!(
                        error.contains("busy") && std::time::Instant::now() < deadline,
                        "{error}"
                    );
                    assert_eq!(fs::read(&path).unwrap(), saved);
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        assert_eq!(fs::read(&path).unwrap(), saved);
        assert_eq!(fetch(&url).unwrap(), "app");
    }

    #[test]
    fn transfer_hold_survives_restart_and_handoff_preserves_the_browser_identity() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("apps.json");
        let app = App::start();
        let source = local("dev", 1);
        let mut registry = Registry::load(path.clone()).unwrap();
        let url = registry.local(&source, 3000, app.port, 42).unwrap();
        registry.hold(&source, "move-owned").unwrap();
        assert!(fetch(&url).is_err());
        drop(registry);
        let mut registry = Registry::load(path.clone()).unwrap();
        assert!(
            registry
                .local(&source, 3000, app.port, 42)
                .unwrap_err()
                .contains("paused")
        );
        assert!(registry.hand_off(&source, &cloud(), "move-wrong").is_err());
        registry.hand_off(&source, &cloud(), "move-owned").unwrap();
        let client = smol_cloud::blocking::Client::new(smol_cloud::Credentials::new(
            "https://cloud.example.invalid",
            "test-secret",
        ))
        .unwrap()
        .with_tenant("owner")
        .unwrap();
        assert_eq!(registry.cloud(&cloud(), 3000, &client).unwrap(), url);
        let wrong = client.clone().with_tenant("other-account").unwrap();
        assert!(registry.cloud(&cloud(), 3000, &wrong).is_err());
        assert!(fetch(&url).is_err());
        registry.hold(&cloud(), "return-owned").unwrap();
        let returned = local("dev-returned", 2);
        registry
            .hand_off(&cloud(), &returned, "return-owned")
            .unwrap();
        assert_eq!(registry.local(&returned, 3000, app.port, 43).unwrap(), url);
        assert_eq!(fetch(&url).unwrap(), "app");
        // Reusing the old local source never steals the returned app's name.
        let other = registry.local(&source, 3000, app.port, 42).unwrap();
        assert_ne!(other, url);
        drop(registry);
        Registry::load(path).unwrap();
    }

    #[test]
    fn local_lifecycle_disconnects_even_if_another_server_keeps_the_port_open() {
        let root = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let runtime = crate::runtime::Runtime {
            executable: "unused-cli".into(),
            state_dir: None,
        };
        let app = App::start();
        let url = shared
            .load(root.path().join("apps.json"))
            .unwrap()
            .local(&local("dev", 1), 3000, app.port, 42)
            .unwrap();
        assert_eq!(fetch(&url).unwrap(), "app");
        let rows = crate::model::parse_machines(serde_json::json!([{"name":"dev", "state":"running", "cpus":1,"memory_mib":512,"pid":43,"port_mappings":[{"host":app.port,"guest":3000,"protocol":"tcp"}]}]).to_string().as_bytes()).unwrap();
        shared.reconcile_local(&runtime, &rows).unwrap();
        assert!(fetch(&url).is_err());
        shared
            .load(root.path().join("apps.json"))
            .unwrap()
            .local(&local("dev", 1), 3000, app.port, 43)
            .unwrap();
        assert_eq!(fetch(&url).unwrap(), "app");
        shared.suspend_local(&runtime, "dev").unwrap();
        assert!(fetch(&url).is_err());
    }

    /// Tests reopen saved addresses as a restarted app would, in a process that
    /// runs other tests. Between closing and reopening, a port the system chose
    /// could be given to another test's listener, so reserve test addresses on
    /// ports the system does not assign.
    pub(super) fn reserve(name: &str) -> smolmachines::Result<Tunnel> {
        let mut attempts = 0;
        loop {
            match Tunnel::bind_http(crate::test_support::unassigned_port(), name) {
                Err(_) if attempts < 1_000 => attempts += 1,
                result => return result,
            }
        }
    }

    /// A test that reopens a registry stands for a restart of the app, after
    /// which nothing holds the old listeners. Within one test process a child
    /// that another test is spawning can hold a copy of them until it execs,
    /// so close them here and wait until nothing listens on their ports.
    pub(super) fn await_released(registry: &mut Registry) {
        let ports: Vec<u16> = registry
            .saved
            .iter()
            .filter(|row| registry.listeners.contains_key(&row.id))
            .map(|row| row.port)
            .collect();
        registry.listeners.clear();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        for port in ports {
            while std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    #[test]
    fn machine_actions_follow_a_momentary_holder_and_do_not_wait_behind_cloud_work() {
        let root = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let runtime = crate::runtime::Runtime {
            executable: "unused-cli".into(),
            state_dir: None,
        };
        let (held, is_held) = std::sync::mpsc::channel();
        let state = shared.inner.clone();
        let holder = std::thread::spawn(move || {
            let guard = state.lock().unwrap();
            held.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            drop(guard);
        });
        is_held.recv().unwrap();
        shared.suspend_local(&runtime, "dev").unwrap();
        drop(shared.hold_local(&runtime, "dev").unwrap());
        holder.join().unwrap();

        let cloud_work = shared.load_lasting(root.path().join("apps.json")).unwrap();
        let error = shared.hold_local(&runtime, "dev").err().unwrap();
        assert!(error.contains("Retry this machine action"), "{error}");
        assert!(shared.suspend_local(&runtime, "dev").is_err());
        drop(cloud_work);
        drop(shared.hold_local(&runtime, "dev").unwrap());
    }

    #[test]
    fn corrupt_storage_and_failed_saves_never_replace_saved_addresses() {
        let root = tempfile::tempdir().unwrap();
        let broken = root.path().join("broken.json");
        fs::write(&broken, b"not json").unwrap();
        assert!(Registry::load(broken.clone()).is_err());
        assert_eq!(fs::read(broken).unwrap(), b"not json");
        let path = root.path().join("unwritable/apps.json");
        let mut registry = Registry::load(path.clone()).unwrap();
        fs::write(path.parent().unwrap(), b"occupied").unwrap();
        let app = App::start();
        assert!(
            registry
                .local(&local("dev", 1), 3000, app.port, 42)
                .is_err()
        );
        assert!(registry.saved.is_empty());
        assert!(registry.listeners.is_empty());
        fs::remove_file(path.parent().unwrap()).unwrap();
        let url = registry
            .local(&local("dev", 1), 3000, app.port, 42)
            .unwrap();
        assert_eq!(fetch(&url).unwrap(), "app");
    }
}
