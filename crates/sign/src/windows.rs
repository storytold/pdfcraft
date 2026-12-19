//! Signing identities in the Windows Current User Personal ("My") certificate store.
//! Private keys remain in CNG; Windows may ask permission to use a key.
//!
//! Certificates that can't sign through PdfCraft (no usable private key, a key type it doesn't
//! sign with, a key usage or extended key usage that doesn't allow signing documents) are reported in [`Listing::unusable`] with the reason rather than left out
//! silently, so a missing identity can be explained (issue #179).

use std::collections::HashMap;
use std::sync::Arc;

use rustls_cng::cert::CertContext;
use rustls_cng::error::CngError;
use rustls_cng::key::{AlgorithmGroup, NCryptKey, SignaturePadding};
use rustls_cng::store::{CertStore, CertStoreType};

use crate::keys::{DigestAlg, ExternalKey, PrivateKey, PublicKey, StoreKey};
use crate::{Certificate, DigitalId, SignError, x509};

struct WindowsKey {
    context: CertContext,
    public: PublicKey,
}

impl ExternalKey for WindowsKey {
    fn sign(&self, alg: DigestAlg, msg: &[u8]) -> Result<Vec<u8>, SignError> {
        let digest = alg.digest(&[msg]);
        // CNG adds the DigestInfo for PKCS #1 v1.5 when given PKCS1 padding.
        let padding = if matches!(self.public, PublicKey::Rsa { .. }) { SignaturePadding::Pkcs1 } else { SignaturePadding::None };
        // A key handle acquired silently can never prompt: smart cards and tokens then refuse
        // to sign (NTE_SILENT_CONTEXT, 0x80090022) instead of asking for the PIN. Acquire the
        // signing handle without the silent flag so the provider can show its own dialog.
        let key = self.context.acquire_key(false).map_err(|e| {
            SignError::Crypto(format!(
                "the Windows certificate store key couldn't be opened for signing (is the smart card or token connected?): {}",
                describe(&e)
            ))
        })?;
        let raw = key.sign(&digest, padding).map_err(|e| {
            SignError::Crypto(format!("the Windows certificate store didn't sign (key use may have been cancelled): {}", describe(&e)))
        })?;
        self.public.store_signature_der(&raw)
    }
}

/// A Personal store certificate PdfCraft can't sign with, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unusable {
    /// The subject's common name (else organization, else the DN), or a placeholder when
    /// the certificate couldn't be read at all.
    pub subject: String,
    /// SHA-256 of the certificate as upper-case hex pairs (`Certificate::fingerprint`).
    pub fingerprint: String,
    /// Why it can't sign, as a clause that follows the name ("its private key is …").
    pub reason: String,
    /// The store holds no private key for it: a certificate someone else issued, filed under
    /// Personal. Not a problem with an identity, so the Sign dialog doesn't show these.
    pub no_private_key: bool,
}

/// The Personal store's signing identities and the certificates that can't sign.
#[derive(Default)]
pub struct Listing {
    pub ids: Vec<DigitalId>,
    pub unusable: Vec<Unusable>,
}

