//! The cabinet's session ticket, verified before a peer reaches a room.
//!
//! The cabinet issues a short-lived JWT bound to one file, one application and one session. The
//! daemon derives the actor (`sub`) and the role from it and never trusts a frame's own `actor`
//! or `access` fields: the transport rewrites both from the verified ticket. Two signatures are
//! accepted and a deployment configures exactly one — HS256 with the cabinet's shared secret
//! (`CRAFT_SYNC_JWT_SECRET`) or RS256 with its public key. A start-up that finds both or neither
//! is refused rather than guessed.
//!
//! Only the claims the transport enforces are read. `iss`, `iat` and `ver` are the cabinet's
//! policy, so this server does not assume anything about them. The token is never logged.

use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
use pdfcraft_collab_adapter::Access;
use serde::{Deserialize, Serialize};

/// The shortest HS256 secret accepted. The cabinet refuses anything shorter when it is configured
/// with `CRAFT_SYNC_JWT_SECRET`, so a shorter value here can only be a mistake.
pub const MIN_HS256_SECRET_BYTES: usize = 16;

/// The role a session ticket names. `owner` and `editor` may change the document, `commenter` may
/// comment and fill forms, `viewer` may only watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Editor,
    Commenter,
    Viewer,
}

impl Role {
    /// What the adapter's room gate enforces for this role.
    pub const fn access(self) -> Access {
        match self {
            Self::Owner | Self::Editor => Access::Edit,
            Self::Commenter => Access::Comment,
            Self::Viewer => Access::View,
        }
    }

    /// The role as the token spells it, for a startup line or a test.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Editor => "editor",
            Self::Commenter => "commenter",
            Self::Viewer => "viewer",
        }
    }
}

/// What a verified ticket tells the daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    /// The cabinet user id; the actor every accepted change and presence entry is journaled as.
    pub subject: String,
    /// The file the ticket was issued for (`doc`, or `fileId`).
    pub file: String,
    /// The application (`pdfcraft`).
    pub app: String,
    /// The role for this session.
    pub role: Role,
    /// The cabinet session (`sid`, or `sessionId`), the key an operator revokes.
    pub session: String,
    /// Expiry, seconds since the Unix epoch.
    pub expires: u64,
}

impl Session {
    pub const fn access(&self) -> Access {
        self.role.access()
    }

    /// Whether the ticket was issued for `file`.
    pub fn binds(&self, file: &str) -> bool {
        self.file == file
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("the session token has expired")]
    Expired,
    #[error("the session token is not valid")]
    Invalid,
    #[error("the session token names another file")]
    WrongFile,
    #[error("the session token names another application")]
    WrongApp,
    #[error("the HS256 secret is shorter than 16 bytes")]
    WeakSecret,
}

/// The ticket verifier, holding the one configured scheme.
pub struct Verifier {
    key: DecodingKey,
    algorithm: Algorithm,
    audience: String,
    app: String,
}

impl Verifier {
    /// Symmetric HS256 with the cabinet's shared secret, the scheme the cabinet signs with today.
    pub fn hs256(secret: &[u8], audience: impl Into<String>, app: impl Into<String>) -> Result<Self, AuthError> {
        if secret.len() < MIN_HS256_SECRET_BYTES {
            return Err(AuthError::WeakSecret);
        }
        Ok(Self { key: DecodingKey::from_secret(secret), algorithm: Algorithm::HS256, audience: audience.into(), app: app.into() })
    }

    /// Asymmetric RS256 with the cabinet's RSA public key (PKCS#1 or PKCS#8 PEM).
    pub fn rs256(public_pem: &[u8], audience: impl Into<String>, app: impl Into<String>) -> Result<Self, AuthError> {
        let key = DecodingKey::from_rsa_pem(public_pem).map_err(|_| AuthError::Invalid)?;
        Ok(Self { key, algorithm: Algorithm::RS256, audience: audience.into(), app: app.into() })
    }

    /// The scheme's wire name, for the startup line. No key material is exposed.
    pub const fn scheme(&self) -> &'static str {
        match self.algorithm {
            Algorithm::RS256 => "rs256",
            _ => "hs256",
        }
    }

    pub fn audience(&self) -> &str {
        &self.audience
    }

    pub fn app(&self) -> &str {
        &self.app
    }

    /// Verify `token` and return the claims the room must honour.
    pub fn verify(&self, token: &str) -> Result<Session, AuthError> {
        let mut validation = Validation::new(self.algorithm);
        validation.set_audience(&[self.audience.as_str()]);
        validation.set_required_spec_claims(&["exp", "sub", "aud"]);
        validation.leeway = 30;
        let raw = decode::<RawClaims>(token, &self.key, &validation).map_err(|error| match error.kind() {
            jsonwebtoken::errors::ErrorKind::ExpiredSignature => AuthError::Expired,
            _ => AuthError::Invalid,
        })?;
        claims(raw.claims, &self.app)
    }

    /// Verify `token` and refuse it when it names another file.
    pub fn verify_for(&self, token: &str, file: &str) -> Result<Session, AuthError> {
        let session = self.verify(token)?;
        if session.binds(file) { Ok(session) } else { Err(AuthError::WrongFile) }
    }
}

