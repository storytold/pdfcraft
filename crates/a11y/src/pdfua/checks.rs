//! The checks: each failure condition PdfCraft decides, and the findings that show where it fails.
//!
//! Every sentence a finding here can say is listed in [`crate::WORDINGS`], so interfaces can say it
//! in their own language; a test in this crate keeps that list complete.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use pdfcraft_model::Page;

use super::xmp::{Metadata, Packet, xfa_requires_dynamic_render};
use super::{Collected, Part};
use crate::content::{self, Scan};
use crate::structure::{self, FIRST_HEADING, Found, Frame, Kind, Visitor, pdf_name};
use crate::structure_types::is_standard_1_7;
use crate::{Finding, MAX_FINDINGS, Options, Rule, RuleResult, Status};

/// The Accessibility Checker rules whose findings are a failure condition as they stand. The
/// Checker's Lbl and LBody rule is not among them: it also wants every Lbl in a list item, while
/// ISO 32000 lets a label stand in a table of contents entry or a heading too. [`Tree`] checks
/// LBody alone. Nor is its rule on irregular tables, which PDF/UA-1 doesn't prohibit (Matterhorn
/// Protocol 1.1, checkpoint 01, note 3), or its rule on a Formula's alternate text, which takes
/// actual text and an enclosing element's text too: 17-002 wants the Formula's own Alt.
const FROM_CHECKER: [(Rule, &str); 5] = [
    (Rule::TaggedContent, "01-005"),
    (Rule::CharacterEncoding, "10-001"),
    (Rule::TableRows, "09-004"),
    (Rule::TableCells, "09-004"),
    (Rule::ListItems, "09-005"),
];

/// Distinct structure types and Note ids kept at most (guards against absurd files).
pub(super) const MAX_KEPT: usize = if cfg!(test) { 64 } else { 1 << 20 };

/// Name-tree nodes read at most, and how deep.
const MAX_NAME_NODES: usize = 100_000;
const MAX_NAME_DEPTH: usize = 32;

/// The conditions decided from the page content scan, undecided when part of it was not read.
const SCAN_IDS: [&str; 7] = ["01-003", "01-004", "01-005", "10-001", "11-001", "30-002", "31-009"];

/// The conditions decided from the structure tree, undecided when part of it was not read.
const TREE_IDS: [&str; 18] = [
    "09-004", "09-005", "09-006", "09-007", "09-008", "11-001", "11-002", "13-004", "14-002", "14-003", "14-006", "14-007", "15-003", "17-002",
    "19-003", "19-004", "01-005", "02-001",
];

/// What the document sets no language for, when neither it nor any of its tags sets one.
pub(super) const NO_LANGUAGE: &str = "The document sets no language (Lang), and neither do its tags";

/// What the document sets no language for, when some text is outside its tags and no language covers it.
const UNTAGGED_NO_LANGUAGE: &str = "Some text outside the structure tree has no language (Lang)";

