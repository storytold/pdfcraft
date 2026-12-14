//! The two plain-HTTP endpoints: the health/metrics probe and the cabinet's control plane.
//!
//! Both are one-request, one-answer servers over the same bounded reader
//! ([`crate::http`]). The health endpoint answers `/health` and `/metrics` and nothing else. The
//! control plane creates a room, resolves a `409` and revokes a session; every request carries
//! the cabinet's ticket in its body, the ticket must name the same file as the path, and only an
//! owner or editor ticket may use it. A request's body is bound before it is read.

use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;

use base64::Engine as _;
use pdfcraft_collab_adapter::{AdapterError, SaveAnswer, Seed};
use serde_json::{Value, json};

use crate::auth::{Role, Session, Verifier};
use crate::daemon::{Daemon, Status};
use crate::http::{Request, Response, read_request};

/// The largest control-plane body: the base64 of the source bound plus the envelope. The daemon
/// refuses a body over it before reading, so a hostile length cannot make it allocate more.
fn max_control_body(source_bytes: usize) -> usize {
    source_bytes.saturating_mul(4).saturating_div(3).saturating_add(64 * 1024)
}

/// Start the health/metrics listener. It reads one request per connection and answers it.
pub fn spawn_health(addr: SocketAddr, daemon: Arc<Mutex<Daemon>>) -> Result<SocketAddr, String> {
    let listener = TcpListener::bind(addr).map_err(|error| format!("could not listen for health on {addr}: {error}"))?;
    let bound = listener.local_addr().map_err(|error| format!("the health listener has no address: {error}"))?;
    thread::Builder::new()
        .name("pdfcraft-collab-health".to_owned())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let Ok(request) = read_request(&mut stream, 8 * 1024) else { continue };
                let _ = health(&daemon, &request).write(&mut stream);
            }
        })
        .map_err(|error| format!("could not start the health listener: {error}"))?;
    Ok(bound)
}

/// Start the cabinet's control-plane listener.
pub fn spawn_control(addr: SocketAddr, daemon: Arc<Mutex<Daemon>>, verifier: Arc<Verifier>, max_source_bytes: usize) -> Result<SocketAddr, String> {
    let listener = TcpListener::bind(addr).map_err(|error| format!("could not listen for the control plane on {addr}: {error}"))?;
    let bound = listener.local_addr().map_err(|error| format!("the control listener has no address: {error}"))?;
    let control = Control { daemon, verifier, max_source_bytes };
    thread::Builder::new()
        .name("pdfcraft-collab-control".to_owned())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let response = match read_request(&mut stream, max_control_body(control.max_source_bytes)) {
                    Ok(request) => control.handle(&request),
                    Err(error) if error.0.contains("over the") => Response::json(413, &json!({"code": "too_large"})),
                    Err(_) => Response::json(400, &json!({"code": "bad_request"})),
                };
                let _ = response.write(&mut stream);
            }
        })
        .map_err(|error| format!("could not start the control listener: {error}"))?;
    Ok(bound)
}

fn health(daemon: &Arc<Mutex<Daemon>>, request: &Request) -> Response {
    if request.method != "GET" {
        return Response::json(405, &json!({"code": "method_not_allowed"}));
    }
    let Ok(daemon) = daemon.lock() else { return Response::json(503, &json!({"ok": false, "code": "unavailable"})) };
    let status = daemon.status();
    match request.path.as_str() {
        "/health" => Response::json(200, &health_body(&status)),
        "/metrics" => Response::text(200, metrics_body(&status)),
        _ => Response::json(404, &json!({"code": "not_found"})),
    }
}

fn health_body(status: &Status) -> Value {
    let poisoned = status.poisoned();
    let conflict = status.conflict();
    let errors: Vec<&str> = status.rooms.iter().filter(|room| room.error.is_some()).map(|room| room.file.as_str()).collect();
    json!({
        "ok": poisoned.is_empty() && errors.is_empty(),
        "rooms": status.rooms.len(),
        "clients": status.clients,
        "poisoned": poisoned,
        "conflict": conflict,
        "errors": errors,
        "uptime_ms": status.uptime_ms,
    })
}

