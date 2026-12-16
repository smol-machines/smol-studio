//! Keychain UI policy for the file-based macOS login keychain.
use super::{Interaction, SERVICE, Unavailable, Zeroizing};
use core_foundation::{
    array::CFArray,
    base::{CFType, TCFType},
    boolean::CFBoolean,
    data::CFData,
    dictionary::CFDictionary,
    string::{CFString, CFStringRef},
};
use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
use security_framework_sys::{
    base::{errSecItemNotFound as ITEM_NOT_FOUND, errSecSuccess as SUCCESS},
    item::*,
    keychain::SecKeychainGetUserInteractionAllowed,
    keychain_item::{SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate},
};

// The sys crate exposes the UI query key and Skip, but not Fail. Skip would
// incorrectly turn a protected existing item into "missing" and risk replacing it.
unsafe extern "C" {
    static kSecUseAuthenticationUIFail: CFStringRef;
}

// The login keychain can display a legacy ACL prompt even with the SecItem
// query flag set. Its UI switch is process-wide, so serialize Studio's reads,
// writes and explicit authorization while the temporary policy is in effect.
fn with_interaction<T>(
    interaction: Interaction,
    operation: impl FnOnce() -> Result<T, Unavailable>,
) -> Result<T, Unavailable> {
    static ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _access = ACCESS.lock().map_err(|_| Unavailable)?;
    let _restore = if interaction == Interaction::Silent {
        let mut allowed = 0;
        if unsafe { SecKeychainGetUserInteractionAllowed(&mut allowed) } != SUCCESS {
            return Err(Unavailable);
        }
        if allowed != 0 {
            Some(SecKeychain::disable_user_interaction().map_err(|_| Unavailable)?)
        } else {
            None
        }
    } else {
        None
    };
    operation()
}

type Query = Vec<(CFString, CFType)>;
fn pair(key: CFStringRef, value: impl TCFType) -> (CFString, CFType) {
    // Keys are static Security.framework constants; CF wrappers retain values.
    (
        unsafe { CFString::wrap_under_get_rule(key) },
        value.as_CFType(),
    )
}
fn query(account: &str, interaction: Interaction, keychain: &SecKeychain, add: bool) -> Query {
    let mut query = unsafe {
        vec![
            pair(
                kSecClass,
                CFString::wrap_under_get_rule(kSecClassGenericPassword),
            ),
            pair(kSecAttrService, CFString::new(SERVICE)),
            pair(kSecAttrAccount, CFString::new(account)),
        ]
    };
    unsafe {
        if add {
            query.push(pair(kSecUseKeychain, keychain.clone()));
        } else {
            query.push(pair(
                kSecMatchSearchList,
                CFArray::from_CFTypes(std::slice::from_ref(keychain)),
            ));
        }
        if interaction == Interaction::Silent {
            query.push(pair(
                kSecUseAuthenticationUI,
                CFString::wrap_under_get_rule(kSecUseAuthenticationUIFail),
            ));
        }
    }
    query
}
fn login() -> Result<SecKeychain, Unavailable> {
    SecKeychain::default_for_domain(SecPreferencesDomain::User).map_err(|_| Unavailable)
}

unsafe extern "C" {
    fn SecKeychainGetStatus(keychain: <SecKeychain as TCFType>::Ref, status: *mut u32) -> i32;
}

