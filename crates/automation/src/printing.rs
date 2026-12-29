//! Printing tools: list printers, and print (or save the print-ready PDF) with Acrobat's Print
//! dialog options.

use pdfcraft_engine::PrinterMarks;
use pdfcraft_engine::print::{self, Binding, BookletSubset, Layout, Orientation, PAPERS, PageOrder, SizeMode, Subset, spool};
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError, failed, write_atomic};

/// The job's two-sided setting for `doc_print`'s `duplex`: `printer` sends none, so the printer's
/// own default applies (as the Print dialog's Printer default, #2422), except that cut and stack
/// needs single-sided sheets.
fn duplex(value: &str, cut_stack: bool) -> Result<Option<spool::Duplex>> {
    Ok(match value {
        "printer" if cut_stack => Some(spool::Duplex::Off),
        "printer" => None,
        "off" => Some(spool::Duplex::Off),
        "long-edge" if cut_stack => return Err(bad("cut-and-stack printing needs duplex off (single-sided sheets)")),
        "short-edge" if cut_stack => return Err(bad("cut-and-stack printing needs duplex off (single-sided sheets)")),
        "long-edge" => Some(spool::Duplex::LongEdge),
        "short-edge" => Some(spool::Duplex::ShortEdge),
        d => return Err(bad(format!("unknown duplex {d:?}"))),
    })
}

/// [`duplex`] for a job laid out as `layout`: the name is checked either way, and a booklet
/// decides two-sided itself (#2707) as far as the printer's driver takes it, as the Print dialog
/// does (`print::booklet_job_duplex`). `two_sided` says whether it does; it is only asked for a
/// booklet's both sides, the one job it changes.
fn job_duplex(value: &str, layout: &Layout, two_sided: impl FnOnce() -> Option<bool>) -> Result<Option<spool::Duplex>> {
    let chosen = duplex(value, matches!(layout, Layout::Multiple { order: PageOrder::CutStack, .. }))?;
    Ok(match layout {
        Layout::Booklet { subset: BookletSubset::BothSides, .. } => print::booklet_job_duplex(BookletSubset::BothSides, two_sided()),
        Layout::Booklet { subset, .. } => print::booklet_job_duplex(*subset, None),
        _ => chosen,
    })
}

/// `printer` (a name, or "default" for the default printer) in `printers`; `None` when the list
/// has no such printer.
fn printer_in(printers: Vec<spool::Printer>, printer: &str) -> Option<spool::Printer> {
    printers.into_iter().find(|p| if printer == "default" { p.default } else { p.name == printer })
}

/// What `doc_print`'s `marks` may name.
const MARK_NAMES: &str = "marks must be a list of all, trim, bleed, registration, color_bars and page_info";

/// `doc_print`'s `marks` and `marks_weight`: the printer's marks to print around each page, or
/// `None` when none are asked for. The information line names the document (`name`) and the
/// date (`today`, year, month, day).
fn printer_marks(a: &Args, layout: &Layout, name: &str, (y, m, d): (i64, u32, u32)) -> Result<Option<PrinterMarks>> {
    let Some(asked) = a.get("marks") else {
        return if a.get("marks_weight").is_some() { Err(bad("marks_weight needs marks")) } else { Ok(None) };
    };
    let names = asked.as_array().filter(|names| !names.is_empty()).ok_or_else(|| bad(MARK_NAMES))?;
    let mut marks = PrinterMarks {
        trim: false,
        bleed: false,
        registration: false,
        color_bars: false,
        page_info: false,
        label: name.to_string(),
        date: format!("{y:04}-{m:02}-{d:02}"),
        ..PrinterMarks::default()
    };
    for mark in names {
        match mark.as_str() {
            Some("all") => (marks.trim, marks.bleed, marks.registration, marks.color_bars, marks.page_info) = (true, true, true, true, true),
            Some("trim") => marks.trim = true,
            Some("bleed") => marks.bleed = true,
            Some("registration") => marks.registration = true,
            Some("color_bars") => marks.color_bars = true,
            Some("page_info") => marks.page_info = true,
            _ => return Err(bad(MARK_NAMES)),
        }
    }
    marks.line_weight = a.opt_num("marks_weight")?.unwrap_or(0.25);
    if !PrinterMarks::WEIGHTS.contains(&marks.line_weight) {
        return Err(bad(format!("marks_weight must be from {} to {} points", PrinterMarks::WEIGHTS.start(), PrinterMarks::WEIGHTS.end())));
    }
    if !matches!(layout, Layout::Size(_)) {
        return Err(bad("printer marks print one page a sheet: use layout fit, actual, shrink or custom"));
    }
    Ok(Some(marks))
}

/// An invalid-arguments error saying `m`.
fn bad(m: impl Into<String>) -> ToolError {
    ToolError::InvalidArgs(m.into())
}

/// `doc_print`'s `paper`, by its name or a short form ("Letter", "ARCH D"), as its `PAPERS`
/// index and size; US Letter when none is given.
///
/// `pub(crate)` so Create answers the same names as Print: `doc_create` takes a `page_size` that
/// may be a paper name, and a second copy of this table would drift from this one.
pub(crate) fn paper_named(name: Option<&str>) -> Result<(usize, (f64, f64))> {
    let mut papers = PAPERS.iter().enumerate();
    let found = match name {
        None => papers.next(),
        Some(p) => papers.find(|(_, (n, _))| {
            n.eq_ignore_ascii_case(p)
                || n.replace("US ", "").eq_ignore_ascii_case(p)
                || n.split(" (").next().is_some_and(|name| name.eq_ignore_ascii_case(p))
        }),
    };
    found.map(|(index, (_, size))| (index, *size)).ok_or_else(|| {
        bad(format!(
            "unknown paper {:?}; choose one of {}",
            name.unwrap_or_default(),
            PAPERS.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(", ")
        ))
    })
}