/// Run every check of `part` on `doc`, into `c`. Returns the part the metadata declares.
pub(super) fn run(doc: &Document, part: Part, c: &mut Collected) -> Option<u8> {
    let pages = pdfcraft_model::pages(doc);
    let all: Vec<usize> = (0..pages.len()).collect();
    let scan = Scan::run(doc, &pages, &all);
    let cat = content::catalog(doc);
    let cat_lang = content::text_of(doc, &cat, b"Lang");
    let doc_lang = cat_lang.as_deref().is_some_and(content::is_language_tag);
    let xmp = Metadata::read(doc, &cat);
    let declared = xmp.declared();
    let standard = standard_types(part);

    // The checker's rules, read as failure conditions.
    let mut rules: BTreeSet<Rule> = FROM_CHECKER.iter().map(|(rule, _)| *rule).collect();
    rules.insert(Rule::HeadingNesting);
    let report = crate::check_scanned(doc, &Options { rules, pages: None }, &pages, &all, &scan, standard);
    for RuleResult { rule, findings, status } in report.results {
        if rule == Rule::HeadingNesting {
            for f in findings {
                let first = f.values.iter().any(|(hole, what)| *hole == "{what}" && what == FIRST_HEADING);
                c.extend_rule(if first { "14-002" } else { "14-003" }, vec![f]);
            }
        } else if let Some(&(_, id)) = FROM_CHECKER.iter().find(|(r, _)| *r == rule) {
            // A page read only in part leaves a rule that found nothing undecided.
            if status == Status::Manual {
                c.unsure(id);
            }
            c.extend_rule(id, findings);
        }
    }

    // Marked content is tagged only when a structure tree is there to hold it.
    if !structure::has_struct_tree(doc) && scan.painted && !c.failed("01-005") {
        c.add("01-005", Finding::plain(None, "The document isn't tagged, so none of its content is"));
    }
    document(doc, part, &cat, &xmp, declared, c);
    let tree = Tree::run(doc, &pages, &scan, doc_lang, standard);
    if !scan.incomplete.is_empty() {
        // Content past the decode budget was not read.
        SCAN_IDS.iter().for_each(|id| c.unsure(id));
    }
    if !tree.complete {
        TREE_IDS.iter().for_each(|id| c.unsure(id));
    }
    if tree.notes_capped {
        c.unsure("19-004");
    }
    if structure::has_struct_tree(doc) {
        tree.orphans(&scan, c);
    }
    let (uncovered, uncertain) = tree.unclaimed_text();
    if tree.language_unread {
        c.unsure("11-001");
    }
    let Tree { found, raw_types, types_capped, owners, any_lang, complete, .. } = tree;
    if !doc_lang {
        // A language that isn't a language tag is no language; the finding says which it is.
        if let Some(l) = cat_lang.as_ref().filter(|_| scan.unlabelled_text) {
            let shown: String = l.chars().take(64).collect();
            c.add("11-001", Finding::worded(None, "The document's language (Lang) {} isn't a language tag", vec![("{}", shown)]));
        }
        language(doc, &cat, &xmp, scan.unlabelled_text && cat_lang.is_none(), any_lang, &found, c);
        // A language on some tag covers that tag's text only, not text the tags don't hold.
        if any_lang && uncovered && cat_lang.is_none() {
            c.add("11-001", Finding::plain(None, UNTAGGED_NO_LANGUAGE));
        } else if any_lang && uncertain && cat_lang.is_none() {
            c.unsure("11-001");
        }
    }
    super::roles::role_map(doc, &raw_types, !types_capped, c);
    for (id, found) in found {
        // With no language anywhere, one finding in `language` stands for all of these.
        if id.starts_with("11-") && !any_lang {
            continue;
        }
        let (findings, total) = found.into_result();
        c.extend(id, findings, total);
    }
    super::annots::annotations(doc, &pages, (&owners, complete), doc_lang, c);
    page_content(doc, &scan, c);
    document_objects(doc, &cat, c);
    declared
}

/// Tells which structure types are standard in the PDF version `part` is based on.
fn standard_types(part: Part) -> fn(&[u8]) -> bool {
    match part {
        Part::Ua1 => is_standard_1_7,
        Part::Ua2 => structure::is_standard,
    }
}

pub(super) fn dict_at(doc: &Document, d: &Dict, key: &[u8]) -> Option<Dict> {
    d.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned())
}

/// The document-level conditions: metadata, identification, viewer preferences, Tagged PDF.
fn document(doc: &Document, part: Part, cat: &Dict, xmp: &Metadata, declared: Option<u8>, c: &mut Collected) {
    let identification = match part {
        Part::Ua1 => "06-002",
        Part::Ua2 => "ua2-identification",
    };
    match xmp {
        Metadata::Missing => {
            c.add("06-001", Finding::plain(None, "The catalog has no metadata stream (XMP)"));
            identified(part, None, declared, identification, c);
        }
        Metadata::Unreadable => [identification, "06-003"].iter().for_each(|id| c.unsure(id)),
        Metadata::Packet(packet) => identified(part, Some(packet), declared, identification, c),
    }
    if part == Part::Ua2 {
        let version = pdf_version(doc, cat);
        if version < (2, 0) {
            c.add(
                "ua2-pdf-version",
                Finding::worded(None, "The file is PDF {v}, not PDF 2.0", vec![("{v}", format!("{}.{}", version.0, version.1))]),
            );
        }
    }
    match dict_at(doc, cat, b"ViewerPreferences").and_then(|v| v.get(b"DisplayDocTitle").map(|x| doc.resolve(x))) {
        None => c.add("07-001", Finding::plain(None, "The viewer preferences have no DisplayDocTitle entry")),
        Some(v) if matches!(&*v, Object::Bool(true)) => {}
        Some(_) => c.add("07-002", Finding::plain(None, "DisplayDocTitle isn't true: the window shows the file name")),
    }
    if !structure::has_struct_tree(doc) {
        c.add("tagged-pdf", Finding::plain(None, "The document has no tags (structure tree)"));
    }
    let mark_info = dict_at(doc, cat, b"MarkInfo").unwrap_or_default();
    let flag = |key: &[u8]| mark_info.get(key).is_some_and(|v| matches!(&*doc.resolve(v), Object::Bool(true)));
    if !flag(b"Marked") {
        c.add("tagged-pdf", Finding::plain(None, "The document isn't marked as tagged (MarkInfo Marked)"));
    }
    if flag(b"Suspects") {
        c.add("08-003", Finding::plain(None, "MarkInfo Suspects is true: the tags are marked as unreliable"));
    }
}

