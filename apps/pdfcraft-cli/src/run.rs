#[cfg(feature = "mcp")]
use super::options::MCP_OPTIONS;
use super::options::{RUN_OPTIONS, flag, positional, validate_options};
#[cfg(feature = "mcp")]
use super::{Arc, Path, Write, automation_args};
use super::{CliError, stdout_line};

// ---- automation --------------------------------------------------------------------------------

pub(crate) fn automation(args: &[String]) -> Result<pdfcraft_automation::Automation, String> {
    let a = pdfcraft_automation::Automation::new();
    match flag(args, "--root") {
        Some(root) => a.with_root(root).map_err(|e| format!("--root {root}: {e}")),
        None => Ok(a),
    }
}

pub(crate) fn tools() -> Result<(), CliError> {
    let list: Vec<serde_json::Value> = pdfcraft_automation::tools()
        .iter()
        .map(|t| serde_json::json!({ "name": t.name, "description": t.description, "read_only": t.read_only, "command": t.command, "input_schema": t.input_schema }))
        .collect();
    stdout_line(format_args!("{}", serde_json::to_string_pretty(&list).unwrap_or_default()))?;
    Ok(())
}

/// Print a tool's result: JSON as JSON; images go to `--out` (or are summarised). The image is
/// written like a tool's own output, so `--root` confines it too.
pub(crate) fn print_output(
    auto: &pdfcraft_automation::Automation,
    content: Vec<pdfcraft_automation::Content>,
    out: Option<&str>,
) -> Result<(), CliError> {
    for c in content {
        match c {
            pdfcraft_automation::Content::Json(v) => stdout_line(format_args!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()))?,
            pdfcraft_automation::Content::Png { data, width, height } => match out {
                Some(path) => {
                    let written = auto.write_output(path, &data).map_err(|e| e.to_string())?;
                    stdout_line(format_args!("{}", serde_json::json!({ "image": written.to_string_lossy(), "width": width, "height": height })))?;
                }
                None => stdout_line(format_args!("{}", png_summary(&data, width, height)))?,
            },
        }
    }
    Ok(())
}

/// What a PNG result is reported as when it isn't written to a file.
fn png_summary(data: &[u8], width: u32, height: u32) -> serde_json::Value {
    serde_json::json!({ "image": "png", "width": width, "height": height, "bytes": data.len(), "hint": "pass --out file.png to save it" })
}

/// A tool's result as JSON values, for the `--report` of a script. Same content as
/// [`print_output`], collected instead of printed.
fn output_values(
    auto: &pdfcraft_automation::Automation,
    content: Vec<pdfcraft_automation::Content>,
    out: Option<&str>,
) -> Result<Vec<serde_json::Value>, String> {
    let mut values = Vec::new();
    for c in content {
        values.push(match c {
            pdfcraft_automation::Content::Json(v) => v,
            pdfcraft_automation::Content::Png { data, width, height } => match out {
                Some(path) => {
                    let written = auto.write_output(path, &data).map_err(|e| e.to_string())?;
                    serde_json::json!({ "image": written.to_string_lossy(), "width": width, "height": height })
                }
                None => png_summary(&data, width, height),
            },
        });
    }
    Ok(values)
}

/// Run a script and print one JSON document: per step its number, tool and `ok`/`error`/`skipped`
/// with the result or the message and separate partial result data if available. The first failing step ends the run, as without `--report`;
/// the steps after it are listed as skipped and the exit status is the same.
fn run_script_report(auto: &mut pdfcraft_automation::Automation, steps: &[serde_json::Value]) -> Result<(), CliError> {
    let mut report = Vec::with_capacity(steps.len());
    let mut failure: Option<String> = None;
    for (i, step) in steps.iter().enumerate() {
        let n = i + 1;
        let tool = step["tool"].as_str();
        if failure.is_some() {
            report.push(serde_json::json!({ "step": n, "tool": tool, "status": "skipped" }));
            continue;
        }
        let outcome = match tool {
            None => Err((format!("step {n}: missing \"tool\""), None)),
            Some(t) => match auto.call(t, &step["args"]) {
                Ok(content) => output_values(auto, content, step["out"].as_str()).map_err(|e| (format!("step {n} ({t}): {e}"), None)),
                Err(e) => Err((format!("step {n} ({t}): {e}"), e.partial_result().cloned())),
            },
        };
        match outcome {
            Ok(result) => report.push(serde_json::json!({ "step": n, "tool": tool, "status": "ok", "result": result })),
            Err((message, partial)) => {
                report.push(report_failure(n, tool, &message, partial));
                failure = Some(message);
            }
        }
    }
    let document = serde_json::json!({ "ok": failure.is_none(), "steps": report });
    terminal_output(failure, || stdout_line(format_args!("{}", serde_json::to_string_pretty(&document).unwrap_or_default())))
}