/// Parse explicit custom dimensions like "300x500", "300 x 500", "300x500 pt", "300pt x 500pt", "Custom.300x500".
fn parse_custom_dimensions(s: &str) -> Option<(f64, f64)> {
    let s = s.trim().trim_start_matches("Custom.").trim_start_matches("custom.").trim();
    let (w_str, h_str) = s.split_once(['x', 'X', '*'])?;
    let parse_dim = |d: &str| {
        let d = d.trim().trim_end_matches("points").trim_end_matches("pt").trim();
        d.parse::<f64>().ok()
    };
    let w = parse_dim(w_str)?;
    let h = parse_dim(h_str)?;
    if w.is_finite() && h.is_finite() && w >= 72.0 && h >= 72.0 && w <= 14400.0 && h <= 14400.0 { Some((w, h)) } else { None }
}

/// `doc_print`'s `paper`, by its name, short form, driver-detected paper name, or custom dimensions.
/// Returns `((width, height), media_name)`.
fn resolve_paper(name: Option<&str>, printer: Option<&str>) -> Result<((f64, f64), Option<String>)> {
    if let Some(p) = name {
        // 1. Match standard PAPERS presets.
        for (index, (n, size)) in PAPERS.iter().enumerate() {
            if n.eq_ignore_ascii_case(p)
                || n.replace("US ", "").eq_ignore_ascii_case(p)
                || n.split(" (").next().is_some_and(|label| label.eq_ignore_ascii_case(p))
            {
                let media = print::cups_media(index).map(String::from);
                return Ok((*size, media));
            }
        }
        // 2. Match detected driver papers for the given printer.
        if let Some(printer_name) = printer {
            let driver_papers = spool::printer_papers(printer_name);
            if let Some((name, size)) = driver_papers.iter().find(|(n, _)| n.eq_ignore_ascii_case(p)) {
                return Ok((*size, Some(print::paper_media(Some(name), *size))));
            }
        }
        // 3. Match custom dimensions ("<w>x<h>").
        if let Some(size) = parse_custom_dimensions(p) {
            return Ok((size, Some(print::paper_media(None, size))));
        }
        // 4. Explicit units request the same stock as point dimensions.
        if let Some(size) = paper_size(p) {
            return Ok((size, Some(print::paper_media(None, size))));
        }
        return Err(bad(format!(
            "unknown paper {p:?}; choose one of {}, a paper from printer_papers, or a size such as 8.5x14in or 210x297mm (1 to 200 inches a side)",
            PAPERS.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(", ")
        )));
    }

    // When paper is omitted and a printer is given, use the printer's configured default paper if readable.
    if let Some(printer_name) = printer
        && let Some((name, size)) = spool::printer_default_paper(printer_name)
    {
        return Ok((size, Some(print::paper_media(Some(&name), size))));
    }

    let (name, size) = PAPERS[0];
    let media = print::paper_media(Some(name), size);
    Ok((size, Some(media)))
}

/// The spooler job for `doc_print` to `printer`. It feeds the paper the PDF was laid out on
/// (as `media` after the driver's `options`) rather than the queue's default paper, which a job
/// naming none got (A4 under Letter sheets on the queue in #3752), and tells CUPS which way the
/// laid-out `sheets` run, as the Print dialog does (#2713): an orientation the caller chose in
/// `options` stands. It asks the driver for grayscale only when the pages aren't grey pictures
/// already ([`print::driver_needs_grayscale`]). Any caller-supplied `media` option (case-insensitive)
/// is replaced by the laid-out paper's media.
fn spool_job(
    a: &Args,
    printer: &str,
    title: String,
    duplex: Option<spool::Duplex>,
    media: Option<&str>,
    raster: Option<&print::Raster>,
    sheets: &[print::Sheet],
) -> Result<spool::Job> {
    let options = match a.get("options") {
        None => Vec::new(),
        Some(Value::Object(m)) => m
            .iter()
            .map(|(k, v)| match v.as_str() {
                Some(v) => Ok((k.clone(), v.to_string())),
                None => Err(bad(format!("options.{k} must be a string (a choice from printer_options)"))),
            })
            .collect::<Result<Vec<_>>>()?,
        Some(_) => return Err(bad("options must be an object of option keys and choices from printer_options")),
    };
    Ok(spool::Job {
        printer: if printer == "default" { None } else { Some(printer.to_string()) },
        copies: a.opt_int("copies")?.unwrap_or(1).clamp(1, 999) as u32,
        collate: a.opt_bool("collate")?.unwrap_or(true),
        duplex,
        scaling: spool::Scaling::Exact,
        grayscale: print::driver_needs_grayscale(a.opt_bool("grayscale")?.unwrap_or(false), raster),
        // Set when the copy sent is made grey (`spooler_copy`, #5806).
        grey_pages: false,
        title,
        options: {
            let mut options: Vec<(String, String)> = options.into_iter().filter(|(k, _)| !k.eq_ignore_ascii_case("media")).collect();
            if let Some(m) = media {
                options.push(("media".to_string(), m.to_string()));
            }
            print::add_cups_orientation(&mut options, sheets);
            options
        },
        driver_settings: None,
        windows_route: Default::default(),
    })
}

impl Automation {
    /// Print production ▸ Convert colours: every colour on the pages in gray, rgb or cmyk.
    pub(crate) fn convert_colours(&mut self, a: &Args) -> Result<Value> {
        let n = self.doc(a)?.info.pages.len();
        let pages = match a.opt_ints("pages")? {
            Some(_) => self.pages(a, "pages")?,
            None => (0..n).collect(),
        };
        let target = match a.opt_str("to")?.unwrap_or("gray") {
            "gray" | "grayscale" => pdfcraft_engine::ColourTarget::Gray,
            "rgb" => pdfcraft_engine::ColourTarget::Rgb,
            "cmyk" => pdfcraft_engine::ColourTarget::Cmyk,
            other => return Err(ToolError::InvalidArgs(format!("unknown target {other:?} (gray, rgb, cmyk)"))),
        };
        let settings = pdfcraft_engine::ConvertColours {
            target,
            preserve_black: a.opt_bool("preserve_black")?.unwrap_or(true),
            images: a.opt_bool("images")?.unwrap_or(true),
            annotations: a.opt_bool("annotations")?.unwrap_or(false),
            keep_unknown_spots: false,
        };
        let id = self.doc(a)?.id;
        let found = self.session.count_colours(id, &pages, &settings);
        if found.colours == 0 && found.images == 0 {
            return Ok(json!({ "colours": 0, "images": 0, "images_left": found.images_left, "pages": 0, "loses_conformance": [] }));
        }
        // PDF/X has no declaration of its own here: it always carries an output intent.
        let declared = self.doc(a)?.standards();
        let pdfa = declared.pdfa.map(|(part, level)| format!("PDF/A-{part}{}", level.to_lowercase()));
        let loses: Vec<String> = pdfa.into_iter().chain(declared.output_intents.iter().map(|i| format!("output intent {i}"))).collect();
        let r = self.apply(a, pdfcraft_engine::Edit::ConvertColours { pages, settings })?;
        Ok(json!({
            "colours": found.colours,
            "images": found.images,
            "images_left": found.images_left,
            "pages": found.pages,
            "loses_conformance": loses,
            "undo": r["undo"],
        }))
    }