/// What the metadata has to say: the PDF/UA part (and for PDF/UA-2 the revision year) under the
/// condition `id`, and a title.
fn identified(part: Part, xmp: Option<&Packet>, declared: Option<u8>, id: &'static str, c: &mut Collected) {
    match declared {
        None => c.add(id, Finding::plain(None, "The metadata doesn't identify the file as PDF/UA (pdfuaid:part)")),
        Some(n) if n != part.number() => c.add(
            id,
            Finding::worded(
                None,
                "The metadata identifies the file as PDF/UA-{n}, not PDF/UA-{want}",
                vec![("{n}", n.to_string()), ("{want}", part.number().to_string())],
            ),
        ),
        Some(_) => {}
    }
    let rev = xmp.and_then(|x| x.property("pdfuaid:rev"));
    if part == Part::Ua2 && !rev.is_some_and(|r| r.len() == 4 && r.bytes().all(|b| b.is_ascii_digit())) {
        c.add(id, Finding::plain(None, "The metadata has no PDF/UA revision year (pdfuaid:rev)"));
    }
    if xmp.and_then(|x| x.property("dc:title")).is_none() {
        c.add("06-003", Finding::plain(None, "The metadata has no title (dc:title)"));
    }
}

/// The PDF version: the header's, or the catalog's /Version when that is later.
fn pdf_version(doc: &Document, cat: &Dict) -> (u32, u32) {
    let parse = |v: &str| -> Option<(u32, u32)> {
        let (major, minor) = v.trim().split_once('.')?;
        Some((major.parse().ok()?, minor.parse().ok()?))
    };
    let header = parse(doc.version()).unwrap_or((1, 0));
    let catalog = cat.name(b"Version").and_then(|v| std::str::from_utf8(v).ok()).and_then(parse);
    catalog.map_or(header, |c| c.max(header))
}

/// The language conditions, when the document itself sets no language (catalog /Lang): then every
/// text needs a language of its own, from its tag or one around it, or from a marked-content
/// property list. `found` holds the tags without one; when no tag sets a language either, one
/// finding says so instead of one per tag, if `unlabelled_text` (some text has no language from a
/// property list either).
fn language(
    doc: &Document,
    cat: &Dict,
    xmp: &Metadata,
    unlabelled_text: bool,
    any_lang: bool,
    found: &BTreeMap<&'static str, Found>,
    c: &mut Collected,
) {
    if !any_lang {
        if unlabelled_text {
            c.add("11-001", Finding::plain(None, NO_LANGUAGE));
        }
        if found.contains_key("11-002") {
            c.add("11-002", Finding::plain(None, NO_LANGUAGE));
        }
    }
    let bookmarks = dict_at(doc, cat, b"Outlines").is_some_and(|o| content::present(doc, &o, b"First"));
    if bookmarks {
        c.add("11-003", Finding::plain(None, "The bookmarks have no language: the document sets none (Lang)"));
    }
    match xmp {
        Metadata::Packet(x) if !x.has_language() => {
            c.add("11-006", Finding::plain(None, "The metadata has no language: the document sets none (Lang) and the metadata no xml:lang"));
        }
        Metadata::Unreadable => c.unsure("11-006"),
        Metadata::Packet(_) | Metadata::Missing => {}
    }
}

/// The element enclosing an annotation's object reference.
#[derive(Clone, Debug)]
pub(super) struct Owner {
    /// Its standard type.
    pub(super) ty: Arc<Vec<u8>>,
    /// It has /Alt (not just /ActualText).
    pub(super) alt: bool,
    /// A language applies to it: its own or an enclosing element's.
    pub(super) lang: bool,
}

/// An open element, as the PDF/UA walk keeps it.
#[derive(Default)]
struct Open {
    /// A language applies: its own /Lang or an enclosing element's.
    lang: bool,
    /// H (unnumbered heading) children so far.
    plain_headings: usize,
    /// Some of its marked content shows text that no language covers: none from the tags, and
    /// none from a marked-content property list around the text.
    unlabelled_text: bool,
    /// Some of its marked content wasn't found in its page's content stream.
    unread: bool,
    /// Marked content of its page's own stream it holds, as the walk told it.
    told: usize,
    /// Its kids so far.
    kids: usize,
    /// In a Table: a Caption kid after the first kid, which then has to be the last.
    late_caption: Option<(usize, Finding)>,
    /// In a Table: THead and TFoot kids so far, and whether it holds rows directly and rows in
    /// THead, TBody or TFoot.
    heads: usize,
    foots: usize,
    bare_rows: bool,
    row_groups: bool,
}

