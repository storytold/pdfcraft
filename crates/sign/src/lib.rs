//! Digital signatures (execution plan M9; ISO 32000-2 §12.8; ETSI EN 319 142 PAdES).
//!
//! - [`der`], [`x509`], [`cms`], [`pkcs12`], [`keys`]: the cryptographic formats, on RustCrypto
//!   primitives (RSA private-key operations use aws-lc-rs on native targets, ADR-0009).
//! - [`pdf`]: signature fields in a document — listing and validating them, and signing
//!   (PAdES B-B, `ETSI.CAdES.detached`) with an incremental save.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod cms;
pub mod der;
pub mod dss;
#[cfg(test)]
mod ec512;
pub mod graphic;
#[cfg(target_os = "macos")]
pub mod keychain;
pub mod keys;
pub mod pdf;
#[cfg(target_os = "linux")]
pub mod pkcs11;
pub mod pkcs12;
pub mod revocation;
pub mod status_layers;
pub mod timestamp;
pub mod trust;
#[cfg(target_os = "windows")]
pub mod windows;
pub mod x509;

pub use der::Time;
pub use graphic::Graphic;
pub use keys::{DigestAlg, PrivateKey, PublicKey};
pub use pdf::{
    Appearance, AppearanceLabels, Detail, DigestCache, Fill, Modification, SignOptions, SignatureInfo, Status, TrustSource, TrustStore, WORDINGS,
    Words, has_signatures, in_english, kind, list as signatures, sign, sign_with_timestamp, timestamp_document, validate,
};
pub use pkcs12::DigitalId;
pub use status_layers::{StatusCaptions, has_status_layers, show_status_layers, status_rgb};
pub use timestamp::{TimestampAuthority, TimestampQuery, TimestampToken};
pub use x509::{Certificate, Name};

/// Detect the CPU's features for aws-lc now. This build has it do so on first use rather than in
/// a static initializer before `main` (`.cargo/config.toml`, `pdfcraft_platform::crypto_env`), and
/// aws-lc-rs asks for it before most operations but not all: an RSA key generation went without,
/// and ran on aws-lc's portable code. So each executable calls this once at start, after
/// `crypto_env` has run it again without an `OPENSSL_ia32cap` that would stop it here.
#[cfg(not(target_arch = "wasm32"))]
pub fn init_crypto() {
    aws_lc_rs::init();
}

#[derive(Debug, thiserror::Error)]
pub enum SignError {
    #[error("malformed data: {0}")]
    Malformed(String),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("the password is incorrect")]
    WrongPassword,
    #[error("{0}")]
    Crypto(String),
    #[error("{0}")]
    Pdf(String),
    #[error(transparent)]
    Cos(#[from] pdfcraft_cos::CosError),
}

impl SignError {
    /// The PKCS #11 listing found no module at all (no p11-kit, no `PDFCRAFT_PKCS11_MODULE`):
    /// on most Linux machines that means "no tokens", not a failure. Callers classify by
    /// this rather than by matching the message text. Produced by [`crate::pkcs11::list`].
    pub fn is_missing_module(&self) -> bool {
        matches!(self, SignError::Crypto(e) if e.starts_with("no PKCS #11 module"))
    }
}
