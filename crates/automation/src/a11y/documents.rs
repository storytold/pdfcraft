use super::{Args, Automation, Result, ToolError, Value, child, failed, json, with_warnings, write_atomic};

impl Automation {
    pub(crate) fn doc_export_office(&self, a: &Args) -> Result<Value> {
        let path = self.resolve(a.str("path")?, true)?;
        let ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let format = pdfcraft_engine::compare::OfficeFormat::from_extension(&ext)
            .ok_or_else(|| ToolError::InvalidArgs(format!("unsupported extension {ext:?} (docx, pptx, html, rtf or md)")))?;
        let html_mode = a.opt_str("html_mode")?.unwrap_or("rich");
        let format = match (format, html_mode) {
            (pdfcraft_engine::compare::OfficeFormat::Html, "rich") => pdfcraft_engine::compare::OfficeFormat::Html,
            (pdfcraft_engine::compare::OfficeFormat::Html, "simple") => pdfcraft_engine::compare::OfficeFormat::HtmlSimple,
            (_, "rich") => format,
            (_, _) => return Err(ToolError::InvalidArgs("html_mode is only available for HTML exports (rich or simple)".into())),
        };
        let export = self.doc_to_copy(a)?.export_office_checked(format);
        write_atomic(&path, &export.bytes)?;
        // Text left out to keep a hostile page bounded is said, not silent (#3120).
        let truncated: Vec<usize> = export.truncated_pages.iter().map(|p| p.saturating_add(1)).collect();
        let mut out = json!({ "path": path.to_string_lossy(), "bytes": export.bytes.len(), "format": format.extension(),
            "truncated": !truncated.is_empty(), "truncated_pages": truncated });
        if !export.truncated_pages.is_empty() {
            use pdfcraft_engine::compare::{MAX_FORM_DEPTH, MAX_FORM_VISITS};
            out["warnings"] = json!([format!(
                "pictures past what one export may hold or decode, or forms nested more than {MAX_FORM_DEPTH} deep, or past the first {MAX_FORM_VISITS} forms of a page (forms the page draws itself count too), were left out on the pages in truncated_pages: their text and images are missing from the export, although the viewer may still show them"
            )]);
        }
        Ok(out)
    }

    fn pdfa_level(&self, a: &Args) -> Result<pdfcraft_engine::pdfa::Level> {
        let l = a.opt_str("level")?.unwrap_or("2b");
        pdfcraft_engine::pdfa::Level::from_id(l).ok_or_else(|| ToolError::InvalidArgs(format!("unknown PDF/A level {l:?} (2b or 3b)")))
    }

    pub(crate) fn pdfa_verify(&self, a: &Args) -> Result<Value> {
        let level = self.pdfa_level(a)?;
        let doc = self.doc(a)?;
        // A document that could not be read was not checked: an error, never `compliant`.
        let issues: Vec<Value> = doc
            .pdfa_verify(level)?
            .iter()
            .map(|i| json!({ "clause": i.clause, "message": i.message, "page": i.page.map(|p| p + 1), "fixable": i.fixable }))
            .collect();
        let d = doc.standards();
        Ok(json!({
            "level": level.label(),
            "compliant": issues.is_empty(),
            "issues": issues,
            "declared": { "pdfa": d.pdfa.map(|(p, c)| format!("PDF/A-{p}{}", c.to_lowercase())), "pdfua": d.pdfua, "output_intents": d.output_intents },
        }))
    }

