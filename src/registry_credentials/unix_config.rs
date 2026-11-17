//! Keep the source owner, group and access ACL on the staged configuration.
use std::{
    fs::{File, Permissions},
    io,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
};

#[derive(PartialEq, Eq)]
pub(super) struct Access {
    uid: u32,
    gid: u32,
    acl: Option<Vec<u8>>,
}

impl Access {
    pub fn read(file: &File) -> Result<Self, String> {
        let metadata = file
            .metadata()
            .map_err(|_| "Cannot inspect Docker's configuration owner.")?;
        Ok(Self {
            uid: metadata.uid(),
            gid: metadata.gid(),
            acl: platform::read(file.as_raw_fd())?,
        })
    }

    pub fn apply(&self, file: &File, permissions: &Permissions) -> Result<(), String> {
        let metadata = file
            .metadata()
            .map_err(|_| "Cannot inspect staged configuration ownership.")?;
        if metadata.uid() != self.uid || metadata.gid() != self.gid {
            // The descriptor remains open for the call; never substitute a new
            // owner/group if preserving the original requires unavailable rights.
            if unsafe { libc::fchown(file.as_raw_fd(), self.uid, self.gid) } != 0 {
                return Err("Cannot preserve Docker's configuration owner and group.".into());
            }
        }
        file.set_permissions(permissions.clone())
            .map_err(|_| "Cannot preserve Docker's configuration permissions.")?;
        platform::apply(file.as_raw_fd(), self.acl.as_deref())
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    const NAME: &std::ffi::CStr = c"system.posix_acl_access";
    fn absent() -> bool {
        matches!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ENODATA | libc::ENOTSUP)
        )
    }
    pub fn read(fd: libc::c_int) -> Result<Option<Vec<u8>>, String> {
        // A zero-length buffer queries the size without reading into a null pointer.
        let size = unsafe { libc::fgetxattr(fd, NAME.as_ptr(), std::ptr::null_mut(), 0) };
        if size < 0 {
            return if absent() {
                Ok(None)
            } else {
                Err("Cannot inspect Docker's configuration access rules.".into())
            };
        }
        if size == 0 || size > 1024 * 1024 {
            return Err("Docker's configuration has unsupported access rules.".into());
        }
        let mut bytes = vec![0; size as usize];
        // The allocation covers the requested byte count; changing attributes
        // cause a failed review instead of a partial descriptor being accepted.
        let actual =
            unsafe { libc::fgetxattr(fd, NAME.as_ptr(), bytes.as_mut_ptr().cast(), bytes.len()) };
        if actual != size {
            return Err("Docker's configuration access rules changed. Review again.".into());
        }
        Ok(Some(bytes))
    }
    pub fn apply(fd: libc::c_int, acl: Option<&[u8]>) -> Result<(), String> {
        let result = if let Some(acl) = acl {
            // The bytes are an unmodified ACL read from the source file's kernel metadata.
            unsafe { libc::fsetxattr(fd, NAME.as_ptr(), acl.as_ptr().cast(), acl.len(), 0) }
        } else {
            // A newly created stage may inherit a directory default ACL even
            // when the original config has none. Remove that inherited ACL.
            unsafe { libc::fremovexattr(fd, NAME.as_ptr()) }
        };
        if result != 0 && !(acl.is_none() && absent()) {
            return Err("Cannot preserve Docker's configuration access rules.".into());
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::ffi::c_void;
    const EXTENDED: libc::c_int = 0x100;
    unsafe extern "C" {
        fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_int) -> *mut c_void;
        fn acl_set_fd_np(fd: libc::c_int, acl: *mut c_void, kind: libc::c_int) -> libc::c_int;
        fn acl_init(count: libc::c_int) -> *mut c_void;
        fn acl_size(acl: *mut c_void) -> libc::ssize_t;
        fn acl_copy_ext(
            buffer: *mut c_void,
            acl: *mut c_void,
            size: libc::ssize_t,
        ) -> libc::ssize_t;
        fn acl_copy_int(buffer: *const c_void) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> libc::c_int;
    }
    struct Acl(*mut c_void);
    impl Drop for Acl {
        fn drop(&mut self) {
            // Only non-null descriptors returned by the ACL API enter this owner.
            unsafe {
                acl_free(self.0);
            }
        }
    }
    pub fn read(fd: libc::c_int) -> Result<Option<Vec<u8>>, String> {
        // EXTENDED is the native macOS ACL type declared in sys/acl.h.
        let raw = unsafe { acl_get_fd_np(fd, EXTENDED) };
        if raw.is_null() {
            return if matches!(
                io::Error::last_os_error().raw_os_error(),
                Some(libc::ENOENT | libc::ENOTSUP)
            ) {
                Ok(None)
            } else {
                Err("Cannot inspect Docker's configuration access rules.".into())
            };
        }
        let acl = Acl(raw);
        let size = unsafe { acl_size(acl.0) };
        if size <= 0 || size > 1024 * 1024 {
            return Err("Docker's configuration has unsupported access rules.".into());
        }
        let mut bytes = vec![0; size as usize];
        // Serialize into a bounded owned buffer while the native ACL is alive.
        if unsafe { acl_copy_ext(bytes.as_mut_ptr().cast(), acl.0, size) } != size {
            return Err("Cannot preserve Docker's configuration access rules.".into());
        }
        Ok(Some(bytes))
    }
    pub fn apply(fd: libc::c_int, acl: Option<&[u8]>) -> Result<(), String> {
        // Reconstitute only data previously serialized by the OS; an empty ACL
        // explicitly clears any rules inherited by the temporary file.
        let raw = unsafe {
            match acl {
                Some(bytes) => acl_copy_int(bytes.as_ptr().cast()),
                None => acl_init(0),
            }
        };
        if raw.is_null() {
            return Err("Cannot prepare Docker's configuration access rules.".into());
        }
        let acl = Acl(raw);
        if unsafe { acl_set_fd_np(fd, acl.0, EXTENDED) } != 0 {
            return Err("Cannot preserve Docker's configuration access rules.".into());
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    pub fn read(_: libc::c_int) -> Result<Option<Vec<u8>>, String> {
        Err("Registry sign-in migration is not supported on this operating system.".into())
    }
    pub fn apply(_: libc::c_int, _: Option<&[u8]>) -> Result<(), String> {
        Err("Registry sign-in migration is not supported on this operating system.".into())
    }
}
