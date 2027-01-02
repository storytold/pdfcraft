use super::error::{Result, ToolError, failed};
use super::json::{Args, one_based, summary};
use super::paths::{child, no_unused_name, output_names, read_input, read_input_bytes, write_atomic};
use super::{Arc, Automation, CombineSource, Edit, Path, PathBuf, Value, json};

impl Automation {
    /// The sheet image pages go on: `page_size` as a paper name ("A4", "Letter", "ARCH C") or
    /// `[width, height]` in points, with the image scaled to fit and centred. Absent, each page
    /// is the size of its own image, which is what a phone photo's pixels give.
    fn image_page(a: &Args) -> Result<pdfcraft_engine::ImagePage> {
        let turn = a.opt_bool("page_turn")?.unwrap_or(true);
        let bad = || ToolError::InvalidArgs("page_size must be a paper name or [width, height] in points".into());
        let page = match a.get("page_size") {
            None | Some(Value::Null) => pdfcraft_engine::ImagePage::Image,
            Some(Value::String(s)) => pdfcraft_engine::ImagePage::fixed(super::printing::paper_named(Some(s))?.1, turn),
            Some(Value::Array(v)) if v.len() == 2 => {
                let side = |i: usize| v.get(i).and_then(Value::as_f64).ok_or_else(bad);
                pdfcraft_engine::ImagePage::fixed((side(0)?, side(1)?), turn)
            }
            Some(_) => return Err(bad()),
        };
        // A page the creator cannot make is the caller's argument being wrong, not a conversion
        // failure, and refusing it here is what keeps mode "separate" from making out_dir first.
        page.check().map_err(|e| ToolError::InvalidArgs(e.to_string()))?;
        Ok(page)
    }