/// The `windows:<SHA-256 of the certificate DER>` reference kept for an identity.
pub fn reference(certificate: &Certificate) -> String {
    let digest = DigestAlg::Sha256.digest(&[&certificate.raw]);
    format!("windows:{}", digest.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// Find an identity by its reference or subject common name. Its `chain` holds the issuers
/// Windows finds for the certificate, so a signature embeds them as it does for a file's.
///
/// The picker's Friendly Name is a listing concern: signing only needs the certificate, so this
/// path does not read the second `schannel` view of the store that names each listed
/// certificate (the listing already has the label the user picked).
pub fn find(reference_or_name: &str) -> Result<DigitalId, SignError> {
    let entries = entries(false)?.ids;
    let name = reference_or_name.strip_prefix("windows:").unwrap_or(reference_or_name);
    let (context, mut id) = entries
        .iter()
        .position(|(_, id)| reference(&id.certificate) == reference_or_name)
        .or_else(|| entries.iter().position(|(_, id)| id.certificate.subject.common_name() == Some(name)))
        .map(|i| entries.into_iter().nth(i).unwrap())
        .ok_or_else(|| SignError::Crypto(format!("no Windows certificate store identity {reference_or_name}")))?;
    id.chain = issuers(&context, &id.certificate);
    Ok(id)
}

/// The certificates Windows chains `certificate` to, without the root. Best effort: an
/// identity signs without them too.
fn issuers(context: &CertContext, certificate: &Certificate) -> Vec<Certificate> {
    let Ok(chain) = context.as_chain_der() else { return Vec::new() };
    chain.iter().filter(|der| **der != certificate.raw).filter_map(|der| Certificate::parse(der).ok()).collect()
}

/// List usable RSA, P-256 and P-384 CNG identities in Current User > Personal
/// (the `ids` of [`list`]).
pub fn identities() -> Result<Vec<DigitalId>, SignError> {
    Ok(entries(true)?.ids.into_iter().map(|(_, id)| id).collect())
}

/// List Current User > Personal: the RSA, P-256 and P-384 identities whose private key CNG can
/// open, and every other certificate with the reason it can't sign. A key that needs a prompt
/// to open counts as usable; the prompt appears at signing.
pub fn list() -> Result<Listing, SignError> {
    let Entries { ids, unusable } = entries(true)?;
    Ok(Listing { ids: ids.into_iter().map(|(_, id)| id).collect(), unusable })
}

/// Each usable identity with the store's certificate context it came from, and the rest.
struct Entries {
    ids: Vec<(CertContext, DigitalId)>,
    unusable: Vec<Unusable>,
}

/// Enumerates Current User > Personal. `with_friendly_names` adds the store's Friendly Name for
/// each listed certificate, which costs a second view of the store (see [`friendly_names`]);
/// the signing path (`find`) passes `false` because it needs neither the label nor that view.
fn entries(with_friendly_names: bool) -> Result<Entries, SignError> {
    let store = CertStore::open(CertStoreType::CurrentUser, "My")
        .map_err(|e| SignError::Crypto(format!("the Windows Current User Personal store couldn't be opened: {}", describe(&e))))?;
    let contexts =
        store.find_all().map_err(|e| SignError::Crypto(format!("the Windows certificate store couldn't be searched: {}", describe(&e))))?;
    let friendly_names = if with_friendly_names { friendly_names() } else { HashMap::new() };
    let mut ids = Vec::new();
    let mut unusable = Vec::new();
    for context in contexts {
        let der = context.as_der();
        let fingerprint = DigestAlg::Sha256.digest(&[der]).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
        let mut skip = |subject: String, reason: String, no_private_key: bool| {
            unusable.push(Unusable { subject, fingerprint: fingerprint.clone(), reason, no_private_key });
        };
        let certificate = match Certificate::parse(der) {
            Ok(c) => c,
            Err(e) => {
                let subject = x509::subject_of(der).map(|n| n.display_name()).unwrap_or_else(|| "(unreadable certificate)".to_string());
                skip(subject, format!("the certificate can't be read: {e}"), false);
                continue;
            }
        };
        // P-521, brainpool and Ed25519 certificates parse (to verify with) but aren't signed with.
        let Some(want) = certificate.public_key.store_signing_key() else {
            let what = certificate.public_key.describe();
            skip(certificate.display_name(), format!("its {what} key can't sign through PdfCraft yet (RSA, P-256 and P-384 only)"), false);
            continue;
        };
        // Enumeration must not open permission or PIN dialogs. Signing may prompt later.
        match context.acquire_key(true) {
            Ok(key) => {
                if let Err(reason) = matches_key(&key, want) {
                    skip(certificate.display_name(), reason, false);
                    continue;
                }
                // The silent handle was only for the checks above; `sign` acquires its own.
                drop(key);
            }
            // The key opens only with a prompt (strong private key protection, a PIN): usable.
            Err(CngError::WindowsError(NTE_SILENT_CONTEXT | NTE_UI_REQUIRED)) => {}
            Err(e) => {
                let no_private_key = e == CngError::WindowsError(CRYPT_E_NO_KEY_PROPERTY);
                let reason = if no_private_key {
                    "it has no private key in the store".to_string()
                } else {
                    format!("its private key can't be opened: {}", describe(&e))
                };
                skip(certificate.display_name(), reason, no_private_key);
                continue;
            }
        }
        // A smart card holds encryption and logon certificates beside the signing one, all under
        // the same name; a signature made with them doesn't validate, so they aren't offered.
        // Checked after the key, so a certificate without one stays out of the list entirely.
        if let Some(reason) = certificate.signing_problem_clause() {
            skip(certificate.display_name(), reason, false);
            continue;
        }
        let public = certificate.public_key.clone();
        let key = PrivateKey::external(public.clone(), Arc::new(WindowsKey { context: context.clone(), public }));
        // The store's Friendly Name: a card or token's middleware (PostSignum, for one) sets it
        // on import, and certificates from one issuer share a subject, so the picker shows it
        // beside the subject (issue #7232). `None` when the store holds no Friendly Name.
        let friendly_name = friendly_names.get(&certificate.raw).cloned().flatten();
        ids.push((context, DigitalId { key, certificate, chain: Vec::new(), friendly_name }));
    }
    ids.sort_by(|(_, a), (_, b)| a.certificate.display_name().to_lowercase().cmp(&b.certificate.display_name().to_lowercase()));
    Ok(Entries { ids, unusable })
}

/// The Friendly Name the store holds for each certificate (CERT_FRIENDLY_NAME_PROP_ID), which
/// a card or token's middleware sets on import. rustls-cng doesn't expose the property, so the
/// store is read once more through schannel and its certificates matched to the ones above by
/// the DER. Best effort: a store that can't be opened or a property that can't be read is no
/// Friendly Name, and the picker falls back to the subject (issue #7232).
fn friendly_names() -> HashMap<Vec<u8>, Option<String>> {
    let Ok(store) = schannel::cert_store::CertStore::open_current_user("My") else { return HashMap::new() };
    store.certs().map(|c| (c.to_der().to_vec(), c.friendly_name().ok().filter(|n| !n.is_empty()))).collect()
}

/// Whether the store's key is what the certificate needs (RSA; ECDSA on its curve).
fn matches_key(key: &NCryptKey, want: StoreKey) -> Result<(), String> {
    // Some KSPs (Certisign's desktopID, for one) report NCRYPT_ALGORITHM_GROUP_PROPERTY
    // as a character count instead of a byte count, so the group can't be read even though
    // the key works. The certificate already names the key type, so an unreadable group is
    // trusted: a working key is accepted instead of wrongly rejected. The key size, when it
    // can be read, still has to agree with the certificate.
    matches_key_from_group(key.algorithm_group().ok(), key, want)
}

/// Core check, decoupled from the NCryptKey handle so the algorithm group can be injected
/// (e.g. forced to `None` to simulate a KSP that reports the property as a character count
/// instead of a byte count, as Certisign's desktopID KSP does).
fn matches_key_from_group(group: Option<AlgorithmGroup>, key: &NCryptKey, want: StoreKey) -> Result<(), String> {
    let Some(group) = group else {
        return match want {
            StoreKey::Rsa => Ok(()),
            StoreKey::Ecdsa(bits) => match key.bits() {
                Ok(actual) if actual != bits => Err(format!("its certificate holds a P-{bits} key but the store's private key has {actual} bits")),
                _ => Ok(()),
            },
        };
    };
    let name = |g: &AlgorithmGroup| match g {
        AlgorithmGroup::Rsa => "an RSA".to_string(),
        AlgorithmGroup::Ecdsa => "an ECDSA".to_string(),
        other => format!("a {other:?}"),
    };
    let expected = match want {
        StoreKey::Rsa => AlgorithmGroup::Rsa,
        StoreKey::Ecdsa(_) => AlgorithmGroup::Ecdsa,
    };
    if group != expected {
        return Err(format!("its certificate holds {} key but the store's private key is {} key", name(&expected), name(&group)));
    }
    if let StoreKey::Ecdsa(bits) = want {
        let actual = key.bits().map_err(|e| format!("its private key's size couldn't be read: {}", describe(&e)))?;
        if actual != bits {
            return Err(format!("its certificate holds a P-{bits} key but the store's private key has {actual} bits"));
        }
    }
    Ok(())
}

// Error codes (winerror.h) that explain why a key can't be opened.
const NTE_NO_KEY: u32 = 0x8009_000D;
const NTE_PERM: u32 = 0x8009_0010;
const NTE_NOT_FOUND: u32 = 0x8009_0011;
const NTE_BAD_PROVIDER: u32 = 0x8009_0013;
const NTE_BAD_PROV_TYPE: u32 = 0x8009_0014;
const NTE_BAD_KEYSET: u32 = 0x8009_0016;
const NTE_PROVIDER_DLL_FAIL: u32 = 0x8009_001D;
const NTE_PROV_DLL_NOT_FOUND: u32 = 0x8009_001E;
const NTE_SILENT_CONTEXT: u32 = 0x8009_0022;
const NTE_NOT_SUPPORTED: u32 = 0x8009_0029;
const NTE_UI_REQUIRED: u32 = 0x8009_002E;
const NTE_DEVICE_NOT_READY: u32 = 0x8009_0030;
const NTE_DEVICE_NOT_FOUND: u32 = 0x8009_0035;
const NTE_USER_CANCELLED: u32 = 0x8009_0036;
const CRYPT_E_NO_KEY_PROPERTY: u32 = 0x8009_200B;
// An NTSTATUS (ntstatus.h) that some key providers pass through unchanged.
const STATUS_NOT_FOUND: u32 = 0xC000_0225;

/// A CNG error with the Windows code and, for the usual ones, what it means.
fn describe(e: &CngError) -> String {
    let CngError::WindowsError(code) = e else { return e.to_string() };
    let meaning = match *code {
        NTE_NO_KEY | NTE_BAD_KEYSET | NTE_NOT_FOUND => "the key is missing from its key store (deleted, or imported under another Windows account)",
        NTE_PERM => "access to the key was denied",
        NTE_BAD_PROVIDER | NTE_BAD_PROV_TYPE | NTE_PROV_DLL_NOT_FOUND => {
            "its key provider isn't available to CNG (a legacy CryptoAPI-only provider, or its driver isn't installed)"
        }
        // #2207: a smart card or token's middleware that is missing or broken, or a provider
        // that exists only as 32-bit code, which a 64-bit process can't load.
        NTE_PROVIDER_DLL_FAIL => {
            "its key provider's software failed to load (a smart card or token driver that is missing or broken, or a 32-bit-only provider)"
        }
        // #1535: an A3 certificate (key on a token) whose provider can't find the key.
        STATUS_NOT_FOUND => {
            "its key provider can't find the key (the smart card or token holding it isn't connected, or its driver doesn't see the key)"
        }
        NTE_NOT_SUPPORTED => "its key provider doesn't support the operation",
        NTE_DEVICE_NOT_READY | NTE_DEVICE_NOT_FOUND => "the smart card or token isn't available",
        NTE_USER_CANCELLED => "the request was cancelled",
        NTE_SILENT_CONTEXT | NTE_UI_REQUIRED => "the key needs a prompt to open",
        CRYPT_E_NO_KEY_PROPERTY => "the certificate has no private key",
        0x8010_0000..=0x8010_FFFF => "the smart card isn't available",
        _ => return format!("Windows error 0x{code:08X}"),
    };
    format!("{meaning} (Windows error 0x{code:08X})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_explained_with_their_code() {
        assert_eq!(
            describe(&CngError::WindowsError(NTE_BAD_KEYSET)),
            "the key is missing from its key store (deleted, or imported under another Windows account) (Windows error 0x80090016)"
        );
        assert_eq!(describe(&CngError::WindowsError(0x8010_000C)), "the smart card isn't available (Windows error 0x8010000C)");
        assert_eq!(
            describe(&CngError::WindowsError(0x8009_001D)),
            "its key provider's software failed to load (a smart card or token driver that is missing or broken, or a 32-bit-only provider) (Windows error 0x8009001D)",
            "#2207"
        );
        assert_eq!(
            describe(&CngError::WindowsError(0xC000_0225)),
            "its key provider can't find the key (the smart card or token holding it isn't connected, or its driver doesn't see the key) (Windows error 0xC0000225)",
            "#1535"
        );
        assert_eq!(describe(&CngError::WindowsError(0x57)), "Windows error 0x00000057");
        assert_eq!(describe(&CngError::InvalidHashLength), "Invalid hash length");
    }

    #[test]
    fn key_group_matches_trusts_when_group_unreadable() {
        // Certisign's desktopID KSP reports the algorithm-group property as a character
        // count (3 for "RSA") instead of a byte count (8), so `algorithm_group` fails. An
        // unreadable group must not make a usable key look unusable.
        let key = NCryptKey::new_owned(0);
        assert_eq!(matches_key(&key, StoreKey::Rsa), Ok(()));
    }
}