/// The checks every scheme shares. `fileId`/`doc` and `sessionId`/`sid` are the two spellings the
/// cabinet uses; a value that is present twice with different text is refused rather than guessed.
fn claims(raw: RawClaims, app: &str) -> Result<Session, AuthError> {
    if let Some(claimed) = raw.app.as_deref()
        && claimed != app
    {
        return Err(AuthError::WrongApp);
    }
    if raw.subject.trim().is_empty() {
        return Err(AuthError::Invalid);
    }
    Ok(Session {
        subject: raw.subject,
        file: one_name([raw.doc, raw.file_id.map(IdClaim::into_string)])?,
        app: app.to_owned(),
        role: raw.role,
        session: one_name([raw.sid, raw.session_id])?,
        expires: raw.exp,
    })
}

fn one_name(names: [Option<String>; 2]) -> Result<String, AuthError> {
    let mut found: Option<String> = None;
    for name in names.into_iter().flatten() {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(AuthError::Invalid);
        }
        if let Some(existing) = &found
            && *existing != name
        {
            return Err(AuthError::Invalid);
        }
        found = Some(name);
    }
    found.ok_or(AuthError::Invalid)
}

/// `fileId` is a string in the RFC's token and a number in the cabinet's; both name the same file.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum IdClaim {
    Text(String),
    Number(u64),
}

impl IdClaim {
    fn into_string(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Number(number) => number.to_string(),
        }
    }
}

/// The wire claims. Names follow the cabinet contract (`doc`/`sid` in today's ticket,
/// `fileId`/`sessionId` in the RFC); unknown claims are ignored so the cabinet can extend the
/// token without breaking this server.
#[derive(Debug, Deserialize)]
struct RawClaims {
    #[serde(rename = "sub")]
    subject: String,
    #[serde(default)]
    doc: Option<String>,
    #[serde(default, rename = "fileId")]
    file_id: Option<IdClaim>,
    #[serde(default)]
    app: Option<String>,
    role: Role,
    #[serde(default)]
    sid: Option<String>,
    #[serde(default, rename = "sessionId")]
    session_id: Option<String>,
    exp: u64,
}

#[cfg(test)]
mod tests {
    use super::{AuthError, MIN_HS256_SECRET_BYTES, Role, Verifier};
    use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
    use serde::Serialize;

    const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";

    #[derive(Serialize)]
    struct Ticket<'a> {
        iss: &'a str,
        sub: &'a str,
        aud: &'a str,
        doc: &'a str,
        app: &'a str,
        role: &'a str,
        sid: &'a str,
        exp: u64,
    }

    fn now() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }

    fn verifier() -> Result<Verifier, AuthError> {
        Verifier::hs256(SECRET, "lzmkm", "pdfcraft")
    }

    fn token(role: &str, file: &str, exp: u64) -> Result<String, Box<dyn std::error::Error>> {
        token_for("lzmkm", role, file, exp)
    }

    fn token_for(audience: &str, role: &str, file: &str, exp: u64) -> Result<String, Box<dyn std::error::Error>> {
        let claims = Ticket { iss: "cabinet", sub: "user-7", aud: audience, doc: file, app: "pdfcraft", role, sid: "session-9", exp };
        Ok(encode(&Header::new(Algorithm::HS256), &claims, &EncodingKey::from_secret(SECRET))?)
    }

    #[test]
    fn a_valid_ticket_yields_actor_file_and_role() -> Result<(), Box<dyn std::error::Error>> {
        let verifier = verifier()?;
        let session = verifier.verify_for(&token("commenter", "file-1", now() + 300)?, "file-1")?;
        assert_eq!(session.subject, "user-7");
        assert_eq!(session.file, "file-1");
        assert_eq!(session.role, Role::Commenter);
        assert_eq!(session.session, "session-9");
        Ok(())
    }

    #[test]
    fn the_ticket_is_bound_to_its_file_and_audience() -> Result<(), Box<dyn std::error::Error>> {
        let verifier = verifier()?;
        let wrong_file = verifier.verify_for(&token("editor", "file-2", now() + 300)?, "file-1");
        assert_eq!(wrong_file, Err(AuthError::WrongFile));
        let wrong_audience = verifier.verify(&token_for("another-audience", "editor", "file-1", now() + 300)?);
        assert_eq!(wrong_audience, Err(AuthError::Invalid));
        Ok(())
    }

    #[test]
    fn an_expired_ticket_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let verifier = verifier()?;
        assert_eq!(verifier.verify(&token("editor", "file-1", now().saturating_sub(120))?), Err(AuthError::Expired));
        Ok(())
    }

    #[test]
    fn a_short_secret_does_not_start() {
        assert_eq!(Verifier::hs256(&SECRET[..MIN_HS256_SECRET_BYTES - 1], "lzmkm", "pdfcraft").err(), Some(AuthError::WeakSecret));
        assert!(Verifier::hs256(&SECRET[..MIN_HS256_SECRET_BYTES], "lzmkm", "pdfcraft").is_ok());
    }
}