    pub(crate) fn doc_create(&mut self, a: &Args) -> Result<Value> {
        let (name, bytes) = match a.str("from")? {
            "blank" => {
                let n = a.opt_int("pages")?.unwrap_or(1).clamp(1, 10_000) as usize;
                let (w, h) = (a.opt_num("width")?.unwrap_or(612.0), a.opt_num("height")?.unwrap_or(792.0));
                ("Untitled.pdf".to_string(), self.session.create_blank(w, h, n).map_err(failed)?)
            }
            "images" => {
                let resolution = a.opt_num("dpi")?.map_or(pdfcraft_engine::ImageResolution::Embedded, pdfcraft_engine::ImageResolution::Dpi);
                let mut images = Vec::new();
                for p in a.strs("paths")? {
                    let path = self.resolve(p, false)?;
                    let bytes = read_input(&path)?;
                    images.push((path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), bytes));
                }
                let name = if images.len() == 1 {
                    format!("{}.pdf", images[0].0.rsplit_once('.').map_or(images[0].0.as_str(), |(s, _)| s))
                } else {
                    "Images.pdf".into()
                };
                (name, self.session.create_from_images_with(&images, resolution, Self::image_page(a)?).map_err(failed)?)
            }
            "text" => {
                let (title, text) = match (a.opt_str("text")?, a.opt_str("path")?) {
                    (Some(t), _) => ("Text".to_string(), t.to_string()),
                    (None, Some(p)) => {
                        let path = self.resolve(p, false)?;
                        let t = read_input(&path)?;
                        (path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), pdfcraft_engine::decode_text(&t))
                    }
                    (None, None) => return Err(ToolError::InvalidArgs("text needs `text` or `path`".into())),
                };
                // The page font is Helvetica/WinAnsi, or the bundled Inter face for Latin, Greek and
                // Cyrillic letters WinAnsi lacks: text neither can draw is refused (with its line)
                // by `pdfcraft_create::from_text`, as for every other caller.
                let bytes = self.session.create_from_text(&title, &text).map_err(|e| match e {
                    pdfcraft_engine::EditError::Create(pdfcraft_engine::CreateError::Invalid(m)) => ToolError::InvalidArgs(m),
                    e => failed(e),
                })?;
                (format!("{title}.pdf"), bytes)
            }
            other => return Err(ToolError::InvalidArgs(format!("unknown source {other:?}"))),
        };
        let name = a.opt_str("name")?.map(str::to_owned).unwrap_or(name);
        let id = self.session.open_new(name, bytes).map_err(failed)?;
        Ok(summary(self.session.get(id).ok_or_else(|| failed("the document vanished"))?))
    }

    pub(crate) fn page_transition_set(&mut self, a: &Args) -> Result<Value> {
        use pdfcraft_engine::{Transition, TransitionSpec};
        let n = self.doc(a)?.info.pages.len();
        let pages = match a.opt_ints("pages")? {
            Some(_) => self.pages(a, "pages")?,
            None => (0..n).collect(),
        };
        let transition = match a.opt_str("style")? {
            None | Some("none") => None,
            Some(style) => {
                let mut t = Transition::new(style);
                if let Some(d) = a.opt_num("duration")? {
                    t.duration = d as f32;
                }
                if let Some(dm) = a.opt_str("dimension")? {
                    t.horizontal = match dm {
                        "horizontal" => true,
                        "vertical" => false,
                        other => return Err(ToolError::InvalidArgs(format!("dimension must be horizontal or vertical, not {other:?}"))),
                    };
                }
                if let Some(m) = a.opt_str("motion")? {
                    t.inward = match m {
                        "inward" => true,
                        "outward" => false,
                        other => return Err(ToolError::InvalidArgs(format!("motion must be inward or outward, not {other:?}"))),
                    };
                }
                match a.get("direction") {
                    None => {}
                    Some(Value::String(s)) if s == "none" => t.direction = None,
                    Some(v) => {
                        t.direction = Some(
                            v.as_u64()
                                .and_then(|d| u16::try_from(d).ok())
                                .ok_or_else(|| ToolError::InvalidArgs("direction must be 0, 90, 180, 270, 315 or \"none\"".into()))?,
                        );
                    }
                }
                if let Some(s) = a.opt_num("scale")? {
                    t.scale = s as f32;
                }
                if let Some(b) = a.opt_bool("opaque")? {
                    t.opaque = b;
                }
                Some(t)
            }
        };
        let display = a.opt_num("display")?.map(|s| s as f32);
        self.apply(a, Edit::SetTransition { pages, spec: TransitionSpec { transition, display } })
    }

    pub(crate) fn page_set_box(&mut self, a: &Args) -> Result<Value> {
        use pdfcraft_engine::{BoxSpec, PageBox};
        let doc = self.doc(a)?;
        let n = doc.info.pages.len();
        let pages = match a.opt_ints("pages")? {
            Some(_) => self.pages(a, "pages")?,
            None => (0..n).collect(),
        };
        let which = match a.opt_str("box")? {
            None => PageBox::Crop,
            Some(b) => PageBox::from_name(b).ok_or_else(|| ToolError::InvalidArgs(format!("unknown box {b:?}")))?,
        };
        let nums = |key: &str| -> Result<Option<[f64; 4]>> {
            a.get(key)
                .map(|v| {
                    let v: Vec<f64> = v.as_array().map(|x| x.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
                    <[f64; 4]>::try_from(v).map_err(|_| ToolError::InvalidArgs(format!("{key} must be 4 numbers")))
                })
                .transpose()
        };
        let spec = match (nums("margins")?, nums("rect")?) {
            (Some(_), Some(_)) => return Err(ToolError::InvalidArgs("pass margins or rect, not both".into())),
            (Some(m), None) => BoxSpec::Margins(m),
            (None, Some(r)) => {
                // Top-left-origin points on the displayed page → user space (one page at a time).
                if pages.len() != 1 {
                    return Err(ToolError::InvalidArgs("rect applies to a single page; use margins for several".into()));
                }
                let p = &doc.info.pages[pages[0]];
                let (u0, u1) = (p.view_to_user(r[0] as f32, r[1] as f32), p.view_to_user(r[2] as f32, r[3] as f32));
                BoxSpec::Rect([u0[0].min(u1[0]) as f64, u0[1].min(u1[1]) as f64, u0[0].max(u1[0]) as f64, u0[1].max(u1[1]) as f64])
            }
            (None, None) => BoxSpec::Remove,
        };
        let mut out = self.apply(a, Edit::SetPageBox { pages: pages.clone(), which, spec })?;
        let doc = self.doc(a)?;
        out["page_sizes"] = json!(doc.info.pages.iter().map(|p| [p.width, p.height]).collect::<Vec<_>>());
        if which == PageBox::Media {
            // A new media box leaves the other boxes as stored; say which ones it no longer contains.
            // The box is set and undoable by now, so a failed read-back is a field, not a failed call.
            match doc.boxes_outside_media(&pages) {
                Ok(list) => out["boxes_outside"] = json!(list.iter().map(box_outside).collect::<Vec<_>>()),
                Err(e) => out["boxes_outside_error"] = json!(format!("the media box was set, but the boxes outside it could not be checked: {e}")),
            }
        }
        Ok(out)
    }

    /// The pages and size a `page_scale` or `page_scale_shared_measures` call names.
    fn scale_args(&self, a: &Args) -> Result<(Vec<usize>, pdfcraft_engine::ScaleRequest)> {
        use pdfcraft_engine::{ScaleMode, ScaleOrientation, ScaleRequest};
        let n = self.doc(a)?.info.pages.len();
        let pages = match a.opt_ints("pages")? {
            Some(_) => self.pages(a, "pages")?,
            None => (0..n).collect(),
        };
        let width = a.opt_num("width")?.ok_or_else(|| Args::missing("width"))?;
        let height = a.opt_num("height")?.ok_or_else(|| Args::missing("height"))?;
        // The largest size depends on the page's /UserUnit, which the engine checks per page.
        if !(width >= 1.0 && height >= 1.0) {
            return Err(ToolError::InvalidArgs("width and height must be at least 1 point".into()));
        }
        let mode = match a.opt_str("mode")? {
            None | Some("fit") => ScaleMode::Fit,
            Some("fill") => ScaleMode::Fill,
            Some(m) => return Err(ToolError::InvalidArgs(format!("unknown mode {m:?}"))),
        };
        let orientation = match a.opt_str("orientation")? {
            None | Some("match") => ScaleOrientation::Match,
            Some("exact") => ScaleOrientation::Exact,
            Some(o) => return Err(ToolError::InvalidArgs(format!("unknown orientation {o:?}"))),
        };
        Ok((pages, ScaleRequest { width, height, mode, orientation, shared: shared_choice(a)? }))
    }

    pub(crate) fn page_scale(&mut self, a: &Args) -> Result<Value> {
        let (pages, request) = self.scale_args(a)?;
        let repairs_before = self.doc(a)?.repair_log().len();
        let mut out = self.apply(a, Edit::ScalePages { pages, request })?;
        out["repairs"] = json!(self.doc(a)?.repair_log().into_iter().skip(repairs_before).collect::<Vec<_>>());
        out["page_sizes"] = json!(self.doc(a)?.info.pages.iter().map(|p| [p.width, p.height]).collect::<Vec<_>>());
        out["notes"] = json!(["Content that pops more graphics states than it pushes can escape the scaling.", "Thumbnails are not rescaled."]);
        Ok(out)
    }

    pub(crate) fn page_scale_shared_measures(&mut self, a: &Args) -> Result<Value> {
        let (pages, request) = self.scale_args(a)?;
        let shared = self.doc(a)?.shared_scales(&pages, &request).map_err(ToolError::InvalidArgs)?;
        let one_based = |p: &[usize]| p.iter().map(|i| i + 1).collect::<Vec<_>>();
        let measures: Vec<Value> = shared
            .iter()
            .map(|s| {
                let matches: Vec<Value> = s
                    .matches
                    .iter()
                    .map(|m| json!({ "measure": [m.measure.num, m.measure.generation], "ratio": m.ratio, "pages": one_based(&m.pages), "page_count": m.page_count }))
                    .collect();
                json!({
                    "measure": [s.measure.num, s.measure.generation],
                    "ratio": s.ratio,
                    "scaled_pages": one_based(&s.scaled_pages),
                    "kept_pages": one_based(&s.kept_pages),
                    "kept_count": s.kept_count,
                    "scale": s.scale,
                    "matches": matches,
                    "matches_complete": s.matches_complete,
                })
            })
            .collect();
        Ok(json!({ "count": measures.len(), "shared": measures }))
    }

    pub(crate) fn insert_blank(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let at = self.position(a, "at")?;
        // Default to the size of the neighbouring page, as Acrobat does; Letter for empty files.
        let near = doc.info.pages.get(at.saturating_sub(1)).or(doc.info.pages.first());
        let (w, h) = near.map(|p| (f64::from(p.width), f64::from(p.height))).unwrap_or((612.0, 792.0));
        let width = a.opt_num("width")?.unwrap_or(w);
        let height = a.opt_num("height")?.unwrap_or(h);
        if !(1.0..=14400.0).contains(&width) || !(1.0..=14400.0).contains(&height) {
            return Err(ToolError::InvalidArgs("width and height must be between 1 and 14400 points".into()));
        }
        self.apply(a, Edit::InsertBlankPage { at, width, height })
    }

    pub(crate) fn insert_file(&mut self, a: &Args) -> Result<Value> {
        let at = self.position(a, "at")?;
        let path = self.resolve(a.str("path")?, false)?;
        let bytes = read_input(&path)?;
        let pages = a.opt_ints("pages")?.map(|p| one_based(&p)).transpose()?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.apply(a, Edit::InsertPagesFrom { name, bytes: Arc::new(bytes), pages, at, field_conflicts: pdfcraft_organize::FieldConflicts::Rename })
    }

    /// Write freshly created bytes to `out` and/or open them as a new document.
    pub(crate) fn deliver(&mut self, a: &Args, name: &str, bytes: Arc<Vec<u8>>) -> Result<Value> {
        let mut result = json!({ "bytes": bytes.len() });
        let out = a.opt_str("out")?;
        if let Some(out) = out {
            let path = self.resolve(out, true)?;
            write_atomic(&path, &bytes)?;
            result["path"] = json!(path.to_string_lossy());
        }
        if a.opt_bool("open")?.unwrap_or(out.is_none()) {
            let id = self.session.open_new(name, bytes).map_err(failed)?;
            result["document"] = summary(self.session.get(id).ok_or_else(|| failed("the document vanished"))?);
        }
        Ok(result)
    }

    pub(crate) fn doc_create_multiple(&mut self, a: &Args) -> Result<Value> {
        let paths = a.strs("paths")?;
        if paths.is_empty() {
            return Err(ToolError::InvalidArgs("paths must list at least one file".into()));
        }
        let separate = match a.opt_str("mode")? {
            None | Some("combine") => false,
            Some("separate") => true,
            Some(m) => return Err(ToolError::InvalidArgs(format!("mode must be \"combine\" or \"separate\", not {m:?}"))),
        };
        if separate {
            return self.create_separate(a, &paths);
        }
        let ranges: Vec<Option<String>> = match a.get("pages") {
            None | Some(Value::Null) => vec![None; paths.len()],
            Some(Value::Array(v)) if v.len() == paths.len() => v.iter().map(|x| x.as_str().map(str::to_owned)).collect(),
            Some(_) => return Err(ToolError::InvalidArgs("pages must list a range (or null) for each path".into())),
        };
        // Each file is read, converted and copied in turn, so a long list holds one file at a time.
        let page = Self::image_page(a)?;
        let sources = paths.into_iter().zip(ranges).map(|(p, range)| -> std::result::Result<pdfcraft_engine::CombineSource, ToolError> {
            let path = self.resolve(p, false)?;
            let bytes = read_input(&path)?;
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let (_, pdf) = self.session.convert_to_pdf_with(&name, &Arc::new(bytes), page).map_err(failed)?;
            let title = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            Ok((title, pdf, range))
        });
        let bytes = self.session.combine_each(sources)?.ok_or_else(|| ToolError::InvalidArgs("paths must list at least one file".into()))?;
        self.deliver(a, "Combined", bytes)
    }

    /// One PDF per file, written into `out_dir`; a file that fails doesn't stop the others.
    fn create_separate(&mut self, a: &Args, paths: &[&str]) -> Result<Value> {
        let dir = self.resolve(a.str("out_dir").map_err(|_| ToolError::InvalidArgs("mode \"separate\" needs out_dir".into()))?, true)?;
        // Checked before the folder is made, so a bad page_size leaves nothing behind.
        let page = Self::image_page(a)?;
        std::fs::create_dir_all(&dir).map_err(|e| failed(format!("{}: {e}", dir.display())))?;
        let mut out = Vec::new();
        for &p in paths {
            let converted = self.resolve(p, false).map_err(|e| e.to_string()).and_then(|src| {
                let bytes = read_input_bytes(&src).map_err(|e| format!("{}: {e}", src.display()))?;
                let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let stem = src.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "document".into());
                let (kind, pdf) = self.session.convert_to_pdf_with(&name, &Arc::new(bytes), page).map_err(|e| e.to_string())?;
                Ok((kind, stem, pdf))
            });
            out.push(match converted {
                Ok((pdfcraft_engine::SourceKind::Pdf, ..)) => json!({ "path": p, "skipped": "already a PDF" }),
                // Written to the first name still free when it is written, so a name another writer
                // takes after a check is never replaced (#9427); every numbered name taken is this
                // file's failure, not the whole call's.
                Ok((_, stem, pdf)) => match crate::batch::write_new_first(&dir, output_names(&dir, &stem), &pdf)? {
                    Some(target) => json!({ "path": p, "output": target.to_string_lossy(), "bytes": pdf.len() }),
                    None => json!({ "path": p, "error": no_unused_name(&dir, &stem).to_string() }),
                },
                Err(e) => json!({ "path": p, "error": e }),
            });
        }
        Ok(json!({ "files": out }))
    }

    /// `page_extract`: the chosen pages as one new PDF, or with `separate` one file per page in
    /// `out_dir`; with `delete` the pages are then removed from the original.
    pub(crate) fn page_extract(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let (id, name) = (doc.id, format!("{} (extract)", doc.name));
        let stem = Path::new(&doc.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "page".into());
        use pdfcraft_engine::print::{Subset, select_listed, select_pages};

        let count = doc.info.pages.len();
        let range = a.opt_str("range")?;
        let explicit = a.get("pages").is_some();
        let subset = a.opt_str("subset")?;
        let filter = match subset {
            None | Some("all") => Subset::All,
            Some("odd") => Subset::Odd,
            Some("even") => Subset::Even,
            Some(_) => return Err(ToolError::InvalidArgs("subset must be all, odd or even".into())),
        };
        let pages = match (explicit, range, subset) {
            (true, Some(_), _) => return Err(ToolError::InvalidArgs("choose either pages or range".into())),
            (true, None, _) => select_listed(count, &self.pages(a, "pages")?, filter, false),
            (false, Some(range), _) => pdfcraft_engine::extract_page_range(count, range, filter),
            (false, None, Some(_)) => select_pages(count, None, &[], filter, false),
            (false, None, None) => return Err(ToolError::InvalidArgs("choose pages, range or subset".into())),
        }
        .map_err(|error| ToolError::InvalidArgs(error.to_string()))?;
        let separate = a.opt_bool("separate")?.unwrap_or(false);
        let delete = a.opt_bool("delete")?.unwrap_or(false);
        if delete && !separate && a.opt_bool("open")? == Some(false) && a.opt_str("out")?.is_none() {
            return Err(ToolError::InvalidArgs("delete needs an output file or an open extracted document".into()));
        }
        let mut out = if separate {
            // Each page as its own file.
            let out_dir = a.str("out_dir").map_err(|_| ToolError::InvalidArgs("separate files need out_dir".into()))?;
            json!({ "files": self.extract_separate(id, &pages, out_dir, &stem, delete)? })
        } else {
            let bytes = self.session.extract(id, &pages).map_err(failed)?;
            self.deliver(a, &name, bytes)?
        };
        if delete {
            let deleted = self.apply(a, Edit::DeletePages { pages })?;
            out["original"] = deleted;
        }
        Ok(out)
    }

    /// Each of `pages` as its own `<stem>-page<n>.pdf` in `out_dir`, extracted and written one at a
    /// time, so only one page's PDF is held at once. The first page is extracted before `out_dir` is
    /// resolved and made, so a refusal (the permissions refuse every page alike, #5081) leaves nothing
    /// behind; if a later page fails, the files this call created, and the directory if it made it,
    /// are removed. With `keep_existing`, a name already taken gets a number instead of replacing that
    /// file: once pages are deleted, the next ones have their numbers, and the file is their only copy.
    fn extract_separate(&self, id: pdfcraft_engine::DocId, pages: &[usize], out_dir: &str, stem: &str, keep_existing: bool) -> Result<Vec<String>> {
        let Some(&first) = pages.first() else { return Ok(Vec::new()) };
        let mut first_bytes = Some(self.session.extract(id, &[first]).map_err(failed)?);
        let dir = self.resolve(out_dir, true)?;
        let made_dir = !dir.exists();
        std::fs::create_dir_all(&dir).map_err(|e| failed(format!("{}: {e}", dir.display())))?;
        let (mut files, mut created) = (Vec::new(), Vec::new());
        let outcome = pages.iter().try_for_each(|&p| -> Result<()> {
            let bytes = match first_bytes.take() {
                Some(bytes) => bytes,
                None => self.session.extract(id, &[p]).map_err(failed)?,
            };
            let name = format!("{stem}-page{}", p.saturating_add(1));
            let path = if keep_existing {
                let path = crate::batch::write_new_first(&dir, output_names(&dir, &name), &bytes)?.ok_or_else(|| no_unused_name(&dir, &name))?;
                created.push(path.clone());
                path
            } else {
                let path = child(&dir, &format!("{name}.pdf"));
                let existed = path.exists();
                write_atomic(&path, &bytes)?;
                if !existed {
                    created.push(path.clone());
                }
                path
            };
            files.push(path.to_string_lossy().into_owned());
            Ok(())
        });
        if let Err(e) = outcome {
            // Best effort: whatever can't be removed stays, and the error reported is the extraction's.
            for path in &created {
                let _ = std::fs::remove_file(path);
            }
            if made_dir {
                let _ = std::fs::remove_dir(&dir);
            }
            return Err(e);
        }
        Ok(files)
    }

    pub(crate) fn doc_combine(&mut self, a: &Args) -> Result<Value> {
        let paths = a.strs("paths")?;
        if paths.len() < 2 {
            return Err(ToolError::InvalidArgs("combine needs at least two files".into()));
        }
        let ranges: Vec<Option<String>> = match a.get("pages") {
            None | Some(Value::Null) => vec![None; paths.len()],
            Some(Value::Array(v)) if v.len() == paths.len() => v
                .iter()
                .enumerate()
                .map(|(index, value)| match value {
                    Value::Null => Ok(None),
                    Value::String(range) => Ok(Some(range.clone())),
                    _ => Err(ToolError::InvalidArgs(format!("pages[{index}] must be a range string or null"))),
                })
                .collect::<Result<_>>()?,
            Some(_) => return Err(ToolError::InvalidArgs("pages must list a range (or null) for each path".into())),
        };
        let passwords: Vec<Option<String>> = match a.get("passwords") {
            None | Some(Value::Null) => vec![None; paths.len()],
            Some(Value::Array(v)) if v.len() == paths.len() && v.iter().all(|x| x.is_string() || x.is_null()) => {
                v.iter().map(|x| x.as_str().map(str::to_owned)).collect()
            }
            Some(_) => return Err(ToolError::InvalidArgs("passwords must list a password (or null) for each path".into())),
        };
        // Entries sharing a group number are one file split into parts placed apart.
        let groups: Option<Vec<Option<u64>>> = match a.get("groups") {
            None | Some(Value::Null) => None,
            Some(Value::Array(v)) if v.len() == paths.len() && v.iter().all(|x| x.is_u64() || x.is_null()) => {
                Some(v.iter().map(Value::as_u64).collect())
            }
            Some(_) => return Err(ToolError::InvalidArgs("groups must list a number (or null) for each path".into())),
        };
        let field_conflicts = match a.opt_str("field_conflicts")? {
            None | Some("rename") => pdfcraft_organize::FieldConflicts::Rename,
            Some("merge") => pdfcraft_organize::FieldConflicts::Merge,
            Some(other) => {
                return Err(ToolError::InvalidArgs(format!("field_conflicts must be \"rename\" or \"merge\", not {other:?}")));
            }
        };
        let mut sources: Vec<CombineSource> = Vec::new();
        let mut firsts: Vec<(u64, PathBuf, usize)> = Vec::new();
        for (i, (p, range)) in paths.into_iter().zip(ranges).enumerate() {
            let path = self.resolve(p, false)?;
            let group = groups.as_ref().and_then(|g| g.get(i).copied().flatten());
            let first = group.and_then(|g| firsts.iter().find(|f| f.0 == g));
            let bytes = match first {
                Some((g, first_path, at)) => {
                    if *first_path != path {
                        return Err(ToolError::InvalidArgs(format!("groups[{i}]: group {g} is {}, not {}", first_path.display(), path.display())));
                    }
                    sources.get(*at).map(|s| s.1.clone()).ok_or_else(|| failed("group source missing"))?
                }
                None => {
                    if let Some(g) = group {
                        firsts.push((g, path.clone(), sources.len()));
                    }
                    let bytes = Arc::new(read_input(&path)?);
                    // Images and text files are made into PDFs first (#569), as in the Combine files tab.
                    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.session.as_pdf(&file_name, &bytes).map_err(failed)?
                }
            };
            let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            sources.push((name, bytes, range));
        }
        let passwords: Vec<Option<&str>> = passwords.iter().map(Option::as_deref).collect();
        let combined = match groups {
            None => self.session.combine_unlocked_reporting(&sources, &passwords, field_conflicts),
            Some(groups) => {
                // A path without a group is a file of its own: give it a key no group uses.
                let mut next = groups.iter().flatten().max().map_or(Some(0), |m| m.checked_add(1));
                let mut keys = Vec::with_capacity(groups.len());
                for g in &groups {
                    keys.push(match g {
                        Some(g) => *g,
                        None => {
                            let own = next.ok_or_else(|| ToolError::InvalidArgs("group numbers are too large".into()))?;
                            next = own.checked_add(1);
                            own
                        }
                    });
                }
                self.session.combine_grouped_reporting(&sources, &keys, &passwords, field_conflicts)
            }
        }
        .map_err(failed)?;
        let mut result = self.deliver(a, "Combined", combined.bytes)?;
        if !combined.renamed_fields.is_empty() {
            result["renamed_fields"] = json!(combined.renamed_fields.iter().map(|(old, new)| json!([old, new])).collect::<Vec<_>>());
        }
        Ok(result)
    }

    pub(crate) fn doc_split(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let id = doc.id;
        let stem = Path::new(&doc.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "part".into());
        let choice = split_choice(a)?;
        let (parts, titles) = self.split_parts(id, &choice)?;
        let dir = self.resolve(a.str("out_dir")?, true)?;
        std::fs::create_dir_all(&dir).map_err(|e| failed(format!("{}: {e}", dir.display())))?;
        let (files, stopped) = write_parts(&dir, &stem, &parts, &titles, &mut std::collections::HashSet::new());
        if let Some(e) = stopped {
            return Err(e);
        }
        Ok(json!({ "files": files }))
    }

    /// Splits each file in `paths` with `doc_split`'s rules into `out_dir`, one file at a time: each is opened,
    /// split and closed before the next. A file that fails is reported and the others still run.
    pub(crate) fn doc_split_files(&mut self, a: &Args) -> Result<Value> {
        let paths = a.strs("paths")?;
        if paths.is_empty() {
            return Err(ToolError::InvalidArgs("paths must name at least one file".into()));
        }
        let passwords: Vec<Option<String>> = match a.get("passwords") {
            None | Some(Value::Null) => vec![None; paths.len()],
            Some(Value::Array(v)) if v.len() == paths.len() && v.iter().all(|x| x.is_string() || x.is_null()) => {
                v.iter().map(|x| x.as_str().map(str::to_owned)).collect()
            }
            Some(_) => return Err(ToolError::InvalidArgs("passwords must list a password (or null) for each path".into())),
        };
        let choice = split_choice(a)?;
        let dir = self.resolve(a.str("out_dir")?, true)?;
        std::fs::create_dir_all(&dir).map_err(|e| failed(format!("{}: {e}", dir.display())))?;
        let mut stems = std::collections::HashSet::new();
        // Inputs that sit in out_dir are reserved, so a part never takes the name of a file this run has yet to read:
        // both the file read (a link's target) and the entry named (the link itself, which a part would replace).
        let same_dir = |p: &Path| p.parent().and_then(|d| d.canonicalize().ok()) == dir.canonicalize().ok();
        let entry = |p: &str| {
            let p = Path::new(p);
            let parent = p.parent().map(|d| d.to_string_lossy().into_owned()).filter(|d| !d.is_empty()).unwrap_or_else(|| ".".into());
            Some(self.resolve(&parent, false).ok()?.join(p.file_name()?))
        };
        let mut used: std::collections::HashSet<String> = paths
            .iter()
            .flat_map(|p| [self.resolve(p, false).ok(), entry(p)])
            .flatten()
            .filter(|p| same_dir(p))
            .filter_map(|p| p.file_name().map(|n| disk_key(&dir, &n.to_string_lossy())))
            .collect();
        let mut results = Vec::new();
        let mut split = 0;
        for (path, password) in paths.iter().zip(&passwords) {
            let outcome = self.split_one_file(path, password.as_deref(), &choice, &dir, &mut stems, &mut used);
            results.push(match outcome {
                Ok((files, None)) => {
                    split += 1;
                    json!({ "path": path, "files": files })
                }
                // A write failed partway: the parts written before it are on disk, so they are listed with the error.
                Ok((files, Some(e))) => json!({ "path": path, "files": files, "error": e.to_string() }),
                Err(e) => json!({ "path": path, "error": e.to_string() }),
            });
        }
        Ok(json!({ "results": results, "split": split, "failed": paths.len() - split }))
    }

    fn split_one_file(
        &mut self,
        requested: &str,
        password: Option<&str>,
        choice: &SplitChoice,
        dir: &Path,
        stems: &mut std::collections::HashSet<String>,
        used: &mut std::collections::HashSet<String>,
    ) -> Result<(Vec<Value>, Option<ToolError>)> {
        let path = self.resolve(requested, false)?;
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "part".into());
        // Parts are named after the file, so a second file of the same name would write over the first one's parts.
        // The name is taken only once this file's parts are about to be written: a file that fails earlier wrote
        // nothing, so a later file of the same name still splits.
        let key = disk_key(dir, &stem);
        if stems.contains(&key) {
            return Err(failed(format!("another file named {stem:?} is already in this split")));
        }
        let bytes = read_input(&path)?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let id = self.session.open(name, Some(path.to_string_lossy().into_owned()), Arc::new(bytes), password).map_err(failed)?;
        let parts = self.split_parts(id, choice);
        self.session.close(id);
        let (parts, titles) = parts?;
        stems.insert(key);
        Ok(write_parts(dir, &stem, &parts, &titles, used))
    }

    /// The parts of the open document `id` as (first page, last page, bytes), and the bookmark titles they start at.
    fn split_parts(&mut self, id: super::DocId, choice: &SplitChoice) -> Result<SplitParts> {
        let mut titles: Vec<(usize, String)> = Vec::new();
        let parts = match choice {
            SplitChoice::Size(bytes) => self.session.split_by_size(id, *bytes).map_err(failed)?,
            SplitChoice::By(by) => self.session.split(id, by).map_err(failed)?,
            SplitChoice::Bookmarks => {
                titles = self.session.bookmark_splits(id);
                if titles.is_empty() {
                    return Err(failed("the document has no top-level bookmarks"));
                }
                self.session.split(id, &pdfcraft_organize::SplitBy::Before(titles.iter().map(|t| t.0).collect())).map_err(failed)?
            }
        };
        Ok((parts, titles))
    }
}

