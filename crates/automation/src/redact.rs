//! Redaction tools: mark areas, text, patterns or whole pages for redaction, apply the marks
//! (removing what they cover for good) or clear them.

use pdfcraft_engine::{
    Edit, HIDDEN, Hidden, NewAnnotation, REDACT_MAX_WORDS, REDACT_VALIDATORS, REDACTION_CODE_SETS, RedactPattern, RedactRegex, RedactValidator,
    RedactionCodeSet, Shape, Style, find_pattern, outside_quads, rect_quad, redact_word_list, redacted_file_name,
};
use pdfcraft_render::PageInfo;
use serde_json::{Value, json};

use crate::comments::{DEFAULT_AUTHOR, parse_color};
use crate::{Args, Automation, Result, ToolError, failed};

/// How far, in user units, the strips of an `outside` mark reach from the origin: far past any
/// page, so the mark is shown over content drawn off the page or hidden by its crop box.
const OUTSIDE_REACH: f64 = 32_767.0;

/// One mark covering everything on `info`'s page outside the view-space box `keep`: the kept box
/// in user space, with strips around it reaching past the page in every direction. The mark
/// records the box, so applying it takes content past the strips too.
fn outside_mark(info: &PageInfo, keep: [f32; 4]) -> Result<Shape> {
    let keep = info.view_rect_to_user(keep).map(f64::from);
    if keep.iter().any(|v| !v.is_finite()) {
        return Err(ToolError::InvalidArgs("rect must be 4 finite numbers".into()));
    }
    if keep[0] == keep[2] || keep[1] == keep[3] {
        return Err(ToolError::InvalidArgs("rect must have an area: a box with no area keeps nothing".into()));
    }
    let c = info.crop.map(f64::from);
    let outer = [c[0].min(-OUTSIDE_REACH), c[1].min(-OUTSIDE_REACH), c[2].max(OUTSIDE_REACH), c[3].max(OUTSIDE_REACH)];
    if outside_quads(keep, outer).is_empty() {
        return Err(failed("the kept rect covers everything, so nothing is outside it to mark"));
    }
    Ok(Shape::RedactOutside { keep, outer })
}

