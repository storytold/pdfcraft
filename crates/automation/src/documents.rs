use super::error::{Result, ToolError, failed};
use super::json::{Args, nest_rows, security, summary};
use super::paths::{
    PublishCheck, child, file_key, hard_link_alias, link_count, publish_new_output, publish_output, same_identity, stopped_after, write_atomic,
};
use super::paths::{read_input, read_input_bytes};
use super::{Arc, Automation, BlockKey, DocId, Document, Edit, Path, PathBuf, TextBlock, Value, comments, file_access, json};

/// How far a watermark may be moved from the page centre, in points (a page is at most 14,400).
const WATERMARK_MAX_OFFSET: f64 = 20_000.0;

/// `doc_optimize` with `target_bytes`: (max target ppi, max JPEG quality) per extra attempt, mildest first.
/// The quality applies only to images the caller left on JPEG; zip and retain keep their encoding.
const TARGET_LADDER: [(f64, u8); 5] = [(110.0, 45), (96.0, 35), (72.0, 28), (54.0, 20), (36.0, 12)];

/// The check a replacement runs before its staging file is made and again before its rename (see
/// [`Automation::replacement_check`]).
type ReplacementCheck = Box<dyn Fn(&Path) -> std::io::Result<()>>;

/// What `doc_optimize`'s `target_bytes` attempts kept: the copy, its report, how many
/// optimizations ran, and the [`TARGET_LADDER`] step the copy came from (0: the caller's settings).
pub(crate) struct Climbed<R> {
    pub(crate) bytes: Arc<Vec<u8>>,
    pub(crate) report: R,
    pub(crate) attempts: usize,
    pub(crate) step: usize,
}

/// Stronger image settings than `settings`, one [`TARGET_LADDER`] step per attempt, until the copy
/// fits `target`. `first` is the copy made with `settings`, already checked; `run` optimizes the
/// open document with a step's settings, so a failed attempt changes nothing, and the number of
/// attempts is fixed. The smallest copy is kept if none fits. A smaller copy replaces the best one
/// only if `reopens` accepts it; one that does not ends the attempts and the best copy so far,
/// which did reopen, is kept.
pub(crate) fn climb<R>(
    target: usize,
    settings: &pdfcraft_engine::optimize::Settings,
    first: (Arc<Vec<u8>>, R),
    mut run: impl FnMut(&pdfcraft_engine::optimize::Settings) -> Result<(Arc<Vec<u8>>, R)>,
    mut reopens: impl FnMut(&Arc<Vec<u8>>) -> bool,
) -> Result<Climbed<R>> {
    use pdfcraft_engine::optimize::Compression;
    let (bytes, report) = first;
    let mut best = Climbed { bytes, report, attempts: 1, step: 0 };
    // Settings already optimized with; a rung that changes nothing is not run again.
    let mut tried = vec![settings.clone()];
    for (k, &(ppi, quality)) in TARGET_LADDER.iter().enumerate() {
        if best.bytes.len() <= target {
            break;
        }
        let mut s = settings.clone();
        for img in [&mut s.color, &mut s.gray] {
            img.downsample = true;
            img.target_ppi = img.target_ppi.min(ppi);
            img.above_ppi = img.above_ppi.min(ppi * 1.5).max(img.target_ppi);
            // Only a caller who chose JPEG gets a lower quality; zip and retain stay as asked.
            if let Compression::Jpeg(q) = img.compression {
                img.compression = Compression::Jpeg(q.min(quality));
            }
        }
        if tried.contains(&s) {
            continue;
        }
        let (bytes, report) = run(&s)?;
        tried.push(s);
        best.attempts += 1;
        if bytes.len() < best.bytes.len() {
            if !reopens(&bytes) {
                break;
            }
            (best.bytes, best.report, best.step) = (bytes, report, k + 1);
        }
    }
    Ok(best)
}

/// Bookmarks in one page of the bookmark list, by default and at most.
const BOOKMARK_PAGE: usize = 100;

const MAX_BOOKMARK_PAGE: usize = 1000;

/// The ids `doc_header_footers` gives one document's headers and footers, for
/// `doc_header_footer`'s `update` (#5785).
///
/// A mark is known by its recorded settings (marks with equal ones count as one, and Update finds
/// the one to change by them), so the id names the mark with those settings wherever it moves and
/// however the list around it changes. But equal settings alone don't make the same mark: one
/// removed and then added again with the same settings is a new one. So each mark gets a serial
/// when it is first seen, never given before, which it keeps only while it stays: every tool call
/// ends by forgetting the serials of the marks it removed or changed
/// ([`Automation::forget_removed_header_footers`]). An id taken before then names no mark, and
/// a stale selection is refused rather than applied to another mark.
pub(crate) struct HeaderFooterIds {
    /// The working file the serials were last checked against: a call that leaves it as it was
    /// removed no mark.
    seen: Arc<Vec<u8>>,
    /// The serial of each mark the document has, by [`settings_digest`].
    serials: std::collections::HashMap<u64, u64>,
}

/// The key ids are hashed with: afresh each run, like doc handles, so an id tells nothing about
/// text a document doesn't allow copying.
fn id_hasher() -> std::hash::DefaultHasher {
    use std::hash::BuildHasher;
    static KEY: std::sync::OnceLock<std::collections::hash_map::RandomState> = std::sync::OnceLock::new();
    KEY.get_or_init(Default::default).build_hasher()
}

/// The `id` of the mark with settings digest `digest` and serial `serial` ([`HeaderFooterIds`]).
fn header_footer_id(digest: u64, serial: u64) -> String {
    use std::hash::Hasher;
    let mut h = id_hasher();
    h.write_u64(digest);
    h.write_u64(serial);
    format!("{:016x}", h.finish())
}

/// Settings equal as compared, and only those, digest alike.
fn settings_digest(settings: &pdfcraft_engine::HeaderFooter) -> u64 {
    use std::hash::{Hash, Hasher};
    // Every field, so a new one can't be left out.
    let pdfcraft_engine::HeaderFooter { text, font, font_size, color, underline, margins, start_number, shrink } = settings;
    let mut h = id_hasher();
    text.hash(&mut h);
    h.write_u8(match font {
        pdfcraft_engine::FontFamily::Helvetica => 0,
        pdfcraft_engine::FontFamily::Times => 1,
        pdfcraft_engine::FontFamily::Courier => 2,
    });
    // -0.0 equals 0.0 as a setting, so both hash as 0.0. (Listed settings are finite.)
    for v in std::iter::once(font_size).chain(color).chain(margins) {
        h.write_u64(if *v == 0.0 { 0 } else { v.to_bits() });
    }
    underline.hash(&mut h);
    start_number.hash(&mut h);
    shrink.hash(&mut h);
    h.finish()
}

impl Automation {
    /// The headers and footers of `id` (as `Document::header_footers` lists them) with their ids,
    /// giving a new serial to each one not seen before and forgetting those of the ones gone.
    fn header_footers_with_ids(&mut self, id: DocId) -> Result<Vec<(pdfcraft_engine::HeaderFooterMark, String)>> {
        let doc = self.session.get(id).ok_or_else(|| failed("no such document"))?;
        let marks = doc.header_footers();
        let ids = self.header_footer_ids.entry(id).or_insert_with(|| HeaderFooterIds { seen: doc.bytes.clone(), serials: Default::default() });
        ids.seen = doc.bytes.clone();
        let digests: Vec<u64> = marks.iter().map(|m| settings_digest(&m.settings)).collect();
        ids.serials.retain(|d, _| digests.contains(d));
        let last = &mut self.last_header_footer;
        Ok(marks
            .into_iter()
            .zip(digests)
            .map(|(m, d)| {
                let serial = *ids.serials.entry(d).or_insert_with(|| {
                    *last += 1;
                    *last
                });
                (m, header_footer_id(d, serial))
            })
            .collect())
    }

