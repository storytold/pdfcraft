//! Read-only document statistics, processing one page at a time without rasterizing it.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use icu_segmenter::options::LineBreakOptions;
use icu_segmenter::{LineSegmenter, LineSegmenterBorrowed};
use pdfcraft_cos::{ObjRef, Object};
use pdfcraft_render::{PageRenderer, text::TextFilter};
use unicode_segmentation::UnicodeSegmentation;

use crate::export::ExportSource;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub exclude_tables: bool,
    pub exclude_code: bool,
    /// Figure-marked text and invisible text (including OCR). This does not run OCR.
    pub exclude_images: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub words: usize,
    /// Unicode scalar values, including whitespace.
    pub characters: usize,
    pub characters_without_spaces: usize,
}

impl Counts {
    pub fn of(text: &str) -> Self {
        Self {
            words: count_words(text),
            characters: text.chars().count(),
            characters_without_spaces: text.chars().filter(|c| !c.is_whitespace()).count(),
        }
    }

    fn add(&mut self, other: Self) {
        self.words = self.words.saturating_add(other.words);
        self.characters = self.characters.saturating_add(other.characters);
        self.characters_without_spaces = self.characters_without_spaces.saturating_add(other.characters_without_spaces);
    }
}

/// The dictionary segmenter Edit text wraps Thai with. The word segmenter would also compile in a
/// Chinese and Japanese dictionary, whose text is counted by character.
static DICTIONARY: LazyLock<LineSegmenterBorrowed<'static>> = LazyLock::new(|| LineSegmenter::new_dictionary(LineBreakOptions::default()));

/// Bytes after which a run of letters is cut: the segmenter's time grows with a run's square.
const MAX_RUN: usize = 4096;

/// The Unicode words of `text`; those of Thai, Lao, Khmer and Burmese, which are written without
/// spaces between words, come from a dictionary.
fn count_words(text: &str) -> usize {
    let (mut words, mut run) = (0, 0..0);
    for (at, word) in text.unicode_word_indices() {
        if !word.starts_with(needs_dictionary) {
            words += 1;
            continue;
        }
        if at != run.end || run.len() + word.len() > MAX_RUN {
            words += text.get(run).map_or(0, dictionary_words);
            run = at..at;
        }
        run.end = at + word.len();
    }
    words + text.get(run).map_or(0, dictionary_words)
}

/// The words of a run of letters that [`needs_dictionary`]: one if it is too long even for a single letter's.
fn dictionary_words(run: &str) -> usize {
    if run.len() > MAX_RUN {
        return 1;
    }
    #[cfg(test)]
    tests::LONGEST_RUN.with(|longest| longest.set(longest.get().max(run.len())));
    // The start of the run is among them, and so may be a place inside a letter and its marks.
    let starts: Vec<usize> = DICTIONARY.segment_str(run).collect();
    let is_word = |at: usize| run.get(at..).is_some_and(|rest| rest.starts_with(ET_CETERA) || !rest.starts_with(follows_a_letter));
    run.unicode_word_indices().filter(|(at, _)| starts.binary_search(at).is_ok() && is_word(*at)).count()
}

/// The one Thai word that starts with the abbreviation sign.
const ET_CETERA: &str = "ฯลฯ";

/// Letters of the scripts the dictionary covers. Their digits are numbers, as in other scripts.
fn needs_dictionary(c: char) -> bool {
    matches!(c, '\u{e01}'..='\u{e4e}' | '\u{e81}'..='\u{ece}' | '\u{edc}'..='\u{edf}' // Thai, Lao
        | '\u{1780}'..='\u{17dd}' // Khmer
        | '\u{1000}'..='\u{103f}' | '\u{1050}'..='\u{108f}' | '\u{109a}'..='\u{109f}' // Burmese
        | '\u{a9e0}'..='\u{a9ef}' | '\u{a9fa}'..='\u{a9fe}' | '\u{aa60}'..='\u{aa7f}')
}