/// Whether the Checker's rules (or [`Tree`]'s LBody check) already report `kid` for standing in
/// `parent`, so the nesting check need not.
fn reported_elsewhere(parent: Kind, kid: Kind) -> bool {
    match kid {
        Kind::Tr => !matches!(parent, Kind::Table | Kind::Section),
        Kind::Th | Kind::Td => parent != Kind::Tr,
        Kind::Li => parent != Kind::L,
        Kind::LBody => !matches!(parent, Kind::Li | Kind::NoteOrToc),
        _ => false,
    }
}

/// An open table: whether its cells use Headers, and its TH cells without Scope until it closes.
struct Heads {
    depth: usize,
    headers: bool,
    unscoped: Vec<(usize, Finding)>,
    more: usize,
    /// Something in it was left unread, and may hold the Headers its header cells lack.
    cut: bool,
}

/// The structure tree conditions, read in one walk.
struct Tree<'a> {
    scan: &'a Scan,
    doc_lang: bool,
    found: BTreeMap<&'static str, Found>,
    /// Every structure type in use, as written, up to [`MAX_KEPT`].
    raw_types: BTreeSet<Vec<u8>>,
    /// More types are in use than `raw_types` holds.
    types_capped: bool,
    /// Annotation → the element its object reference sits in.
    owners: HashMap<ObjRef, Owner>,
    /// Some element sets a language.
    any_lang: bool,
    /// An element with no language holds marked content that was not read.
    language_unread: bool,
    open: Vec<Open>,
    tables: Vec<Heads>,
    note_ids: HashSet<Vec<u8>>,
    /// More Note ids are in use than `note_ids` holds: a repeat of one not kept goes unseen.
    notes_capped: bool,
    plain_heading: bool,
    numbered_heading: bool,
    /// The marked content the tree holds, by page (None when the element names none).
    claimed: HashSet<(Option<usize>, i64)>,
    /// The walk read the whole tree.
    complete: bool,
}

