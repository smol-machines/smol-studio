//! Remember folder choices only. Reauthorize on every Studio launch.
use super::*;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io, path::Path};

type Folders = BTreeMap<String, (PathBuf, bool)>;
fn file(dir: &Path, account: &(String, String, String)) -> io::Result<PathBuf> {
    let id = Sha256::digest(serde_json::to_vec(account)?);
    Ok(dir.join(format!("mounts-{id:x}.json")))
}
fn read(path: &Path) -> io::Result<Folders> {
    match fs::read(path) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Folders::new()),
        Err(e) => Err(e),
    }
}
fn update(path: &Path, name: &str, entry: Option<(&Path, bool)>) -> io::Result<()> {
    let mut folders = read(path)?;
    if let Some((p, reader)) = entry {
        folders.insert(name.into(), (p.to_owned(), reader));
    } else if folders.remove(name).is_none() {
        return Ok(());
    }
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing settings directory"))?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, &folders)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

impl Backend {
    pub(super) fn save_mount(
        &self,
        tenant: &str,
        name: &str,
        entry: Option<(&Path, bool)>,
    ) -> io::Result<()> {
        if !self.remember_preferences {
            return Ok(());
        }
        let account = self
            .workspace_account
            .as_ref()
            .filter(|a| a.0 == self.endpoint && a.2 == tenant)
            .ok_or_else(|| io::Error::other("account changed"))?;
        update(
            &file(
                &crate::preferences::directory().map_err(io::Error::other)?,
                account,
            )?,
            name,
            entry,
        )
    }

    pub(in crate::cloud) fn reopen_workspaces(
        &mut self,
        id: &Identity,
        warnings: &mut Vec<String>,
    ) {
        let Some(tenant) = id
            .tenant_id
            .as_ref()
            .filter(|_| self.remember_preferences && id.allows("volume:read"))
        else {
            return;
        };
        let account = (self.endpoint.clone(), id.subject.clone(), tenant.clone());
        if self.workspace_account.as_ref() == Some(&account) {
            return;
        }
        self.workspace_account = Some(account.clone());
        let Ok(folders) = crate::preferences::directory()
            .map_err(io::Error::other)
            .and_then(|dir| file(&dir, &account))
            .and_then(|path| read(&path))
        else {
            warnings.push("Cannot read workspace startup settings.".into());
            return;
        };
        for (name, (path, reader)) in folders {
            if self
                .mounts
                .iter()
                .any(|a| a.tenant == *tenant && a.name == name)
            {
                continue;
            }
            if (!reader && !id.allows("volume:create"))
                || !path.is_absolute()
                || path.is_symlink()
                || self
                    .workspace_inner(
                        tenant.clone(),
                        Operation::Mount(name.clone(), path, reader, true),
                        true,
                    )
                    .is_err()
            {
                warnings.push(format!(
                    "Could not reopen {name}. Check permissions and writer status."
                ));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_paths_are_account_scoped_and_forgotten_on_unmount() {
        let dir = tempfile::tempdir().unwrap();
        let account = ("endpoint".into(), "user".into(), "team".into());
        let path = file(dir.path(), &account).unwrap();
        update(&path, "project", Some((dir.path(), true))).unwrap();
        assert_eq!(
            read(&path).unwrap()["project"],
            (dir.path().to_owned(), true)
        );
        let other = file(
            dir.path(),
            &("endpoint".into(), "other".into(), "team".into()),
        )
        .unwrap();
        assert!(read(&other).unwrap().is_empty());
        update(&path, "project", None).unwrap();
        assert!(read(&path).unwrap().is_empty());
    }
}