    /// `printers`: the system's printers, the default marked, and each one's two-sided support
    /// where the spooler reports it.
    pub(crate) fn printers(&self) -> Result<Value> {
        let list: Vec<Value> = spool::printers()
            .into_iter()
            .map(|p| {
                let mut v = json!({ "name": p.name, "default": p.default });
                if let Some(two_sided) = p.two_sided {
                    v["two_sided"] = json!(two_sided);
                }
                v
            })
            .collect();
        Ok(json!({ "count": list.len(), "printers": list }))
    }

    pub(crate) fn printer_options(&self, a: &Args) -> Result<Value> {
        let printer = a.str("printer")?;
        let list: Vec<Value> = spool::printer_options(printer)
            .into_iter()
            .map(|o| {
                let choices: Vec<Value> = o.choices.iter().map(|(value, label)| json!({ "value": value, "label": label })).collect();
                json!({ "key": o.key, "label": o.label, "group": o.group, "default": o.default, "choices": choices })
            })
            .collect();
        Ok(json!({ "printer": printer, "count": list.len(), "options": list }))
    }

    /// `printer_papers`: the paper sizes (names and dimensions in points) and default paper
    /// reported by the printer driver.
    pub(crate) fn printer_papers(&self, a: &Args) -> Result<Value> {
        let printer = a.str("printer")?;
        let resolved = if printer == "default" {
            spool::printers().into_iter().find(|p| p.default).map(|p| p.name).unwrap_or_else(|| printer.to_string())
        } else {
            printer.to_string()
        };
        let (papers, default_paper) = spool::printer_paper_info(&resolved);
        let list: Vec<Value> = papers.into_iter().map(|(name, (width, height))| json!({ "name": name, "width": width, "height": height })).collect();
        let default_val = default_paper.map(|(name, (width, height))| json!({ "name": name, "width": width, "height": height }));
        Ok(json!({ "printer": printer, "count": list.len(), "papers": list, "default": default_val }))
    }