impl<'a> Tree<'a> {
    fn run(doc: &Document, pages: &[Page], scan: &'a Scan, doc_lang: bool, standard: fn(&[u8]) -> bool) -> Tree<'a> {
        let mut tree = Tree {
            scan,
            doc_lang,
            found: BTreeMap::new(),
            raw_types: BTreeSet::new(),
            types_capped: false,
            notes_capped: false,
            owners: HashMap::new(),
            any_lang: false,
            language_unread: false,
            open: Vec::new(),
            tables: Vec::new(),
            note_ids: HashSet::new(),
            plain_heading: false,
            numbered_heading: false,
            claimed: HashSet::new(),
            complete: true,
        };
        tree.complete = structure::walk_with(doc, pages, &mut tree, standard);
        if tree.plain_heading && tree.numbered_heading {
            tree.add("14-007", 0, || Finding::plain(None, "The document uses both H and numbered headings (H1–H6)"));
        }
        tree
    }

    /// A Note: it needs an ID, and no other Note has the same.
    fn note(&mut self, e: &Frame) {
        let Some(id) = &e.id else {
            self.add("19-003", e.index, || structure::finding(e, "no ID"));
            return;
        };
        if self.note_ids.contains(id) {
            self.add("19-004", e.index, || structure::finding(e, "its ID is another Note's too"));
        } else if self.note_ids.len() < MAX_KEPT {
            self.note_ids.insert(id.clone());
        } else {
            self.notes_capped = true;
        }
    }

    /// Text outside the structure tree that no language covers: outside every tagged sequence, or
    /// in marked content no element holds. What an unread part of the tree may hold is not counted.
    /// The second value is true when an element holds that number on a page it doesn't name, so
    /// the text may be that element's.
    fn unclaimed_text(&self) -> (bool, bool) {
        if self.scan.loose_unlabelled {
            return (true, false);
        }
        if !self.complete {
            return (false, false);
        }
        let loose: HashSet<i64> = self.claimed.iter().filter(|(p, _)| p.is_none()).map(|(_, m)| *m).collect();
        let (mut found, mut unsure) = (false, false);
        for (p, mcids) in &self.scan.mcid_text {
            for (m, _) in mcids.iter().filter(|(m, t)| t.text && t.unlabelled && !self.claimed.contains(&(Some(*p), **m))) {
                if loose.contains(m) {
                    unsure = true;
                } else {
                    found = true;
                }
            }
        }
        (found, unsure)
    }

    fn add(&mut self, id: &'static str, index: usize, make: impl FnOnce() -> Finding) {
        self.found.entry(id).or_default().add(index, make);
    }

    /// Marked content of a page's own stream that no structure element holds is not tagged. When an
    /// element holds content with that number on a page it doesn't name, the check is undecided:
    /// it may be this content or another page's.
    fn orphans(&self, scan: &Scan, c: &mut Collected) {
        if !self.complete {
            return;
        }
        let loose: HashSet<i64> = self.claimed.iter().filter(|(p, _)| p.is_none()).map(|(_, m)| *m).collect();
        for (p, mcids) in &scan.mcid_text {
            let mut orphans: Vec<i64> = mcids.keys().copied().filter(|m| !self.claimed.contains(&(Some(*p), *m))).collect();
            orphans.sort_unstable();
            for m in orphans {
                if loose.contains(&m) {
                    c.unsure("01-005");
                    continue;
                }
                let values = vec![("{p}", (p + 1).to_string()), ("{n}", m.to_string())];
                c.add("01-005", Finding::worded(Some(*p), "Page {p}: marked content {n} (MCID) isn't in the structure tree", values));
            }
        }
    }

    /// The kids ISO 32000-1 Tables 336 and 337 allow in tables and lists, for `e` opening in
    /// `parent`, whose state is the innermost [`Open`].
    fn nesting(&mut self, parent: &Frame, e: &Frame) {
        let Some(open) = self.open.last_mut() else { return };
        let first = open.kids == 0;
        open.kids = open.kids.saturating_add(1);
        let late_caption = open.late_caption.take();
        let caption = e.ty.as_slice() == b"Caption";
        let misplaced = || structure::worded(e, "not allowed directly inside {in}", vec![("{in}", pdf_name(&parent.ty))]);
        let mut found: Vec<(&'static str, Finding)> = Vec::new();
        if let Some((index, f)) = late_caption {
            // A kid after a Caption that wasn't the first: the Caption isn't the last either.
            self.found.entry("09-004").or_default().add(index, || f);
        }
        let Some(open) = self.open.last_mut() else { return };
        if reported_elsewhere(parent.kind, e.kind) {
            return;
        }
        match parent.kind {
            Kind::Tr if !matches!(e.kind, Kind::Th | Kind::Td) => found.push(("09-004", misplaced())),
            Kind::Section if e.kind != Kind::Tr => found.push(("09-004", misplaced())),
            Kind::Table => match e.kind {
                Kind::Tr => open.bare_rows = true,
                Kind::Section => {
                    open.row_groups = true;
                    let count = match e.ty.as_slice() {
                        b"THead" => Some(&mut open.heads),
                        b"TFoot" => Some(&mut open.foots),
                        _ => None,
                    };
                    if let Some(n) = count {
                        *n = n.saturating_add(1);
                        if *n == 2 {
                            found.push(("09-004", structure::worded(e, "a second {} in its table", vec![("{}", pdf_name(&e.ty))])));
                        }
                    }
                }
                _ if caption => {
                    if !first {
                        open.late_caption = Some((e.index, structure::finding(e, "not the first or last child of its table")));
                    }
                }
                _ => found.push(("09-004", misplaced())),
            },
            Kind::L => match e.kind {
                Kind::Li | Kind::L => {}
                _ if caption => {
                    if !first {
                        found.push(("09-005", structure::finding(e, "not the first child of its list")));
                    }
                }
                _ => found.push(("09-005", misplaced())),
            },
            Kind::Li if !matches!(e.kind, Kind::Lbl | Kind::LBody) => found.push(("09-005", misplaced())),
            _ => {}
        }
        for (id, f) in found {
            self.add(id, e.index, || f);
        }
    }

    /// The types a Ruby, a Warichu (ISO 32000-1 §14.8.4.4) and a TOC may hold directly.
    fn only_kids(&mut self, parent: &[u8], e: &Frame) {
        let ty = e.ty.as_slice();
        match parent {
            b"Ruby" if !matches!(ty, b"RB" | b"RT" | b"RP") => {
                self.add("09-007", e.index, || structure::finding(e, "not allowed directly in a Ruby"));
            }
            b"Warichu" if !matches!(ty, b"WT" | b"WP") => {
                self.add("09-008", e.index, || structure::finding(e, "not allowed directly in a Warichu"));
            }
            b"TOC" if !matches!(ty, b"TOC" | b"TOCI" | b"Caption") => {
                self.add("09-006", e.index, || structure::finding(e, "not allowed directly in a TOC"));
            }
            _ => {}
        }
    }
}

impl Visitor for Tree<'_> {
    fn enter(&mut self, ancestors: &[Frame], e: &Frame) {
        if self.raw_types.len() < MAX_KEPT {
            self.raw_types.insert(e.raw.clone());
        } else if !self.raw_types.contains(&e.raw) {
            self.types_capped = true;
        }
        self.any_lang |= e.lang;
        let parent = ancestors.last();
        let parent_ty = parent.map(|p| p.ty.as_slice());
        if let Some(p) = parent {
            self.nesting(p, e);
        }
        if e.kind == Kind::LBody && !matches!(parent.map(|p| p.kind), Some(Kind::Li | Kind::NoteOrToc)) {
            self.add("09-005", e.index, || structure::finding(e, "not in an LI (list item)"));
        }
        let lang = e.lang || self.open.last().is_some_and(|o| o.lang);
        self.open.push(Open { lang, ..Open::default() });
        if !self.doc_lang && !lang && (e.alt || e.expansion) {
            self.add("11-002", e.index, || structure::finding(e, "its alternate text, actual text or expansion has no language (Lang)"));
        }
        match e.ty.as_slice() {
            b"H" => {
                self.plain_heading = true;
                let depth = self.open.len().saturating_sub(2);
                if let (Some(p), Some(open)) = (parent, self.open.get_mut(depth)) {
                    open.plain_headings = open.plain_headings.saturating_add(1);
                    if open.plain_headings == 2 {
                        self.add("14-006", p.index, || structure::finding(p, "more than one H heading in it"));
                    }
                }
            }
            b"TOCI" if parent_ty != Some(b"TOC") => self.add("09-006", e.index, || structure::finding(e, "not in a TOC")),
            b"RB" | b"RT" | b"RP" if parent_ty != Some(b"Ruby") => self.add("09-007", e.index, || structure::finding(e, "not in a Ruby")),
            b"WT" | b"WP" if parent_ty != Some(b"Warichu") => self.add("09-008", e.index, || structure::finding(e, "not in a Warichu")),
            b"Note" => self.note(e),
            _ => {}
        }
        if let Some(ty) = parent_ty {
            self.only_kids(ty, e);
        }
        // A figure's alternate text is its own: one on an element above it doesn't count.
        if e.kind == Kind::Figure && !e.alt {
            self.add("13-004", e.index, || structure::finding(e, "no alternate text"));
        }
        if e.kind == Kind::Formula && !e.alt_entry {
            self.add("17-002", e.index, || structure::finding(e, "no alternate text"));
        }
        match e.kind {
            Kind::Heading(_) => self.numbered_heading = true,
            // A section under a TR or another section is reported as misplaced already.
            Kind::Section if !matches!(parent.map(|p| p.kind), Some(Kind::Table | Kind::Tr | Kind::Section)) => {
                self.add("09-004", e.index, || structure::finding(e, "not in a Table"));
            }
            Kind::Table => self.tables.push(Heads { depth: ancestors.len(), headers: false, unscoped: Vec::new(), more: 0, cut: false }),
            Kind::Th | Kind::Td => {
                if let Some(table) = self.tables.last_mut() {
                    table.headers |= e.headers;
                    if e.kind == Kind::Th && !e.scope {
                        if table.unscoped.len() < MAX_FINDINGS {
                            table.unscoped.push((e.index, structure::finding(e, "a header cell with no Scope, in a table that doesn't use Headers")));
                        } else {
                            table.more = table.more.saturating_add(1);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn exit(&mut self, ancestors: &[Frame], e: &Frame) {
        let open = self.open.pop().unwrap_or_default();
        // Text in the page content needs a language: from the tags, or from a marked-content
        // property list around the text (ISO 32000-1 §14.9.2.1). Marked content without text
        // needs none, and a tag that only holds an annotation (OBJR) is checked under 11-004 and
        // 11-005, with the annotation. Marked content the walk couldn't look at (in another
        // stream, or not found) leaves 11-001 undecided.
        let unread = open.unread || e.foreign || (e.marked && open.told == 0);
        if !self.doc_lang && !open.lang && open.unlabelled_text {
            let what = if e.bad_lang { "its language (Lang) isn't a language tag" } else { "no language (Lang) on it, above it or on the document" };
            self.add("11-001", e.index, || structure::finding(e, what));
        } else if !self.doc_lang && !open.lang && unread {
            // Text that was not read may or may not need a language: undecided, not failed.
            self.language_unread = true;
        }
        if e.kind == Kind::Table && open.bare_rows && open.row_groups {
            self.add("09-004", e.index, || structure::finding(e, "rows both directly in it and in THead, TBody or TFoot"));
        }
        if e.kind == Kind::Table && self.tables.last().is_some_and(|t| t.depth == ancestors.len()) {
            let Some(table) = self.tables.pop() else { return };
            // A table with unread parts may hold the Headers its header cells lack.
            if !table.headers && !table.cut {
                let found = self.found.entry("15-003").or_default();
                for (index, finding) in table.unscoped {
                    found.add(index, || finding);
                }
                found.skip(table.more);
            }
        }
    }

    fn marked_content(&mut self, _open: &[Frame], page: Option<usize>, mcid: i64) {
        let seen = page.and_then(|p| self.scan.mcid_text.get(&p)).and_then(|m| m.get(&mcid)).copied();
        self.claimed.insert((page, mcid));
        if let Some(o) = self.open.last_mut() {
            o.told = o.told.saturating_add(1);
            match seen {
                Some(t) => o.unlabelled_text |= t.text && t.unlabelled,
                None => o.unread = true,
            }
        }
    }

    fn cut(&mut self, _open: &[Frame]) {
        self.tables.iter_mut().for_each(|t| t.cut = true);
    }

    fn object_reference(&mut self, open: &[Frame], obj: ObjRef) {
        let Some(e) = open.last() else { return };
        if !self.owners.contains_key(&obj) {
            let lang = self.open.last().is_some_and(|o| o.lang);
            self.owners.insert(obj, Owner { ty: e.ty.clone(), alt: e.alt_entry, lang });
        }
    }
}

/// The conditions the page content decides: marked-content nesting, form XObjects and fonts.
fn page_content(doc: &Document, scan: &Scan, c: &mut Collected) {
    for (p, n) in &scan.artifacts_in_tagged {
        let pattern = if *n == 1 { "Page {p}: {n} artifact inside tagged content" } else { "Page {p}: {n} artifacts inside tagged content" };
        c.add("01-003", Finding::worded(Some(*p), pattern, vec![("{p}", (p + 1).to_string()), ("{n}", n.to_string())]));
    }
    for (p, n) in &scan.tagged_in_artifacts {
        let pattern =
            if *n == 1 { "Page {p}: {n} tagged content item inside an artifact" } else { "Page {p}: {n} tagged content items inside an artifact" };
        c.add("01-004", Finding::worded(Some(*p), pattern, vec![("{p}", (p + 1).to_string()), ("{n}", n.to_string())]));
    }
    let mut reused: Vec<(ObjRef, usize)> =
        scan.form_uses.iter().filter(|(form, uses)| **uses > 1 && scan.forms_with_mcid.contains(*form)).map(|(form, uses)| (*form, *uses)).collect();
    reused.sort();
    for (form, uses) in reused {
        let mut f = Finding::worded(None, "A form XObject with marked content (MCIDs) is drawn {n} times", vec![("{n}", uses.to_string())]);
        f.object = Some(form);
        c.add("30-002", f);
    }
    let mut seen = HashSet::new();
    for (p, fonts) in &scan.rendered_fonts {
        for r in fonts {
            if !seen.insert(*r) {
                continue;
            }
            let Some(font) = doc.get(*r).as_dict().cloned() else { continue };
            if embedded(doc, &font) {
                continue;
            }
            let page = ("{p}", (p + 1).to_string());
            let mut f = match font.name(b"BaseFont") {
                Some(n) => Finding::worded(Some(*p), "Font {} on page {p} isn't embedded", vec![("{}", pdf_name(n)), page]),
                None => Finding::worded(Some(*p), "Font (unnamed) on page {p} isn't embedded", vec![page]),
            };
            f.object = Some(*r);
            c.add("31-009", f);
        }
    }
}

/// Whether a font's program is in the file. A Type 3 font's glyphs always are; a Type 0 font's
/// program is its descendant CIDFont's.
fn embedded(doc: &Document, font: &Dict) -> bool {
    let program = match font.name(b"Subtype") {
        Some(b"Type3") => return true,
        Some(b"Type0") => {
            let descendant = font.get(b"DescendantFonts").map(|d| doc.resolve(d)).and_then(|d| d.as_array().and_then(|a| a.first().cloned()));
            match descendant.and_then(|d| doc.resolve(&d).as_dict().cloned()) {
                Some(d) => d,
                None => return false,
            }
        }
        _ => font.clone(),
    };
    let has_program = |d: &Dict, key: &[u8]| d.get(key).is_some_and(|o| matches!(*doc.resolve(o), Object::Stream(_)));
    dict_at(doc, &program, b"FontDescriptor").is_some_and(|d| [&b"FontFile"[..], b"FontFile2", b"FontFile3"].iter().any(|k| has_program(&d, k)))
}

/// The conditions on objects anywhere in the file: optional content, embedded files, XFA, security
/// and reference XObjects.
fn document_objects(doc: &Document, cat: &Dict, c: &mut Collected) {
    if let Some(ocp) = dict_at(doc, cat, b"OCProperties") {
        let unnamed = |d: &Dict| content::text_of(doc, d, b"Name").is_none();
        if let Some(d) = dict_at(doc, &ocp, b"D") {
            if unnamed(&d) {
                c.add("20-002", Finding::plain(None, "The default optional content configuration (D) has no Name"));
            }
            if content::present(doc, &d, b"AS") {
                c.add("20-003", Finding::plain(None, "An optional content configuration has an AS entry"));
            }
        }
        let configs = ocp.get(b"Configs").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default();
        for (i, config) in configs.iter().enumerate() {
            let Some(d) = doc.resolve(config).as_dict().cloned() else { continue };
            if unnamed(&d) {
                c.add("20-001", Finding::worded(None, "Optional content configuration {n} has no Name", vec![("{n}", (i + 1).to_string())]));
            }
            if content::present(doc, &d, b"AS") {
                c.add("20-003", Finding::plain(None, "An optional content configuration has an AS entry"));
            }
        }
    }
    embedded_files(doc, cat, c);
    match xfa_requires_dynamic_render(doc, cat) {
        Some(true) => c.add("25-001", Finding::plain(None, "The XFA form requires dynamic rendering (dynamicRender)")),
        Some(false) => {}
        None => c.unsure("25-001"),
    }
    if let Some(encrypt) = dict_at(doc, doc.trailer(), b"Encrypt") {
        security(doc, &encrypt, c);
    }
    for (r, obj) in doc.scan_objects() {
        if let Object::Stream(s) = &*obj
            && s.dict.name(b"Subtype") == Some(b"Form")
            && content::present(doc, &s.dict, b"Ref")
        {
            let mut f = Finding::plain(None, "The file has a reference XObject (Ref)");
            f.object = Some(r);
            c.add("30-001", f);
        }
    }
}

/// The security conditions of an encrypted file, from its encryption dictionary: it must say what
/// is permitted (P), and permit assistive technology to read the text (bit 10).
pub(super) fn security(doc: &Document, encrypt: &Dict, c: &mut Collected) {
    match encrypt.get(b"P").and_then(|p| doc.resolve(p).as_int()) {
        None => c.add("26-001", Finding::plain(None, "The file is encrypted but its encryption dictionary has no permissions (P)")),
        Some(p) if p & (1 << 9) == 0 => c.add("26-002", Finding::plain(None, "The security settings don't allow screen readers to read the text")),
        Some(_) => {}
    }
}

/// The embedded files of the EmbeddedFiles name tree: each embedded file's specification needs F and UF.
fn embedded_files(doc: &Document, cat: &Dict, c: &mut Collected) {
    let Some(root) = dict_at(doc, cat, b"Names").and_then(|n| dict_at(doc, &n, b"EmbeddedFiles")) else { return };
    let mut stack = vec![(root, 0usize)];
    let mut seen: HashSet<ObjRef> = HashSet::new();
    let mut visited = 0usize;
    while let Some((node, depth)) = stack.pop() {
        visited = visited.saturating_add(1);
        if visited > MAX_NAME_NODES {
            c.unsure("21-001");
            break;
        }
        let names = node.get(b"Names").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default();
        for pair in names.chunks(2) {
            let [key, value] = pair else { continue };
            let Some(spec) = doc.resolve(value).as_dict().cloned() else { continue };
            if super::annots::file_spec_incomplete(doc, &spec) {
                let name = doc.resolve(key).as_string().map(|s| s.to_text()).unwrap_or_default();
                let mut f = Finding::worded(None, "Embedded file \"{}\": its file specification lacks F or UF", vec![("{}", name)]);
                f.object = value.as_ref();
                c.add("21-001", f);
            }
        }
        if depth >= MAX_NAME_DEPTH {
            if node.contains(b"Kids") {
                c.unsure("21-001");
            }
            continue;
        }
        let kids = node.get(b"Kids").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default();
        for kid in kids.iter().rev() {
            if kid.as_ref().is_some_and(|r| !seen.insert(r)) {
                continue;
            }
            if let Some(d) = doc.resolve(kid).as_dict().cloned() {
                stack.push((d, depth + 1));
            }
        }
    }
}
