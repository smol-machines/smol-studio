//! Preserve custom Windows access rules before staging any config contents.
use std::{os::windows::ffi::OsStrExt, path::Path, ptr};
use windows_sys::Win32::{
    Security::{
        DACL_SECURITY_INFORMATION, GetFileSecurityW, PROTECTED_DACL_SECURITY_INFORMATION,
        SetFileSecurityW,
    },
    Storage::FileSystem::ReplaceFileW,
};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

pub(super) fn access(path: &Path) -> Result<Vec<u8>, String> {
    let path = wide(path);
    let mut size = 0;
    // The first call reports the required buffer size without writing a descriptor.
    unsafe {
        GetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            0,
            &mut size,
        );
    }
    if size == 0 || size > 1024 * 1024 {
        return Err("Cannot inspect Docker's configuration access rules.".into());
    }
    let mut descriptor = vec![0; size as usize];
    // Descriptor storage is valid for the reported length throughout the call.
    if unsafe {
        GetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION,
            descriptor.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err("Cannot read Docker's configuration access rules.".into());
    }
    descriptor.truncate(size as usize);
    Ok(descriptor)
}

pub(super) fn protect_stage(path: &Path, access: &[u8]) -> Result<(), String> {
    let path = wide(path);
    // Apply the original DACL before writing contents, preventing inherited rules
    // from granting broader access to an intermediate config file.
    if unsafe {
        SetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            access.as_ptr().cast_mut().cast(),
        )
    } == 0
    {
        return Err("Cannot preserve Docker's configuration access rules.".into());
    }
    Ok(())
}

pub(super) fn replace(stage: tempfile::NamedTempFile, target: &Path) -> Result<(), String> {
    let stage = stage.into_temp_path();
    let replacement = wide(&stage);
    let target = wide(target);
    // Unlike a generic rename, ReplaceFile preserves the original ACL, owner,
    // creation time and encryption attributes; never ignore ACL merge failures.
    if unsafe {
        ReplaceFileW(
            target.as_ptr(),
            replacement.as_ptr(),
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
        )
    } == 0
    {
        return Err(
            "Cannot replace Docker's configuration while preserving its access rules.".into(),
        );
    }
    Ok(())
}
