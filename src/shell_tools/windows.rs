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

fn register_at(key: &RegKey, bin: &Path) -> Result<(), String> {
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
    key.set_raw_value("Path", &value).map_err(|e| e.to_string())
}

pub(super) fn register(bin: &Path) -> Result<(), String> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey("Environment")
        .map_err(|e| e.to_string())?;
    register_at(&key, bin)?;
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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