    pub(crate) fn print_readiness(&self, a: &Args) -> Result<Value> {
        // A document that could not be read was not checked: an error, never a clean report.
        let report = self.doc(a)?.print_readiness()?;
        let findings: Vec<Value> =
            report.findings.iter().map(|f| json!({ "id": f.id, "severity": f.severity, "message": f.message, "page": f.page })).collect();
        let pages: Vec<Value> = report
            .pages
            .iter()
            .map(|p| {
                json!({
                    "page": p.page,
                    "media_mm": p.media_mm,
                    "crop_mm": p.crop_mm,
                    "trim_mm": p.trim_mm,
                    "bleed_mm": p.bleed_mm,
                    "trim_set": p.trim_set,
                    "bleed_set": p.bleed_set,
                    "bleed_margin_mm": p.bleed_margin_mm,
                })
            })
            .collect();
        let images: Vec<Value> = report
            .images
            .iter()
            .map(|image| {
                json!({
                    "page": image.page,
                    "name": image.name,
                    "ppi": image.ppi,
                    "pixels": image.pixels,
                    "size_mm": image.size_mm,
                })
            })
            .collect();
        let pdfa: Vec<Value> = report
            .pdfa_issues
            .iter()
            .map(|issue| json!({ "clause": issue.clause, "message": issue.message, "page": issue.page.map(|p| p + 1) }))
            .collect();
        Ok(json!({
            "text": report.text(),
            "findings": findings,
            "pages": pages,
            "images": images,
            "output_intents": report.output_intents,
            "fonts_not_embedded": report.fonts_not_embedded,
            "pdfa_issues": pdfa,
            "resolution_unknown": report.resolution_unknown,
            "overprint": {
                "asks": report.overprint.asks(),
                "proven": report.overprint.proven(),
                "page": report.overprint.page,
                "object": report.overprint.object,
                "unwalked": report.overprint.unwalked,
            },
        }))
    }

    pub(crate) fn print_inks(&self, a: &Args) -> Result<Value> {
        let Some(list) = self.doc(a)?.inks() else {
            return Err(ToolError::Failed("the document has no object graph to read inks from".into()));
        };
        let inks: Vec<Value> = list
            .inks
            .iter()
            .map(|i| json!({ "name": i.name, "process": i.process, "alternates": i.alternates, "pages": i.pages.iter().map(|p| p + 1).collect::<Vec<_>>() }))
            .collect();
        Ok(json!({ "inks": inks, "dropped": list.dropped, "complete": list.complete }))
    }

    pub(crate) fn pdfa_convert(&mut self, a: &Args) -> Result<Value> {
        let level = self.pdfa_level(a)?;
        let id = self.doc(a)?.id;
        let mut warnings = self.apply_with_warnings(id, pdfcraft_engine::Edit::ConvertPdfA { level })?;
        let out = self.pdfa_verify(a)?;
        // Problems conversion can't fix keep the file from gaining a new identification as PDF/A
        // (#6845). One that already declared a PDF/A level keeps that identification, so the
        // warning names what it kept rather than saying the file isn't identified.
        if out["compliant"] == false {
            warnings.push(if let Some(kept) = out["declared"]["pdfa"].as_str() {
                format!("kept its earlier {kept} identification: the file still has problems conversion can't fix")
            } else {
                format!(
                    "not identified as {}: the file still has problems conversion can't fix, so conversion added no PDF/A identification",
                    level.label()
                )
            });
        }
        Ok(with_warnings(out, warnings))
    }

    pub(crate) fn action_list(&self) -> Result<Value> {
        use pdfcraft_engine::actions::{Step, builtin};
        let step_json = |s: &Step| json!({ "step": s.id(), "arg": s.arg() });
        let actions: Vec<Value> = builtin()
            .iter()
            .map(|a| json!({ "name": a.name, "description": a.description, "steps": a.steps.iter().map(step_json).collect::<Vec<_>>() }))
            .collect();
        let steps: Vec<Value> = Step::all().iter().map(|s| json!({ "step": s.id(), "label": s.label(), "takes_arg": s.arg().is_some() })).collect();
        Ok(json!({ "actions": actions, "steps": steps }))
    }

