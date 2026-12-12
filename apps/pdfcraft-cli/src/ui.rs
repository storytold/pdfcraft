//! The client of a running app's control channel (`pdfcraft --control <PORT>`).
//!
//! The port comes from the user's own flag and the token from `--control-token` or a token file
//! (`--control-token-file`, which the framework refuses when group or others can read it). No
//! file names the port, so a file planted by another user cannot send the token anywhere else.

use craft::automation::args::{EnvNames, FlagNames, control_port};
use craft::automation::client::ControlClient;
use craft::automation::security::client_token;

use super::options::{UI_OPTIONS, positional, validate_options, value_of_flag};
use super::{CliError, stdout_line};

/// One request to a running app's control channel (`pdfcraft --control PORT`).
pub(crate) fn ui(args: &[String]) -> Result<(), CliError> {
    validate_options("ui", args, UI_OPTIONS)?;
    let option = |name| value_of_flag("ui", args, UI_OPTIONS, name);
    let timeout = option("--timeout")?
        .map(|s| s.parse::<std::num::NonZeroU32>().map_err(|_| "ui: --timeout needs a positive whole number of seconds"))
        .transpose()?;
    let port = option("--control")?.ok_or("ui: missing --control PORT (start the app with `pdfcraft --control PORT`)")?;
    let port = control_port(port).map_err(|e| format!("ui: --control {port}: {e}"))?;
    let env = EnvNames::for_app("PDFCRAFT");
    let env_token = std::env::var(&env.token).ok().filter(|v| !v.trim().is_empty());
    let env_file = std::env::var_os(&env.token_file).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
    // A flag wins over its variable, as for the app's own options.
    let token_flag = option("--control-token")?;
    let file_flag = option("--control-token-file")?.map(std::path::PathBuf::from);
    let token_file_given = file_flag.clone().or_else(|| if token_flag.is_some() { None } else { env_file });
    let supplied = token_flag.map(str::to_string).or_else(|| if token_file_given.is_some() { None } else { env_token });
    let token = client_token(supplied.as_deref(), token_file_given.as_deref(), &FlagNames::default(), &env).map_err(|e| format!("ui: {e}"))?;

    let pos = positional(args, UI_OPTIONS);
    let method =
        *pos.first().ok_or("ui: missing method (state, inspect, click, move, release, type, key, command, commands, set, open, screenshot, …)")?;
    let method = if method.starts_with("ui.") { method.to_string() } else { format!("ui.{method}") };
    let mut params = serde_json::Map::new();
    for kv in pos.iter().skip(1) {
        let (k, v) = kv.split_once('=').ok_or(format!("ui: expected key=value, got {kv:?}"))?;
        params.insert(k.to_string(), serde_json::from_str(v).unwrap_or_else(|_| serde_json::Value::String(v.to_string())));
    }

    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut client = ControlClient::connect(addr, &token).map_err(|e| format!("can't reach the app on port {port}: {e} (is it still running?)"))?;
    let call = move || client.call(&method, serde_json::Value::Object(params));
    // The shared client owns the socket and its normal read deadline. With a shorter
    // budget this one-shot CLI can exit while the app is still waiting for its frame.
    let mut result = if let Some(seconds) = timeout {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .spawn(move || {
                let _ = send.send(call());
            })
            .map_err(|e| format!("ui: could not start the request: {e}"))?;
        let wait = std::time::Duration::from_secs(u64::from(seconds.get()));
        receive.recv_timeout(wait).map_err(|e| match e {
            std::sync::mpsc::RecvTimeoutError::Timeout => {
                format!("ui: no reply within {seconds} s; the window may be covered and the request may still apply")
            }
            std::sync::mpsc::RecvTimeoutError::Disconnected => "ui: the request ended without a reply".to_string(),
        })??
    } else {
        call()?
    };
    if let (Some(out), Some(data)) = (option("--out")?, result.get("base64").and_then(|d| d.as_str())) {
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
        std::fs::write(out, png).map_err(|e| format!("{out}: {e}"))?;
        result["base64"] = serde_json::json!(format!("written to {out}"));
    }
    stdout_line(format_args!("{}", serde_json::to_string_pretty(&result).unwrap_or_default()))?;
    Ok(())
}
