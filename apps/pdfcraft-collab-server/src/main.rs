//! The daemon binary. The options are the deployment contract: the cabinet starts it with a data
//! directory, the ticket key and the commit callback, and every room arrives through
//! `POST /v1/sessions` (or, in development, from `--documents`).
//!
//! ```text
//! pdfcraft-collab-server \
//!   --data /srv/collab/data \
//!   --jwt-secret-file /srv/collab/cabinet-jwt-secret --jwt-audience lzmkm \
//!   --listen 127.0.0.1:8787 --health 127.0.0.1:8788 \
//!   --control 127.0.0.1:8789 \
//!   --callback-url http://cabinet.internal/v1/collab/commit
//! ```
//!
//! `--tls-cert` and `--tls-key` put TLS in front of the WebSocket listener; without them the
//! cabinet's reverse proxy terminates it. `/health` and `/metrics` stay plain HTTP on their own
//! loopback address, so the probe never needs the TLS material.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pdfcraft_collab_adapter::{CommitPolicy, HttpCabinet};
use pdfcraft_collab_daemon::auth::Verifier;
use pdfcraft_collab_daemon::daemon::{Config, Daemon};
use pdfcraft_collab_daemon::service;
use pdfcraft_collab_daemon::ws::{Limits, Listener};

/// The largest source the control plane accepts. The base64 body of a file this size is about a
/// third bigger; the daemon refuses the length before reading the body.
const DEFAULT_MAX_SOURCE: usize = 256 << 20;

struct Args {
    listen: SocketAddr,
    health: SocketAddr,
    control: Option<SocketAddr>,
    data: PathBuf,
    documents: Option<PathBuf>,
    callback: Option<String>,
    jwt_key: Option<PathBuf>,
    jwt_secret_file: Option<PathBuf>,
    audience: String,
    app: String,
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
    max_source: usize,
    max_connections: usize,
    max_rooms: usize,
    commit_ops: usize,
    commit_bytes: usize,
    commit_idle_ms: u64,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 8787)),
            health: SocketAddr::from(([127, 0, 0, 1], 8788)),
            control: None,
            data: PathBuf::from("collab-data"),
            documents: None,
            callback: None,
            jwt_key: None,
            jwt_secret_file: None,
            audience: "lzmkm".to_owned(),
            app: "pdfcraft".to_owned(),
            tls_cert: None,
            tls_key: None,
            max_source: DEFAULT_MAX_SOURCE,
            max_connections: 64,
            max_rooms: 256,
            commit_ops: pdfcraft_collab_adapter::DEFAULT_COMMIT_OPS,
            commit_bytes: pdfcraft_collab_adapter::DEFAULT_COMMIT_BYTES,
            commit_idle_ms: pdfcraft_collab_adapter::DEFAULT_COMMIT_IDLE_MS,
        }
    }
}

/// How session tickets are verified, decided once at start-up. Exactly one scheme is configured.
enum Auth {
    Rsa(PathBuf),
    Shared(Vec<u8>),
}