    /// `doc_print`: lay the document out with the Print dialog's options, then save the
    /// print-ready PDF to `path` or send it to `printer` with the chosen paper.
    pub(crate) fn doc_print(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let (id, count) = (doc.id, doc.info.pages.len());
        let labels: Vec<String> = doc.info.pages.iter().map(|p| p.label.clone()).collect();
        let subset = match a.opt_str("subset")?.unwrap_or("all") {
            "all" => Subset::All,
            "odd" => Subset::Odd,
            "even" => Subset::Even,
            s => return Err(bad(format!("unknown subset {s:?}"))),
        };
        let pages = print::select_pages(count, a.opt_str("pages")?, &labels, subset, a.opt_bool("reverse")?.unwrap_or(false))
            .map_err(|e| bad(e.to_string()))?;
        let layout = match a.opt_str("layout")?.unwrap_or("fit") {
            "custom" => Layout::Size(SizeMode::Custom(a.opt_num("scale")?.ok_or_else(|| bad("custom needs scale (percent)"))?)),
            "multiple" => {
                // Custom pages per sheet: `cols` across by `rows` down, both or neither.
                let grid = match (a.opt_int("cols")?, a.opt_int("rows")?) {
                    (None, None) => None,
                    (Some(cols), Some(rows)) => {
                        if a.opt_int("per_sheet")?.is_some() {
                            return Err(bad("give per_sheet, or cols and rows, not both"));
                        }
                        let grid = usize::try_from(cols).ok().zip(usize::try_from(rows).ok()).and_then(|(cols, rows)| Layout::grid(cols, rows));
                        Some(grid.ok_or_else(|| bad(format!("cols and rows must each be 1 to {}", print::MAX_GRID)))?)
                    }
                    _ => return Err(bad("a custom grid needs both cols and rows")),
                };
                let per = a.opt_int("per_sheet")?.unwrap_or(2).clamp(1, 256) as usize;
                let order = match a.opt_str("order")?.unwrap_or("horizontal") {
                    "horizontal" => PageOrder::Horizontal,
                    "horizontal-reversed" => PageOrder::HorizontalReversed,
                    "vertical" => PageOrder::Vertical,
                    "vertical-reversed" => PageOrder::VerticalReversed,
                    "cut-stack" => PageOrder::CutStack,
                    o => return Err(bad(format!("unknown order {o:?}"))),
                };
                match grid.unwrap_or_else(|| Layout::multiple(per)) {
                    Layout::Multiple { cols, rows, per_sheet, custom, .. } => Layout::Multiple {
                        cols,
                        rows,
                        per_sheet,
                        order,
                        border: a.opt_bool("border")?.unwrap_or(false),
                        auto_rotate: a.opt_bool("auto_rotate")?.unwrap_or(true),
                        custom,
                    },
                    l => l,
                }
            }
            "booklet" => Layout::Booklet {
                subset: match a.opt_str("booklet_subset")?.unwrap_or("both") {
                    "both" => BookletSubset::BothSides,
                    "front" => BookletSubset::FrontOnly,
                    "back" => BookletSubset::BackOnly,
                    s => return Err(bad(format!("unknown booklet_subset {s:?}"))),
                },
                binding: if a.opt_str("binding")? == Some("right") { Binding::Right } else { Binding::Left },
                creep: a.opt_num("creep")?.unwrap_or(0.0),
            },
            "poster" => Layout::Poster {
                scale: a.opt_num("scale")?.unwrap_or(200.0),
                overlap: a.opt_num("overlap")?.unwrap_or(18.0),
                cut_marks: a.opt_bool("cut_marks")?.unwrap_or(true),
            },
            l => Layout::Size(print::names::parse_size_mode(l, 100.0).ok_or_else(|| bad(format!("unknown layout {l:?}")))?),
        };
        let marks = printer_marks(a, &layout, &self.doc(a)?.name, self.session.today())?;
        let printer = a.opt_str("printer")?;
        // The printer whose driver a booklet's both sides were decided for. The job goes to it by
        // name, so "default" can't become another printer while the document is rendered. The
        // queues are listed without asking every driver (#2192); only this one is asked.
        let mut asked = None;
        let duplex = job_duplex(a.opt_str("duplex")?.unwrap_or("off"), &layout, || {
            asked = printer.and_then(|p| printer_in(spool::printer_queues(), p));
            spool::two_sided(&asked.as_ref()?.name)
        })?;
        if (a.opt_int("cols")?.is_some() || a.opt_int("rows")?.is_some()) && !matches!(layout, Layout::Multiple { .. }) {
            return Err(bad("cols and rows need layout multiple"));
        }
        if a.opt_str("order")? == Some("cut-stack") && !matches!(layout, Layout::Multiple { .. }) {
            return Err(bad("cut-stack order needs layout multiple"));
        }
        let orientation = match a.opt_str("orientation")?.unwrap_or("auto") {
            "auto" => Orientation::Auto,
            "portrait" => Orientation::Portrait,
            "landscape" => Orientation::Landscape,
            o => return Err(bad(format!("unknown orientation {o:?}"))),
        };
        let content = a.opt_str("comments_forms")?.unwrap_or("document-and-markups");
        let content = print::names::parse_content(content).ok_or_else(|| bad(format!("unknown comments_forms {content:?}")))?;
        // Use the same queue for duplex detection, paper discovery and submission, even if the
        // system default changes while the document is rendered.
        let resolved_printer = printer.map(|p| {
            if let Some(asked) = &asked {
                asked.name.clone()
            } else if p == "default" {
                spool::printer_queues().into_iter().find(|pr| pr.default).map(|pr| pr.name).unwrap_or_else(|| p.to_string())
            } else {
                p.to_string()
            }
        });
        let (paper, media) = resolve_paper(a.opt_str("paper")?, resolved_printer.as_deref())?;
        // Print as image (Acrobat's Advanced Print Setup): pictures at `dpi`, grey when
        // `grayscale` is also asked for.
        // App-managed colour converts those pictures into the printer's profile, and black_only
        // makes them black and white, so either prints as image whether or not as_image is given.
        let colour = self.managed_colour(a)?;
        let black_only = a.opt_bool("black_only")?.unwrap_or(false);
        if black_only && colour.is_some() {
            return Err(bad("black_only prints black and white pictures: leave out color_management app"));
        }
        let as_image = match a.opt_bool("as_image")? {
            Some(false) if colour.is_some() => return Err(bad("color_management app prints the pages as images: leave out as_image false")),
            Some(false) if black_only => return Err(bad("black_only prints the pages as images: leave out as_image false")),
            asked => asked.unwrap_or(false) || colour.is_some() || black_only,
        };
        let raster = if as_image {
            let dpi = a.opt_num("dpi")?.unwrap_or(300.0);
            if !(72.0..=600.0).contains(&dpi) {
                return Err(bad("dpi must be between 72 and 600"));
            }
            Some(print::Raster { dpi, grayscale: a.opt_bool("grayscale")?.unwrap_or(false), black_only, colour })
        } else {
            None
        };
        if marks.is_some() && raster.is_some() {
            return Err(bad("printer marks print with the pages as they are: leave out as_image and color_management app"));
        }
        // A document that allows only low-resolution printing is later forced to print as
        // pictures in Session::print_pdf_marked. Refuse marks here, before Will Print runs
        // and could change the document for a print that then fails. A document that allows
        // no printing gets the engine's permission error instead.
        let doc = self.doc(a)?;
        if marks.is_some() && doc.allows_printing() && doc.permissions().is_some_and(|p| !p.print_high_quality()) {
            return Err(bad(
                "printer marks print with the pages as they are, not as pictures: a document that allows only low-resolution printing always prints as pictures",
            ));
        }
        let sizes: Vec<(f64, f64)> = self.doc(a)?.info.pages.iter().map(|p| (p.width as f64, p.height as f64)).collect();
        // Print a selected area: points from the top-left of the displayed page, as other tools
        // take rectangles; the print crate takes it y up.
        let area = match crate::content::rect_arg(a, "area")? {
            None => None,
            Some(r) => {
                let [page] = pages.as_slice() else { return Err(bad("area prints one page: give pages as a single page")) };
                let Some(&(_, h)) = sizes.get(*page) else { return Err(bad("area's page is not in the document")) };
                Some([r[0].min(r[2]), h - r[1].max(r[3]), r[0].max(r[2]), h - r[1].min(r[3])])
            }
        };
        if marks.is_some() && area.is_some() {
            return Err(bad("area prints part of a page, without printer marks: leave out one or the other"));
        }
        let settings = print::Settings { pages, paper, orientation, layout, content, raster, crops: Vec::new(), area };
        let allows = self.doc(a)?.allows_printing();
        let laid_out = self.printed_sheets(id, &sizes, &settings, marks.as_ref().filter(|_| allows))?;
        let sheets = laid_out.len();
        // Where it goes is checked before the Will Print actions run, so a call that can't print
        // doesn't change the document.
        let record = a.opt_bool("record")?.unwrap_or(false);
        let destination = match (a.opt_str("path")?, printer) {
            (None, printer) if record => Destination::Record(spool_job(
                a,
                resolved_printer.as_deref().or(printer).unwrap_or("default"),
                self.doc(a)?.name.clone(),
                duplex,
                media.as_deref(),
                settings.raster.as_ref(),
                &laid_out,
            )?),
            (Some(p), None) if !record => Destination::File(self.resolve(p, true)?),
            (None, Some(printer)) => {
                let actual_printer = resolved_printer.as_deref().unwrap_or(printer);
                Destination::Printer(spool_job(
                    a,
                    actual_printer,
                    self.doc(a)?.name.clone(),
                    duplex,
                    media.as_deref(),
                    settings.raster.as_ref(),
                    &laid_out,
                )?)
            }
            _ => {
                return Err(bad(
                    "pass either path (save the print-ready PDF), printer (a name from printers, or \"default\"), or record (the recording printer, without path)",
                ));
            }
        };
        // A recorder already at its job or byte limit refuses before the actions can change anything.
        // A job too big for the room left is only refused after them, once its size is known.
        if matches!(destination, Destination::Record(_)) && !self.recorder.has_room() {
            return Err(failed("the recording printer is full; save or clear its recordings with print_recordings"));
        }
        // The document's Will Print actions run first: what they change is printed (#269).
        let scripts = if self.doc(a)?.allows_printing() {
            self.session.run_document_actions(id, pdfcraft_engine::js::DocumentScriptEvent::WillPrint)
        } else {
            Default::default()
        };
        let bytes = self.session.print_pdf_marked(id, &settings, marks.as_ref()).map_err(failed)?;
        let mut out = json!({ "sheets": sheets, "pages": settings.pages.len(), "bytes": bytes.len() });
        if let Some(c) = settings.raster.as_ref().and_then(|r| r.colour.as_ref()) {
            out["color_management"] =
                json!({ "profile": c.profile.name(), "rendering_intent": c.intent.id(), "black_point_compensation": c.black_point });
        }
        if !scripts.is_empty() {
            out["will_print"] = crate::a11y::form_tools::js_output_json(&scripts);
        }
        match destination {
            Destination::File(path) => {
                write_atomic(&path, &bytes)?;
                out["path"] = json!(path.to_string_lossy());
            }
            Destination::Printer(mut job) => {
                // A GDI (v3) driver gets transparent sheets flattened (#6155, #5838, #5940); XPS
                // (v4) drivers print them as they are.
                let flatten = job.printer.as_deref().is_some_and(spool::gdi_driver);
                let bytes = pdfcraft_engine::spooler::spooler_copy(bytes, &mut job, flatten);
                out["job"] = json!(spool::submit(&bytes, &job).map_err(|e| failed(e.to_string()))?);
            }
            Destination::Record(mut job) => {
                keep_printer_chosen(&mut job, printer.is_some());
                // The copy the spooler would get on this system; no driver is asked, so none is
                // flattened for.
                let bytes = pdfcraft_engine::spooler::spooler_copy(bytes, &mut job, false);
                let recording = print::record::record(&bytes, &job, &self.recorder).map_err(|e| failed(e.to_string()))?;
                out["recording"] = serde_json::to_value(&*recording).map_err(|e| failed(e.to_string()))?;
            }
        }
        Ok(out)
    }