fn metrics_body(status: &Status) -> String {
    let mut body = format!(
        "pdfcraft_collab_rooms {}\npdfcraft_collab_clients {}\npdfcraft_collab_forced_commits_total {}\npdfcraft_collab_publication_retries_total {}\npdfcraft_collab_errors_total {}\npdfcraft_collab_uptime_ms {}\n",
        status.rooms.len(),
        status.clients,
        status.forced_commits,
        status.publication_retries,
        status.errors,
        status.uptime_ms
    );
    for room in &status.rooms {
        body.push_str(&format!(
            "pdfcraft_collab_room_version{{room=\"{}\"}} {}\npdfcraft_collab_room_epoch{{room=\"{}\"}} {}\npdfcraft_collab_room_peers{{room=\"{}\"}} {}\n",
            room.file, room.version, room.file, room.epoch, room.file, room.peers
        ));
        if room.conflict {
            body.push_str(&format!("pdfcraft_collab_room_conflict{{room=\"{}\"}} 1\n", room.file));
        }
        if room.poisoned.is_some() {
            body.push_str(&format!("pdfcraft_collab_room_read_only{{room=\"{}\"}} 1\n", room.file));
        }
        if room.pending {
            body.push_str(&format!("pdfcraft_collab_room_pending{{room=\"{}\"}} 1\n", room.file));
        }
    }
    body
}

struct Control {
    daemon: Arc<Mutex<Daemon>>,
    verifier: Arc<Verifier>,
    max_source_bytes: usize,
}

impl Control {
    fn handle(&self, request: &Request) -> Response {
        if request.method != "POST" {
            return Response::json(405, &json!({"code": "method_not_allowed"}));
        }
        let Ok(body) = serde_json::from_slice::<Value>(&request.body) else { return Response::json(400, &json!({"code": "bad_json"})) };
        let Some(token) = body.get("jwt").and_then(Value::as_str) else { return Response::json(401, &json!({"code": "unauthorized"})) };
        let Ok(session) = self.verifier.verify(token) else { return Response::json(401, &json!({"code": "unauthorized"})) };
        let segments: Vec<&str> = request.path.trim_start_matches('/').split('/').filter(|segment| !segment.is_empty()).collect();
        match segments.as_slice() {
            ["v1", "sessions"] => self.create(&session, &body),
            ["v1", "sessions", file, "resolve"] => self.resolve(&session, file, &body),
            ["v1", "sessions", file, "revoke"] => self.revoke(&session, file, &body),
            _ => Response::json(404, &json!({"code": "not_found"})),
        }
    }