    /// `action_run`: run a named action or a list of steps on each file in `paths`, writing the
    /// results into `folder`; each file is processed in its own session that keeps this
    /// session's JavaScript preference.
    pub(crate) fn action_run(&mut self, a: &Args) -> Result<Value> {
        use pdfcraft_engine::actions::{Action, Step, builtin, run_on};
        let action = if let Some(name) = a.opt_str("action")? {
            builtin()
                .into_iter()
                .find(|x| x.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| ToolError::InvalidArgs(format!("no built-in action {name:?}")))?
        } else {
            let items = a.get("steps").and_then(Value::as_array).ok_or_else(|| ToolError::InvalidArgs("give action or steps".into()))?;
            let steps = items
                .iter()
                .map(|it| {
                    let id = it["step"].as_str().unwrap_or("");
                    Step::from_id(id, it["arg"].as_str().unwrap_or("")).ok_or_else(|| ToolError::InvalidArgs(format!("unknown step {id:?}")))
                })
                .collect::<Result<Vec<_>>>()?;
            Action { name: "Custom".into(), description: String::new(), steps, builtin: false }
        };
        let folder = self.resolve(a.str("folder")?, true)?;
        std::fs::create_dir_all(&folder).map_err(|e| failed(e.to_string()))?;
        // Each file runs in its own session; it keeps this one's JavaScript preference.
        let javascript = self.session.javascript();
        let mut out = Vec::new();
        for p in a.strs("paths")? {
            let name = std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "document.pdf".into());
            let result = self
                .resolve(p, false)
                .map_err(|e| e.to_string())
                .and_then(|src| crate::read_input_bytes(&src).map_err(|e| e.to_string()))
                .and_then(|bytes| run_on(&action, &name, std::sync::Arc::new(bytes), javascript, |_, _| {}));
            out.push(match result {
                Ok(r) => {
                    let target = child(&folder, &name);
                    let target = if target.exists() {
                        let stem =
                            std::path::Path::new(&name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "document".into());
                        crate::paths::unused(&folder, &stem)
                    } else {
                        Ok(target)
                    };
                    match target {
                        Ok(target) => {
                            let target = crate::batch::publish(&target, &r.bytes)?;
                            json!({ "path": p, "output": target.to_string_lossy(), "log": r.log })
                        }
                        // every numbered name taken is this file's failure, not the whole call's
                        Err(e) => json!({ "path": p, "error": e.to_string() }),
                    }
                }
                Err(e) => json!({ "path": p, "error": e }),
            });
        }
        Ok(json!({ "action": action.name, "files": out }))
    }

    fn compare_ids(&self, a: &Args) -> Result<(pdfcraft_engine::DocId, pdfcraft_engine::DocId)> {
        let new = self.doc(a)?.id;
        let other = a.int("other")?;
        let old = u64::try_from(other)
            .ok()
            .and_then(|o| self.session.get(pdfcraft_engine::DocId(o)))
            .map(|d| d.id)
            .ok_or_else(|| ToolError::InvalidArgs(format!("no open document {other}")))?;
        Ok((old, new))
    }

    fn compare_pages_arg(&self, a: &Args) -> Result<Vec<usize>> {
        let Some(raw) = a.opt_ints("pages")? else { return Ok(Vec::new()) };
        if raw.is_empty() {
            return Err(ToolError::InvalidArgs("pages must list at least one page".into()));
        }
        let new = self.doc(a)?.id;
        let other = a.int("other")?;
        let max_pages = [new, u64::try_from(other).ok().and_then(|o| self.session.get(pdfcraft_engine::DocId(o))).map(|d| d.id).unwrap_or(new)]
            .iter()
            .filter_map(|id| self.session.get(*id))
            .map(|d| d.info.pages.len())
            .max()
            .unwrap_or(0);
        let pages = crate::json::one_based(&raw)?;
        if let Some(p) = pages.iter().find(|p| **p >= max_pages) {
            return Err(ToolError::InvalidArgs(format!("page {} is out of range: the document has {max_pages} pages", p + 1)));
        }
        Ok(pages)
    }

    pub(crate) fn doc_compare(&self, a: &Args) -> Result<Value> {
        use pdfcraft_engine::compare::Kind;
        let (old, new) = self.compare_ids(a)?;
        let pages = self.compare_pages_arg(a)?;
        let c = self.session.compare_pages(old, new, &pages).map_err(failed)?;
        let limit = a.opt_int("limit")?.unwrap_or(500).max(1) as usize;
        let r2 = |r: &[f64; 4]| r.map(|v| (v * 100.0).round() / 100.0);
        let side =
            |s: &pdfcraft_engine::compare::Side| json!({ "text": s.text, "page": s.page + 1, "rects": s.rects.iter().map(r2).collect::<Vec<_>>() });
        let list: Vec<Value> = c
            .changes
            .iter()
            .take(limit)
            .map(|ch| json!({ "kind": ch.kind.label().to_lowercase(), "old": side(&ch.old), "new": side(&ch.new) }))
            .collect();
        let shown = if a.opt_bool("visual")?.unwrap_or(false) {
            self.session.compare_visual_pages(old, new, 72.0, &pages).map_err(failed)?
        } else {
            Vec::new()
        };
        let visual: Vec<Value> = shown.iter().flat_map(|p| p.regions.iter().map(|r| json!({ "page": p.page + 1, "rect": r2(r) }))).collect();
        let similarity: Vec<Value> =
            shown.iter().map(|p| json!({ "page": p.page + 1, "ssim": p.similarity.map(|v| (v * 10_000.0).round() / 10_000.0) })).collect();
        Ok(json!({
            "visual": visual,
            "similarity": similarity,
            "identical": c.identical(),
            "replaced": c.count(Kind::Replaced),
            "inserted": c.count(Kind::Inserted),
            "deleted": c.count(Kind::Deleted),
            "old_words": c.old_words,
            "new_words": c.new_words,
            "changes": list,
        }))
    }

    /// Compare ▸ Overlay: page `other_page` of the older document drawn over page `page` of the
    /// newer, the old red and the new teal (or the colours given), so what both draw is black.
    pub(crate) fn doc_compare_overlay(&self, a: &Args) -> Result<Vec<crate::Content>> {
        use pdfcraft_engine::overlay::{OverlayStyle, PageOverlay, Placement};
        let (old, new) = self.compare_ids(a)?;
        let pages = |id| self.session.get(id).map_or(0, |d| d.info.pages.len());
        let page_arg = |key: &str, default: i64, n: usize| -> Result<usize> {
            let p = a.opt_int(key)?.unwrap_or(default);
            usize::try_from(p)
                .ok()
                .filter(|p| (1..=n).contains(p))
                .map(|p| p - 1)
                .ok_or_else(|| ToolError::InvalidArgs(format!("{key} {p} is out of range: the document has {n} pages")))
        };
        let new_page = page_arg("page", 1, pages(new))?;
        let old_page = page_arg("other_page", new_page as i64 + 1, pages(old))?;
        let dpi = a.opt_num("dpi")?.unwrap_or(96.0);
        if !(18.0..=300.0).contains(&dpi) {
            return Err(ToolError::InvalidArgs("dpi must be between 18 and 300".into()));
        }
        let colour = |key: &str, default: [u8; 3]| -> Result<[u8; 3]> {
            let Some(v) = a.get(key) else { return Ok(default) };
            let parts: Option<Vec<u8>> = v.as_array().map(|c| c.iter().filter_map(|x| x.as_u64().and_then(|x| u8::try_from(x).ok())).collect());
            match parts.as_deref() {
                Some(&[r, g, b]) if v.as_array().is_some_and(|c| c.len() == 3) => Ok([r, g, b]),
                _ => Err(ToolError::InvalidArgs(format!("{key} must be [red, green, blue], each 0 to 255"))),
            }
        };
        let defaults = OverlayStyle::default();
        let solid_lines = a.opt_bool("solid_lines")?.unwrap_or(true);
        let strength = |key: &str| -> Result<f32> {
            let v = a.opt_num(key)?.unwrap_or(1.0);
            if (0.0..=1.0).contains(&v) { Ok(v as f32) } else { Err(ToolError::InvalidArgs(format!("{key} must be between 0 and 1"))) }
        };
        let style = OverlayStyle {
            old: colour("old_colour", defaults.old)?,
            new: colour("new_colour", defaults.new)?,
            old_opacity: strength("old_strength")?,
            new_opacity: strength("new_strength")?,
            solid_lines,
        };
        let pair = |v: Option<&Value>, key: &str| -> Result<[[f64; 2]; 2]> {
            let pts: Option<Vec<[f64; 2]>> = v
                .and_then(Value::as_array)
                .map(|ps| ps.iter().filter_map(|p| p.as_array().and_then(|xy| Some([xy.first()?.as_f64()?, xy.get(1)?.as_f64()?]))).collect());
            match pts.as_deref() {
                Some(&[p, q]) if v.and_then(Value::as_array).is_some_and(|ps| ps.len() == 2) => Ok([p, q]),
                _ => Err(ToolError::InvalidArgs(format!("align.{key} must be two points [[x, y], [x, y]]"))),
            }
        };
        let (placement, turn) = match a.get("align") {
            None => (Placement::default(), 0.0),
            Some(al) => {
                let (o, n) = (pair(al.get("old"), "old")?, pair(al.get("new"), "new")?);
                let p = Placement::from_points(o, n).ok_or_else(|| {
                    ToolError::InvalidArgs("the alignment points are too close together, not finite, or scale the sheet beyond 1:20".into())
                })?;
                (p, Placement::turn_between(o, n))
            }
        };
        let page = PageOverlay { old_page, new_page, dpi: dpi as f32, placement, style };
        let image = self.session.overlay_page(old, new, page).map_err(failed)?;
        let data = crate::pages::encode_png(image.width, image.height, &image.rgba)?;
        // What couldn't be drawn, then what the renderer met drawing each revision's page.
        let mut warnings = image.errors.clone();
        warnings.extend(image.warnings.iter().map(|w| {
            let file = if w.old { "old file" } else { "new file" };
            format!("{file}, page {}: {}", w.page.saturating_add(1), crate::pages::render_warning_text(w.warning))
        }));
        let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
        Ok(vec![
            crate::Content::Png { data, width: image.width, height: image.height },
            crate::Content::Json(json!({
                "page": new_page + 1,
                "other_page": old_page + 1,
                "new_page_at": image.request.origin.map(|v| 0.0 - v),
                "placement": { "scale": r3(placement.scale), "offset": [r3(placement.offset[0]), r3(placement.offset[1])] },
                "turn_degrees": r3(turn),
                "warnings": warnings,
            })),
        ])
    }

    pub(crate) fn doc_compare_report(&self, a: &Args) -> Result<Value> {
        let (old, new) = self.compare_ids(a)?;
        let pages = self.compare_pages_arg(a)?;
        let bytes = self.session.compare_report_of(old, new, &pages).map_err(failed)?;
        let path = self.resolve(a.str("path")?, true)?;
        write_atomic(&path, &bytes)?;
        Ok(json!({ "path": path.to_string_lossy(), "bytes": bytes.len() }))
    }

    pub(crate) fn doc_compare_mark(&mut self, a: &Args) -> Result<Value> {
        let (old, new) = self.compare_ids(a)?;
        let pages = self.compare_pages_arg(a)?;
        // Mark one page at a time so words that repeat on an earlier page cannot be
        // mistaken for the changed words on the page the diff actually touches.
        let page_count =
            self.session.get(new).map(|d| d.info.pages.len()).unwrap_or(0).max(self.session.get(old).map(|d| d.info.pages.len()).unwrap_or(0));
        let targets: Vec<usize> = if pages.is_empty() { (0..page_count).collect() } else { pages };
        let mut total = 0usize;
        let mut all_errors: Vec<String> = Vec::new();
        for page in targets {
            let (n, out) = self.session.with_own_js_output(new, |s| s.mark_differences_of(old, new, &[page])).map_err(failed)?;
            total += n;
            all_errors.extend(out.errors);
        }
        Ok(with_warnings(json!({ "comments": total }), all_errors))
    }
}