/// A failed tool remains failed even when the result channel cannot receive its output.
pub(super) fn terminal_output(failure: Option<String>, write: impl FnOnce() -> Result<(), CliError>) -> Result<(), CliError> {
    let output = write();
    match failure {
        Some(message) => Err(CliError::Message(message)),
        None => output,
    }
}

fn report_failure(step: usize, tool: Option<&str>, message: &str, partial: Option<serde_json::Value>) -> serde_json::Value {
    let mut entry = serde_json::json!({ "step": step, "tool": tool, "status": "error", "error": message });
    if let Some(partial) = partial {
        entry["partial_result"] = partial;
    }
    entry
}

#[cfg(test)]
#[test]
fn script_report_keeps_partial_data_out_of_the_error_field() {
    let result = serde_json::json!({"findings":[{"covered_text":"example document content"}]});
    let failure = pdfcraft_automation::ToolError::FailedWithPartial { message: "incomplete audit".into(), result: result.clone() };
    let entry = report_failure(2, Some("doc_audit_redactions"), &failure.to_string(), failure.partial_result().cloned());
    assert_eq!(entry["status"], "error");
    assert_eq!(entry["error"], "incomplete audit");
    assert_eq!(entry["partial_result"], result);
}

#[cfg(test)]
#[test]
fn terminal_output_keeps_tool_failure_when_writer_fails() {
    let closed = || Err(CliError::Stdout(std::io::ErrorKind::BrokenPipe.into()));
    for message in ["incomplete audit", "step 2 (doc_audit_redactions): incomplete audit"] {
        assert!(matches!(terminal_output(Some(message.into()), closed), Err(CliError::Message(reason)) if reason == message));
        let calls = std::cell::Cell::new(0);
        let counted = || {
            calls.set(calls.get() + 1);
            Ok(())
        };
        assert!(matches!(terminal_output(Some(message.into()), counted), Err(CliError::Message(reason)) if reason == message));
        assert_eq!(calls.get(), 1);
    }
    assert!(matches!(terminal_output(None, closed), Err(CliError::Stdout(error)) if error.kind() == std::io::ErrorKind::BrokenPipe));
}

fn run_tool(auto: &mut pdfcraft_automation::Automation, tool: &str, args: &serde_json::Value, out: Option<&str>) -> Result<(), CliError> {
    match auto.call(tool, args) {
        Ok(content) => print_output(auto, content, out),
        Err(error) => terminal_output(Some(error.to_string()), || {
            if let Some(partial) = error.partial_result() {
                stdout_line(format_args!("{}", serde_json::to_string_pretty(partial).unwrap_or_default()))?;
            }
            Ok(())
        }),
    }
}

pub(crate) fn run(args: &[String]) -> Result<(), CliError> {
    validate_options("run", args, RUN_OPTIONS)?;
    let report = args.iter().any(|a| a == "--report");
    if report && flag(args, "--script").is_none() {
        return Err("run: --report needs --script".to_string().into());
    }
    let mut auto = automation(args)?;
    if let Some(script) = flag(args, "--script") {
        let text = std::fs::read_to_string(script).map_err(|e| format!("{script}: {e}"))?;
        let steps: Vec<serde_json::Value> = serde_json::from_str(&text).map_err(|e| format!("{script}: {e}"))?;
        if report {
            return run_script_report(&mut auto, &steps);
        }
        for (i, step) in steps.iter().enumerate() {
            let tool = step["tool"].as_str().ok_or(format!("step {}: missing \"tool\"", i + 1))?;
            run_tool(&mut auto, tool, &step["args"], step["out"].as_str()).map_err(|e| match e {
                CliError::Message(message) => CliError::Message(format!("step {} ({tool}): {message}", i + 1)),
                stdout => stdout,
            })?;
        }
        return Ok(());
    }
    let tool = *positional(args, RUN_OPTIONS).first().ok_or("run: missing tool name (see `pdfcraft-cli tools`)")?;
    let mut obj = serde_json::Map::new();
    for kv in positional(args, RUN_OPTIONS).iter().skip(1) {
        let (k, v) = kv.split_once('=').ok_or(format!("run: expected key=value, got {kv:?}"))?;
        let value = serde_json::from_str(v).unwrap_or_else(|_| serde_json::Value::String(v.to_string()));
        obj.insert(k.to_string(), value);
    }
    run_tool(&mut auto, tool, &serde_json::Value::Object(obj), flag(args, "--out"))
}

/// The automation roots a command was given, opened, and the folders as given.
#[cfg(feature = "mcp")]
pub(crate) struct GivenRoots {
    pub roots: Option<Arc<pdfcraft_automation::file_access::AutomationRoots>>,
    pub read: Option<std::path::PathBuf>,
    pub write: Option<std::path::PathBuf>,
}