impl Automation {
    pub(crate) fn redact_mark(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let (id, n) = (doc.id, doc.info.pages.len());
        if a.get("page").is_some() && a.get("pages").is_some() {
            return Err(ToolError::InvalidArgs("pass page or pages, not both".into()));
        }
        if a.get("rect").is_some() && a.get("pages").is_some() {
            return Err(ToolError::InvalidArgs("rect requires page, not pages".into()));
        }
        let pages: Vec<usize> = if a.get("page").is_some() {
            vec![self.page(a)?]
        } else {
            match a.opt_ints("pages")? {
                Some(_) => self.pages(a, "pages")?,
                None => (0..n).collect(),
            }
        };
        let outside = a.opt_bool("outside")?.unwrap_or(false);
        if outside && a.get("rect").is_none() {
            return Err(ToolError::InvalidArgs("outside requires rect (with page)".into()));
        }
        if outside && (a.get("overlay").is_some() || a.get("code_set").is_some()) {
            return Err(ToolError::InvalidArgs("overlay and code_set can't be shown on an outside mark: its boxes run off the page".into()));
        }
        let overlay = match (a.opt_str("overlay")?, a.opt_str("code_set")?) {
            (Some(_), Some(_)) => return Err(ToolError::InvalidArgs("pass overlay or code_set with codes, not both".into())),
            (Some(o), None) => o.to_string(),
            (None, Some(id)) => {
                let set = RedactionCodeSet::from_id(id).ok_or_else(|| {
                    let ids: Vec<_> = REDACTION_CODE_SETS.iter().map(|s| s.id).collect();
                    ToolError::InvalidArgs(format!("unknown code_set {id:?}; allowed: {}", ids.join(", ")))
                })?;
                let picked = a.strs("codes")?;
                let allowed = || format!("allowed in {}: {}", set.id, set.codes.join(", "));
                match set.overlay(&picked) {
                    Ok(o) if !o.is_empty() => o,
                    Ok(_) => return Err(ToolError::InvalidArgs(format!("codes is empty; {}", allowed()))),
                    Err(bad) => return Err(ToolError::InvalidArgs(format!("unknown code {bad:?}; {}", allowed()))),
                }
            }
            (None, None) if a.get("codes").is_some() => return Err(ToolError::InvalidArgs("codes needs code_set".into())),
            (None, None) => String::new(),
        };
        let author = a.opt_str("author")?.unwrap_or(DEFAULT_AUTHOR).to_string();
        let mut style = Style::default_for(&Shape::Redact { quads: Vec::new(), overlay: String::new(), look: Default::default() });
        if let Some(c) = a.opt_str("fill")? {
            style.fill = Some(parse_color(c)?);
        }
        // (page, shape) per mark.
        let mut marks: Vec<(usize, Shape)> = Vec::new();
        let redact = |quads: Vec<[f64; 8]>| Shape::Redact { quads, overlay: overlay.clone(), look: Default::default() };
        let chosen = [
            a.get("rect").is_some(),
            a.get("find").is_some(),
            a.get("words").is_some(),
            a.get("pattern").is_some(),
            a.get("regex").is_some(),
            a.opt_bool("whole_pages")?.unwrap_or(false),
        ];
        if chosen.iter().filter(|c| **c).count() != 1 {
            return Err(ToolError::InvalidArgs("pass exactly one of rect (with page), find, words, pattern, regex or whole_pages: true".into()));
        }
        let case_sensitive = a.opt_bool("case_sensitive")?.unwrap_or(false);
        let whole_words = a.opt_bool("whole_words")?.unwrap_or(false);
        if (case_sensitive || whole_words) && a.get("find").is_none() && a.get("words").is_none() {
            return Err(ToolError::InvalidArgs("case_sensitive and whole_words apply only to find or words".into()));
        }
        if a.get("validate").is_some() && a.get("regex").is_none() {
            return Err(ToolError::InvalidArgs("validate applies only to regex".into()));
        }
        // Per searched word or phrase: how many marks it made.
        let mut matched_words: Vec<(String, usize)> = Vec::new();
        if a.get("rect").is_some() {
            let page = self.page(a)?;
            let info = &self.doc(a)?.info.pages[page];
            // Every entry must be a number: a stray non-number must not shift the box.
            let r: Option<Vec<f64>> = a.get("rect").and_then(Value::as_array).and_then(|x| x.iter().map(Value::as_f64).collect());
            let r = r.and_then(|r| <[f64; 4]>::try_from(r).ok()).ok_or_else(|| ToolError::InvalidArgs("rect must be 4 numbers".into()))?;
            let view = [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32];
            if outside {
                marks.push((page, outside_mark(info, view)?));
            } else {
                marks.push((page, redact(vec![info.view_rect_to_quad(view)])));
            }
        } else if a.opt_bool("whole_pages")?.unwrap_or(false) {
            let info = &self.doc(a)?.info;
            for &p in &pages {
                let c = info.pages[p].crop;
                marks.push((p, redact(vec![rect_quad([c[0] as f64, c[1] as f64, c[2] as f64, c[3] as f64])])));
            }
        } else {
            let pattern = match a.opt_str("pattern")? {
                Some(p) => Some(RedactPattern::from_id(p).ok_or_else(|| ToolError::InvalidArgs(format!("unknown pattern {p:?}")))?),
                None => None,
            };
            let user_re = match a.opt_str("regex")? {
                Some(src) => {
                    let validator = match a.opt_str("validate")? {
                        Some(v) => Some(RedactValidator::from_id(v).ok_or_else(|| {
                            let ids: Vec<_> = REDACT_VALIDATORS.iter().map(|v| v.id()).collect();
                            ToolError::InvalidArgs(format!("unknown validate {v:?}; allowed: {}", ids.join(", ")))
                        })?),
                        None => None,
                    };
                    Some(RedactRegex::new(src, validator).map_err(|e| ToolError::InvalidArgs(e.to_string()))?)
                }
                None => None,
            };
            let needles: Vec<String> = match (a.opt_str("find")?, a.get("words")) {
                (Some(f), _) => vec![f.to_owned()],
                (None, Some(_)) => {
                    let raw = a.strs("words")?;
                    if raw.len() > REDACT_MAX_WORDS {
                        return Err(ToolError::InvalidArgs(format!("words has {} entries; at most {REDACT_MAX_WORDS} are allowed", raw.len())));
                    }
                    let list = redact_word_list(&raw.join("\n"));
                    if list.is_empty() {
                        return Err(ToolError::InvalidArgs("words must hold at least one non-empty word or phrase".into()));
                    }
                    list
                }
                (None, None) => Vec::new(),
            };
            matched_words = needles.iter().map(|w| (w.clone(), 0)).collect();
            let texts = self.page_texts(id, &pages)?;
            let info = self.doc(a)?.info.clone();
            for (&p, text) in pages.iter().zip(&texts) {
                let hits: Vec<(Option<usize>, _)> = match (&user_re, pattern) {
                    (Some(re), _) => {
                        // A page with too many matches fails the call: marking only the first ones
                        // would leave the rest readable after redact_apply.
                        let too_many = std::cell::Cell::new(false);
                        let found = text.find_with(|chars| {
                            re.find(chars).unwrap_or_else(|_| {
                                too_many.set(true);
                                Vec::new()
                            })
                        });
                        if too_many.get() {
                            return Err(ToolError::InvalidArgs(format!(
                                "regex has more than 10000 matches on page {}; nothing was marked. Narrow the expression so that every match can be marked",
                                p + 1
                            )));
                        }
                        found.into_iter().map(|h| (None, h)).collect()
                    }
                    (None, Some(pat)) => text.find_with(|chars| find_pattern(pat, chars)).into_iter().map(|h| (None, h)).collect(),
                    (None, None) => needles
                        .iter()
                        .enumerate()
                        .flat_map(|(i, w)| text.find_opts(w, case_sensitive, whole_words).into_iter().map(move |h| (Some(i), h)))
                        .collect(),
                };
                for (word, h) in hits {
                    let quads: Vec<[f64; 8]> = text.line_rects(h).into_iter().map(|r| info.pages[p].view_rect_to_quad(r)).collect();
                    if !quads.is_empty() {
                        marks.push((p, redact(quads)));
                        if let Some(m) = word.and_then(|i| matched_words.get_mut(i)) {
                            m.1 += 1;
                        }
                    }
                }
            }
            if marks.is_empty() {
                return Err(failed("nothing matched, so nothing was marked"));
            }
        }
        let count = marks.len();
        let edits: Vec<Edit> = marks
            .iter()
            .map(|(page, shape)| {
                Edit::AddAnnotation(NewAnnotation {
                    page: *page,
                    shape: shape.clone(),
                    style: style.clone(),
                    contents: String::new(),
                    author: author.clone(),
                })
            })
            .collect();
        let edit = match <[Edit; 1]>::try_from(edits) {
            Ok([one]) => one,
            Err(edits) => Edit::Batch { label: "Mark for redaction".into(), edits },
        };
        let mut out = self.apply(a, edit)?;
        out["marked"] = json!(count);
        out["pages_marked"] = json!(marks.iter().map(|m| m.0 + 1).collect::<std::collections::BTreeSet<_>>());
        out["marks_pending"] = json!(self.doc(a)?.redaction_marks());
        if a.get("words").is_some() {
            out["matched_words"] = json!(matched_words.iter().map(|(w, n)| json!({ "word": w, "marked": n })).collect::<Vec<_>>());
        }
        Ok(out)
    }