type SplitParts = (Vec<pdfcraft_engine::SplitPart>, Vec<(usize, String)>);

/// How `doc_split` and `doc_split_files` cut a document.
enum SplitChoice {
    Size(usize),
    By(pdfcraft_organize::SplitBy),
    Bookmarks,
}

fn split_choice(a: &Args) -> Result<SplitChoice> {
    let bookmarks = a.opt_bool("bookmarks")?.unwrap_or(false);
    let max_mb = a.opt_num("max_mb")?;
    let chosen = [a.get("every").is_some(), a.get("before").is_some(), bookmarks, max_mb.is_some()].iter().filter(|x| **x).count();
    if chosen != 1 {
        return Err(ToolError::InvalidArgs("pass exactly one of every (pages per file), before (page numbers), bookmarks: true, or max_mb".into()));
    }
    if let Some(mb) = max_mb {
        if !mb.is_finite() || mb <= 0.0 {
            return Err(ToolError::InvalidArgs("max_mb must be positive".into()));
        }
        return Ok(SplitChoice::Size((mb * 1_048_576.0) as usize));
    }
    Ok(match (a.opt_int("every")?, a.opt_ints("before")?) {
        (Some(n), None) if n > 0 => SplitChoice::By(pdfcraft_organize::SplitBy::PageCount(n as usize)),
        (None, Some(b)) if b.is_empty() => return Err(ToolError::InvalidArgs("before must list at least one page number".into())),
        (None, Some(b)) => SplitChoice::By(pdfcraft_organize::SplitBy::Before(one_based(&b)?)),
        _ if bookmarks => SplitChoice::Bookmarks,
        _ => return Err(ToolError::InvalidArgs("every must be a positive page count".into())),
    })
}