    fn create(&self, session: &Session, body: &Value) -> Response {
        if !may_open(session) {
            return Response::json(403, &json!({"code": "forbidden"}));
        }
        let Some(file) = body.get("fileId").and_then(Value::as_str) else { return Response::json(400, &json!({"code": "missing_file"})) };
        if !session.binds(file) {
            return Response::json(403, &json!({"code": "wrong_file"}));
        }
        if body.get("url").is_some() {
            // A URL source is only fetched when an allowlist names its host; this build has no
            // allowlist, so the cabinet is asked for the bytes inline (INTEGRATION.md §6).
            return Response::json(403, &json!({"code": "url_not_fetchable", "message": "send the bytes inline"}));
        }
        let Some(encoded) = body.get("bytes").and_then(Value::as_str) else { return Response::json(400, &json!({"code": "missing_bytes"})) };
        if encoded.len() > self.max_source_bytes.saturating_mul(4).saturating_div(3).saturating_add(4) {
            return Response::json(413, &json!({"code": "too_large"}));
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else { return Response::json(400, &json!({"code": "bad_bytes"})) };
        if bytes.len() > self.max_source_bytes {
            return Response::json(413, &json!({"code": "too_large"}));
        }
        let etag = body.get("etag").and_then(Value::as_str).map(str::to_owned);
        let cabinet_version = body.get("cabinetVersion").and_then(Value::as_u64);
        let Ok(mut daemon) = self.daemon.lock() else { return Response::json(503, &json!({"code": "unavailable"})) };
        match daemon.create(file, Seed { bytes, etag, cabinet_version }) {
            Ok(created) => Response::json(
                200,
                &json!({
                    "fileId": file,
                    "created": created.created,
                    "version": created.version,
                    "epoch": created.epoch,
                    "etag": created.etag,
                }),
            ),
            Err(error) => room_error(error),
        }
    }

    fn resolve(&self, session: &Session, file: &str, body: &Value) -> Response {
        if !may_open(session) {
            return Response::json(403, &json!({"code": "forbidden"}));
        }
        if !session.binds(file) {
            return Response::json(403, &json!({"code": "wrong_file"}));
        }
        let Some(etag) = body.get("etag").and_then(Value::as_str) else { return Response::json(400, &json!({"code": "missing_etag"})) };
        let Some(version) = body.get("version").and_then(Value::as_u64) else { return Response::json(400, &json!({"code": "missing_version"})) };
        let Ok(mut daemon) = self.daemon.lock() else { return Response::json(503, &json!({"code": "unavailable"})) };
        if daemon.room(file).is_none() {
            return Response::json(404, &json!({"code": "not_found"}));
        }
        let now = daemon.elapsed_ms();
        match daemon.resolve(file, etag, version, now) {
            Ok(answer) => Response::json(200, &json!({"published": publication(&answer)})),
            Err(error) => room_error(error),
        }
    }

    fn revoke(&self, session: &Session, file: &str, body: &Value) -> Response {
        if !may_open(session) {
            return Response::json(403, &json!({"code": "forbidden"}));
        }
        if !session.binds(file) {
            return Response::json(403, &json!({"code": "wrong_file"}));
        }
        let Some(session_id) = body.get("sessionId").and_then(Value::as_str) else { return Response::json(400, &json!({"code": "missing_session"})) };
        let Ok(mut daemon) = self.daemon.lock() else { return Response::json(503, &json!({"code": "unavailable"})) };
        daemon.revoke(file, session_id);
        Response::json(200, &json!({"revoked": true}))
    }
}

fn may_open(session: &Session) -> bool {
    matches!(session.role, Role::Owner | Role::Editor)
}

fn publication(answer: &SaveAnswer) -> Value {
    match answer {
        SaveAnswer::Committed(committed) => json!({"status": "committed", "version": committed.version, "etag": committed.etag}),
        SaveAnswer::Refused(error) => json!({"status": "refused", "kind": refusal_kind(error), "message": error.to_string()}),
        SaveAnswer::Pending => json!({"status": "pending"}),
        SaveAnswer::Idle => json!({"status": "idle"}),
    }
}

fn refusal_kind(error: &AdapterError) -> &'static str {
    match error {
        AdapterError::Forbidden | AdapterError::ReadOnly => "forbidden",
        AdapterError::Conflict(_) => "conflict",
        AdapterError::Unsupported(_) => "unsupported",
        AdapterError::Missing(_) | AdapterError::Type(_) | AdapterError::Invalid(_) | AdapterError::OverBound { .. } => "invalid",
        AdapterError::Refused(_) => "refused",
        AdapterError::Open(_) | AdapterError::Encrypted => "unavailable",
        AdapterError::Pending => "pending",
        AdapterError::Live(_) => "live",
    }
}

fn room_error(error: AdapterError) -> Response {
    match error {
        AdapterError::Conflict(message) => Response::json(409, &json!({"code": "conflict", "message": message})),
        AdapterError::Live(message) if message.contains("already holds") => {
            Response::json(429, &json!({"code": "too_many_rooms", "message": message}))
        }
        AdapterError::Invalid(message) | AdapterError::Open(message) | AdapterError::Refused(message) => {
            Response::json(400, &json!({"code": "invalid", "message": message}))
        }
        AdapterError::Encrypted => Response::json(400, &json!({"code": "encrypted"})),
        other => Response::json(500, &json!({"code": "internal", "message": other.to_string()})),
    }
}

#[cfg(test)]
mod tests {
    use super::max_control_body;

    #[test]
    fn the_control_body_bound_covers_the_base64_of_the_source() {
        assert!(max_control_body(3) > 4, "the envelope is always over the encoded body");
        assert!(max_control_body(0) >= 64 * 1024);
    }
}