    pub(crate) fn redact_apply(&mut self, a: &Args) -> Result<Value> {
        let pages = match a.opt_ints("pages")? {
            Some(_) => Some(self.pages(a, "pages")?),
            None => None,
        };
        let before = self.doc(a)?.redaction_marks();
        if before == 0 {
            return Err(failed("there are no redaction marks to apply (see redact_mark)"));
        }
        let mut out = self.apply(a, Edit::ApplyRedactions { pages })?;
        let after = self.doc(a)?.redaction_marks();
        out["applied"] = json!(before - after);
        out["marks_pending"] = json!(after);
        // Where the removed text is still held that applying leaves as it is.
        let left = self.doc(a)?.redaction_elsewhere().unwrap_or_default();
        out["still_holding"] = json!({
            "bookmarks": left.bookmarks,
            "attachments": left.attachments,
            "comments": left.comments,
            "xmp": left.xmp,
            "total": left.total(),
            "unsearched": left.unsearched,
        });
        // What became of a PDF/A or PDF/UA claim in the document XMP the scrub removed.
        let claim = |c: pdfcraft_engine::RedactionClaim| match c {
            pdfcraft_engine::RedactionClaim::None => "none",
            pdfcraft_engine::RedactionClaim::Kept => "kept",
            pdfcraft_engine::RedactionClaim::Lost => "lost",
        };
        let id = self.doc(a)?.redaction_identification().unwrap_or_default();
        out["identification"] = json!({ "pdfa": claim(id.pdfa), "pdfua": claim(id.pdfua) });
        // The name to save the redacted copy under, as Save does in the app.
        out["save_as"] = json!(redacted_file_name(&self.doc(a)?.name));
        Ok(out)
    }