/// Writes the parts into `dir` as `<stem>-partK.pdf` (or `<stem>-<bookmark title>.pdf`); `used` holds the names
/// already written in this run, compared case-insensitively, so a repeated name gets -2, -3, ...
/// Returns the parts written and, if a write failed, the error that stopped it; the parts before it stay on disk.
fn write_parts(
    dir: &Path,
    stem: &str,
    parts: &[pdfcraft_engine::SplitPart],
    titles: &[(usize, String)],
    used: &mut std::collections::HashSet<String>,
) -> (Vec<Value>, Option<ToolError>) {
    let mut files = Vec::new();
    for (i, (first, last, bytes)) in parts.iter().enumerate() {
        let safe = |t: &str| t.chars().map(|c| if c.is_alphanumeric() || " -_.,()".contains(c) { c } else { '_' }).collect::<String>();
        let mut base = match titles.iter().find(|t| t.0 + 1 == *first) {
            Some((_, t)) => format!("{stem}-{}", safe(t)),
            None => format!("{stem}-part{}", i + 1),
        };
        // A file name is at most 255 bytes: keep the base to 200, cut between characters, which leaves room for ".pdf" and a -N suffix.
        if let Some((end, _)) = base.char_indices().find(|(at, c)| at + c.len_utf8() > 200) {
            base.truncate(end);
        }
        let file = format!("{base}.pdf");
        // Equal titles (or titles that sanitize alike) get -2, -3, ... so no part overwrites another; compared case-insensitively.
        // Compared as written to disk, after `child` sanitizes, so `a:b` and `a_b` count as the same name.
        let mut unique = file;
        let mut n = 1;
        while !used.insert(disk_key(dir, &unique)) {
            n += 1;
            unique = format!("{base}-{n}.pdf");
        }
        let path = child(dir, &unique);
        if let Err(e) = write_atomic(&path, bytes) {
            return (files, Some(e));
        }
        files.push(json!({ "path": path.to_string_lossy(), "first_page": first, "last_page": last }));
    }
    (files, None)
}

