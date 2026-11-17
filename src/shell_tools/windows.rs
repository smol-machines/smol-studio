use std::{io, path::Path};
use winreg::{
    RegKey, RegValue,
    enums::{HKEY_CURRENT_USER, REG_EXPAND_SZ, REG_SZ},
};

fn read(key: &RegKey) -> Result<Option<RegValue>, String> {
    match key.get_raw_value("Path") {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
fn register_at(key: &RegKey, bin: &Path) -> Result<(), String> {
    register_recorded_at(key, bin, None)
}

fn raw(value: &RegValue) -> super::receipt::RawPath {
    super::receipt::RawPath {
        bytes: value.bytes.clone(),
        kind: value.vtype.clone() as u32,
    }
}

fn register_recorded_at(
    key: &RegKey,
    bin: &Path,
    journal: Option<(&mut super::receipt::Receipt, &Path)>,
) -> Result<(), String> {
    let path = bin
        .to_str()
        .ok_or("Your executable directory is not valid Unicode.")?;
    if !bin.is_absolute() || path.contains([';', '\0', '\n', '\r']) {
        return Err("Your executable directory cannot be represented in PATH.".into());
    }
    let previous = read(key)?;
    let current = if let Some(value) = &previous {
        if !matches!(value.vtype, REG_SZ | REG_EXPAND_SZ) || !value.bytes.len().is_multiple_of(2) {
            return Err(
                "Your user PATH has an unsupported registry type; it has been preserved.".into(),
            );
        }
        let mut wide: Vec<u16> = value
            .bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        while wide.last() == Some(&0) {
            wide.pop();
        }
        if wide.contains(&0) {
            return Err("Your user PATH contains an embedded null; it has been preserved.".into());
        }
        String::from_utf16(&wide)
            .map_err(|_| "Your user PATH is not valid Unicode; it has been preserved.")?
    } else {
        String::new()
    };
    let normalize = |s: &str| {
        s.trim()
            .trim_matches('"')
            .trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase()
    };
    if current
        .split(';')
        .any(|entry| normalize(entry) == normalize(path))
    {
        return Ok(());
    }
    let separator = if current.is_empty() || current.ends_with(';') {
        ""
    } else {
        ";"
    };
    let updated = format!("{current}{separator}{path}");
    if updated.encode_utf16().count() >= 32767 {
        return Err("Your user PATH is too long to extend safely.".into());
    }
    let value = RegValue {
        bytes: updated
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect(),
        vtype: previous.as_ref().map_or(REG_EXPAND_SZ, |v| v.vtype.clone()),
    };
    let latest = read(key)?;
    if latest != previous {
        return Err(
            "Your user PATH changed during setup; retry to preserve the new settings.".into(),
        );
    }
    if let Some((receipt, record_path)) = journal {
        if receipt.windows_path.is_none() {
            receipt.windows_path = Some(super::receipt::WindowsPath {
                entry: path.into(),
                before: previous.as_ref().map(raw),
                after: raw(&value),
            });
        }
        super::receipt::save(record_path, receipt)?;
    }
    key.set_raw_value("Path", &value).map_err(|e| e.to_string())
}

pub(super) fn register(
    bin: &Path,
    receipt: &mut super::receipt::Receipt,
    record_path: &Path,
) -> Result<(), String> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey("Environment")
        .map_err(|e| e.to_string())?;
    register_recorded_at(&key, bin, Some((receipt, record_path)))?;
    broadcast();
    Ok(())
}

fn broadcast() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    let environment: Vec<u16> = "Environment".encode_utf16().chain(Some(0)).collect();
    let mut result = 0;
    // SAFETY: the UTF-16 string and result buffer remain valid for the bounded synchronous call.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            environment.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1000,
            &mut result,
        );
    }
}

fn restore_raw(value: &super::receipt::RawPath) -> Result<RegValue, String> {
    let vtype = match value.kind {
        1 => REG_SZ,
        2 => REG_EXPAND_SZ,
        _ => return Err("Unsupported PATH ownership record; PATH was preserved.".into()),
    };
    let value = RegValue {
        bytes: value.bytes.clone(),
        vtype,
    };
    decode(&value)?;
    Ok(value)
}

fn decode(value: &RegValue) -> Result<String, String> {
    if !matches!(value.vtype, REG_SZ | REG_EXPAND_SZ) || !value.bytes.len().is_multiple_of(2) {
        return Err(
            "Your user PATH has an unsupported registry type; it has been preserved.".into(),
        );
    }
    let mut wide: Vec<_> = value
        .bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    while wide.last() == Some(&0) {
        wide.pop();
    }
    if wide.contains(&0) {
        return Err("Your user PATH contains an embedded null; it has been preserved.".into());
    }
    String::from_utf16(&wide)
        .map_err(|_| "Your user PATH is not valid Unicode; it has been preserved.".into())
}