    pub(crate) fn redact_clear(&mut self, a: &Args) -> Result<Value> {
        if self.doc(a)?.redaction_marks() == 0 {
            return Err(failed("there are no redaction marks"));
        }
        self.apply(a, Edit::ClearRedactions)
    }

    pub(crate) fn doc_hidden_info(&self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let items: Vec<Value> = doc.hidden_info().into_iter().map(|(h, n)| json!({ "category": h.id(), "label": h.label(), "count": n })).collect();
        let total: usize = doc.hidden_info().iter().map(|c| c.1).sum();
        Ok(json!({ "total": total, "categories": items }))
    }

    pub(crate) fn doc_audit_redactions(&self, a: &Args) -> Result<Value> {
        let d = self.doc(a)?;
        let findings = d.audit_redactions().map_err(ToolError::Failed)?;
        let items: Vec<Value> = findings
            .into_iter()
            .map(|f| {
                json!({
                    "page": f.page + 1,
                    "kind": f.kind.id(),
                    // Points from the top-left of the displayed page, like `comment_list` and `doc_info`.
                    "rect": crate::view_rect(&d.info, f.page, f.rect.map(|v| v as f32)),
                    "covered_text": f.covered_text,
                })
            })
            .collect();
        Ok(json!({ "findings": items, "count": items.len() }))
    }

    /// `doc_remove_hidden`: remove the listed categories of hidden information, or all of them
    /// (Sanitize Document) when none are listed, and report how many items the listed
    /// categories lost as `removed`.
    pub(crate) fn doc_remove_hidden(&mut self, a: &Args) -> Result<Value> {
        let which = match a.get("categories") {
            None => None,
            Some(_) => {
                let which = a
                    .strs("categories")?
                    .into_iter()
                    .map(|c| Hidden::from_id(c).ok_or_else(|| ToolError::InvalidArgs(format!("unknown category {c:?} (see doc_hidden_info)"))))
                    .collect::<Result<Vec<_>>>()?;
                if which.is_empty() {
                    return Err(ToolError::InvalidArgs("categories is empty".into()));
                }
                Some(which)
            }
        };
        // One scan, for this check and for what was removed. The removal refuses when it counts
        // every listed category as 0 (an AcroForm with no fields counts 1), with an error about
        // redaction marks; this reads the same scan, so it refuses exactly then. A document that
        // can't be edited has no scan: `apply` says why. Only the listed categories are counted,
        // here and after: the others would read every page's content and every object for
        // nothing (#5873).
        let listed = which.clone().unwrap_or_else(|| HIDDEN.to_vec());
        let info = self.doc(a)?.hidden_info_of(&listed);
        let edit = match which {
            None => Edit::Sanitize,
            Some(which) => {
                if !info.is_empty() && which.iter().all(|h| info.iter().find(|c| c.0 == *h).is_none_or(|c| c.1 == 0)) {
                    return Err(failed("nothing to remove: the listed categories hold nothing (see doc_hidden_info)"));
                }
                Edit::RemoveHidden { which }
            }
        };
        let before: usize = info.iter().map(|c| c.1).sum();
        let mut out = self.apply(a, edit)?;
        let after: usize = self.doc(a)?.hidden_info_of(&listed).iter().map(|c| c.1).sum();
        out["removed"] = json!(before.saturating_sub(after));
        Ok(out)
    }
}
