use std::collections::HashSet;
use std::path::{Path, PathBuf};

use pdfcraft_engine::{HEADER_FOOTER_MAX_BYTES, HEADER_FOOTER_MAX_FILES, HeaderFooterBatchError, check_header_footer_batch};
use serde_json::{Value, json};

use super::bates::{check_unique_outputs, publish_new};
use super::documents::parse_header_footer_settings;
use super::error::{Result, ToolError, failed};
use super::file_access;
use super::json::Args;
use super::paths::{lexical, read_input, write_atomic};
use super::{Arc, Automation};

fn normalized_identity(path: &Path) -> PathBuf {
    let resolved = if let Ok(canon) = path.canonicalize() {
        canon
    } else if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if let Ok(canon_parent) = parent.canonicalize() {
            canon_parent.join(name)
        } else {
            let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
            lexical(&abs).unwrap_or(abs)
        }
    } else {
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        lexical(&abs).unwrap_or(abs)
    };
    #[cfg(any(windows, target_os = "macos"))]
    {
        PathBuf::from(resolved.to_string_lossy().to_lowercase())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        resolved
    }
}

impl Automation {
    pub(crate) fn doc_header_footer_multi(&mut self, args: &Args) -> Result<Value> {
        let files = args.0.get("files").and_then(Value::as_array).ok_or_else(|| ToolError::InvalidArgs("files must be an array".into()))?;
        let settings = parse_header_footer_settings(args)?;
        if let Err(err) = check_header_footer_batch(&settings, files.len()) {
            let msg = match err {
                HeaderFooterBatchError::Count => format!("files must contain 1 to {HEADER_FOOTER_MAX_FILES} entries"),
                HeaderFooterBatchError::EmptyText => "enter text in at least one header or footer box".into(),
                HeaderFooterBatchError::Undrawable(ch) => {
                    format!("header or footer text contains {ch:?}, which the chosen font cannot draw")
                }
            };
            return Err(ToolError::InvalidArgs(msg));
        }

        let overwrite = args.opt_bool("overwrite")?.unwrap_or(false);
        let dry_run = args.opt_bool("dry_run")?.unwrap_or(false);
        let replace = args.opt_bool("replace")?.unwrap_or(false);
        let requested_pages = match args.opt_ints("pages")? {
            Some(list) if list.is_empty() => return Err(ToolError::InvalidArgs("pages must not be empty".into())),
            Some(list) => {
                let mut seen = HashSet::with_capacity(list.len());
                let mut out = Vec::with_capacity(list.len());
                for p in list {
                    let p = usize::try_from(p)
                        .ok()
                        .filter(|&v| v >= 1)
                        .ok_or_else(|| ToolError::InvalidArgs("pages must be positive integers".into()))?;
                    if seen.insert(p - 1) {
                        out.push(p - 1);
                    }
                }
                Some(out)
            }
            None => None,
        };

        let mut sources = Vec::with_capacity(files.len());
        let mut targets = Vec::with_capacity(files.len());
        let mut passwords = Vec::with_capacity(files.len());
        for entry in files {
            let obj = entry.as_object().ok_or_else(|| ToolError::InvalidArgs("each file entry must be an object".into()))?;
            for key in obj.keys() {
                if !matches!(key.as_str(), "input" | "output" | "password") {
                    return Err(ToolError::InvalidArgs(format!("unknown file entry argument: {key}")));
                }
            }
            let input = obj
                .get("input")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ToolError::InvalidArgs("each file needs a non-empty input path".into()))?;
            let output = obj
                .get("output")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ToolError::InvalidArgs("each file needs a non-empty output path".into()))?;
            let password = match obj.get("password") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => return Err(ToolError::InvalidArgs("file entry password must be a string".into())),
            };
            let source = self.resolve_for(input, file_access::Access::Read, true)?;
            let target = self.resolve(output, true)?;
            let target = if target.is_relative() { std::path::absolute(&target).map_err(failed)? } else { target };
            sources.push((input.to_string(), source));
            targets.push((output.to_string(), target));
            passwords.push(password);
        }
        let eligible_targets: Vec<(String, PathBuf)> = targets.iter().filter(|(_, p)| p.parent().is_some_and(Path::is_dir)).cloned().collect();
        check_unique_outputs(&eligible_targets, dry_run)?;
        let source_ids: Vec<PathBuf> = sources.iter().map(|(_, src)| normalized_identity(src)).collect();
        for (i, (output_name, target)) in targets.iter().enumerate() {
            let target_id = normalized_identity(target);
            if let Some((j, (input_name, _))) = sources.iter().enumerate().find(|(j, _)| *j != i && source_ids[*j] == target_id) {
                let _ = j;
                return Err(failed(format!("output {output_name} would overwrite another entry's input ({input_name})")));
            }
        }

        let mut results = Vec::with_capacity(files.len());
        let mut input_bytes = 0u64;
        let mut output_bytes = 0u64;

        for (index, ((input_name, input_path), (output_name, output_path))) in sources.iter().zip(&targets).enumerate() {
            if !overwrite && output_path.exists() {
                results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": format!("output already exists; refusing to replace it: {output_name}")}));
                continue;
            }
            let Some(parent) = output_path.parent() else {
                results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": format!("output has no parent directory: {output_name}")}));
                continue;
            };
            if !parent.is_dir() {
                results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": format!("output directory does not exist: {}", parent.display())}));
                continue;
            }
            let meta = match std::fs::metadata(input_path) {
                Ok(meta) => meta,
                Err(error) => {
                    results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": error.to_string()}));
                    continue;
                }
            };
            if !meta.is_file() {
                results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": format!("input is not a regular file: {input_name}")}));
                continue;
            }
            let size = meta.len();
            let Some(next_in) = input_bytes.checked_add(size).filter(|total| *total <= HEADER_FOOTER_MAX_BYTES) else {
                results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": "combined input exceeds the 512 MiB safety limit"}));
                continue;
            };
            let source_bytes = match read_input(input_path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": error.to_string()}));
                    continue;
                }
            };
            let actual_size = u64::try_from(source_bytes.len()).unwrap_or(u64::MAX);
            let Some(updated_in) = next_in.saturating_sub(size).checked_add(actual_size).filter(|total| *total <= HEADER_FOOTER_MAX_BYTES) else {
                results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": "combined input exceeds the 512 MiB safety limit"}));
                continue;
            };
            input_bytes = updated_in;

            let display_name = input_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let password = passwords.get(index).and_then(Option::as_deref);
            let id = match self.session.open(display_name, Some(input_path.to_string_lossy().into_owned()), Arc::new(source_bytes), password) {
                Ok(id) => id,
                Err(error) => {
                    results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": error.to_string()}));
                    continue;
                }
            };
            let (is_signed, page_count) = match self.session.get(id) {
                Some(doc) => (doc.is_signed(), doc.info.pages.len()),
                None => {
                    self.session.close(id);
                    results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": "opened document disappeared"}));
                    continue;
                }
            };
            if is_signed {
                self.session.close(id);
                results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": "document is signed; updating it would break the signature"}));
                continue;
            }
            if page_count == 0 {
                self.session.close(id);
                results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": "document has no pages"}));
                continue;
            }
            let pages: Vec<usize> = match &requested_pages {
                Some(req) => {
                    if let Some(&bad) = req.iter().find(|&&p| p >= page_count) {
                        self.session.close(id);
                        results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": format!("page {} is out of range (document has {page_count} pages)", bad + 1)}));
                        continue;
                    }
                    req.clone()
                }
                None => (0..page_count).collect(),
            };

            if dry_run {
                self.session.close(id);
                results.push(json!({"input": input_name, "output": output_name, "status": "ok", "pages": pages.len()}));
                continue;
            }

            let marked_pages = pages.len();
            let saved = self.session.add_header_footer(id, pages, settings.clone(), replace).and_then(|()| self.session.save_full_bytes(id));
            self.session.close(id);

            let bytes = match saved {
                Ok(bytes) => bytes,
                Err(error) => {
                    results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": error.to_string()}));
                    continue;
                }
            };
            let Some(next_out) =
                output_bytes.checked_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX)).filter(|total| *total <= HEADER_FOOTER_MAX_BYTES)
            else {
                results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": "combined output exceeds the 512 MiB safety limit"}));
                continue;
            };
            output_bytes = next_out;

            let written = if overwrite { write_atomic(output_path, &bytes) } else { publish_new(output_path, &bytes) };
            match written {
                Ok(()) => results.push(json!({"input": input_name, "output": output_name, "status": "ok", "pages": marked_pages})),
                Err(error) => results.push(json!({"input": input_name, "output": output_name, "status": "error", "error": error.to_string()})),
            }
        }

        let completed = results.iter().filter(|r| r["status"] == "ok").count();
        let failed_count = results.len().saturating_sub(completed);
        Ok(json!({
            "dry_run": dry_run,
            "overwrite": overwrite,
            "completed": completed,
            "failed": failed_count,
            "files": results,
        }))
    }
}