    /// After every tool call: forget the ids of the headers and footers the call removed or
    /// changed, in each document ids were given for, so none passes to one added later
    /// ([`HeaderFooterIds`]). A document whose working file the call left as it was is skipped.
    pub(crate) fn forget_removed_header_footers(&mut self) {
        let docs: Vec<DocId> = self.header_footer_ids.keys().copied().collect();
        for id in docs {
            let changed = match self.session.get(id) {
                None => {
                    self.header_footer_ids.remove(&id);
                    continue;
                }
                Some(doc) => !Arc::ptr_eq(&doc.bytes, &self.header_footer_ids[&id].seen),
            };
            if changed {
                let _ = self.header_footers_with_ids(id);
            }
        }
    }

    // ---- documents ---------------------------------------------------------------------------

    /// One page of a document's bookmarks: `offset` (from 0) and `limit` (1 to `MAX_BOOKMARK_PAGE`).
    pub(crate) fn bookmark_listing(&self, a: &Args) -> Result<Value> {
        let id = a.int("doc")?;
        let id = DocId(u64::try_from(id).map_err(|_| ToolError::InvalidArgs("doc must be positive".into()))?);
        let offset = a.opt_int("offset")?.unwrap_or(0);
        let offset = usize::try_from(offset).map_err(|_| ToolError::InvalidArgs("offset must be 0 or more".into()))?;
        let limit = a.opt_int("limit")?.unwrap_or(BOOKMARK_PAGE as i64);
        let limit = usize::try_from(limit)
            .ok()
            .filter(|l| (1..=MAX_BOOKMARK_PAGE).contains(l))
            .ok_or_else(|| ToolError::InvalidArgs(format!("limit must be from 1 to {MAX_BOOKMARK_PAGE}")))?;
        let page = self
            .session
            .bookmark_page(id, offset, limit)
            .ok_or_else(|| ToolError::Failed(format!("no open document with id {} (see doc_list)", id.0)))?;
        let pages = &self.doc(a)?.info.pages;
        Ok(json!({ "bookmarks": nest_rows(&page.rows, pages), "next": page.next, "truncated": page.truncated }))
    }

    pub(crate) fn doc(&self, a: &Args) -> Result<&Document> {
        let id = a.int("doc")?;
        let id = u64::try_from(id).map_err(|_| ToolError::InvalidArgs("doc must be positive".into()))?;
        self.session.get(DocId(id)).ok_or_else(|| ToolError::Failed(format!("no open document with id {id} (see doc_list)")))
    }

    /// Most pages whose paragraph listing is remembered.
    const MAX_LISTINGS: usize = 256;

    /// Remember the paragraphs `text_paragraphs` just listed for `page`, so their numbers can be
    /// resolved against that listing.
    pub(crate) fn record_listing(&mut self, doc: DocId, page: usize, blocks: &[TextBlock]) {
        if self.listed.len() >= Self::MAX_LISTINGS && !self.listed.contains_key(&(doc, page)) {
            self.evicted.extend(self.listed.keys().map(|(d, _)| *d));
            self.listed.clear();
        }
        self.listed.insert((doc, page), blocks.iter().map(BlockKey::of).collect());
    }

    /// The index in `blocks` (the page's paragraphs now) of paragraph number `k` (1-based).
    ///
    /// After `text_paragraphs` a number names the paragraph that listing showed, wherever it is
    /// now. Without a listing it is a position in `blocks`. A paragraph an edit merged into a
    /// neighbour (or changed) is refused: the number would otherwise rewrite another paragraph
    /// and lose its text (#2516). So is any number on a page of a document whose listings were
    /// dropped at the cap, until the page is listed again.
    pub(crate) fn paragraph_index(&self, doc: DocId, page: usize, k: i64, blocks: &[TextBlock]) -> Result<usize> {
        let keys = self.listed.get(&(doc, page));
        if keys.is_none() && self.evicted.contains(&doc) {
            return Err(ToolError::InvalidArgs(format!(
                "page {} has no paragraph listing any more: too many pages were listed and the oldest listings were dropped. List the page again with text_paragraphs",
                page + 1
            )));
        }
        let n = keys.map_or(blocks.len(), Vec::len);
        let i = usize::try_from(k)
            .ok()
            .and_then(|k| k.checked_sub(1))
            .filter(|i| *i < n)
            .ok_or_else(|| ToolError::InvalidArgs(format!("paragraph {k} is out of range: page {} has {n} paragraphs", page + 1)))?;
        let Some(keys) = keys else { return Ok(i) };
        keys.get(i).and_then(|key| key.find(blocks, i)).ok_or_else(|| {
            ToolError::InvalidArgs(format!(
                "paragraph {k} of page {} is no longer a paragraph of its own: an edit changed it or how the page is grouped. List the page again with text_paragraphs",
                page + 1
            ))
        })
    }

    /// Update the listing after paragraph `k` was edited into `edited`, one of the page's
    /// paragraphs `after`. Returns the numbers of the listed paragraphs that are gone.
    pub(crate) fn follow_edit(&mut self, doc: DocId, page: usize, k: i64, edited: Option<&TextBlock>, after: &[TextBlock]) -> Vec<usize> {
        let Some(keys) = self.listed.get_mut(&(doc, page)) else { return Vec::new() };
        if let (Some(edited), Some(key)) = (edited, usize::try_from(k).ok().and_then(|k| k.checked_sub(1)).and_then(|i| keys.get_mut(i))) {
            *key = BlockKey::of(edited);
        }
        keys.iter().enumerate().filter(|(i, key)| key.find(after, *i).is_none()).map(|(i, _)| i + 1).collect()
    }

    /// The document, if its security allows copying text and images out of it (Table 22, bit 5).
    pub(crate) fn doc_to_copy(&self, a: &Args) -> Result<&Document> {
        let doc = self.doc(a)?;
        doc.check_copying().map_err(failed)?;
        Ok(doc)
    }

    pub(crate) fn doc_open(&mut self, a: &Args) -> Result<Value> {
        let requested = a.str("path")?;
        // `manual.pdf#nameddest=Intro`, as a help system starts a PDF reader (#3425): the file under
        // --root, and where it opens. A path that names a file is never split.
        let parameters = pdfcraft_engine::open_parameters::split(requested, |p| self.resolve(p, false).is_ok_and(|p| p.is_file()));
        let (requested, destination) = match &parameters {
            Some((file, destination)) => (file.as_str(), Some(destination.clone())),
            None => (requested, None),
        };
        let path = self.resolve(requested, false)?;
        let bytes = read_input(&path)?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let id = self.session.open(name, Some(path.to_string_lossy().into_owned()), Arc::new(bytes), a.opt_str("password")?).map_err(failed)?;
        let errors = self.session.take_js_errors(id);
        let doc = self.session.get(id).ok_or_else(|| failed("the document vanished"))?;
        let mut value = self.with_save_in_place(doc, summary(doc));
        if let Some(destination) = destination {
            let (applied, destination, warning) = crate::links::destination_report(doc, destination);
            value["destination_applied"] = json!(applied);
            value["destination"] = destination;
            value["warning"] = json!(warning);
        }
        // warnings lists the errors of the form's scripts that ran on open, including the messages that the scripts were stopped or turned off.
        if !errors.is_empty() {
            value["warnings"] = json!(errors);
        }
        Ok(value)
    }

    /// Add to a document's summary whether `doc_save` without a path may write it back where it
    /// came from (#8286). That save is held to --root and the automation write root, so a file
    /// opened from the read root alone is editable but can only be saved as a copy.
    pub(crate) fn with_save_in_place(&self, doc: &Document, mut value: Value) -> Value {
        let refused = match &doc.path {
            None => Some("the document has never been saved: pass a path".to_owned()),
            Some(own) => self.resolve(own, true).err().map(|e| e.to_string()),
        };
        value["save_in_place"] = json!(refused.is_none());
        value["save_in_place_refused"] = json!(refused);
        value
    }