/// Whether this user has a login keychain to authorize at all. An account with a
/// relocated or freshly made home folder has none: every read and write fails
/// there, and asking the user to authorize access would send them to a dialog
/// that never comes.
pub(crate) fn present() -> bool {
    login().is_ok_and(|keychain| exists(&keychain))
}
fn exists(keychain: &SecKeychain) -> bool {
    let mut status = 0;
    unsafe { SecKeychainGetStatus(keychain.as_concrete_TypeRef(), &mut status) == SUCCESS }
}
pub(crate) fn load(
    account: &str,
    interaction: Interaction,
) -> Result<Option<Zeroizing<Vec<u8>>>, Unavailable> {
    with_interaction(interaction, || load_from(&login()?, account, interaction))
}
fn load_from(
    keychain: &SecKeychain,
    account: &str,
    interaction: Interaction,
) -> Result<Option<Zeroizing<Vec<u8>>>, Unavailable> {
    let mut query = query(account, interaction, keychain, false);
    query.push(unsafe { pair(kSecReturnData, CFBoolean::true_value()) });
    let query = CFDictionary::from_CFType_pairs(&query);
    let mut result = std::ptr::null();
    let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
    // Own any returned reference even if the API reports failure.
    let result = (!result.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(result) });
    match status {
        ITEM_NOT_FOUND => Ok(None),
        SUCCESS => {
            let data = result
                .and_then(|value| value.downcast::<CFData>())
                .ok_or(Unavailable)?;
            if data.len() > 128 * 1024 {
                return Err(Unavailable);
            }
            Ok(Some(Zeroizing::new(data.bytes().to_vec())))
        }
        _ => Err(Unavailable),
    }
}
pub(crate) fn save(
    account: &str,
    bytes: &[u8],
    interaction: Interaction,
) -> Result<(), Unavailable> {
    with_interaction(interaction, || {
        save_to(&login()?, account, bytes, interaction)
    })
}
fn save_to(
    keychain: &SecKeychain,
    account: &str,
    bytes: &[u8],
    interaction: Interaction,
) -> Result<(), Unavailable> {
    let query = CFDictionary::from_CFType_pairs(&query(account, interaction, keychain, false));
    let data = CFData::from_buffer(bytes);
    let attributes =
        CFDictionary::from_CFType_pairs(&[unsafe { pair(kSecValueData, data.clone()) }]);
    let status = unsafe {
        SecItemUpdate(
            query.as_concrete_TypeRef(),
            attributes.as_concrete_TypeRef(),
        )
    };
    if status == SUCCESS {
        return Ok(());
    }
    if status != ITEM_NOT_FOUND {
        return Err(Unavailable);
    }
    let mut add = self::query(account, interaction, keychain, true);
    add.push(unsafe { pair(kSecValueData, data) });
    let add = CFDictionary::from_CFType_pairs(&add);
    let status = unsafe { SecItemAdd(add.as_concrete_TypeRef(), std::ptr::null_mut()) };
    if status == SUCCESS {
        Ok(())
    } else {
        Err(Unavailable)
    }
}
pub(crate) fn remove(account: &str, interaction: Interaction) -> Result<(), Unavailable> {
    with_interaction(interaction, || remove_from(&login()?, account, interaction))
}
fn remove_from(
    keychain: &SecKeychain,
    account: &str,
    interaction: Interaction,
) -> Result<(), Unavailable> {
    let query = CFDictionary::from_CFType_pairs(&query(account, interaction, keychain, false));
    match unsafe { SecItemDelete(query.as_concrete_TypeRef()) } {
        SUCCESS | ITEM_NOT_FOUND => Ok(()),
        _ => Err(Unavailable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_framework::os::macos::keychain::CreateOptions;
    unsafe extern "C" {
        fn SecKeychainDelete(keychain: <SecKeychain as TCFType>::Ref) -> i32;
        fn SecKeychainLock(keychain: <SecKeychain as TCFType>::Ref) -> i32;
    }

    #[test]
    fn silent_operation_restores_keychain_ui_policy_after_failure() {
        fn allowed() -> u8 {
            let mut value = 0;
            assert_eq!(
                unsafe { SecKeychainGetUserInteractionAllowed(&mut value) },
                SUCCESS
            );
            value
        }
        let before = with_interaction(Interaction::UserInitiated, || Ok(allowed())).unwrap();
        let result: Result<(), _> = with_interaction(Interaction::Silent, || {
            assert_eq!(allowed(), 0);
            Err(Unavailable)
        });
        assert_eq!(result, Err(Unavailable));
        with_interaction(Interaction::UserInitiated, || {
            assert_eq!(allowed(), before);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    #[ignore = "creates only a disposable native Keychain; requires a macOS login session"]
    fn a_keychain_whose_file_is_gone_is_not_present() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("gone.keychain");
        let keychain = CreateOptions::new()
            .password("studio-disposable-test-only")
            .create(&path)
            .unwrap();
        assert!(exists(&keychain));
        unsafe {
            SecKeychainDelete(keychain.as_concrete_TypeRef());
        }
        assert!(!exists(&keychain));
    }

    #[test]
    #[ignore = "creates and locks only a disposable native Keychain; requires a macOS login session"]
    fn quiet_native_access_preserves_locked_and_unapproved_credentials() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("owned.keychain");
        let password = "studio-disposable-test-only";
        let keychain = CreateOptions::new()
            .password(password)
            .create(&path)
            .unwrap();
        struct Cleanup(SecKeychain);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe {
                    SecKeychainDelete(self.0.as_concrete_TypeRef());
                }
            }
        }
        let mut cleanup = Cleanup(keychain);
        let keychain = &cleanup.0;
        keychain
            .set_generic_password(SERVICE, "legacy", b"preexisting")
            .unwrap();
        assert_eq!(
            load_from(keychain, "legacy", Interaction::Silent)
                .unwrap()
                .unwrap()
                .as_slice(),
            b"preexisting"
        );
        save_to(keychain, "legacy", b"updated-legacy", Interaction::Silent).unwrap();
        let (bytes, _) = security_framework::os::macos::passwords::find_generic_password(
            Some(std::slice::from_ref(keychain)),
            SERVICE,
            "legacy",
        )
        .unwrap();
        assert_eq!(bytes.as_ref(), b"updated-legacy");
        assert!(
            load_from(keychain, "missing", Interaction::Silent)
                .unwrap()
                .is_none()
        );
        save_to(keychain, "fixture", b"original", Interaction::Silent).unwrap();
        assert_eq!(
            load_from(keychain, "fixture", Interaction::Silent)
                .unwrap()
                .unwrap()
                .as_slice(),
            b"original"
        );
        assert_eq!(
            unsafe { SecKeychainLock(keychain.as_concrete_TypeRef()) },
            0
        );
        assert_eq!(
            load_from(keychain, "fixture", Interaction::Silent).err(),
            Some(Unavailable)
        );
        assert_eq!(
            save_to(keychain, "fixture", b"replacement", Interaction::Silent),
            Err(Unavailable)
        );
        cleanup.0.unlock(Some(password)).unwrap();
        let keychain = &cleanup.0;
        assert_eq!(
            load_from(keychain, "fixture", Interaction::Silent)
                .unwrap()
                .unwrap()
                .as_slice(),
            b"original"
        );
        save_to(keychain, "fixture", b"updated", Interaction::Silent).unwrap();
        assert_eq!(
            load_from(keychain, "fixture", Interaction::Silent)
                .unwrap()
                .unwrap()
                .as_slice(),
            b"updated"
        );
        remove_from(keychain, "fixture", Interaction::Silent).unwrap();
        assert!(
            load_from(keychain, "fixture", Interaction::Silent)
                .unwrap()
                .is_none()
        );

        // The item exists in an unlocked store, but this executable is not in
        // its trusted application list: the same case as a newly signed build.
        let output = std::process::Command::new("/usr/bin/security")
            .args([
                "add-generic-password",
                "-a",
                "unapproved",
                "-s",
                SERVICE,
                "-w",
                "owned-fixture",
                "-T",
                "/usr/bin/false",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(output.status.success(), "owned fixture creation failed");
        assert_eq!(
            with_interaction(Interaction::Silent, || {
                load_from(keychain, "unapproved", Interaction::Silent)
            })
            .err(),
            Some(Unavailable)
        );
    }
}