impl Auth {
    fn scheme(&self) -> &'static str {
        match self {
            Self::Rsa(_) => "rs256",
            Self::Shared(_) => "hs256",
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pdfcraft-collab-server: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args = parse_args(std::env::args().skip(1))?;
    let auth = resolve_auth(args.jwt_key.as_deref(), args.jwt_secret_file.as_deref(), std::env::var("PDFCRAFT_COLLAB_JWT_SECRET").ok().as_deref())?;
    let verifier = match &auth {
        Auth::Rsa(path) => {
            let pem = std::fs::read(path).map_err(|error| format!("could not read the JWT key {path:?}: {error}"))?;
            Verifier::rs256(&pem, &args.audience, &args.app).map_err(|error| format!("the JWT key is not usable: {error}"))?
        }
        Auth::Shared(secret) => {
            Verifier::hs256(secret, &args.audience, &args.app).map_err(|error| format!("the JWT secret is not usable: {error}"))?
        }
    };
    let verifier = Arc::new(verifier);
    let tls = match (args.tls_cert.as_deref(), args.tls_key.as_deref()) {
        (Some(certificate), Some(key)) => Some(pdfcraft_collab_daemon::ws::tls_config(certificate, key)?),
        (None, None) => None,
        _ => return Err("--tls-cert and --tls-key go together".to_owned()),
    };
    if let Some(url) = &args.callback {
        validate_callback(url)?;
    }
    let callback_token = std::env::var("PDFCRAFT_COLLAB_CALLBACK_TOKEN").ok();
    let limits = Limits { max_connections: args.max_connections, max_rooms: args.max_rooms, ..Limits::default() };
    let policy = CommitPolicy { ops: args.commit_ops, bytes: args.commit_bytes, idle_ms: args.commit_idle_ms };
    let config = Config {
        data: args.data.clone(),
        documents: args.documents.clone(),
        callback: args.callback.clone(),
        callback_token,
        verifier: verifier.clone(),
        limits: limits.clone(),
        policy,
        max_source_bytes: args.max_source,
    };
    let daemon = Daemon::new(config).map_err(|error| format!("could not open the rooms: {error}"))?;
    let rooms = daemon.room_count();
    let hub = daemon.hub();
    let revoked = daemon.revocation();
    let tls_on = tls.is_some();
    let listener = Listener::bind(args.listen, tls, verifier.clone(), hub, revoked, limits)?;
    let listen = listener.local_addr()?;
    let daemon = Arc::new(Mutex::new(daemon));
    let health = service::spawn_health(args.health, daemon.clone())?;
    let control = match args.control {
        Some(address) => Some(service::spawn_control(address, daemon.clone(), verifier, args.max_source)?),
        None => None,
    };
    listener.spawn()?;
    println!(
        "pdfcraft-collab-server: {rooms} room(s), ws://{listen}, health http://{health}, control {}, auth {}, callback {}, tls {}",
        control.map_or_else(|| "off".to_owned(), |address| format!("http://{address}/v1/sessions")),
        auth.scheme(),
        if args.callback.is_some() { "cabinet" } else { "dev" },
        if tls_on { "on" } else { "off" }
    );
    loop {
        if let Ok(mut daemon) = daemon.lock() {
            let now = daemon.elapsed_ms();
            daemon.pump_all(now);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Picks exactly one signature scheme. A key and a secret together, two secrets, or neither are
/// configuration errors: guessing is how a ticket that should be refused gets accepted.
fn resolve_auth(key: Option<&Path>, secret_file: Option<&Path>, environment_secret: Option<&str>) -> Result<Auth, String> {
    let environment_secret = environment_secret.map(str::trim).filter(|secret| !secret.is_empty());
    match (key, secret_file, environment_secret) {
        (Some(_), Some(_), _) => Err("--jwt-key and --jwt-secret-file are mutually exclusive: use RS256 or HS256, not both".to_owned()),
        (Some(_), None, Some(_)) => Err("--jwt-key and PDFCRAFT_COLLAB_JWT_SECRET are mutually exclusive: use RS256 or HS256, not both".to_owned()),
        (None, Some(_), Some(_)) => Err("--jwt-secret-file and PDFCRAFT_COLLAB_JWT_SECRET both set a secret; keep exactly one".to_owned()),
        (Some(key), None, None) => Ok(Auth::Rsa(key.to_owned())),
        (None, Some(file), None) => Ok(Auth::Shared(read_secret(file)?)),
        (None, None, Some(secret)) => Ok(Auth::Shared(secret.as_bytes().to_vec())),
        (None, None, None) => {
            Err("no ticket key: pass --jwt-key FILE (RS256) or --jwt-secret-file FILE / PDFCRAFT_COLLAB_JWT_SECRET (HS256)".to_owned())
        }
    }
}

/// Refuse an endpoint the client cannot use now, rather than start a daemon whose every
/// publication fails and whose queue retries it for ever.
fn validate_callback(url: &str) -> Result<(), String> {
    if url.chars().any(|character| character.is_whitespace() || character.is_control()) {
        return Err("--callback-url carries whitespace or control characters".to_owned());
    }
    HttpCabinet::new(url).map(|_| ()).map_err(|error| format!("--callback-url is not usable: {error:?}"))
}

/// The secret file's text without the trailing whitespace an editor adds. The content never
/// reaches a log or an error message.
fn read_secret(path: &Path) -> Result<Vec<u8>, String> {
    let raw = std::fs::read(path).map_err(|error| format!("could not read the JWT secret {path:?}: {error}"))?;
    let text = String::from_utf8(raw).map_err(|_| format!("the JWT secret {path:?} is not UTF-8 text"))?;
    let secret = text.trim();
    if secret.is_empty() {
        return Err(format!("the JWT secret {path:?} is empty"));
    }
    Ok(secret.as_bytes().to_vec())
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut parsed = Args::default();
    while let Some(flag) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--listen" => parsed.listen = parse_socket(&value()?, "--listen")?,
            "--health" => parsed.health = parse_socket(&value()?, "--health")?,
            "--control" => parsed.control = Some(parse_socket(&value()?, "--control")?),
            "--data" => parsed.data = PathBuf::from(value()?),
            "--documents" => parsed.documents = Some(PathBuf::from(value()?)),
            "--callback-url" => parsed.callback = Some(value()?),
            "--jwt-key" => parsed.jwt_key = Some(PathBuf::from(value()?)),
            "--jwt-secret-file" => parsed.jwt_secret_file = Some(PathBuf::from(value()?)),
            "--jwt-audience" => parsed.audience = value()?,
            "--app" => parsed.app = value()?,
            "--tls-cert" => parsed.tls_cert = Some(PathBuf::from(value()?)),
            "--tls-key" => parsed.tls_key = Some(PathBuf::from(value()?)),
            "--max-source-bytes" => parsed.max_source = parse_number(&value()?, "--max-source-bytes")?,
            "--max-connections" => parsed.max_connections = parse_number(&value()?, "--max-connections")?,
            "--max-rooms" => parsed.max_rooms = parse_number(&value()?, "--max-rooms")?,
            "--commit-ops" => parsed.commit_ops = parse_number(&value()?, "--commit-ops")?,
            "--commit-bytes" => parsed.commit_bytes = parse_number(&value()?, "--commit-bytes")?,
            "--commit-idle-secs" => parsed.commit_idle_ms = parse_number::<u64>(&value()?, "--commit-idle-secs")?.saturating_mul(1000),
            "--help" | "-h" => {
                println!(
                    "usage: pdfcraft-collab-server [--listen ADDR] [--health ADDR] [--control ADDR]\n\
                     \x20      [--documents DIR] [--data DIR] [--callback-url URL] [--max-source-bytes N]\n\
                     \x20      [--jwt-key FILE | --jwt-secret-file FILE] [--jwt-audience AUD] [--app ID]\n\
                     \x20      [--tls-cert FILE --tls-key FILE] [--max-connections N] [--max-rooms N]\n\
                     \x20      [--commit-ops N] [--commit-bytes N] [--commit-idle-secs N]\n\n\
                     --documents is the dev mode: one room per <fileId>.pdf, no cabinet.\n\
                     --jwt-key verifies RS256 tickets; --jwt-secret-file (or\n\
                     PDFCRAFT_COLLAB_JWT_SECRET) verifies HS256 tickets. Exactly one is required.\n\
                     The commit callback token is read from PDFCRAFT_COLLAB_CALLBACK_TOKEN.\n\
                     --tls-cert/--tls-key put TLS in front of the WebSocket listener."
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    if parsed.max_source == 0 {
        return Err("--max-source-bytes must be positive".to_owned());
    }
    if parsed.max_connections == 0 {
        return Err("--max-connections must be positive".to_owned());
    }
    if parsed.max_rooms == 0 {
        return Err("--max-rooms must be positive".to_owned());
    }
    Ok(parsed)
}

fn parse_socket(text: &str, flag: &str) -> Result<SocketAddr, String> {
    text.parse::<SocketAddr>().map_err(|_| format!("{flag} needs an address like 127.0.0.1:8787, got `{text}`"))
}

fn parse_number<T: std::str::FromStr>(text: &str, flag: &str) -> Result<T, String> {
    text.parse::<T>().map_err(|_| format!("{flag} needs a number, got `{text}`"))
}

#[cfg(test)]
mod tests {
    use super::{Auth, parse_args, resolve_auth};
    use std::path::Path;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn options_override_the_defaults() {
        let parsed =
            parse_args(args(&["--listen", "127.0.0.1:9000", "--jwt-audience", "cabinet", "--commit-ops", "10"]).into_iter()).expect("valid options");
        assert_eq!(parsed.listen.port(), 9000);
        assert_eq!(parsed.audience, "cabinet");
        assert_eq!(parsed.commit_ops, 10);
    }

    #[test]
    fn exactly_one_auth_scheme_is_required() {
        let key = Path::new("/tmp/cabinet-public.pem");
        let secret = Path::new("/tmp/cabinet-jwt-secret");
        let environment = "0123456789abcdef0123456789abcdef";
        assert!(resolve_auth(None, None, None).is_err(), "neither a key nor a secret must not start");
        assert!(resolve_auth(Some(key), Some(secret), None).is_err(), "a key and a secret file together are ambiguous");
        assert!(resolve_auth(Some(key), None, Some(environment)).is_err(), "a key and an environment secret together are ambiguous");
        assert!(resolve_auth(None, Some(secret), Some(environment)).is_err(), "two secrets are ambiguous");
        assert!(resolve_auth(None, None, Some("   ")).is_err(), "an empty environment secret is not a secret");
        assert!(matches!(resolve_auth(Some(key), None, None), Ok(Auth::Rsa(_))));
        assert!(matches!(resolve_auth(None, None, Some(environment)), Ok(Auth::Shared(_))));
    }

    #[test]
    fn a_secret_file_is_read_without_its_trailing_newline() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("pdfcraft-daemon-jwt-secret-{}", std::process::id()));
        std::fs::write(&path, "0123456789abcdef0123456789abcdef\n")?;
        match resolve_auth(None, Some(path.as_path()), None)? {
            Auth::Shared(secret) => assert_eq!(secret, b"0123456789abcdef0123456789abcdef"),
            Auth::Rsa(_) => return Err("a secret file must select HS256".into()),
        }
        std::fs::remove_file(&path)?;
        Ok(())
    }

    #[test]
    fn a_callback_url_the_client_cannot_use_is_refused() {
        for url in ["https://cabinet/commit", "http://cabinet/a b", "ftp://cabinet/commit", "http:///commit"] {
            assert!(super::validate_callback(url).is_err(), "{url:?} must not be accepted");
        }
        assert!(super::validate_callback("http://127.0.0.1:8788/commit").is_ok());
    }

    #[test]
    fn an_invalid_option_is_refused() {
        assert!(parse_args(args(&["--listen", "not-an-address"]).into_iter()).is_err());
        assert!(parse_args(args(&["--max-rooms", "zero"]).into_iter()).is_err());
        assert!(parse_args(args(&["--unknown"]).into_iter()).is_err());
    }
}