    pub(crate) fn doc_close(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let id = doc.id;
        let discard_changes = a.opt_bool("discard_changes")?.unwrap_or(false);
        if doc.dirty && !discard_changes {
            return Err(failed("the document has unsaved changes: save it with doc_save, or pass discard_changes: true"));
        }
        self.session.close(id);
        self.renderers.remove(&id);
        self.texts.remove(&id);
        self.listed.retain(|(d, _), _| *d != id);
        self.evicted.remove(&id);
        self.ocr_reviews.remove(&id);
        Ok(json!({ "closed": id.0 }))
    }

    pub(crate) fn doc_save(&mut self, a: &Args) -> Result<Value> {
        self.doc_save_with(a, publish_output)
    }

    /// `write` publishes the bytes: `check` is `Some` when the target existed at the preflight and
    /// the write replaces it (the check re-verifies the file right before the rename), and `None`
    /// when it did not and the write must not replace anything that appears since.
    pub(crate) fn doc_save_with(&mut self, a: &Args, write: impl FnOnce(&Path, &[u8], PublishCheck<'_>) -> Result<()>) -> Result<Value> {
        let doc = self.doc(a)?;
        let id = doc.id;
        let explicit = a.opt_str("path")?;
        let target = match explicit {
            Some(p) => self.resolve(p, true)?,
            None => {
                // Saving in place writes where the file was opened from, which the read root
                // allows and the write root may not. It also goes through --root again: a
                // folder on the remembered path may have become a link out since (#1791).
                let own = doc.path.clone().ok_or_else(|| failed("the document has never been saved: pass a path"))?;
                self.resolve(&own, true)?
            }
        };
        // A name that is another way to the document's own file (a link, or a hard link) is that
        // file: the save writes the recorded path, so the link is not replaced by a file and the
        // recorded path does not move to the name given.
        // A hard link to the document's file is another name for its bytes: a save through it would
        // leave the document's own name and that one with different bytes, so it is refused, not
        // redirected (a symbolic link to the file is redirected, as above).
        if explicit.is_some() && doc.path.as_deref().is_some_and(|own| hard_link_alias(Path::new(own), &target)) {
            return Err(failed(format!("{}: another hard link to this document's file; save to a new path", target.display())));
        }
        let alias = explicit.is_some() && doc.path.as_deref().is_some_and(|own| Path::new(own) != target && same_identity(Path::new(own), &target));
        let target = match (alias, doc.path.as_deref()) {
            (true, Some(own)) => self.resolve(own, true)?,
            _ => target,
        };
        let same_file = explicit.is_none() || doc.path.as_deref().is_some_and(|p| Path::new(p) == target);
        // Whether another open document holds the target's file. It is refused unless the file is
        // the bytes this document itself last wrote or opened (see `refuse_overwrite`).
        let held_elsewhere =
            self.session.docs().iter().any(|d| d.id != id && d.path.as_deref().is_some_and(|p| same_identity(Path::new(p), &target)));
        // Whether the file exists now decides the publish: a file that is there is replaced only
        // if it still holds what the document was opened or last saved as, checked again at the
        // rename; a name that is free is published only if it is still free then.
        let replacing = self.refuse_overwrite(id, &target, same_file, held_elsewhere)?;
        let check = if replacing { Some(self.replacement_check(id, &target)?) } else { None };
        // Saving to a new file is a full rewrite unless asked otherwise, like Save As.
        let full = a.opt_bool("full")?.unwrap_or(!same_file);
        let flatten_fill_sign = a.opt_bool("flatten_fill_sign")?.unwrap_or(false);
        if flatten_fill_sign {
            self.apply(a, Edit::FlattenFillSign)?;
        }
        // The document's Will Save actions run first: what they change is saved (#269).
        let scripts = self.session.run_document_actions(id, pdfcraft_engine::js::DocumentScriptEvent::WillSave);
        let bytes = if full { self.session.save_full_bytes(id) } else { self.session.save_bytes(id) }.map_err(failed)?;
        // A save that adds or removes encryption, or must not keep the old revision (Sanitize,
        // redaction), is rewritten in full even when an incremental save was asked for.
        // Incremental means the bytes written start with the document's file as it was opened
        // or last saved (#1329): not the copy opening rebuilt in memory, which a repaired file's
        // first save writes in full. The destination is not read again to compare.
        let incremental = !full && bytes.starts_with(&self.doc(a)?.file_bytes());
        // A file that can't be replaced in place (read-only, extended attributes it can't keep, a
        // folder that refuses the new file) stays as it was, and so does the unsaved edit: say how
        // to keep the work, as 0.22.0 did before the writer moved into the framework.
        let write = |path: &Path, bytes: &[u8]| match write(path, bytes, check.as_deref()) {
            Err(ToolError::Failed(m)) if same_file => Err(failed(format!("{m}; save a copy with Save As (doc_save with a new path)"))),
            other => other,
        };
        let mut out = self.publish_save(id, &target, bytes, incremental, write)?;
        if !scripts.is_empty()
            && let Some(o) = out.as_object_mut()
        {
            o.insert("will_save".into(), crate::a11y::form_tools::js_output_json(&scripts));
        }
        Ok(out)
    }

    /// Refuses to write over an existing file whose bytes are not the ones this document was opened
    /// from or last saved as: a file another program changed on disk, or a different file. Nothing
    /// is written then, and the message says to save to a new path. A file that is not there yet is
    /// written. `is_own` says the target is the document's own file (only the wording differs).
    ///
    /// `held_elsewhere` says another open document's file is the target. That document would change
    /// under the write, so the save is refused, except when the file on disk is the bytes this document
    /// itself last wrote or opened: the file's own writer saving again. The other document's
    /// changed-on-disk check guards it from then on. A target that is gone is refused while another
    /// document holds its name.
    ///
    /// Returns whether a file is there (so the write replaces it, under [`Self::replacement_check`]).
    /// Only a name that is not there at all counts as absent: any other error reading the name
    /// refuses the save with that error, so an unreadable name is never written over. A folder is
    /// not a file to replace: `true` is returned, and the write refuses it as a folder.
    ///
    /// A regular file with other hard links is refused too: replacing it would leave those names with
    /// the old bytes, while the document's file gets new ones. A folder always has several names (its
    /// `..` entries), so the count is read for regular files only.
    fn refuse_overwrite(&self, id: DocId, target: &Path, is_own: bool, held_elsewhere: bool) -> Result<bool> {
        let shown = target.display();
        let held = || failed(format!("{shown}: another open document is that file; save to a different path"));
        match std::fs::symlink_metadata(target) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return if held_elsewhere { Err(held()) } else { Ok(false) },
            Err(e) => return Err(failed(format!("{shown}: {e}; not overwritten (save to a new path)"))),
        }
        if target.is_dir() {
            return Ok(true);
        }
        // Only a regular file is read or counted: opening a named pipe or a device waits for a writer,
        // so the check is made on the name first and anything else is refused as a file that is not this one.
        let regular = std::fs::metadata(target).is_ok_and(|m| m.is_file());
        if regular && link_count(target).is_some_and(|n| n > 1) {
            return Err(failed(format!("{shown} has other hard links; saving over it would leave them with the old bytes (save to a new path)")));
        }
        let doc = self.session.get(id).ok_or_else(|| failed("the document is no longer open"))?;
        let baseline = doc.file_bytes();
        if regular && read_input_bytes(target).is_ok_and(|bytes| bytes == *baseline) {
            return Ok(true);
        }
        if held_elsewhere {
            return Err(held());
        }
        if is_own {
            Err(failed(format!("{shown} changed on disk since it was opened or last saved; not overwritten (save to a new path)")))
        } else {
            Err(failed(format!("{shown} exists and is not this document's file; not overwritten (save to a new path)")))
        }
    }

