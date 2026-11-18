//! macOS background credential access must never summon an authorization dialog.
use zeroize::Zeroizing;

pub(crate) const SERVICE: &str = "com.smolmachines.studio";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Interaction {
    Silent,
    UserInitiated,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unavailable;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::{load, remove, save};

#[cfg(not(target_os = "macos"))]
fn entry(account: &str) -> Result<keyring::Entry, Unavailable> {
    keyring::Entry::new(SERVICE, account).map_err(|_| Unavailable)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn load(
    account: &str,
    _interaction: Interaction,
) -> Result<Option<Zeroizing<Vec<u8>>>, Unavailable> {
    match entry(account)?.get_secret() {
        Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(Unavailable),
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn save(
    account: &str,
    bytes: &[u8],
    _interaction: Interaction,
) -> Result<(), Unavailable> {
    entry(account)?.set_secret(bytes).map_err(|_| Unavailable)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn remove(account: &str, _interaction: Interaction) -> Result<(), Unavailable> {
    match entry(account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(Unavailable),
    }
}