    /// The recording printer's jobs this session, without their PDFs; with `save_dir`, each job's
    /// PDF and a summary written there; with `clear`, the recorder emptied afterwards.
    pub(crate) fn print_recordings(&mut self, a: &Args) -> Result<Value> {
        // Every argument is read before anything is written.
        let clear = a.opt_bool("clear")?.unwrap_or(false);
        let save_dir = a.opt_str("save_dir")?;
        let jobs = self.recorder.recordings();
        let listed: Vec<&print::record::Recording> = jobs.iter().map(|job| &**job).collect();
        let mut out = json!({ "what": print::record::SUBMITTED_ONLY, "jobs": listed });
        if let Some(dir) = save_dir {
            let dir = self.resolve(dir, true)?;
            std::fs::create_dir_all(&dir).map_err(|e| failed(e.to_string()))?;
            let files = save_recordings(&dir, &jobs)?;
            out["files"] = json!(files.iter().map(|f| f.to_string_lossy()).collect::<Vec<_>>());
        }
        if clear {
            self.recorder = print::record::Recorder::new();
        }
        Ok(out)
    }

    /// The sheets `settings` lay the pages of `id` (displayed `sizes`) out on, as the print
    /// copy has them: with `marks`, the pages are measured on a scratch copy the marks widen, so a
    /// page the marks turn landscape lays out, and is spooled, as a landscape sheet. Marks that
    /// would widen a page past the largest page a PDF can have fail here, before the Will Print
    /// actions run and could change the document for a print that then fails.
    fn printed_sheets(
        &self,
        id: pdfcraft_engine::DocId,
        sizes: &[(f64, f64)],
        settings: &print::Settings,
        marks: Option<&PrinterMarks>,
    ) -> Result<Vec<print::Sheet>> {
        let marked = match marks {
            Some(m) => Some(self.session.check_printer_marks(id, &settings.pages, m).map_err(failed)?),
            None => None,
        };
        print::layout(marked.as_deref().unwrap_or(sizes), settings).map_err(|e| bad(e.to_string()))
    }
}

/// Where `doc_print` sends the sheets: a print-ready PDF file, a printer's queue, or the
/// recording printer.
enum Destination {
    File(std::path::PathBuf),
    Printer(spool::Job),
    Record(spool::Job),
}

/// "WxH" with a unit (in, mm, cm or pt) as a portrait paper size in points; each side 1 to 200
/// inches (PDF's own page limit).
fn paper_size(spec: &str) -> Option<(f64, f64)> {
    let s = spec.trim().to_ascii_lowercase();
    let (body, per_point) = [("in", 1.0 / 72.0), ("mm", 25.4 / 72.0), ("cm", 2.54 / 72.0), ("pt", 1.0)]
        .into_iter()
        .find_map(|(unit, per_point)| s.strip_suffix(unit).map(|b| (b, per_point)))?;
    let (w, h) = body.split_once('x')?;
    let side = |t: &str| t.trim().parse::<f64>().ok().map(|v| v / per_point).filter(|v| (72.0..=14_400.0).contains(v));
    let (w, h) = (side(w)?, side(h)?);
    Some((w.min(h), w.max(h)))
}