/// The name `child` writes `name` as inside `dir`, lowercased, so names that land on the same file compare equal.
fn disk_key(dir: &Path, name: &str) -> String {
    child(dir, name).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// One `boxes_outside` entry of `page_set_box`: 1-based page, box name as `box` takes it, and the
/// stored rectangle in PDF user space.
fn box_outside(b: &pdfcraft_engine::BoxOutside) -> Value {
    use pdfcraft_engine::PageBox;
    let name = match b.which {
        PageBox::Media => "media",
        PageBox::Crop => "crop",
        PageBox::Bleed => "bleed",
        PageBox::Trim => "trim",
        PageBox::Art => "art",
    };
    json!({ "page": b.page.saturating_add(1), "box": name, "rect_user_space": b.rect })
}

/// `shared_measures`: absent or "split" gives scaled pages their own copy of a shared scale; a
/// list of `{ "measure": [num, gen], "use": [num, gen] }` points them at a matching one.
fn shared_choice(a: &Args) -> Result<pdfcraft_engine::SharedMeasures> {
    use pdfcraft_engine::SharedMeasures;
    let bad = || {
        ToolError::InvalidArgs("shared_measures must be \"split\" or a list of { measure: [number, generation], use: [number, generation] }".into())
    };
    let reference = |v: Option<&Value>| -> Result<pdfcraft_cos::ObjRef> {
        let pair = v.and_then(Value::as_array).filter(|p| p.len() == 2).ok_or_else(bad)?;
        let num = pair.first().and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).ok_or_else(bad)?;
        let generation = pair.get(1).and_then(Value::as_u64).and_then(|g| u16::try_from(g).ok()).ok_or_else(bad)?;
        Ok(pdfcraft_cos::ObjRef::new(num, generation))
    };
    match a.get("shared_measures") {
        None => Ok(SharedMeasures::Split),
        Some(Value::String(s)) if s == "split" => Ok(SharedMeasures::Split),
        Some(Value::Array(items)) => {
            let mut pairs = Vec::with_capacity(items.len());
            for item in items {
                let o = item.as_object().filter(|o| o.len() == 2).ok_or_else(bad)?;
                pairs.push((reference(o.get("measure"))?, reference(o.get("use"))?));
            }
            Ok(SharedMeasures::Reuse(pairs))
        }
        Some(_) => Err(bad()),
    }
}
