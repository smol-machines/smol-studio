mod authorized;
#[cfg(unix)]
mod signer;
use crate::credential_store::{self, Interaction};
use authorized::Authorized;
#[cfg(unix)]
pub(in crate::app_gateway) use signer::CredentialRetry;
#[cfg(unix)]
pub use signer::Signer;

use super::{AppName, DOMAIN};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, GeneralSubtree, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, NameConstraints, PublicKeyData,
};
use rustls::{
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    sign::CertifiedKey,
};
use std::sync::Arc;
use time::{Duration, OffsetDateTime};
use zeroize::Zeroizing;

const MAGIC: &[u8; 8] = b"SMOLCA\0\x01";
const MAX_CERT: usize = 64 * 1024;
const MAX_KEY: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidName,
    StoreUnavailable,
    AuthorizationInterrupted,
    InvalidSavedAuthority,
    ExpiredAuthority,
    CertificateUnavailable,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidName => "Use a valid name inside smol.localhost.",
            Self::StoreUnavailable => "Local HTTPS needs credential access. Choose Retry addresses when you want to authorize it; local machines and containers remain available.",
            Self::AuthorizationInterrupted => {
                "A workload change interrupted local HTTPS authorization. Choose Retry addresses to continue."
            }
            Self::InvalidSavedAuthority => {
                "The saved local HTTPS authority could not be verified; it was not replaced."
            }
            Self::ExpiredAuthority => {
                "The local HTTPS authority needs renewal before issuing certificates."
            }
            Self::CertificateUnavailable => "Studio could not issue a local app certificate.",
        })
    }
}
impl std::error::Error for Error {}

pub trait SecretStore {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Error>;
    fn save(&self, bytes: &[u8]) -> Result<(), Error>;
}

/// Uses the OS credential store; there is deliberately no plaintext file fallback.
pub struct NativeStore(Authorized<Keychain>);
struct Keychain(Interaction);
impl NativeStore {
    pub fn new() -> Result<Self, Error> {
        Ok(Self(Authorized::new(Keychain(Interaction::Silent))))
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn authorized() -> Result<Self, Error> {
        Ok(Self(Authorized::new(Keychain(Interaction::UserInitiated))))
    }
}
impl SecretStore for NativeStore {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        self.0.load()
    }
    fn save(&self, bytes: &[u8]) -> Result<(), Error> {
        self.0.save(bytes)
    }
}
impl SecretStore for Keychain {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        credential_store::load("local-app-ca-v1", self.0).map_err(|_| Error::StoreUnavailable)
    }
    fn save(&self, bytes: &[u8]) -> Result<(), Error> {
        credential_store::save("local-app-ca-v1", bytes, self.0)
            .map_err(|_| Error::StoreUnavailable)
    }
}

/// Holds public metadata and the credential-store handle. NativeStore retains an
/// authorized secret in zeroizing memory for this authority's lifetime, so a new
/// app address does not require another OS prompt. Issue certificates when
/// adding routes, not on untrusted SNI input.
/// Creation must run under Studio's existing single-instance lock.
pub struct Authority<S> {
    store: S,
    certificate: CertificateDer<'static>,
}
#[derive(Clone)]
pub struct Issued {
    pub key: Arc<CertifiedKey>,
    pub expires_unix: i64,
}
impl<S: SecretStore> Authority<S> {
    pub fn open(store: S) -> Result<Self, Error> {
        let bytes = match store.load()? {
            Some(bytes) => bytes,
            None => {
                let bytes = generate()?;
                store.save(&bytes)?;
                bytes
            }
        };
        let (certificate, _key, _) = decode(&bytes)?;
        Ok(Self { store, certificate })
    }
    /// Public certificate only, suitable for the explicit OS trust workflow.
    pub fn certificate_der(&self) -> &[u8] {
        self.certificate.as_ref()
    }
    pub fn issue(&self, name: &AppName) -> Result<Issued, Error> {
        self.batch()?.issue(name)
    }

    // Decode and validate the authorized secret for each bounded signing batch;
    // NativeStore reuses its successful read across discovery refreshes.
    fn batch(&self) -> Result<SigningBatch, Error> {
        let bytes = self.store.load()?.ok_or(Error::InvalidSavedAuthority)?;
        let (certificate, key, expires) = decode(&bytes)?;
        if certificate != self.certificate {
            return Err(Error::InvalidSavedAuthority);
        }
        let now = OffsetDateTime::now_utc();
        if expires < now + Duration::days(2) {
            return Err(Error::ExpiredAuthority);
        }
        let issuer = Issuer::from_ca_cert_der(&certificate, key)
            .map_err(|_| Error::InvalidSavedAuthority)?;
        Ok(SigningBatch { issuer, expires })
    }
}