fn removal_value(
    current: Option<&RegValue>,
    record: &super::receipt::WindowsPath,
    bin: &Path,
) -> Result<Option<RegValue>, String> {
    if bin.to_str() != Some(&record.entry) {
        return Err(
            "The PATH ownership record names a different directory; PATH was preserved.".into(),
        );
    }
    let Some(current) = current else {
        return Ok(None);
    };
    if *current == restore_raw(&record.after)? {
        return record.before.as_ref().map(restore_raw).transpose();
    }
    let text = decode(current)?;
    let entries: Vec<_> = text.split(';').collect();
    let matches = entries
        .iter()
        .filter(|entry| **entry == record.entry)
        .count();
    if matches == 0 {
        let normalize = |s: &str| {
            s.trim()
                .trim_matches('"')
                .trim_end_matches(['\\', '/'])
                .replace('/', "\\")
                .to_lowercase()
        };
        if entries
            .iter()
            .any(|entry| normalize(entry) == normalize(&record.entry))
        {
            return Err("The Smol PATH entry was edited; it has been preserved.".into());
        }
        return Ok(Some(RegValue {
            bytes: current.bytes.clone(),
            vtype: current.vtype.clone(),
        }));
    }
    if matches != 1 {
        return Err("Your user PATH has duplicate Smol entries; it has been preserved.".into());
    }
    let updated = entries
        .into_iter()
        .filter(|entry| *entry != record.entry)
        .collect::<Vec<_>>()
        .join(";");
    Ok(Some(RegValue {
        bytes: updated
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect(),
        vtype: current.vtype.clone(),
    }))
}

pub(super) struct Removal {
    key: RegKey,
    before: Option<RegValue>,
    after: Option<RegValue>,
}

pub(super) fn prepare_removal(
    receipt: &super::receipt::Receipt,
    bin: &Path,
) -> Result<Option<Removal>, String> {
    let Some(record) = &receipt.windows_path else {
        return Ok(None);
    };
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(
            "Environment",
            winreg::enums::KEY_READ | winreg::enums::KEY_WRITE,
        )
        .map_err(|e| e.to_string())?;
    let before = read(&key)?;
    let after = removal_value(before.as_ref(), record, bin)?;
    Ok(Some(Removal { key, before, after }))
}

pub(super) fn remove(removal: Option<Removal>) -> Result<(), String> {
    let Some(removal) = removal else {
        return Ok(());
    };
    if read(&removal.key)? != removal.before {
        return Err("Your user PATH changed during removal; retry to preserve its edits.".into());
    }
    if let Some(value) = removal.after {
        removal
            .key
            .set_raw_value("Path", &value)
            .map_err(|e| e.to_string())?;
    } else if removal.before.is_some() {
        removal
            .key
            .delete_value("Path")
            .map_err(|e| e.to_string())?;
    }
    broadcast();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn value(text: &str) -> RegValue {
        RegValue {
            bytes: text
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect(),
            vtype: REG_EXPAND_SZ,
        }
    }

    #[test]
    fn removal_retains_later_path_edits_and_original_registry_representation() {
        let bin = Path::new("C:\\Users\\test\\.smol\\bin");
        let before = value("%USERPROFILE%\\custom;");
        let after = value(&format!("%USERPROFILE%\\custom;{}", bin.display()));
        let record = super::super::receipt::WindowsPath {
            entry: bin.to_str().unwrap().into(),
            before: Some(raw(&before)),
            after: raw(&after),
        };
        assert_eq!(
            removal_value(Some(&after), &record, bin).unwrap(),
            Some(before)
        );
        let edited = value(&format!(
            "C:\\First;%USERPROFILE%\\custom;{};C:\\Later",
            bin.display()
        ));
        assert_eq!(
            decode(&removal_value(Some(&edited), &record, bin).unwrap().unwrap()).unwrap(),
            "C:\\First;%USERPROFILE%\\custom;C:\\Later"
        );
        let changed = value(&bin.display().to_string().to_uppercase());
        assert!(removal_value(Some(&changed), &record, bin).is_err());
        let duplicate = value(&format!("{0};{0}", bin.display()));
        assert!(removal_value(Some(&duplicate), &record, bin).is_err());
    }

    #[test]
    fn removal_restores_absent_path_and_is_idempotent() {
        let bin = Path::new("C:\\Users\\test\\.smol\\bin");
        let after = value(bin.to_str().unwrap());
        let record = super::super::receipt::WindowsPath {
            entry: bin.to_str().unwrap().into(),
            before: None,
            after: raw(&after),
        };
        assert!(removal_value(Some(&after), &record, bin).unwrap().is_none());
        assert!(removal_value(None, &record, bin).unwrap().is_none());
        let unrelated = value("C:\\Other");
        assert_eq!(
            removal_value(Some(&unrelated), &record, bin).unwrap(),
            Some(unrelated)
        );
    }
    #[test]
    fn private_registry_fixture_preserves_expansions_type_and_path_order() {
        let token = tempfile::tempdir().unwrap();
        let name = format!(
            "Software\\SmolStudioTests\\{}",
            token.path().file_name().unwrap().to_string_lossy()
        );
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = user.create_subkey(&name).unwrap();
        let result = std::panic::catch_unwind(|| {
            let original = "%USERPROFILE%\\custom;C:\\Existing Tools";
            key.set_raw_value(
                "Path",
                &RegValue {
                    bytes: original
                        .encode_utf16()
                        .chain(Some(0))
                        .flat_map(u16::to_le_bytes)
                        .collect(),
                    vtype: REG_EXPAND_SZ,
                },
            )
            .unwrap();
            let bin = token.path().join("Smol tools");
            register_at(&key, &bin).unwrap();
            register_at(&key, &bin).unwrap();
            let updated: String = key.get_value("Path").unwrap();
            assert_eq!(updated, format!("{original};{}", bin.display()));
            assert_eq!(key.get_raw_value("Path").unwrap().vtype, REG_EXPAND_SZ);
            key.set_value("Path", &42u32).unwrap();
            assert!(register_at(&key, &bin).is_err());
            assert_eq!(key.get_value::<u32, _>("Path").unwrap(), 42);
        });
        drop(key);
        user.delete_subkey_all(&name).unwrap();
        if let Err(error) = result {
            std::panic::resume_unwind(error);
        }
    }
}