/// Take `--automation-read-root` / `--automation-write-root` (each `--flag DIR` or `--flag=DIR`,
/// once) out of `args`, and open the roots, which must be existing folders. Returns the arguments
/// that are left. A malformed root flag is an error, never a root silently left out.
#[cfg(feature = "mcp")]
fn automation_roots(command: &str, args: &[String]) -> Result<(GivenRoots, Vec<String>), String> {
    let mut found = automation_args::AutomationArgs::new(None, None);
    let mut left = Vec::new();
    let mut it = args.iter().cloned();
    while let Some(arg) = it.next() {
        if !found.consume(&arg, &mut it).map_err(|e| format!("{command}: {e}"))? {
            left.push(arg);
        }
    }
    let roots = pdfcraft_automation::file_access::AutomationRoots::new(found.read_root.as_deref(), found.write_root.as_deref())
        .map_err(|e| format!("{command}: {e}"))?;
    Ok((GivenRoots { roots, read: found.read_root, write: found.write_root }, left))
}

#[cfg(feature = "mcp")]
pub(crate) fn mcp(args: &[String]) -> Result<(), CliError> {
    let (given, args) = automation_roots("mcp", args)?;
    let args = args.as_slice();
    validate_options("mcp", args, MCP_OPTIONS)?;
    let compact = args.iter().any(|a| a == "--compact");
    // `value_of_flag` refuses `--when-closed` given without a value.
    let when_closed = match super::options::value_of_flag("mcp", args, MCP_OPTIONS, "--when-closed")? {
        Some(name) => Some(
            craft::control::agents::WhenAppClosed::parse(name).ok_or(format!("mcp: --when-closed takes launch, headless or error, not {name:?}"))?,
        ),
        None => None,
    };
    let mut auto = automation(args)?;
    // Normal entry always uses the consent-aware router, including after consent is withdrawn.
    // Only explicit `--headless` retains the legacy standalone mode.
    let live_dir = if args.iter().any(|a| a == "--headless") { None } else { super::agents::settings_dir() };
    if let Some(dir) = live_dir {
        return mcp_live(dir, given, when_closed, flag(args, "--root").map(std::path::PathBuf::from), compact);
    }
    if !args.iter().any(|a| a == "--headless") && given.roots.is_none() && flag(args, "--root").is_none() {
        return Err("mcp: window automation is unavailable; configure automation read/write roots for a scoped session".to_string().into());
    }
    if let Some(roots) = given.roots {
        let show = |root: Option<&Path>| root.map_or_else(|| "none".to_string(), |r| r.display().to_string());
        let _ = writeln!(
            std::io::stderr().lock(),
            "pdfcraft-cli: files confined: read root {}, write root {}",
            show(roots.read_root()),
            show(roots.write_root())
        );
        auto = auto.with_automation_roots(Some(roots));
    }
    let mut server = pdfcraft_automation::mcp::McpServer::new(auto).with_compact(compact);
    let _ = writeln!(
        std::io::stderr().lock(),
        "pdfcraft-cli: MCP server on stdio (protocol {}{}); close stdin to stop",
        pdfcraft_automation::mcp::PROTOCOL_VERSIONS[0],
        if compact { ", compact tool list" } else { "" }
    );
    server.serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|e| CliError::Message(e.to_string()))
}

/// Plain `mcp` while agents may be let in: the open window while the person lets agents use
/// PdfCraft, otherwise a session without a window ([`super::agents`]).
#[cfg(feature = "mcp")]
fn mcp_live(
    dir: std::path::PathBuf,
    given: GivenRoots,
    when_closed: Option<craft::control::agents::WhenAppClosed>,
    root: Option<std::path::PathBuf>,
    compact: bool,
) -> Result<(), CliError> {
    use super::agents::{APP_EXE, LiveConfig, LiveSessions};
    let mut cfg = LiveConfig::new(dir);
    cfg.when_closed = when_closed;
    cfg.read_root = given.read;
    cfg.write_root = given.write;
    // With consent, the common root intersects the saved agent folders in the maker below.
    // Without consent it can supply the scope for a standalone document session.
    cfg.common_root = root.clone();
    cfg.launch = std::env::current_exe().ok().and_then(|exe| craft::control::agents::launcher(&exe, APP_EXE));
    let make = Box::new(move |roots| {
        let a = pdfcraft_automation::Automation::new();
        let a = match &root {
            Some(root) => a.with_root(root).map_err(|e| format!("--root {}: {e}", root.display()))?,
            None => a,
        };
        Ok(a.with_automation_roots(roots))
    });
    let mut server = pdfcraft_automation::mcp::McpServer::routed(LiveSessions::new(cfg, make)).with_compact(compact);
    let _ = writeln!(
        std::io::stderr().lock(),
        "pdfcraft-cli: MCP server on stdio (protocol {}{}); the open PdfCraft window while agents may use it (Preferences › AI Integrations › Let AI agents use this window; with the suite's AI-MCP flag, ArtCraft Launcher › Settings › AI agents), otherwise a session without a window; close stdin to stop",
        pdfcraft_automation::mcp::PROTOCOL_VERSIONS[0],
        if compact { ", compact tool list" } else { "" }
    );
    server.serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|e| CliError::Message(e.to_string()))
}