/// Thai and Lao vowels written after their consonant, the repetition signs and the Thai abbreviation sign: never a word.
fn follows_a_letter(c: char) -> bool {
    matches!(
        c,
        '\u{e2f}'
            | '\u{e30}'
            | '\u{e32}'
            | '\u{e33}'
            | '\u{e45}'
            | '\u{e46}'
            | '\u{eb0}'
            | '\u{eb2}'
            | '\u{eb3}'
            | '\u{ebd}'
            | '\u{ec6}'
            | '\u{17d7}'
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub total: Counts,
    /// Zero-based pages, in the requested order, without duplicates.
    pub pages: Vec<(usize, Counts)>,
    pub pages_without_text: usize,
    /// Some structure could not be classified safely; that text was retained.
    pub unclassified_structure: bool,
}

/// Count the current document snapshot. `progress` can cancel between pages. A failed page is
/// an error, never a successful zero or an unlabelled partial total.
pub fn count(source: ExportSource, pages: &[usize], options: Options, progress: impl FnMut(usize) -> bool) -> Result<Report, String> {
    crate::guard(|| count_inner(source, pages, options, progress))?
}

fn count_inner(source: ExportSource, pages: &[usize], options: Options, mut progress: impl FnMut(usize) -> bool) -> Result<Report, String> {
    if pages.iter().any(|&page| page >= source.pages) {
        return Err("the word-count page range is out of bounds".into());
    }
    if !progress(0) {
        return Err("word count cancelled".into());
    }
    let (mut excluded, unclassified) = if options != Options::default() { exclusions(&source, options)? } else { (HashMap::new(), false) };
    let mut renderer = PageRenderer::new(source.bytes, source.config);
    let mut report = Report { unclassified_structure: unclassified, ..Report::default() };
    let mut seen = HashSet::new();
    for &page in pages {
        if !seen.insert(page) {
            continue;
        }
        if !progress(report.pages.len()) {
            return Err("word count cancelled".into());
        }
        let filter = TextFilter {
            tables: options.exclude_tables,
            code: options.exclude_code,
            images: options.exclude_images,
            painted: false,
            mcids: excluded.remove(&page).unwrap_or_default(),
        };
        let text = renderer.filtered_text(page, filter).map_err(|e| format!("page {}: {e}", page.saturating_add(1)))?.plain_text();
        let counts = Counts::of(&text);
        report.pages_without_text += usize::from(text.trim().is_empty());
        report.total.add(counts);
        report.pages.push((page, counts));
    }
    if !progress(report.pages.len()) {
        return Err("word count cancelled".into());
    }
    Ok(report)
}

fn excluded_role(role: &[u8], options: Options) -> bool {
    (options.exclude_tables && matches!(role, b"Table" | b"TR" | b"TD" | b"TH" | b"THead" | b"TBody" | b"TFoot"))
        || (options.exclude_code && role == b"Code")
        || (options.exclude_images && role == b"Figure")
}

/// Whether the page's resources hold a Form XObject, whose MCIDs are a separate namespace.
fn page_has_form_xobject(doc: &pdfcraft_cos::Document, page: &pdfcraft_cos::Dict) -> bool {
    let resources = page.get(b"Resources").map(|o| doc.resolve(o));
    let objects = resources.as_ref().and_then(|o| o.as_dict()).and_then(|d| d.get(b"XObject")).map(|o| doc.resolve(o));
    objects
        .as_ref()
        .and_then(|o| o.as_dict())
        .is_some_and(|d| d.iter().any(|(_, value)| matches!(&*doc.resolve(value), Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Form"))))
}

type Exclusions = HashMap<usize, HashSet<i32>>;

/// Resolve page-local MCIDs through the structure hierarchy, including inherited roles and
/// RoleMap aliases. Form XObjects have a separate MCID namespace that the text device does not
/// expose: retain their page's MCID-tagged text instead of excluding an unrelated same-numbered
/// span. Explicit Table/Code/Figure marked-content tags still work on those pages.
fn exclusions(source: &ExportSource, options: Options) -> Result<(Exclusions, bool), String> {
    let doc = pdfcraft_cos::Document::open_with_password(source.bytes.clone(), source.config.password.as_deref()).map_err(|e| e.to_string())?;
    let catalog = doc.root().and_then(|id| doc.get(id).as_dict().cloned()).unwrap_or_default();
    let Some(root) = catalog.get(b"StructTreeRoot").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()) else {
        return Ok((HashMap::new(), options.exclude_tables || options.exclude_code));
    };
    let roles = root.get(b"RoleMap").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let pages = pdfcraft_model::pages(&doc);
    let page_index: HashMap<_, _> = pages.iter().enumerate().map(|(index, page)| (page.obj, index)).collect();
    let mut stack = root.get(b"K").map(|k| vec![(k.clone(), None::<ObjRef>, false, 0usize)]).unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out: Exclusions = HashMap::new();
    let mut unclassified = false;
    let mut visited = 0usize;
    while let Some((object, page, excluded, depth)) = stack.pop() {
        visited += 1;
        if visited > 100_000 || depth > 128 {
            unclassified = true;
            break;
        }
        if let Some(id) = object.as_ref()
            && !seen.insert(id)
        {
            unclassified = true;
            continue;
        }
        let object = doc.resolve(&object);
        let mut keep = |id: i64, page: Option<ObjRef>| {
            if excluded {
                if let Some((page, id)) = page.and_then(|p| page_index.get(&p).copied()).zip(i32::try_from(id).ok().filter(|id| *id >= 0)) {
                    out.entry(page).or_default().insert(id);
                } else {
                    unclassified = true;
                }
            }
        };
        match &*object {
            Object::Int(id) => keep(*id, page),
            Object::Array(items) => {
                if stack.len().saturating_add(items.len()) > 100_000 {
                    unclassified = true;
                    break;
                }
                stack.extend(items.iter().rev().map(|child| (child.clone(), page, excluded, depth + 1)));
            }
            Object::Dict(dict) => {
                let page = dict.get(b"Pg").and_then(Object::as_ref).or(page);
                if dict.contains(b"Stm") {
                    unclassified = true;
                } else if let Some(id) = dict.get(b"MCID").and_then(Object::as_int) {
                    keep(id, page);
                } else if let Some(kids) = dict.get(b"K") {
                    let excluded = excluded
                        || match pdfcraft_a11y::element_type(&doc, &roles, dict) {
                            pdfcraft_a11y::ElementType::Standard(role) => excluded_role(&role, options),
                            pdfcraft_a11y::ElementType::NotStandard => false,
                            // Its role maps go on past what is followed, so it may be a table,
                            // code or a figure: its text stays in the count and the report says
                            // the classification is incomplete.
                            pdfcraft_a11y::ElementType::PastLimit => {
                                unclassified = true;
                                false
                            }
                        };
                    stack.push((kids.clone(), page, excluded, depth + 1));
                }
            }
            _ => {}
        }
    }
    for (index, page) in pages.iter().enumerate() {
        if !out.contains_key(&index) {
            continue;
        }
        let has_form = page_has_form_xobject(&doc, &page.dict);
        if has_form {
            out.remove(&index);
            unclassified = true;
        }
    }
    Ok((out, unclassified))
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// The longest run given to the segmenter, in bytes.
        pub(super) static LONGEST_RUN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn source(bodies: &[&str], structure: &str) -> ExportSource {
        let kids = (0..bodies.len()).map(|i| format!("{} 0 R", 4 + i * 2)).collect::<Vec<_>>().join(" ");
        let mut objects = vec![
            format!("<< /Type /Catalog /Pages 2 0 R {structure} >>"),
            format!("<< /Type /Pages /Kids [{kids}] /Count {} /MediaBox [0 0 200 300] >>", bodies.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        ];
        for (i, body) in bodies.iter().enumerate() {
            objects.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + i * 2));
            objects.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
        }
        let mut bytes = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(format!("trailer\n<< /Root 1 0 R /Size {} >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        ExportSource { bytes: std::sync::Arc::new(bytes), config: Default::default(), pages: bodies.len(), sizes: vec![(200.0, 300.0); bodies.len()] }
    }

    const MARKED: &str = "BT /F1 12 Tf 10 270 Td (Body words) Tj ET
        /Table BMC BT /F1 12 Tf 10 240 Td (Table words) Tj ET EMC
        /Code BMC BT /F1 12 Tf 10 210 Td (Code words) Tj ET EMC
        /Figure BMC BT /F1 12 Tf 10 180 Td (Figure words) Tj ET EMC
        BT /F1 12 Tf 3 Tr 10 150 Td (OCR words) Tj ET";

    #[test]
    fn word_count_filters_are_independent_and_do_not_change_normal_extraction() {
        let src = source(&[MARKED], "");
        for (options, expected) in [
            (Options::default(), 10),
            (Options { exclude_tables: true, ..Options::default() }, 8),
            (Options { exclude_code: true, ..Options::default() }, 8),
            (Options { exclude_images: true, ..Options::default() }, 6),
            (Options { exclude_tables: true, exclude_code: true, exclude_images: true }, 2),
        ] {
            assert_eq!(count(src.clone(), &[0], options, |_| true).unwrap().total.words, expected);
        }
        let mut renderer = PageRenderer::new(src.bytes, src.config);
        assert_eq!(Counts::of(&renderer.filtered_text(0, TextFilter::default()).unwrap().plain_text()).words, 10);
        assert_eq!(renderer.stats().rasterizations, 0);
    }

    #[test]
    fn word_count_resolves_structure_roles_and_page_local_mcids() {
        let body = "BT /F1 12 Tf 10 260 Td (Body words) Tj ET /Span << /MCID 0 >> BDC BT /F1 12 Tf 10 220 Td (Tagged words) Tj ET EMC";
        let src = source(
            &[body, body],
            "/StructTreeRoot << /RoleMap << /Grid /Table >> /K [<< /S /Grid /Pg 4 0 R /K << /S /Span /K 0 >> >> << /S /Code /Pg 6 0 R /K << /Type /MCR /MCID 0 >> >>] >>",
        );
        let tables = count(src.clone(), &[0, 1], Options { exclude_tables: true, ..Options::default() }, |_| true).unwrap();
        assert_eq!(tables.pages.iter().map(|(_, c)| c.words).collect::<Vec<_>>(), vec![2, 4]);
        assert!(!tables.unclassified_structure);
        let code = count(src, &[1, 0], Options { exclude_code: true, ..Options::default() }, |_| true).unwrap();
        assert_eq!(code.pages.iter().map(|(_, c)| c.words).collect::<Vec<_>>(), vec![2, 4]);
    }

    #[test]
    fn word_count_reads_a_role_through_the_elements_namespace() {
        let body = "BT /F1 12 Tf 10 260 Td (Body words) Tj ET /Span << /MCID 0 >> BDC BT /F1 12 Tf 10 220 Td (Tagged words) Tj ET EMC";
        let words = |namespace: &str| {
            let tree = format!("/StructTreeRoot << /RoleMap << /grid /P >> /K [<< /S /grid {namespace} /Pg 4 0 R /K << /S /Span /K 0 >> >>] >>");
            count(source(&[body], &tree), &[0], Options { exclude_tables: true, ..Options::default() }, |_| true).unwrap().total.words
        };
        let in_namespace = words("/NS << /Type /Namespace /NS (urn:example:sheet) /RoleMapNS << /grid /Table >> >>");
        assert!(in_namespace < words(""), "its namespace makes the element a table; without one /RoleMap makes it a paragraph");
    }

    #[test]
    fn word_count_says_when_a_role_map_chain_goes_on_past_what_it_follows() {
        let body = "BT /F1 12 Tf 10 260 Td (Body words) Tj ET /Span << /MCID 0 >> BDC BT /F1 12 Tf 10 220 Td (Tagged words) Tj ET EMC";
        // c0 → c1 → … → c12 → Table: 13 mappings from c0, 12 from c1.
        let chain: String = (0..12).map(|i| format!("/c{i} /c{} ", i + 1)).collect();
        let report = |ty: &str| {
            let tree = format!("/StructTreeRoot << /RoleMap << {chain}/c12 /Table >> /K [<< /S /{ty} /Pg 4 0 R /K << /S /Span /K 0 >> >>] >>");
            count(source(&[body], &tree), &[0], Options { exclude_tables: true, ..Options::default() }, |_| true).unwrap()
        };
        let (too_long, followed, unmapped) = (report("c0"), report("c1"), report("nowhere"));
        assert!(too_long.unclassified_structure, "one mapping more than is followed: it may be a table");
        assert_eq!(too_long.total.words, unmapped.total.words, "its text stays in the count");
        assert!(followed.total.words < unmapped.total.words, "a chain that is followed to its end makes a table");
        assert!(!followed.unclassified_structure && !unmapped.unclassified_structure, "a type nothing maps is classified: it is no table");
    }

    #[test]
    fn word_count_handles_empty_duplicate_invalid_and_cancelled_ranges() {
        let src = source(&["BT /F1 12 Tf 10 220 Td (Two words) Tj ET", ""], "");
        let report = count(src.clone(), &[1, 0, 1], Options::default(), |_| true).unwrap();
        assert_eq!(report.total.words, 2);
        assert_eq!(report.pages.len(), 2);
        assert_eq!(report.pages_without_text, 1);
        assert_eq!(count(src.clone(), &[], Options::default(), |_| true).unwrap().total, Counts::default());
        assert!(count(src.clone(), &[2], Options::default(), |_| true).unwrap_err().contains("bounds"));
        assert!(count(src.clone(), &[0, 1], Options::default(), |done| done < 1).unwrap_err().contains("cancelled"));
        let invalid = ExportSource { bytes: std::sync::Arc::new(b"not a PDF".to_vec()), ..src };
        assert!(count(invalid, &[0], Options::default(), |_| true).is_err());
    }

    #[test]
    fn word_count_actual_text_cannot_reintroduce_excluded_words() {
        let all = source(&["/Span << /ActualText (OCR words) >> BDC BT /F1 12 Tf 3 Tr 10 220 Td (xx) Tj ET EMC"], "");
        let images = Options { exclude_images: true, ..Options::default() };
        assert_eq!(count(all.clone(), &[0], Options::default(), |_| true).unwrap().total.words, 2);
        assert_eq!(count(all, &[0], images, |_| true).unwrap().total.words, 0);
        let mixed = source(
            &[
                "/Span << /ActualText (Body and code) >> BDC BT /F1 12 Tf 10 220 Td (body) Tj ET /Code BMC BT /F1 12 Tf 50 220 Td (code) Tj ET EMC EMC",
            ],
            "",
        );
        assert_eq!(count(mixed.clone(), &[0], Options::default(), |_| true).unwrap().total.words, 3);
        assert!(count(mixed, &[0], Options { exclude_code: true, ..Options::default() }, |_| true).unwrap_err().contains("replacement text"));
    }

    #[test]
    fn word_count_cyclic_structure_is_bounded_and_reported() {
        // The structure reaches the catalog again instead of a structure child.
        let src = source(&[MARKED], "/StructTreeRoot << /K << /S /Table /Pg 4 0 R /K [0 1 0 R] >> >> /K 1 0 R");
        let report = count(src, &[0], Options { exclude_tables: true, ..Options::default() }, |_| true).unwrap();
        assert!(report.unclassified_structure);
    }

    #[test]
    fn word_count_retains_form_namespaces_and_reports_the_limitation() {
        let body = "/Span << /MCID 0 >> BDC BT /F1 12 Tf 10 220 Td (Page words) Tj ET EMC /Fm Do";
        let mut src = source(&[body], "/StructTreeRoot << /K << /S /Table /Pg 4 0 R /K 0 >> >>");
        let mut doc = pdfcraft_cos::Document::open(src.bytes.clone()).unwrap();
        let page = ObjRef::new(4, 0);
        let mut resources = doc.get(page).as_dict().unwrap().get(b"Resources").unwrap().as_dict().unwrap().clone();
        let mut form = pdfcraft_cos::Dict::new();
        form.set(b"Type".to_vec(), Object::Name(b"XObject".to_vec()));
        form.set(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
        form.set(b"BBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 200.into(), 300.into()]));
        form.set(b"Resources".to_vec(), resources.clone());
        let form = doc.add(pdfcraft_cos::Stream::from_raw(form, b"/Span << /MCID 0 >> BDC BT /F1 12 Tf 10 180 Td (Form words) Tj ET EMC".to_vec()));
        let mut objects = pdfcraft_cos::Dict::new();
        objects.set(b"Fm".to_vec(), form);
        resources.set(b"XObject".to_vec(), objects);
        // Inherit resources from the page tree too.
        doc.update_dict(page, |d| {
            d.remove(b"Resources");
        })
        .unwrap();
        doc.update_dict(ObjRef::new(2, 0), |d| d.set(b"Resources".to_vec(), resources)).unwrap();
        src.bytes = std::sync::Arc::new(pdfcraft_cos::write_full(&doc, &Default::default()).unwrap());
        let report = count(src, &[0], Options { exclude_tables: true, ..Options::default() }, |_| true).unwrap();
        assert_eq!(report.total.words, 4, "the unrelated form's MCID must not be excluded");
        assert!(report.unclassified_structure);
    }

    /// Words of four languages written without spaces between words.
    const UNSPACED: [&[&str]; 4] =
        [&["ภาษา", "ไทย", "ไม่มี", "ช่อง", "ว่าง", "ระหว่าง", "คำ"], &["ພາສາ", "ລາວ", "ເປັນ", "ພາສາ"], &["ភាសាខ្មែរ", "ជា", "ភាសា"], &["မြန်မာဘာသာ", "စကား"]];

    #[test]
    fn languages_without_spaces_count_the_same_words_as_when_spaced() {
        for list in UNSPACED {
            assert_eq!(count_words(&list.join(" ")), list.len(), "{list:?}");
            assert_eq!(count_words(&list.concat()), list.len(), "{list:?}");
            let mixed = format!("PDF{}, 123 don't {}漢字", list.concat(), list.concat());
            assert_eq!(count_words(&mixed), count_words("PDF, 123 don't 漢字") + 2 * list.len(), "{mixed}");
        }
        let thai: String = UNSPACED[0].concat().encode_utf16().map(|unit| format!("{unit:04X}")).collect();
        let src = source(&[&format!("/Span << /ActualText <FEFF{thai}> >> BDC BT /F1 12 Tf 10 220 Td (xx) Tj ET EMC")], "");
        assert_eq!(count(src, &[0], Options::default(), |_| true).unwrap().total.words, UNSPACED[0].len());
    }

    #[test]
    fn signs_that_follow_a_thai_letter_are_not_words() {
        // The abbreviation sign, in "Bangkok" and "etc.".
        assert_eq!(count_words("กรุงเทพฯ"), 1);
        assert_eq!(count_words("ไปกรุงเทพฯแล้ว"), count_words("ไป กรุงเทพ แล้ว"));
        assert_eq!(count_words("ฯลฯ"), 1);
        assert_eq!(count_words("เด็กฯลฯ"), 2);
        // A repetition sign, and the vowel Am as the two characters some PDFs give for it.
        assert_eq!(count_words("เด็กๆ"), count_words("เด็ก"));
        assert_eq!(count_words("เด็ก ๆ"), count_words("เด็ก"));
        assert_eq!(count_words("ท\u{e4d}\u{e32}งาน"), count_words("ทำ งาน"));
        assert_eq!(count_words("๒๕๖๙"), 1);
    }

    #[test]
    fn a_long_run_without_spaces_is_cut_and_still_counted() {
        let (list, repeats) = (UNSPACED[0], 2_000);
        let run = list.concat().repeat(repeats);
        let (counted, cuts) = (count_words(&run), run.len() / MAX_RUN);
        assert!(cuts > 10);
        assert!(counted.abs_diff(list.len() * repeats) <= 2 * cuts, "{counted} words, {cuts} cuts");
    }

    /// A letter and its marks are never cut, so a letter with more of them than a run holds is not given to the segmenter.
    #[test]
    fn a_letter_with_any_number_of_marks_is_one_word_and_joins_no_long_run() {
        let words = UNSPACED[0].concat();
        let counted = count_words(&words);
        LONGEST_RUN.set(0);
        for marks in [1, MAX_RUN / 6, MAX_RUN, 10 * MAX_RUN] {
            let letter = format!("ก{}", "\u{e48}".repeat(marks));
            assert_eq!(count_words(&letter), 1, "{marks} marks");
            let between = count_words(&format!("{words}{letter}{words}"));
            assert!((2 * counted..=2 * counted + 2).contains(&between), "{marks} marks: {between} words, {counted} on each side");
        }
        assert!((1..=MAX_RUN).contains(&LONGEST_RUN.get()), "a run of {} bytes", LONGEST_RUN.get());
    }

    #[test]
    fn other_text_is_counted_by_unicode_word_boundaries() {
        for text in [
            "Don't re-enter the co\u{ad}operative's e-mail: well-known, o'clock",
            "a hyphen-\nated word, 3.14, 1,000 and 50% of 10km",
            "https://example.com/a_b?c=d&e=1 mail@example.com C:\\dir\\file.txt",
            "中文没有空格。日本語のテキスト、カタカナ １２３",
            "한국어 문장은 띄어 씁니다",
            "العربية لُغَة ١٢٣ עברית צה\"ל",
            "हिन्दी में क्षेत्र और தமிழ்",
            "👨\u{200d}👩 🇫🇷 1\u{fe0f}\u{20e3} e\u{301}te\u{301}",
            "ᦀᦁᦂ ᨠᨡᨢ ꪀꪁ བོད་ཡིག",
        ] {
            let expected = text.unicode_words().count();
            assert!(expected > 0);
            assert_eq!(count_words(text), expected, "{text}");
        }
    }

    #[test]
    fn unicode_words_ignore_punctuation_and_keep_apostrophes() {
        assert_eq!(Counts::of("Hello, Welt! don't … 123").words, 4);
        assert_eq!(Counts::of("Привет мир").words, 2);
        assert_eq!(Counts::of("\t \n...").words, 0);
        assert_eq!(Counts::of("ä b").characters, 3);
        assert_eq!(Counts::of("ä b").characters_without_spaces, 2);
    }
}