struct SigningBatch {
    issuer: Issuer<'static, KeyPair>,
    expires: OffsetDateTime,
}
impl SigningBatch {
    fn issue(&self, name: &AppName) -> Result<Issued, Error> {
        let now = OffsetDateTime::now_utc();
        let leaf_key = KeyPair::generate().map_err(|_| Error::CertificateUnavailable)?;
        let mut params =
            CertificateParams::new(vec![name.as_str().into()]).map_err(|_| Error::InvalidName)?;
        params
            .distinguished_name
            .push(DnType::CommonName, name.as_str());
        params.not_before = now - Duration::minutes(5);
        params.not_after = (now + Duration::days(30)).min(self.expires);
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let expires_unix = params.not_after.unix_timestamp();
        let leaf = params
            .signed_by(&leaf_key, &self.issuer)
            .map_err(|_| Error::CertificateUnavailable)?;
        let key = CertifiedKey::from_der(
            vec![leaf.der().clone()],
            PrivatePkcs8KeyDer::from(leaf_key.serialize_der()).into(),
            &rustls::crypto::ring::default_provider(),
        )
        .map_err(|_| Error::CertificateUnavailable)?;
        Ok(Issued {
            key: Arc::new(key),
            expires_unix,
        })
    }
}

fn generate() -> Result<Zeroizing<Vec<u8>>, Error> {
    let key = KeyPair::generate().map_err(|_| Error::CertificateUnavailable)?;
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, "Smol Studio local apps");
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: vec![GeneralSubtree::DnsName(DOMAIN.into())],
        excluded_subtrees: Vec::new(),
    });
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::minutes(5);
    params.not_after = now + Duration::days(365 * 5);
    let certificate = params
        .self_signed(&key)
        .map_err(|_| Error::CertificateUnavailable)?;
    let secret = Zeroizing::new(key.serialize_der());
    let mut bytes = Zeroizing::new(Vec::new());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(certificate.der().len() as u32).to_be_bytes());
    bytes.extend_from_slice(certificate.der());
    bytes.extend_from_slice(&secret);
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Result<(CertificateDer<'static>, KeyPair, OffsetDateTime), Error> {
    let invalid = || Error::InvalidSavedAuthority;
    if bytes.len() < 12 || &bytes[..8] != MAGIC || bytes.len() > 12 + MAX_CERT + MAX_KEY {
        return Err(invalid());
    }
    let cert_len = u32::from_be_bytes(bytes[8..12].try_into().map_err(|_| invalid())?) as usize;
    if cert_len == 0
        || cert_len > MAX_CERT
        || bytes.len() <= 12 + cert_len
        || bytes.len() - 12 - cert_len > MAX_KEY
    {
        return Err(invalid());
    }
    let cert = &bytes[12..12 + cert_len];
    let key = KeyPair::try_from(&bytes[12 + cert_len..]).map_err(|_| invalid())?;
    let (remaining, parsed) = x509_parser::parse_x509_certificate(cert).map_err(|_| invalid())?;
    let constraints = parsed
        .basic_constraints()
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let names = parsed
        .name_constraints()
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let scoped = names
        .value
        .permitted_subtrees
        .as_ref()
        .is_some_and(|subtrees| {
            subtrees.len() == 1
                && matches!(
                    subtrees[0].base,
                    x509_parser::extensions::GeneralName::DNSName(DOMAIN)
                )
        });
    if !remaining.is_empty()
        || !constraints.value.ca
        || constraints.value.path_len_constraint != Some(0)
        || !names.critical
        || !scoped
        || parsed.subject() != parsed.issuer()
        || parsed.public_key().raw != key.subject_public_key_info()
    {
        return Err(invalid());
    }
    parsed.verify_signature(None).map_err(|_| invalid())?;
    let expires = OffsetDateTime::from_unix_timestamp(parsed.validity().not_after.timestamp())
        .map_err(|_| invalid())?;
    let now = OffsetDateTime::now_utc();
    if expires <= now || parsed.validity().not_before.timestamp() > now.unix_timestamp() {
        return Err(Error::ExpiredAuthority);
    }
    Ok((CertificateDer::from(cert.to_vec()), key, expires))
}

#[cfg(test)]
mod tests;