    /// The check a replacement publishes under: the file must still be the one that was checked (its
    /// identity, where one is read), still have one name, and still hold the bytes the document was
    /// opened or last saved as. It runs before the staging file is made and again right before the
    /// rename, so a file changed in between is not replaced.
    fn replacement_check(&self, id: DocId, target: &Path) -> Result<ReplacementCheck> {
        let doc = self.session.get(id).ok_or_else(|| failed("the document is no longer open"))?;
        let baseline = doc.file_bytes();
        let key = file_key(target);
        Ok(Box::new(move |path: &Path| -> std::io::Result<()> {
            if file_key(path) != key {
                return Err(std::io::Error::other("was replaced after it was checked; not overwritten"));
            }
            if std::fs::metadata(path).is_ok_and(|m| m.is_file()) && link_count(path).is_some_and(|n| n > 1) {
                return Err(std::io::Error::other("has other hard links now; not overwritten"));
            }
            if read_input_bytes(path)? != *baseline {
                return Err(std::io::Error::other("changed on disk since it was opened or last saved; not overwritten (save to a new path)"));
            }
            Ok(())
        }))
    }

    /// Rename the document's file in its own folder (#2102). Both the old and the new name are
    /// writes there, so the automation write root must allow the folder; unsaved changes are refused
    /// rather than left behind in a file that no longer matches the document.
    pub(crate) fn doc_rename(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let id = doc.id;
        let own = doc.path.clone().ok_or_else(|| failed("the document has no file yet: save it with doc_save and a path first"))?;
        let name = a.str("name")?;
        let own_path = PathBuf::from(&own);
        self.resolve_for(&own, file_access::Access::Write, true)?;
        if let Some(target) = pdfcraft_engine::rename_target(&own_path, name).map_err(failed)? {
            let shown = target.to_string_lossy().into_owned();
            self.resolve_for(&shown, file_access::Access::Write, true)?;
        }
        // The move is made below the write folder where the system allows it (Linux: no link on the
        // way is followed, so a folder swapped for a link after the checks above can't carry the
        // file out). macOS and Windows keep the check-then-rename model.
        let root = match (self.roots.as_ref().and_then(|r| r.write_root()), self.root.as_deref()) {
            (Some(w), Some(r)) => Some(if r.starts_with(w) { r } else { w }),
            (w, r) => w.or(r),
        }
        .map(Path::to_path_buf);
        let path = self.session.rename_file_in(id, name, root.as_deref()).map_err(failed)?;
        let doc = self.session.get(id).ok_or_else(|| failed("the renamed document is no longer open"))?;
        Ok(json!({ "path": path, "name": doc.name.clone(), "document": summary(doc) }))
    }

    /// Validate the prepared bytes before publishing them or marking the document saved.
    pub(crate) fn publish_save(
        &mut self,
        id: DocId,
        target: &Path,
        bytes: Arc<Vec<u8>>,
        incremental: bool,
        write: impl FnOnce(&Path, &[u8]) -> Result<()>,
    ) -> Result<Value> {
        self.session.check_save(id, &bytes).map_err(failed)?;
        write(target, &bytes)?;
        let path = target.to_string_lossy().into_owned();
        self.session.mark_saved(id, bytes.clone(), Some(path.clone())).map_err(failed)?;
        let doc = self.session.get(id).ok_or_else(|| failed("the saved document is no longer open"))?;
        Ok(json!({ "path": path, "bytes": bytes.len(), "incremental": incremental, "document": summary(doc) }))
    }

    pub(crate) fn doc_revisions(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let ends = doc.revision_ends();
        let sigs = doc.signatures.clone();
        let list: Vec<Value> = ends
            .iter()
            .enumerate()
            .map(|(i, end)| {
                let start = if i == 0 { 0 } else { ends[i - 1] };
                // A signature signs the revision its byte range ends in.
                let signed: Vec<&str> =
                    sigs.iter().filter(|s| s.signed && s.signed_len > start && s.signed_len <= *end).map(|s| s.field.as_str()).collect();
                json!({ "revision": i + 1, "end": end, "bytes": end - start, "signed_by": signed })
            })
            .collect();
        Ok(json!({ "revisions": list, "unsaved_changes": doc.dirty }))
    }

    pub(crate) fn doc_initial_view(&mut self, a: &Args) -> Result<Value> {
        use pdfcraft_engine::{InitialLayout as L, Magnification as M, Navigation as N};
        let bad = |m: String| ToolError::InvalidArgs(m);
        let mut v = self.doc(a)?.initial_view();
        let before = v.clone();
        if let Some(n) = a.opt_str("navigation")? {
            v.navigation = match n {
                "page" => N::PageOnly,
                "bookmarks" => N::Bookmarks,
                "pages" => N::Pages,
                "attachments" => N::Attachments,
                "layers" => N::Layers,
                o => return Err(bad(format!("unknown navigation {o:?}"))),
            };
        }
        if let Some(l) = a.opt_str("layout")? {
            v.layout = match l {
                "default" => L::Default,
                "single" => L::SinglePage,
                "continuous" => L::SinglePageContinuous,
                "two_up" => L::TwoUp,
                "two_up_continuous" => L::TwoUpContinuous,
                "two_up_cover" => L::TwoUpCoverPage,
                "two_up_continuous_cover" => L::TwoUpContinuousCoverPage,
                o => return Err(bad(format!("unknown layout {o:?}"))),
            };
        }
        match a.get("magnification") {
            None => {}
            Some(Value::Number(p)) => v.magnification = M::Percent(p.as_f64().unwrap_or(100.0).clamp(1.0, 6400.0)),
            Some(Value::String(m)) => {
                v.magnification = match m.as_str() {
                    "default" => M::Default,
                    "actual" => M::ActualSize,
                    "fit_page" => M::FitPage,
                    "fit_width" => M::FitWidth,
                    "fit_height" => M::FitHeight,
                    "fit_visible" => M::FitVisible,
                    o => return Err(bad(format!("unknown magnification {o:?}"))),
                }
            }
            Some(_) => return Err(bad("magnification is a name or a percentage".into())),
        }
        if let Some(p) = a.opt_int("page")? {
            v.page = (p.max(1) - 1) as usize;
        }
        for (k, f) in [
            ("fit_window", &mut v.fit_window),
            ("center_window", &mut v.center_window),
            ("full_screen", &mut v.full_screen),
            ("display_title", &mut v.display_title),
            ("hide_menubar", &mut v.hide_menubar),
            ("hide_toolbar", &mut v.hide_toolbar),
            ("hide_window_ui", &mut v.hide_window_ui),
        ] {
            if let Some(b) = a.opt_bool(k)? {
                *f = b;
            }
        }
        if let Some(l) = a.opt_str("language")? {
            v.language = (!l.trim().is_empty()).then(|| l.trim().to_string());
        }
        if let Some(b) = a.opt_str("binding")? {
            v.right_to_left = match b {
                "left" => false,
                "right" => true,
                o => return Err(bad(format!("binding is left or right, not {o:?}"))),
            };
        }
        let mut out = if v != before { self.apply(a, Edit::SetInitialView(Box::new(v.clone())))? } else { json!({}) };
        out["initial_view"] = json!({
            "navigation": format!("{:?}", v.navigation),
            "layout": format!("{:?}", v.layout),
            "magnification": format!("{:?}", v.magnification),
            "page": v.page + 1,
            "fit_window": v.fit_window,
            "center_window": v.center_window,
            "full_screen": v.full_screen,
            "display_title": v.display_title,
            "hide_menubar": v.hide_menubar,
            "hide_toolbar": v.hide_toolbar,
            "hide_window_ui": v.hide_window_ui,
            "language": v.language,
            "binding": if v.right_to_left { "right" } else { "left" },
        });
        Ok(out)
    }