/// A printer named for its paper and two-sided default counts as chosen in a recording, "default"
/// too when the system has no default queue (which `spool_job` turns into no printer at all). The
/// recorder never keeps the name.
fn keep_printer_chosen(job: &mut spool::Job, named: bool) {
    if named && job.printer.as_deref().is_none_or(str::is_empty) {
        job.printer = Some("default".into());
    }
}

/// Writes each job's PDF as `job-<n>.pdf` and every job's summary as `recording.json` in `dir`.
/// A name already taken, by a file or a link, moves on to `job-<n> (2).pdf` and so on, so nothing
/// is replaced or written through a link; `recording.json` names each PDF as written.
fn save_recordings(dir: &std::path::Path, jobs: &[std::sync::Arc<print::record::Recording>]) -> Result<Vec<std::path::PathBuf>> {
    let write = |stem: String, ext: &str, bytes: &[u8]| {
        let first = dir.join(format!("{stem}.{ext}"));
        let others = (2..=1000).map(|n| dir.join(format!("{stem} ({n}).{ext}")));
        crate::batch::write_new_first(dir, std::iter::once(first).chain(others), bytes)?
            .ok_or_else(|| failed(format!("all 1000 names for {stem}.{ext} are taken")))
    };
    let mut written = Vec::new();
    let mut listed = Vec::new();
    for (n, job) in jobs.iter().enumerate() {
        let path = write(format!("job-{}", n.saturating_add(1)), "pdf", &job.pdf)?;
        let name = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        listed.push(json!({ "pdf": name, "job": &**job }));
        written.push(path);
    }
    let summary = json!({ "what": print::record::SUBMITTED_ONLY, "jobs": listed });
    let text = serde_json::to_string_pretty(&summary).map_err(|e| failed(e.to_string()))?;
    written.push(write("recording".into(), "json", text.as_bytes())?);
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A named printer is recorded as chosen whether or not the system has a default queue to
    /// stand for "default"; an unnamed job stays unchosen.
    #[test]
    fn a_named_printer_is_chosen_with_or_without_a_default_queue() {
        let job = |printer: Option<&str>| spool::Job { printer: printer.map(String::from), ..Default::default() };
        let mut no_queue = job(None);
        keep_printer_chosen(&mut no_queue, true);
        assert!(no_queue.printer.is_some());
        let mut queue = job(Some("Some Queue"));
        keep_printer_chosen(&mut queue, true);
        assert_eq!(queue.printer.as_deref(), Some("Some Queue"));
        let mut unnamed = job(None);
        keep_printer_chosen(&mut unnamed, false);
        assert!(unnamed.printer.is_none());
    }

    /// A job with Windows driver-dialog settings says so the same way in the recording returned at
    /// once, in the recorder's list and in the saved summary, and none of them keeps the bytes.
    #[test]
    fn a_recording_says_the_same_about_driver_settings_everywhere() {
        let mut bytes = vec![0u8; 220];
        let device: Vec<u8> = "ZZ-SETTINGS-MARK".encode_utf16().flat_map(u16::to_le_bytes).collect();
        bytes[..device.len()].copy_from_slice(&device);
        bytes[68..70].copy_from_slice(&220u16.to_le_bytes());
        let dev_mode = craft_print::rgb::DevMode::from_bytes(bytes).unwrap();
        let job = spool::Job {
            printer: Some("ZZ-TEST".into()),
            driver_settings: Some(craft_print::DriverSettings::new("ZZ-TEST", dev_mode)),
            ..spool::Job::default()
        };
        let pdf = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";
        let recorder = print::record::Recorder::new();
        let at_once = print::record::record(pdf, &job, &recorder).unwrap();
        let listed = recorder.recordings();
        let dir = tempfile::tempdir().unwrap();
        save_recordings(dir.path(), &listed).unwrap();
        let text = std::fs::read_to_string(dir.path().join("recording.json")).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        assert!(at_once.settings.driver_settings, "the result says the job had driver settings");
        assert!(listed[0].settings.driver_settings, "the recorder's list says so too");
        assert_eq!(saved["jobs"][0]["job"]["settings"]["driver_settings"], true, "and the saved summary");
        assert!(std::sync::Arc::ptr_eq(&at_once, &listed[0]), "the result is the recorder's own record");
        assert!(!text.contains("ZZ-SETTINGS-MARK") && !at_once.summary_json().contains("ZZ-SETTINGS-MARK"), "no settings bytes are kept");
    }

    /// #2707: a booklet sets two-sided itself whatever `duplex` asks; a bad name is still an error.
    /// #5772: its both sides leave two-sided to a driver that doesn't take the setting, and only
    /// they look the printer up.
    #[test]
    fn a_booklet_decides_two_sided_itself() {
        let booklet = |subset| Layout::Booklet { subset, binding: Binding::Left, creep: 0.0 };
        let unread = || -> Option<bool> { panic!("the printer's two-sided support is read for nothing") };
        for asked in ["printer", "off", "long-edge", "short-edge"] {
            assert_eq!(job_duplex(asked, &booklet(BookletSubset::BothSides), || Some(true)).ok(), Some(Some(spool::Duplex::ShortEdge)), "{asked}");
            assert_eq!(job_duplex(asked, &booklet(BookletSubset::BothSides), || None).ok(), Some(Some(spool::Duplex::ShortEdge)), "{asked}");
            assert_eq!(job_duplex(asked, &booklet(BookletSubset::BothSides), || Some(false)).ok(), Some(None), "{asked}");
            assert_eq!(job_duplex(asked, &booklet(BookletSubset::FrontOnly), unread).ok(), Some(Some(spool::Duplex::Off)), "{asked}");
            assert_eq!(job_duplex(asked, &booklet(BookletSubset::BackOnly), unread).ok(), Some(Some(spool::Duplex::Off)), "{asked}");
        }
        assert!(job_duplex("sideways", &booklet(BookletSubset::BothSides), || None).is_err());
        assert_eq!(job_duplex("long-edge", &Layout::Size(SizeMode::Fit), unread).ok(), Some(Some(spool::Duplex::LongEdge)), "other layouts keep it");
    }

    /// #5772: a booklet's printer is found by name, or as the default for "default", and only
    /// what the list says about it counts. "default" is found by its name, which the job is sent
    /// to.
    #[test]
    fn a_booklets_printer_comes_from_the_list() {
        let printer = |name: &str, default, two_sided| spool::Printer { name: name.into(), default, two_sided, description: String::new() };
        let list = [printer("Epson", false, Some(false)), printer("Laser", true, Some(true)), printer("Network", false, None)];
        let found = |list: &[spool::Printer], name| printer_in(list.to_vec(), name).map(|p| (p.name, p.two_sided));
        assert_eq!(found(&list, "Epson"), Some(("Epson".into(), Some(false))));
        assert_eq!(found(&list, "Laser"), Some(("Laser".into(), Some(true))));
        assert_eq!(found(&list, "default"), Some(("Laser".into(), Some(true))), "the default printer");
        assert_eq!(found(&list, "Network"), Some(("Network".into(), None)), "the list doesn't say");
        assert_eq!(found(&list, "Gone"), None, "no such printer");
        assert_eq!(found(&list, "epson"), None, "names are exact");
        let default_one_sided = [printer("Epson", true, Some(false)), printer("Laser", false, Some(true))];
        assert_eq!(found(&default_one_sided, "default"), Some(("Epson".into(), Some(false))), "the default printer");
        let without_default = [printer("Epson", false, Some(false))];
        assert_eq!(found(&without_default, "default"), None);
    }

    /// `printer` leaves two-sided to the printer's own default (#2422); cut and stack still asks
    /// for single-sided sheets, and refuses an explicit edge.
    #[test]
    fn duplex_printer_leaves_two_sided_to_the_printer() {
        assert_eq!(duplex("printer", false).ok(), Some(None));
        assert_eq!(duplex("printer", true).ok(), Some(Some(spool::Duplex::Off)));
        assert_eq!(duplex("off", false).ok(), Some(Some(spool::Duplex::Off)));
        assert_eq!(duplex("long-edge", false).ok(), Some(Some(spool::Duplex::LongEdge)));
        assert_eq!(duplex("short-edge", false).ok(), Some(Some(spool::Duplex::ShortEdge)));
        assert!(duplex("long-edge", true).is_err());
        assert!(duplex("sideways", false).is_err());
    }

    /// #2713, #3739: `doc_print` to a printer tells CUPS when every sheet runs landscape, after
    /// the paper, so a landscape sheet is turned onto the portrait paper rather than printed
    /// unrotated and cut off. Portrait and mixed jobs say nothing, and an orientation passed in
    /// `options` stands and isn't sent twice.
    #[test]
    fn printing_landscape_sheets_to_a_printer_asks_cups_to_turn_them() {
        let sheets = |sizes: &[(f64, f64)]| sizes.iter().map(|&size| print::Sheet { size, ..Default::default() }).collect::<Vec<_>>();
        let job = |args: Value, s: &[print::Sheet]| spool_job(&Args(&args), "Office", "a.pdf".into(), None, Some("Letter"), None, s).unwrap().options;
        let media = ("media".to_string(), "Letter".to_string());
        let landscape = sheets(&[(792.0, 612.0), (792.0, 612.0)]);
        let turned = if cfg!(windows) { vec![media.clone()] } else { vec![media.clone(), ("orientation-requested".to_string(), "4".to_string())] };
        assert_eq!(job(json!({}), &landscape), turned);
        assert_eq!(job(json!({}), &sheets(&[(612.0, 792.0)])), vec![media.clone()], "portrait sheets");
        assert_eq!(job(json!({}), &sheets(&[(792.0, 612.0), (612.0, 792.0)])), vec![media.clone()], "a job that mixes them");
        let chosen = ("orientation-requested".to_string(), "5".to_string());
        assert_eq!(job(json!({ "options": { "orientation-requested": "5" } }), &landscape), [chosen, media], "the caller's own choice, once");
    }

    /// #7158: a page shown portrait (crop box 400 x 600) inside a landscape media box. The
    /// marks need room above and below it, so the print copy's page grows to the media box's
    /// width and 72 points taller: 800 x 672, landscape. The job to a printer follows the marked
    /// sheet, not the page as the document shows it.
    #[test]
    fn marks_that_turn_a_page_landscape_turn_its_printer_job_too() {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 800 600] /CropBox [200 0 600 600] >>",
        ];
        let mut pdf = String::from("%PDF-1.7\n");
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
        }
        let xref = pdf.len();
        pdf.push_str("xref\n0 4\n0000000000 65535 f \n");
        for o in offsets {
            pdf.push_str(&format!("{o:010} 00000 n \n"));
        }
        pdf.push_str(&format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"));
        let mut a = Automation::new();
        let id = a.session.open("tall.pdf", None, std::sync::Arc::new(pdf.into_bytes()), None).unwrap();
        let sizes = [(400.0, 600.0)];
        let settings = print::Settings { pages: vec![0], ..Default::default() };
        let marks = PrinterMarks { color_bars: false, page_info: false, bleed: false, ..PrinterMarks::default() };
        let unmarked = a.printed_sheets(id, &sizes, &settings, None).unwrap();
        assert_eq!(print::cups_orientation(&unmarked), None, "the page itself prints portrait");
        let marked = a.printed_sheets(id, &sizes, &settings, Some(&marks)).unwrap();
        let landscape = ("orientation-requested".to_string(), "4".to_string());
        assert_eq!(
            print::cups_orientation(&marked),
            Some(landscape.clone()),
            "the marked sheet runs landscape: {:?}",
            marked.first().map(|s| s.size)
        );
        let job = spool_job(&Args(&json!({})), "Office", "tall.pdf".into(), None, Some("Letter"), None, &marked).unwrap();
        let media = ("media".to_string(), "Letter".to_string());
        assert_eq!(job.options, if cfg!(windows) { vec![media] } else { vec![media, landscape] });
    }

    /// #3752: `doc_print` to a printer sent no paper, so the queue's default paper stood in for
    /// the one the sheets were laid out on (A4 under Letter sheets on the report's queue).
    #[test]
    fn printing_to_a_printer_feeds_the_laid_out_paper() {
        let job = |args: Value, paper_name: Option<&str>| {
            let (_, media) = resolve_paper(paper_name, None).unwrap();
            spool_job(&Args(&args), "Office", "a.pdf".into(), None, media.as_deref(), None, &[]).unwrap()
        };
        let media = |m: &str| ("media".to_string(), m.to_string());
        // US Letter when no paper is asked for, after the driver's own options.
        let letter = job(json!({ "options": { "InputSlot": "Tray3" } }), None);
        assert_eq!(letter.options, [("InputSlot".to_string(), "Tray3".to_string()), media("Letter")]);
        assert_eq!((letter.printer.as_deref(), letter.title.as_str()), (Some("Office"), "a.pdf"));
        // Every paper, by its full name, goes out as its own media name.
        for (i, (name, size)) in PAPERS.iter().enumerate() {
            assert_eq!(resolve_paper(Some(name), None).ok(), Some((*size, Some(print::cups_media(i).unwrap().to_string()))), "{name}");
            assert_eq!(job(json!({}), Some(name)).options, print::media_option(i).into_iter().collect::<Vec<_>>(), "{name}");
        }
        // Short forms find the same paper.
        assert_eq!(job(json!({}), Some("letter")).options, [media("Letter")]);
        assert_eq!(job(json!({}), Some("ARCH D")).options, [media("na_arch-d_24x36in")]);
        // Non-preset dimensions and driver papers carry their media selection.
        assert_eq!(job(json!({}), Some("300x500")).options, [media("Custom.300x500")]);
        assert_eq!(job(json!({}), Some("300 x 500 pt")).options, [media("Custom.300x500")]);
        assert_eq!(job(json!({}), Some("300pt x 500pt")).options, [media("Custom.300x500")]);
        assert_eq!(job(json!({}), Some("300 pt x 500 pt")).options, [media("Custom.300x500")]);
        assert_eq!(job(json!({}), Some("Custom.300x500")).options, [media("Custom.300x500")]);
        assert_eq!(job(json!({}), Some("Custom.300x500pt")).options, [media("Custom.300x500")]);

        assert!(matches!(resolve_paper(Some("Quarto"), None), Err(ToolError::InvalidArgs(m)) if m.contains("US Letter")));
        // Every accepted dimension syntax requests the same stock from the queue.
        for (input, size) in [
            ("8.5x14in", (612.0, 1008.0)),
            ("210x297mm", (210.0 * 72.0 / 25.4, 297.0 * 72.0 / 25.4)),
            ("10x15cm", (10.0 * 72.0 / 2.54, 15.0 * 72.0 / 2.54)),
            ("300x500pt", (300.0, 500.0)),
        ] {
            let expected = print::paper_media(None, size);
            let (resolved_size, resolved_media) = resolve_paper(Some(input), None).unwrap();
            assert!((resolved_size.0 - size.0).abs() < 0.01 && (resolved_size.1 - size.1).abs() < 0.01, "{input}");
            assert_eq!(resolved_media.as_deref(), Some(expected.as_str()), "{input}");
            assert_eq!(job(json!({}), Some(input)).options, [media(&expected)], "{input}");
        }
        assert_eq!(spool_job(&Args(&json!({})), "default", String::new(), None, Some("Letter"), None, &[]).ok().map(|j| j.printer), Some(None));
        assert!(spool_job(&Args(&json!({ "options": { "InputSlot": 3 } })), "Office", String::new(), None, Some("Letter"), None, &[]).is_err());
    }

    /// #5806: grayscale with Print as image sends grey pictures, so the driver isn't asked for
    /// grayscale, which Microsoft Print to PDF keeps no setting for and the job was refused.
    #[test]
    fn grey_pictures_dont_ask_the_driver_for_grayscale() {
        let grey = print::Raster { dpi: 300.0, grayscale: true, black_only: false, colour: None };
        let colour = print::Raster { dpi: 300.0, grayscale: false, black_only: false, colour: None };
        let job = |args: Value, raster: Option<print::Raster>| {
            spool_job(&Args(&args), "Office", String::new(), None, Some("Letter"), raster.as_ref(), &[]).unwrap().grayscale
        };
        assert!(job(json!({ "grayscale": true }), None), "vector pages: the driver makes them grey");
        assert!(!job(json!({ "grayscale": true }), Some(grey)), "grey pictures: nothing for the driver to do");
        assert!(job(json!({ "grayscale": true }), Some(colour)), "colour pictures still need the driver");
        assert!(!job(json!({}), None));
    }

    #[test]
    fn a_paper_size_reads_its_numbers_and_needs_a_unit() {
        assert_eq!(paper_size("8.5 x 14 in"), Some((612.0, 1008.0)));
        assert_eq!(paper_size("1e3x1e3pt"), Some((1000.0, 1000.0)));
        for spec in ["0x0mm", "-5x10cm", "5x-10cm", "10x15"] {
            assert_eq!(paper_size(spec), None, "{spec}");
        }
    }

    /// A user-supplied `media` option must not reach the spooler alongside the
    /// laid-out paper's own `media` option: the job carries exactly one `media`
    /// entry, and it is the paper the sheets were laid out on.
    #[test]
    fn spool_job_does_not_duplicate_media_option() {
        let index = 0; // US Letter
        let media_name = print::cups_media(index).unwrap();
        let job = spool_job(
            &Args(&json!({ "options": { "InputSlot": "Tray3", "media": "A4" } })),
            "Office",
            "a.pdf".into(),
            None,
            Some(media_name),
            None,
            &[],
        )
        .unwrap();
        let media: Vec<&(String, String)> = job.options.iter().filter(|(k, _)| k == "media").collect();
        assert_eq!(media, [print::media_option(index).as_ref().unwrap()]);
        assert!(job.options.contains(&("InputSlot".to_string(), "Tray3".to_string())));
    }
}