    pub(crate) fn doc_optimize(&mut self, a: &Args) -> Result<Value> {
        use pdfcraft_engine::optimize::{Compatibility, Compression, FlatePredictor, ImageSettings, MonoCompression, Preset};
        const MONO_KEYS: [&str; 4] = ["downsample", "ppi", "above_ppi", "compression"];
        let id = self.doc(a)?.id;
        let before = self.doc(a)?.bytes.len();
        let path = self.resolve(a.str("path")?, true)?;
        let mut settings = match a.opt_str("preset")? {
            None => Preset::Standard.settings(),
            Some(p) => Preset::from_name(p).ok_or_else(|| ToolError::InvalidArgs(format!("unknown preset {p:?} (standard, mobile)")))?.settings(),
        };
        if let Some(c) = a.opt_str("compatibility")? {
            settings.compatibility = Compatibility::from_name(c)
                .ok_or_else(|| ToolError::InvalidArgs(format!("unknown compatibility {c:?} (retain, 1.4, 1.5, 1.6, 1.7, 2.0)")))?;
        }
        let images = |key: &str, base: ImageSettings| -> Result<ImageSettings> {
            let Some(v) = a.get(key) else { return Ok(base) };
            let mut s = base;
            if let Some(d) = v.get("downsample").and_then(Value::as_bool) {
                s.downsample = d;
            }
            if let Some(p) = v.get("ppi").and_then(Value::as_f64) {
                s.target_ppi = p.clamp(9.0, 2400.0);
            }
            if let Some(p) = v.get("above_ppi").and_then(Value::as_f64) {
                s.above_ppi = p.clamp(9.0, 2400.0);
            }
            s.above_ppi = s.above_ppi.max(s.target_ppi);
            if let Some(c) = v.get("compression").and_then(Value::as_str) {
                let q = v.get("quality").and_then(Value::as_u64).unwrap_or(60).clamp(1, 100) as u8;
                s.compression = match c {
                    "jpeg" => Compression::Jpeg(q),
                    "zip" | "flate" => Compression::Flate,
                    "retain" => Compression::Retain,
                    other => return Err(ToolError::InvalidArgs(format!("unknown compression {other:?} (jpeg, zip, retain)"))),
                };
            }
            Ok(s)
        };
        settings.color = images("color", settings.color)?;
        settings.gray = images("gray", settings.gray)?;
        if let Some(mono) = a.get("mono") {
            let unknown = |c: &Value| ToolError::InvalidArgs(format!("unknown mono compression {c} (ccitt_g4, jbig2, retain)"));
            let mono = mono.as_object().ok_or_else(|| {
                ToolError::InvalidArgs("mono must be an object: { downsample, ppi, above_ppi, compression: ccitt_g4|jbig2|retain }".into())
            })?;
            // A misspelled key would otherwise leave the preset's setting in place unnoticed.
            if let Some(key) = mono.keys().find(|k| !MONO_KEYS.contains(&k.as_str())) {
                return Err(ToolError::InvalidArgs(format!("unknown mono key {key:?} ({})", MONO_KEYS.join(", "))));
            }
            let m = &mut settings.mono;
            if let Some(d) = mono.get("downsample") {
                m.downsample = d.as_bool().ok_or_else(|| ToolError::InvalidArgs(format!("mono downsample must be true or false, not {d}")))?;
            }
            for (key, ppi) in [("ppi", &mut m.target_ppi), ("above_ppi", &mut m.above_ppi)] {
                if let Some(p) = mono.get(key) {
                    *ppi = p
                        .as_f64()
                        .filter(|p| p.is_finite())
                        .ok_or_else(|| ToolError::InvalidArgs(format!("mono {key} must be a number, not {p}")))?
                        .clamp(9.0, 2400.0);
                }
            }
            m.above_ppi = m.above_ppi.max(m.target_ppi);
            if let Some(c) = mono.get("compression") {
                m.compression = match c.as_str() {
                    Some("ccitt_g4" | "ccitt" | "g4") => MonoCompression::CcittG4,
                    Some("jbig2") => MonoCompression::Jbig2,
                    Some("retain") => MonoCompression::Retain,
                    _ => return Err(unknown(c)),
                };
            }
        }
        if let Some(p) = a.opt_str("flate_predictor")? {
            settings.flate_predictor =
                FlatePredictor::from_name(p).ok_or_else(|| ToolError::InvalidArgs(format!("unknown flate_predictor {p:?} (off, png, auto)")))?;
        }
        for (key, flag) in [
            ("merge_fragments", &mut settings.merge_fragments),
            ("discard_thumbnails", &mut settings.discard_thumbnails),
            ("discard_alternate_images", &mut settings.discard_alternate_images),
            ("discard_tags", &mut settings.discard_tags),
            ("discard_search_index", &mut settings.discard_search_index),
            ("discard_print_settings", &mut settings.discard_print_settings),
            ("discard_form_actions", &mut settings.discard_form_actions),
            ("flate_unencoded", &mut settings.flate_unencoded),
            ("object_streams", &mut settings.object_streams),
            ("lzw_to_flate", &mut settings.lzw_to_flate),
            ("remove_invalid_links", &mut settings.remove_invalid_links),
            ("remove_unreferenced_dests", &mut settings.remove_unreferenced_dests),
            ("discard_external_refs", &mut settings.discard_external_refs),
        ] {
            if let Some(b) = a.opt_bool(key)? {
                *flag = b;
            }
        }
        let discard: Vec<pdfcraft_engine::Hidden> = match a.get("discard") {
            None => Vec::new(),
            Some(v) => v
                .as_array()
                .ok_or_else(|| ToolError::InvalidArgs("discard must be an array".into()))?
                .iter()
                .map(|x| {
                    x.as_str()
                        .and_then(pdfcraft_engine::Hidden::from_id)
                        .ok_or_else(|| ToolError::InvalidArgs(format!("unknown discard category {x}")))
                })
                .collect::<Result<_>>()?,
        };
        // Discarding is Remove Hidden Information on the copy: the same permission as the edit.
        // Only the permission is tested here; signed and read-only documents are left to the
        // optimizer, which names their own causes.
        if !discard.is_empty() && self.doc(a)?.permissions().is_some_and(|p| !p.modify()) {
            return Err(failed(pdfcraft_engine::EditError::NotPermitted("changes to the document")));
        }
        let target = match a.opt_int("target_bytes")? {
            None => None,
            Some(t) if t >= 1 => Some(usize::try_from(t).map_err(|_| ToolError::InvalidArgs(format!("target_bytes {t} is too large")))?),
            Some(t) => return Err(ToolError::InvalidArgs(format!("target_bytes must be at least 1, not {t}"))),
        };
        let unembed = a.opt_bool("unembed_fonts")?.unwrap_or(false);
        // The copy made with the caller's settings is written unless a smaller one replaces it,
        // so it is checked now: one that does not reopen ends the request, nothing written.
        let (first, first_report, check) = self.session.optimized_candidate_with(id, &settings, &discard, unembed).map_err(failed)?;
        check.check(&first, pdfcraft_engine::CopyOf::Optimize).map_err(failed)?;
        let Climbed { bytes, report: r, attempts, step: step_used } = match target {
            None => Climbed { bytes: first, report: first_report, attempts: 1, step: 0 },
            Some(t) => climb(
                t,
                &settings,
                (first, first_report),
                |s| self.session.optimized_candidate_with(id, s, &discard, unembed).map(|(b, r, _)| (b, r)).map_err(failed),
                // Every attempt optimizes the same document, so one check fits them all.
                |b| check.check(b, pdfcraft_engine::CopyOf::Optimize).is_ok(),
            )?,
        };
        write_atomic(&path, &bytes)?;
        fn valid_version(v: &[u8]) -> Option<&str> {
            if matches!(v, [b'1'..=b'9', b'.', b'0'..=b'9']) { std::str::from_utf8(v).ok() } else { None }
        }
        let catalog_version = (settings.compatibility == Compatibility::Retain)
            .then(|| {
                let pw = self.doc(a).ok().and_then(|d| d.password.as_deref());
                let doc = pdfcraft_cos::Document::open_with_password(bytes.clone(), pw).ok()?;
                let root = doc.root()?;
                // Through a reference too, as the optimizer reads it.
                let version = doc.get(root).as_dict()?.get(b"Version")?.clone();
                doc.resolve(&version).as_name().and_then(valid_version).map(str::to_owned)
            })
            .flatten();
        let header_version = bytes.strip_prefix(b"%PDF-").and_then(|b| b.get(..3)).and_then(valid_version);
        // Viewers read the later of the two (object streams raise the header past a lower catalog
        // entry). Both are "d.d", so text order is version order.
        let pdf_version = catalog_version.as_deref().into_iter().chain(header_version).max();
        let o = &r.optimize;
        let mut extra = json!({});
        if let Some(t) = target {
            let (ppi, quality) = step_used.checked_sub(1).and_then(|k| TARGET_LADDER.get(k)).copied().unzip();
            let lossy = matches!(settings.color.compression, Compression::Jpeg(_)) || matches!(settings.gray.compression, Compression::Jpeg(_));
            let quality = quality.filter(|_| lossy);
            extra = json!({
                "target_bytes": t,
                "target_reached": bytes.len() <= t,
                "attempts": attempts,
                "target_settings": { "step": step_used, "max_ppi": ppi, "max_jpeg_quality": quality },
            });
        }
        let mut out = json!({
            "path": path.to_string_lossy(),
            "pdf_version": pdf_version,
            "object_streams": settings.effective_object_streams(),
            "bytes_before": before,
            "bytes_after": bytes.len(),
            "merged_images": o.merged_images,
            "fragments_merged": o.fragments_merged,
            "images": o.images,
            "images_resampled": o.images_resampled,
            "images_recompressed": o.images_recompressed,
            "images_refused": o.images_refused,
            "image_bytes_before": o.image_bytes_before,
            "image_bytes_after": o.image_bytes_after,
            "images_predicted": o.images_predicted,
            "thumbnails": o.thumbnails,
            "alternate_images": o.alternate_images,
            "search_indexes": o.search_indexes,
            "tags_removed": o.tags_removed,
            "print_settings": o.print_settings,
            "form_actions": o.form_actions,
            "streams_compressed": o.streams_compressed,
            "lzw_streams": o.lzw_streams,
            "invalid_links": o.invalid_links,
            "invalid_bookmarks": o.invalid_bookmarks,
            "unreferenced_dests": o.unreferenced_dests,
            "external_links": o.external_links,
            "external_bookmarks": o.external_bookmarks,
            "unused_xobjects": o.unused_xobjects,
            "merged_objects": r.merged,
            "fonts_unembedded": r.unembedded_fonts,
            "loses_conformance": if r.unembedded_fonts > 0 { self.doc(a)?.standards_needing_fonts() } else { Vec::new() },
            "discarded": r.discarded.iter().map(|(h, n)| json!({ "category": h.id(), "count": n })).collect::<Vec<_>>(),
        });
        if let (Some(o), Some(e)) = (out.as_object_mut(), extra.as_object()) {
            o.extend(e.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        Ok(out)
    }

    /// A watermark or background picture: `file` (an image or a PDF) and `file_page` (1-based).
    fn mark_file(&self, a: &Args) -> Result<Option<pdfcraft_engine::MarkFile>> {
        let Some(p) = a.opt_str("file")? else { return Ok(None) };
        let path = self.resolve(p, false)?;
        let bytes = read_input(&path)?;
        let page = a.opt_int("file_page")?.unwrap_or(1).max(1) as usize - 1;
        Ok(Some(pdfcraft_engine::MarkFile {
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            bytes: Arc::new(bytes),
            page,
        }))
    }

    pub(crate) fn apply(&mut self, a: &Args, edit: Edit) -> Result<Value> {
        let id = self.doc(a)?.id;
        self.session.apply(id, edit).map_err(failed)?;
        self.applied(a)
    }

    /// `text_prepare`: make a page's grouped text editable, with what that edit itself prepared,
    /// repaired and left grouped.
    pub(crate) fn prepare_text(&mut self, a: &Args, page: usize) -> Result<Value> {
        let id = self.doc(a)?.id;
        let prepared = self.session.prepare_text(id, page).map_err(failed)?;
        let mut out = self.applied(a)?;
        out["prepared_groups"] = json!(prepared.expanded);
        out["repaired_fonts"] = json!(prepared.repaired_fonts);
        out["refused_groups"] = json!(prepared.refused);
        Ok(out)
    }

    /// The document's summary after an edit, with what it stored as typed but drew with `?`.
    pub(crate) fn applied(&mut self, a: &Args) -> Result<Value> {
        let id = self.doc(a)?.id;
        let errors = self.session.take_js_errors(id);
        let doc = self.doc(a)?;
        let mut out = summary(doc);
        // Text the edit stored as typed but drew with `?` (its font can't draw it): said, not silent.
        let mut warnings: Vec<String> = doc.edit_notices.iter().map(ToString::to_string).collect();
        // The errors of the scripts the edit ran follow the notices, including the messages that a form's scripts were stopped or turned off.
        warnings.extend(errors);
        if !warnings.is_empty() {
            out["warnings"] = json!(warnings);
        }
        Ok(out)
    }

    /// The headers and footers with recorded settings, each with the `id` `doc_header_footer`'s
    /// `update` names it by. Their text is copied out only where the document allows copying, as
    /// with `doc_to_copy`.
    pub(crate) fn header_footers(&mut self, a: &Args) -> Result<Value> {
        let id = self.doc(a)?.id;
        let marks = self.header_footers_with_ids(id)?;
        let copying = self.doc(a)?.check_copying().is_ok();
        let found: Vec<Value> = marks
            .iter()
            .map(|(m, id)| {
                let mut out = json!({ "id": id, "pages": m.pages.iter().map(|p| p + 1).collect::<Vec<_>>() });
                if copying {
                    let boxes = ["header_left", "header_center", "header_right", "footer_left", "footer_center", "footer_right"];
                    let text: serde_json::Map<String, Value> =
                        boxes.iter().zip(&m.settings.text).filter(|(_, t)| !t.is_empty()).map(|(k, t)| ((*k).to_string(), json!(t))).collect();
                    out["text"] = Value::Object(text);
                }
                out
            })
            .collect();
        let mut out = json!({ "header_footers": found });
        if !copying {
            out["text_withheld"] = json!("the document does not allow copying its text");
        }
        Ok(out)
    }

    /// Pages whose own backdrop hides a background (see `pdfcraft_edit::backdrop`).
    pub(crate) fn backdrops(&mut self, a: &Args) -> Result<Value> {
        let n = self.doc(a)?.info.pages.len();
        let pages = match a.opt_ints("pages")? {
            Some(_) => self.pages(a, "pages")?,
            None => (0..n).collect(),
        };
        let doc = self.doc(a)?;
        let found: Vec<Value> = pages
            .iter()
            .zip(doc.page_backdrops(&pages))
            .filter_map(|(p, found)| {
                let kind = match found? {
                    pdfcraft_engine::Backdrop::Fill => "fill",
                    pdfcraft_engine::Backdrop::Image => "image",
                };
                Some(json!({ "page": p + 1, "backdrop": kind }))
            })
            .collect();
        Ok(json!({ "pages": found }))
    }

    pub(crate) fn marks(&mut self, tool: &str, a: &Args) -> Result<Value> {
        use pdfcraft_engine::{Background, HeaderFooter, MarkKind, Watermark};
        let n = self.doc(a)?.info.pages.len();
        // The header and footer `update` names, as `doc_header_footers` lists it.
        let updating = match a.opt_str("update")? {
            Some(_) if tool != "doc_header_footer" => return Err(ToolError::InvalidArgs("update is only for doc_header_footer".into())),
            Some(_) if a.opt_bool("replace")?.is_some() => return Err(ToolError::InvalidArgs("give update or replace, not both".into())),
            Some(id) => {
                // By id, never by place in the list: a selection made before the list changed
                // still reaches its own header and footer, or none (#5785).
                let doc = self.doc(a)?.id;
                let mark = self.header_footers_with_ids(doc)?.into_iter().find(|(_, i)| i == id).map(|(m, _)| m);
                Some(mark.ok_or_else(|| {
                    ToolError::InvalidArgs(format!(
                        "no header and footer has the id {id:?}: it was changed or removed since doc_header_footers listed it, so list them again"
                    ))
                })?)
            }
            None => None,
        };
        let updated = updating.is_some();
        let pages = match (a.opt_ints("pages")?, &updating) {
            (Some(_), _) => self.pages(a, "pages")?,
            (None, Some(mark)) => mark.pages.clone(),
            (None, None) => (0..n).collect(),
        };
        let color =
            |key: &str, default: [f64; 3]| -> Result<[f64; 3]> { Ok(a.opt_str(key)?.map(comments::parse_color).transpose()?.unwrap_or(default)) };
        let replace = a.opt_bool("replace")?.unwrap_or(false);
        let edit = match tool {
            "doc_header_footer" => {
                let mut hf = HeaderFooter::default();
                for (k, key) in ["header_left", "header_center", "header_right", "footer_left", "footer_center", "footer_right"].iter().enumerate() {
                    hf.text[k] = a.opt_str(key)?.unwrap_or_default().to_string();
                }
                if let Some(s) = a.opt_num("font_size")? {
                    hf.font_size = s;
                }
                hf.font = match a.opt_str("font")? {
                    None | Some("Helvetica") => pdfcraft_engine::FontFamily::Helvetica,
                    Some("Times") => pdfcraft_engine::FontFamily::Times,
                    Some("Courier") => pdfcraft_engine::FontFamily::Courier,
                    Some(other) => {
                        return Err(ToolError::InvalidArgs(format!("font must be \"Helvetica\", \"Times\" or \"Courier\", not {other:?}")));
                    }
                };
                hf.color = color("color", hf.color)?;
                if let Some(m) = a.get("margins").and_then(Value::as_array) {
                    let m: Vec<f64> = m.iter().filter_map(Value::as_f64).collect();
                    hf.margins = <[f64; 4]>::try_from(m).map_err(|_| ToolError::InvalidArgs("margins must be 4 numbers".into()))?;
                }
                if let Some(s) = a.opt_int("start_number")? {
                    hf.start_number = s.clamp(1, u32::MAX as i64) as u32;
                }
                hf.shrink = a.opt_bool("shrink")?.unwrap_or(false);
                match updating {
                    Some(mark) => Edit::UpdateHeaderFooter { old: mark.settings, pages, settings: hf },
                    None => Edit::AddHeaderFooter { pages, settings: hf, replace },
                }
            }
            "doc_watermark" => {
                let d = Watermark::default();
                let file = self.mark_file(a)?;
                let text = match &file {
                    Some(_) => a.opt_str("text")?.unwrap_or_default().to_string(),
                    None => a.str("text")?.to_string(),
                };
                let wm = Watermark {
                    text,
                    source: None,
                    scale: a.opt_num("scale")?.unwrap_or(d.scale).clamp(0.01, 1.0),
                    font_size: a.opt_num("font_size")?.unwrap_or(0.0),
                    color: color("color", d.color)?,
                    opacity: match a.opt_num("opacity")? {
                        Some(o) if !(0.0..=1.0).contains(&o) => {
                            return Err(ToolError::InvalidArgs(format!("opacity must be between 0 and 1, got {o}")));
                        }
                        Some(o) => o,
                        None => d.opacity,
                    },
                    rotation: a.opt_num("rotation")?.unwrap_or(d.rotation),
                    behind: a.opt_bool("behind")?.unwrap_or(false),
                    offset: [
                        a.opt_num("offset_x")?.unwrap_or(0.0).clamp(-WATERMARK_MAX_OFFSET, WATERMARK_MAX_OFFSET),
                        a.opt_num("offset_y")?.unwrap_or(0.0).clamp(-WATERMARK_MAX_OFFSET, WATERMARK_MAX_OFFSET),
                    ],
                };
                Edit::AddWatermark { pages, settings: wm, replace, file }
            }
            "doc_background" => Edit::AddBackground {
                pages,
                settings: Background {
                    color: color("color", [1.0; 3])?,
                    opacity: match a.opt_num("opacity")? {
                        Some(o) if !(0.0..=1.0).contains(&o) => {
                            return Err(ToolError::InvalidArgs(format!("opacity must be between 0 and 1, got {o}")));
                        }
                        Some(o) => o,
                        None => 1.0,
                    },
                    scale: a.opt_num("scale")?.unwrap_or(1.0).clamp(0.01, 1.0),
                    replace_backdrop: a.opt_bool("replace_backdrop")?.unwrap_or(true),
                    ..Background::default()
                },
                replace,
                file: self.mark_file(a)?,
            },
            "doc_printer_marks" => {
                use pdfcraft_engine::PrinterMarks;
                let flag = |k: &str, default: bool| -> Result<bool> { Ok(a.opt_bool(k)?.unwrap_or(default)) };
                let (y, m, d) = self.session.today();
                let settings = PrinterMarks {
                    trim: flag("trim", true)?,
                    bleed: flag("bleed", true)?,
                    registration: flag("registration", true)?,
                    color_bars: flag("color_bars", true)?,
                    page_info: flag("page_info", true)?,
                    line_weight: a.opt_num("line_weight")?.unwrap_or(0.25),
                    make_room: match a.opt_num("make_room")? {
                        Some(r) if r < 0.0 => None,
                        Some(r) => Some(r),
                        None => Some(36.0),
                    },
                    label: a.opt_str("label")?.map(str::to_string).unwrap_or_else(|| self.doc(a).map(|d| d.name.clone()).unwrap_or_default()),
                    date: a.opt_str("date")?.map(str::to_string).unwrap_or_else(|| format!("{y:04}-{m:02}-{d:02}")),
                };
                Edit::AddPrinterMarks { pages, settings, replace: a.opt_bool("replace")?.unwrap_or(true) }
            }
            _ => {
                let kind = match a.str("kind")? {
                    "bates" => return self.apply(a, Edit::RemoveBates),
                    "header_footer" => MarkKind::HeaderFooter,
                    "watermark" => MarkKind::Watermark,
                    "background" => MarkKind::Background,
                    "printer_marks" => MarkKind::PrinterMarks,
                    other => return Err(ToolError::InvalidArgs(format!("unknown kind {other:?}"))),
                };
                Edit::RemoveMarks { kind }
            }
        };
        let mut out = self.apply(a, edit)?;
        // An update gives the header and footer it changed a new id (its settings changed): hand
        // back the list as it now is.
        if updated {
            out["header_footers"] = self.header_footers(a)?["header_footers"].take();
        }
        Ok(out)
    }

    /// The export tools (`doc_export_text`, `doc_export_all_images`, `doc_export_images`): write
    /// the document's text, its images, or page renders under the root.
    pub(crate) fn export(&mut self, tool: &str, a: &Args) -> Result<Value> {
        let doc = self.doc_to_copy(a)?;
        let pages = match a.opt_ints("pages")? {
            Some(_) => self.pages(a, "pages")?,
            None => (0..doc.info.pages.len()).collect(),
        };
        let stem = doc.name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string();
        let mut ex = pdfcraft_engine::export::Exporter::new(doc);
        if tool == "doc_export_text" {
            let path = self.resolve(a.str("path")?, true)?;
            let text = ex.text_of(&pages).map_err(failed)?;
            // An existing file is not replaced by an export: it is refused, and nothing is written.
            self.refuse_taken(std::slice::from_ref(&path))?;
            publish_new_output(&path, text.as_bytes())?;
            return Ok(json!({ "path": path.to_string_lossy(), "pages": pages.len(), "bytes": text.len() }));
        }
        let folder = self.resolve(a.str("folder")?, true)?;
        std::fs::create_dir_all(&folder).map_err(|e| failed(format!("{}: {e}", folder.display())))?;
        if tool == "doc_export_all_images" {
            let min = u32::try_from(a.opt_int("min_size")?.unwrap_or(0).max(0)).unwrap_or(u32::MAX);
            let out = pdfcraft_engine::export::extract_images(&doc.export_source(), &pages, min).map_err(failed)?;
            let planned: Vec<PathBuf> = out
                .images
                .iter()
                .enumerate()
                .map(|(k, img)| child(&folder, &pdfcraft_engine::export::image_file_name(&stem, img, k + 1, doc.info.pages.len(), out.images.len())))
                .collect();
            self.refuse_taken(&planned)?;
            // A write that fails stops the export with a receipt: the images before it are kept, not removed.
            let mut written: Vec<PathBuf> = Vec::new();
            for (k, (path, img)) in planned.iter().zip(out.images.iter()).enumerate() {
                if let Err(e) = publish_new_output(path, &img.data) {
                    let reason = e.to_string();
                    return Err(stopped_after(&written, Some((Some(path.as_path()), reason.as_str())), &planned[k + 1..]));
                }
                written.push(path.clone());
            }
            let files: Vec<Value> = planned
                .iter()
                .zip(out.images.iter())
                .map(|(path, img)| json!({ "path": path.to_string_lossy(), "page": img.page + 1, "width": img.width, "height": img.height }))
                .collect();
            let skipped: Vec<Value> = out.skipped.iter().map(|(p, r, why)| json!({ "page": p + 1, "object": r.num, "reason": why })).collect();
            return Ok(json!({ "count": files.len(), "files": files, "skipped": skipped }));
        }
        let dpi = a.opt_num("dpi")?.unwrap_or(150.0);
        let quality = a.opt_int("quality")?.unwrap_or(85).clamp(1, 100) as u8;
        let format = match a.opt_str("format")?.unwrap_or("png") {
            "png" => pdfcraft_engine::export::ImageFormat::Png,
            "jpeg" | "jpg" => pdfcraft_engine::export::ImageFormat::Jpeg { quality },
            "tiff" | "tif" => pdfcraft_engine::export::ImageFormat::Tiff,
            f => return Err(ToolError::InvalidArgs(format!("unknown format {f:?} (png, jpeg, tiff)"))),
        };
        let planned: Vec<PathBuf> = pages.iter().map(|p| child(&folder, &format!("{stem}_page_{}.{}", p + 1, format.extension()))).collect();
        self.refuse_taken(&planned)?;
        let mut files = Vec::new();
        let mut lowered = Vec::new();
        // The pages written so far, kept if the export stops early. A write error stops the export as
        // it is, not as a page error: the receipt names the page that failed and the pages not reached.
        let mut written: Vec<PathBuf> = Vec::new();
        let mut write_error: Option<(PathBuf, String)> = None;
        let exported = ex.images(&pages, dpi, format, |p, img| {
            let path = child(&folder, &format!("{stem}_page_{}.{}", p + 1, format.extension()));
            publish_new_output(&path, &img).map_err(|e| {
                let message = e.to_string();
                write_error = Some((path.clone(), message.clone()));
                message
            })?;
            files.push(path.to_string_lossy().into_owned());
            written.push(path);
            Ok(())
        });
        if let Some((path, message)) = write_error {
            let not_attempted: Vec<PathBuf> = planned.iter().filter(|q| !written.contains(*q) && q.as_path() != path.as_path()).cloned().collect();
            return Err(stopped_after(&written, Some((Some(path.as_path()), message.as_str())), &not_attempted));
        }
        if let Err(message) = exported {
            // The pages are handed over in order and the render stops at the first that fails, so the
            // page after the last one written is the one that failed; the pages after it were not tried.
            let failed_path = planned.get(written.len()).cloned();
            let not_attempted: Vec<PathBuf> = planned.iter().skip(written.len() + 1).cloned().collect();
            return Err(stopped_after(&written, Some((failed_path.as_deref(), message.as_str())), &not_attempted));
        }
        for &p in &pages {
            // A page too large for the renderer at `dpi` is drawn at the most it allows.
            let used = ex.dpi_used(p, dpi);
            if used < dpi.clamp(18.0, 1200.0) - 0.5 {
                lowered.push(json!({ "page": p + 1, "dpi": used.floor() }));
            }
        }
        if lowered.is_empty() {
            Ok(json!({ "count": files.len(), "files": files }))
        } else {
            Ok(json!({ "count": files.len(), "files": files, "lower_dpi": lowered }))
        }
    }

    /// Refuses a derived-name export before any of its files is written, when one of them is taken:
    /// an entry already there (a link that leads nowhere included), another open document's file,
    /// or a name planned more than once in this export (two pages that give one name). A repeat is
    /// compared without case, as the GUI's batch check does. The refusal names the taken files;
    /// nothing is written.
    pub(crate) fn refuse_taken(&self, paths: &[PathBuf]) -> Result<()> {
        let name_of = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut planned = std::collections::HashSet::new();
        let taken: Vec<String> = paths
            .iter()
            .filter(|p| {
                // Every planned name is recorded, so a repeat is the later one of the pair.
                let repeated = !planned.insert(name_of(p).to_lowercase());
                repeated
                    || p.symlink_metadata().is_ok()
                    || self.session.docs().iter().any(|d| d.path.as_deref().is_some_and(|open| same_identity(Path::new(open), p.as_path())))
            })
            .map(name_of)
            .collect();
        if taken.is_empty() {
            return Ok(());
        }
        Err(failed(format!("nothing was written: these names are already taken or planned twice: {}", taken.join(", "))))
    }

    pub(crate) fn doc_protect(&mut self, a: &Args) -> Result<Value> {
        use pdfcraft_engine::{Algorithm, Changes, Printing, Protection};
        let d = Protection::default();
        // Restrictions only exist behind a permissions password (ISO 32000-2 §7.6.4.4: /P is
        // enforced against the owner password; without one everything stays allowed). Refuse a
        // restriction that could not take effect instead of writing an unrestricted file (#134).
        let restriction = ["printing", "changes", "copy", "accessibility"].into_iter().find(|k| a.get(k).is_some());
        if let (None, Some(key)) = (a.opt_str("permissions_password")?, restriction) {
            return Err(ToolError::InvalidArgs(format!(
                "`{key}` needs `permissions_password`: with open_password alone the document is encrypted but nothing is restricted"
            )));
        }
        let p = Protection {
            open_password: a.opt_str("open_password")?.map(str::to_owned),
            permissions_password: a.opt_str("permissions_password")?.map(str::to_owned),
            printing: match a.opt_str("printing")? {
                None => d.printing,
                Some("none") => Printing::None,
                Some("low") => Printing::Low,
                Some("high") => Printing::High,
                Some(o) => return Err(ToolError::InvalidArgs(format!("unknown printing {o:?}"))),
            },
            changes: match a.opt_str("changes")? {
                None => d.changes,
                Some("none") => Changes::None,
                Some("pages") => Changes::Pages,
                Some("fill-sign") => Changes::FillSign,
                Some("comment-fill-sign") => Changes::CommentFillSign,
                Some("any-except-extract") => Changes::AnyExceptExtract,
                Some(o) => return Err(ToolError::InvalidArgs(format!("unknown changes {o:?}"))),
            },
            copy: a.opt_bool("copy")?.unwrap_or(d.copy),
            accessibility: a.opt_bool("accessibility")?.unwrap_or(d.accessibility),
            algorithm: match a.opt_str("compatibility")? {
                None | Some("aes-256") => Algorithm::Aes256,
                Some("aes-128") => Algorithm::Aes128,
                Some("rc4-128") => Algorithm::Rc4_128,
                Some("rc4-40") => Algorithm::Rc4_40,
                Some(o) => return Err(ToolError::InvalidArgs(format!("unknown compatibility {o:?}"))),
            },
            encrypt_metadata: a.opt_bool("encrypt_metadata")?.unwrap_or(d.encrypt_metadata),
        };
        let mut out = self.apply(a, Edit::Protect(p))?;
        out["security"] = security(self.doc(a)?);
        Ok(out)
    }
}
