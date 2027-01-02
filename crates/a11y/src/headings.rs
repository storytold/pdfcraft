//! The document's headings (H, H1–H6 after the role map) with the text they mark: what New
//! Bookmarks from Structure turns into bookmarks.

use std::collections::{HashMap, HashSet};

use pdfcraft_content::Matrix;
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use pdfcraft_fonts::pdf::Metrics;
use pdfcraft_model::Page;

use crate::alt::{page_content, standard, tree_root};

/// The most headings [`headings`] returns.
pub const MAX_HEADINGS: usize = 10_000;
const MAX_VISITS: usize = 1_000_000;
const MAX_DEPTH: usize = 256;
/// Characters kept of a heading's title.
const MAX_TITLE: usize = 256;

/// A heading element.
#[derive(Clone, Debug, PartialEq)]
pub struct Heading {
    /// The structure element (`None` for a direct element, which can't be referenced).
    pub obj: Option<ObjRef>,
    /// 1 for H1 … 6 for H6; a plain H takes the number of sections (Sect, Part, Art) around it.
    pub level: u8,
    pub title: String,
    /// 0-based page of its content.
    pub page: usize,
}

struct Walker<'a> {
    doc: &'a Document,
    role_map: Dict,
    pages: &'a [Page],
    page_index: HashMap<ObjRef, usize>,
    seen: HashSet<ObjRef>,
    visits: usize,
    /// Per page: the text and boundary glyph geometry each MCID shows (read once per page).
    texts: HashMap<usize, HashMap<i64, McidText>>,
    /// What is left of [`MAX_TITLE_SOURCE_BYTES`].
    title_left: usize,
    /// [`Walker::attr`] declined a string the allowance could not hold, since the last reset.
    declined: bool,
    out: Vec<Heading>,
    /// A limit left out a heading that could have been found.
    cut: bool,
    /// [`MAX_HEADINGS`] were found and one more was met: the walk stops.
    full: bool,
}

/// Bytes of `/ActualText`, `/Alt` and `/T` strings the headings of one document decode in all.
/// Titles are cut to [`MAX_TITLE`] characters, but many headings can name one large string, and
/// each would otherwise be decoded in full first.
const MAX_TITLE_SOURCE_BYTES: usize = 32 << 20;

/// Whether `c` is of a writing system that puts no space between words: Chinese and Japanese
/// characters, their punctuation and fullwidth forms other than Latin letters and digits. A
/// wrapped line between two of them joins without a word space.
fn is_unspaced(c: char) -> bool {
    matches!(
        c,
        '\u{3001}'..='\u{30FF}' // CJK punctuation (excluding U+3000 ideographic space), Hiragana, Katakana
            | '\u{31F0}'..='\u{31FF}' // Katakana extension
            | '\u{3400}'..='\u{4DBF}' // CJK extension A
            | '\u{4E00}'..='\u{9FFF}' // CJK unified ideographs
            | '\u{F900}'..='\u{FAFF}' // CJK compatibility ideographs
            // Fullwidth punctuation and halfwidth Katakana, leaving out fullwidth digits
            // (U+FF10–FF19) and fullwidth Latin letters (U+FF21–FF3A, U+FF41–FF5A).
            | '\u{FF01}'..='\u{FF0F}'
            | '\u{FF1A}'..='\u{FF20}'
            | '\u{FF3B}'..='\u{FF40}'
            | '\u{FF5B}'..='\u{FF9F}'
            | '\u{20000}'..='\u{3FFFF}' // CJK extension B onwards
    )
}

/// Whether joining `before` and `after` across a line wrap needs a word space: yes unless either
/// side is empty, whitespace already sits at the boundary, or both boundary characters belong to
/// an unspaced Chinese or Japanese script.
pub fn join_needs_space(before: &str, after: &str) -> bool {
    let (Some(end), Some(start)) = (before.chars().next_back(), after.chars().next()) else {
        return false;
    };
    !end.is_whitespace() && !start.is_whitespace() && !(is_unspaced(end) && is_unspaced(start))
}

/// The headings, in document order. Headings without text or a page are left out.
pub fn headings(doc: &Document) -> Vec<Heading> {
    headings_with_truncation(doc).0
}

/// [`headings`], and whether headings may be missing from it: there were more than
/// [`MAX_HEADINGS`], the structure tree nests or branches past the walk's limits, or a heading's
/// only title source was past the title allowance.
pub fn headings_with_truncation(doc: &Document) -> (Vec<Heading>, bool) {
    let Some(root) = tree_root(doc) else { return (Vec::new(), false) };
    let pages = pdfcraft_model::pages(doc);
    let mut w = Walker {
        doc,
        role_map: root.get(b"RoleMap").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default(),
        pages: &pages,
        page_index: pages.iter().enumerate().map(|(i, p)| (p.obj, i)).collect(),
        seen: HashSet::new(),
        visits: 0,
        texts: HashMap::new(),
        title_left: MAX_TITLE_SOURCE_BYTES,
        declined: false,
        out: Vec::new(),
        cut: false,
        full: false,
    };
    if let Some(k) = root.get(b"K") {
        w.walk(k, None, 0, 0);
    }
    (w.out, w.cut)
}

impl Walker<'_> {
    /// Whether `k` may be visited (bounded depth and size, each object once). A depth or size
    /// limit only skips `k`, and is reported in `cut`.
    fn enter(&mut self, k: &Object, depth: usize) -> bool {
        self.visits += 1;
        if depth > MAX_DEPTH || self.visits > MAX_VISITS {
            self.cut = true;
            return false;
        }
        !self.full && !matches!(k, Object::Ref(r) if !self.seen.insert(*r))
    }

    fn element_of(&self, k: &Object) -> Option<(Option<ObjRef>, Dict)> {
        let d = match k {
            Object::Ref(r) => self.doc.get(*r).as_dict().cloned()?,
            Object::Dict(d) => d.clone(),
            _ => return None,
        };
        d.contains(b"S").then(|| (k.as_ref(), d))
    }

    fn walk(&mut self, k: &Object, pg: Option<ObjRef>, sections: u8, depth: usize) {
        if !self.enter(k, depth) {
            return;
        }
        if let Object::Array(a) = k {
            a.iter().for_each(|x| self.walk(x, pg, sections, depth + 1));
            return;
        }
        let Some((obj, d)) = self.element_of(k) else { return };
        let pg = d.get(b"Pg").and_then(Object::as_ref).or(pg);
        let ty = d.name(b"S").map(|s| standard(self.doc, &self.role_map, s)).unwrap_or_default();
        let level = match ty.as_slice() {
            [b'H', n @ b'1'..=b'6'] => Some(n - b'0'),
            b"H" => Some(sections.max(1)),
            _ => None,
        };
        if let Some(level) = level {
            if self.out.len() >= MAX_HEADINGS {
                self.cut = true;
                self.full = true;
                return;
            }
            self.heading(obj, &d, pg, level, depth);
            return;
        }
        let sections = if matches!(ty.as_slice(), b"Sect" | b"Part" | b"Art") { sections.saturating_add(1) } else { sections };
        if let Some(kids) = d.get(b"K") {
            self.walk(kids, pg, sections, depth + 1);
        }
    }

    /// The marked content under `k`: (page, MCID) pairs in order.
    fn marks(&mut self, k: &Object, pg: Option<ObjRef>, depth: usize, out: &mut Vec<(Option<ObjRef>, i64)>) {
        if !self.enter(k, depth) {
            return;
        }
        match k {
            Object::Int(n) => out.push((pg, *n)),
            Object::Array(a) => a.iter().for_each(|x| self.marks(x, pg, depth + 1, out)),
            Object::Dict(m) if m.name(b"Type") == Some(b"MCR") => {
                if let Some(n) = m.get(b"MCID").and_then(Object::as_int) {
                    out.push((m.get(b"Pg").and_then(Object::as_ref).or(pg), n));
                }
            }
            _ => {
                if let Some((_, d)) = self.element_of(k)
                    && let Some(kids) = d.get(b"K")
                {
                    self.marks(kids, d.get(b"Pg").and_then(Object::as_ref).or(pg), depth + 1, out);
                }
            }
        }
    }

    fn heading(&mut self, obj: Option<ObjRef>, d: &Dict, pg: Option<ObjRef>, level: u8, depth: usize) {
        let mut marks = Vec::new();
        if let Some(kids) = d.get(b"K") {
            self.marks(kids, pg, depth + 1, &mut marks);
        }
        let Some(page) = pg.or_else(|| marks.iter().find_map(|m| m.0)).and_then(|p| self.page_index.get(&p).copied()) else { return };
        self.declined = false;
        let title = match self.attr(d, b"ActualText") {
            Some(t) => Some(t),
            None => match self.marked_text(&marks, page) {
                Some(t) => Some(t),
                None => self.attr(d, b"Alt").or_else(|| self.attr(d, b"T")),
            },
        };
        let Some(title) = title else {
            // A title the allowance turned away is a heading left out, not one without text.
            self.cut |= self.declined;
            return;
        };
        let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_TITLE).collect();
        self.out.push(Heading { obj, level, title, page });
    }

    /// The non-blank text of the string `key` holds, charged against the title allowance by the
    /// longer of its raw and decoded size (a string that does not fit is not decoded).
    fn attr(&mut self, d: &Dict, key: &[u8]) -> Option<String> {
        let o = self.doc.resolve(d.get(key)?);
        let s = o.as_string()?;
        // A text string decodes to at most three bytes per raw byte, so one whose worst case does
        // not fit the remaining allowance is never decoded: the raw check alone let a string at
        // the raw limit decode to three times it before the allowance was reduced.
        if s.bytes.len().saturating_mul(3) > self.title_left {
            self.declined = true;
            return None;
        }
        let text = s.to_text();
        self.title_left = self.title_left.saturating_sub(text.len().max(s.bytes.len()));
        Some(text).filter(|t| !t.trim().is_empty())
    }

    /// The text the marked content shows (`page`: where marks without a page of their own are).
    fn marked_text(&mut self, marks: &[(Option<ObjRef>, i64)], page: usize) -> Option<String> {
        let mut out = String::new();
        let mut prev: Option<(usize, (f64, f64))> = None;
        // The title is cut to MAX_TITLE characters later: stop gathering well before a heading
        // that repeats one mark many times can pile up gigabytes.
        let mut gathered = 0usize;
        for (p, id) in marks {
            if gathered >= MAX_TITLE * 4 {
                break;
            }
            let page = p.and_then(|p| self.page_index.get(&p).copied()).unwrap_or(page);
            let Some(piece) = self.texts_of(page).get(id) else { continue };
            if piece.text.is_empty() {
                continue;
            }
            gathered = gathered.saturating_add(piece.text.len()).saturating_add(1);
            let brk = match (prev, piece.first) {
                (Some((prev_page, end)), Some(start)) if prev_page == page => glyph_break(&start.trm, end, start.font_size, start.horizontal_scale),
                _ => GlyphBreak::Line,
            };
            if brk.needs_space(&out, &piece.text) {
                out.push(' ');
            }
            out.push_str(&piece.text);
            prev = piece.last_end.map(|end| (page, end));
        }
        Some(out).filter(|t| !t.trim().is_empty())
    }

    fn texts_of(&mut self, page: usize) -> &HashMap<i64, McidText> {
        let (doc, pages) = (self.doc, self.pages);
        self.texts.entry(page).or_insert_with(|| pages.get(page).map(|p| mcid_pieces(doc, &p.dict)).unwrap_or_default())
    }
}

fn sub(doc: &Document, d: &Dict, key: &[u8]) -> Dict {
    d.get(key).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default()
}

/// The text and boundary glyph geometry each marked-content id shows on a page.
fn mcid_pieces(doc: &Document, page: &Dict) -> HashMap<i64, McidText> {
    mcid_texts_in(doc, &sub(doc, page, b"Resources"), &page_content(doc, page))
}

/// The text each marked-content id shows on a page (text drawn directly in the page content).
///
/// Word breaks come from where the glyphs are, as on the page: a glyph that starts on another
/// line, more than 0.2 em past the end of the previous glyph of the same id, or back over more
/// than an em from it, starts a new word (the em is the font size times |`Tz`|; see
/// [`glyph_break`]), except that a line wrap between two Chinese or Japanese characters adds no
/// space ([`join_needs_space`]). Text-positioning operators alone don't break words: producers
/// that place every glyph with its own `Td` (Chromium) would otherwise read as "C h a p t e r".
pub(crate) fn mcid_texts(doc: &Document, page: &Dict) -> HashMap<i64, String> {
    mcid_pieces(doc, page).into_iter().map(|(id, p)| (id, p.text)).collect()
}

/// [`mcid_texts`] for the marked content of a form XObject, which numbers its marked content on
/// its own: the text each id shows in `form`'s content, read with its `/Resources`, or the page's
/// when it has none. Empty when `form` isn't a stream or doesn't decode within a page's allowance.
pub(crate) fn form_mcid_texts(doc: &Document, form: ObjRef, page: Option<&Dict>) -> HashMap<i64, String> {
    let target = doc.get(form);
    let Object::Stream(s) = &*target else { return HashMap::new() };
    // Through the document, so a `/DecodeParms` given by reference is read.
    let Ok((data, _)) = pdfcraft_cos::DecodeBudget::page().decode_with_damage(doc, s, usize::MAX) else { return HashMap::new() };
    let res = match s.dict.get(b"Resources") {
        Some(_) => sub(doc, &s.dict, b"Resources"),
        None => page.map(|p| sub(doc, p, b"Resources")).unwrap_or_default(),
    };
    mcid_texts_in(doc, &res, &data).into_iter().map(|(id, p)| (id, p.text)).collect()
}

/// The placement of a marked-content sequence's first visible glyph, for measuring the break from
/// the sequence before it.
#[derive(Clone, Copy)]
struct GlyphStart {
    trm: Matrix,
    font_size: f64,
    horizontal_scale: f64,
}

/// The text a marked-content sequence shows, together with its first glyph's placement and last
/// glyph's end point in user space so separate sequences can tell same-line gaps from line wraps.
#[derive(Default)]
struct McidText {
    text: String,
    first: Option<GlyphStart>,
    last_end: Option<(f64, f64)>,
    /// A break seen on a glyph with no Unicode text, held until the next non-empty glyph arrives
    /// so line wraps and horizontal gaps are not dropped on empty-ToUnicode or unmapped glyphs.
    pending_break: GlyphBreak,
}

impl McidText {
    fn defer_break(&mut self, start: GlyphStart, prev_end: Option<(f64, f64)>) {
        if let Some(prev) = prev_end {
            let brk = glyph_break(&start.trm, prev, start.font_size, start.horizontal_scale);
            self.pending_break = self.pending_break.max(brk);
        }
    }

    fn push_glyph(&mut self, glyph: &str, start: GlyphStart, prev_end: Option<(f64, f64)>, end: (f64, f64)) {
        let brk =
            prev_end.map_or(GlyphBreak::None, |prev| glyph_break(&start.trm, prev, start.font_size, start.horizontal_scale)).max(self.pending_break);
        if glyph.is_empty() {
            self.pending_break = brk;
            return;
        }
        self.pending_break = GlyphBreak::None;
        if self.first.is_none() {
            self.first = Some(start);
        }
        if brk.needs_space(&self.text, glyph) {
            self.text.push(' ');
        }
        self.text.push_str(glyph);
        self.last_end = Some(end);
    }
}

/// Records one drawn glyph for marked-content `id`, updating its last glyph end point.
///
/// Glyphs that carry no Unicode text (unmapped or empty ToUnicode) still advance the cursor, so
/// any line wrap or horizontal gap they introduce is deferred on `id` until the next non-empty
/// glyph arrives.
fn record_glyph(
    out: &mut HashMap<i64, McidText>,
    ends: &mut HashMap<i64, (f64, f64)>,
    id: i64,
    glyph: Option<&str>,
    start: GlyphStart,
    end: (f64, f64),
) {
    let prev_end = ends.insert(id, end);
    if out.get(&id).is_some_and(|p| p.text.len() >= MAX_TITLE * 4) {
        return;
    }
    match glyph {
        Some(text) if !text.is_empty() => out.entry(id).or_default().push_glyph(text, start, prev_end, end),
        _ => {
            if let Some(piece) = out.get_mut(&id) {
                piece.defer_break(start, prev_end);
            }
        }
    }
}

/// The text each marked-content id shows in decoded `content` drawn with resources `res`.
fn mcid_texts_in(doc: &Document, res: &Dict, content: &[u8]) -> HashMap<i64, McidText> {
    let (fonts, props) = (sub(doc, res, b"Font"), sub(doc, res, b"Properties"));
    let mut metrics: HashMap<Vec<u8>, std::rc::Rc<Metrics>> = HashMap::new();
    // Built once per font object, however many resource names alias it.
    let mut by_font: HashMap<ObjRef, std::rc::Rc<Metrics>> = HashMap::new();
    // The id each open marked-content sequence is in: its own, else the enclosing one's.
    let mut stack: Vec<Option<i64>> = Vec::new();
    let mut out: HashMap<i64, McidText> = HashMap::new();
    // Where each id's last glyph ended, in user space.
    let mut ends: HashMap<i64, (f64, f64)> = HashMap::new();
    let mut gs = TextState::default();
    // With each saved state, the text and text line matrices: inside a text object `q`/`Q`
    // save and restore them too (ISO 32000-2 §9.4.1, as corrected by the PDF Association's
    // errata, issue 368), as the renderer does.
    let mut saved: Vec<(TextState, Matrix, Matrix)> = Vec::new();
    let mut unsaved = 0usize;
    let (mut tm, mut tlm) = (Matrix::IDENTITY, Matrix::IDENTITY);
    for op in pdfcraft_content::parse(content).ops {
        crate::count_mark_reads(1);
        let id = stack.last().copied().flatten();
        match op.op.as_slice() {
            b"BMC" => stack.push(id),
            b"BDC" => stack.push(
                match op.operands.get(1) {
                    Some(Object::Dict(d)) => d.get(b"MCID").and_then(Object::as_int),
                    Some(Object::Name(n)) => {
                        props.get(n).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().and_then(|d| d.get(b"MCID").and_then(Object::as_int)))
                    }
                    _ => None,
                }
                .or(id),
            ),
            b"EMC" => {
                stack.pop();
            }
            b"q" if saved.len() < MAX_SAVED => saved.push((gs.clone(), tm, tlm)),
            b"q" => unsaved += 1,
            b"Q" if unsaved > 0 => unsaved -= 1,
            b"Q" => {
                if let Some(saved) = saved.pop() {
                    (gs, tm, tlm) = saved;
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    gs.ctm = Matrix(m).then(&gs.ctm);
                }
            }
            b"Tf" => {
                gs.size = op.num(1).unwrap_or(gs.size);
                gs.font = op.name(0).map(<[u8]>::to_vec);
                if let Some(name) = op.name(0)
                    && !metrics.contains_key(name)
                {
                    // Keyed by the object at the end of the reference chain, so names that reach one
                    // font through different chains share its metrics (the hop limit is resolve's).
                    let font = fonts.get(name).and_then(|o| {
                        let (mut cur, mut last) = (o.clone(), None);
                        for _ in 0..16 {
                            let Object::Ref(r) = cur else { break };
                            last = Some(r);
                            cur = (*doc.get(r)).clone();
                        }
                        last
                    });
                    let built = match font.and_then(|r| by_font.get(&r)) {
                        Some(m) => Some(m.clone()),
                        None => {
                            fonts.get(name).map(|f| doc.resolve(f)).and_then(|f| f.as_dict().map(|d| std::rc::Rc::new(Metrics::from_dict(doc, d))))
                        }
                    };
                    if let Some(m) = built {
                        if let Some(r) = font {
                            by_font.insert(r, m.clone());
                        }
                        metrics.insert(name.to_vec(), m);
                    }
                }
            }
            b"Tc" => gs.char_spacing = op.num(0).unwrap_or(0.0),
            b"Tw" => gs.word_spacing = op.num(0).unwrap_or(0.0),
            b"Tz" => gs.scale = op.num(0).unwrap_or(100.0) / 100.0,
            b"TL" => gs.leading = op.num(0).unwrap_or(0.0),
            b"BT" => (tm, tlm) = (Matrix::IDENTITY, Matrix::IDENTITY),
            b"Td" | b"TD" => {
                if let Some([x, y]) = op.nums::<2>() {
                    if op.op == b"TD" {
                        gs.leading = -y;
                    }
                    tlm = Matrix::translate(x, y).then(&tlm);
                    tm = tlm;
                }
            }
            b"Tm" => {
                if let Some(m) = op.nums::<6>() {
                    (tm, tlm) = (Matrix(m), Matrix(m));
                }
            }
            b"T*" => {
                tlm = Matrix::translate(0.0, -gs.leading).then(&tlm);
                tm = tlm;
            }
            _ => {}
        }
        let shows = matches!(op.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"");
        let Some(m) = gs.font.as_ref().and_then(|f| metrics.get(f)).filter(|_| shows) else { continue };
        if op.op != b"Tj" && op.op != b"TJ" {
            if op.op == b"\"" {
                gs.word_spacing = op.num(0).unwrap_or(gs.word_spacing);
                gs.char_spacing = op.num(1).unwrap_or(gs.char_spacing);
            }
            tlm = Matrix::translate(0.0, -gs.leading).then(&tlm);
            tm = tlm;
        }
        let pieces: Vec<&Object> = match op.op.as_slice() {
            // A surplus array (`[(A)] [(B)] TJ`) is malformed, but the operator still takes the
            // one immediately before it, as the renderer and every other reader here do (#3569).
            b"TJ" => op.operands.last().and_then(Object::as_array).map(|a| a.iter().collect()).unwrap_or_default(),
            _ => op.operands.last().into_iter().collect(),
        };
        for piece in pieces {
            let s = match piece {
                Object::String(s) => s,
                other => {
                    // A TJ adjustment moves the next glyph; whether it breaks a word is decided there.
                    let dx = -other.as_f64().unwrap_or(0.0) / 1000.0 * gs.size * gs.scale;
                    tm = Matrix::translate(dx, 0.0).then(&tm);
                    continue;
                }
            };
            for (code, len) in m.codes(&s.bytes) {
                let trm = tm.then(&gs.ctm);
                let advance = m.width(code) * gs.size + gs.char_spacing + if m.is_space(code, len) { gs.word_spacing } else { 0.0 };
                tm = Matrix::translate(advance * gs.scale, 0.0).then(&tm);
                if let Some(id) = id {
                    let start = GlyphStart { trm, font_size: gs.size, horizontal_scale: gs.scale };
                    let end = tm.then(&gs.ctm).apply(0.0, 0.0);
                    record_glyph(&mut out, &mut ends, id, m.text_of(code).as_deref(), start, end);
                }
            }
        }
    }
    out
}

/// How deep `q` nests before the text state stops being saved (a hostile stream can nest millions).
const MAX_SAVED: usize = 256;

/// The graphics state that places glyphs: the CTM, the font and the text state parameters.
#[derive(Clone)]
struct TextState {
    ctm: Matrix,
    font: Option<Vec<u8>>,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    scale: f64,
    leading: f64,
}

impl Default for TextState {
    fn default() -> Self {
        TextState { ctm: Matrix::IDENTITY, font: None, size: 0.0, char_spacing: 0.0, word_spacing: 0.0, scale: 1.0, leading: 0.0 }
    }
}

/// How a glyph relates to the previous glyph of the same marked-content id.
/// Ordered by precedence so a deferred break across empty-text glyphs preserves line wraps over
/// same-line gaps over no break.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum GlyphBreak {
    /// Continues the current word on the same line.
    #[default]
    None,
    /// Separated by a horizontal gap on the same line (an explicit word space or jump).
    Gap,
    /// Wrapped onto another line.
    Line,
}

impl GlyphBreak {
    /// Whether a word space belongs between `text` and `glyph` for this break.
    fn needs_space(self, text: &str, glyph: &str) -> bool {
        match self {
            Self::None => false,
            Self::Gap => !text.is_empty() && !text.ends_with(char::is_whitespace) && !glyph.starts_with(char::is_whitespace),
            Self::Line => join_needs_space(text, glyph),
        }
    }
}

/// Does a glyph drawn with text rendering matrix `trm` (text space → user space) start a new line
/// or word after a glyph that ended at `end` (user space)? Another line is more than half the
/// absolute font size up or down; a same-line gap is more than 0.2 horizontal em ahead, or back
/// over more than a horizontal em. The horizontal em is the absolute value of font size times
/// horizontal scale (`Tz`); "ahead" follows the glyph advance, backwards when the size or `Tz` is
/// negative. `Tz` never scales the vertical threshold.
fn glyph_break(trm: &Matrix, end: (f64, f64), font_size: f64, horizontal_scale: f64) -> GlyphBreak {
    let advance = font_size * horizontal_scale;
    let em = advance.abs();
    let start = trm.apply(0.0, 0.0);
    let [a, b, c, d, _, _] = trm.0;
    let Some(back) = Matrix([a, b, c, d, 0.0, 0.0]).invert() else { return GlyphBreak::Gap };
    let (dx, dy) = back.apply(start.0 - end.0, start.1 - end.1);
    let ahead = if advance < 0.0 { -dx } else { dx };
    if !(ahead.is_finite() && dy.is_finite()) {
        GlyphBreak::Gap
    } else if dy.abs() > font_size.abs() * 0.5 {
        GlyphBreak::Line
    } else if ahead > em * 0.2 || ahead < -em {
        GlyphBreak::Gap
    } else {
        GlyphBreak::None
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_content::Matrix;

    use super::{GlyphStart, McidText, join_needs_space};

    fn start_at(x: f64, y: f64) -> GlyphStart {
        GlyphStart { trm: Matrix::translate(x, y), font_size: 18.0, horizontal_scale: 1.0 }
    }

    #[test]
    fn fullwidth_latin_and_digits_keep_space_on_wrap() {
        assert!(join_needs_space("ＧＥＴＴＩＮＧ", "ＳＴＡＲＴＥＤ"));
        assert!(join_needs_space("ａｂｃ", "ｄｅｆ"));
        assert!(join_needs_space("２０２６", "２０２７"));
        assert!(!join_needs_space("第一章：", "引言"));
        assert!(!join_needs_space("ｶﾀ", "ｶﾅ"));
    }

    #[test]
    fn empty_text_glyph_at_wrap_start_preserves_line_break() {
        // Wrapped Latin with an empty-text glyph at the start of line 2 keeps the space.
        let mut latin = McidText::default();
        latin.push_glyph("abc", start_at(72.0, 700.0), None, (99.0, 700.0));
        latin.push_glyph("", start_at(72.0, 678.0), Some((99.0, 700.0)), (81.0, 678.0));
        latin.push_glyph("x", start_at(81.0, 678.0), Some((81.0, 678.0)), (90.0, 678.0));
        assert_eq!(latin.text, "abc x");

        // Wrapped CJK with an empty-text glyph at the start of line 2 still omits the space.
        let mut cjk = McidText::default();
        cjk.push_glyph("第一章", start_at(72.0, 700.0), None, (126.0, 700.0));
        cjk.push_glyph("", start_at(72.0, 678.0), Some((126.0, 700.0)), (81.0, 678.0));
        cjk.push_glyph("引言", start_at(81.0, 678.0), Some((81.0, 678.0)), (117.0, 678.0));
        assert_eq!(cjk.text, "第一章引言");

        // A same-line horizontal gap before an empty-text glyph keeps the space.
        let mut gapped = McidText::default();
        gapped.push_glyph("第一章", start_at(72.0, 700.0), None, (126.0, 700.0));
        gapped.push_glyph("", start_at(144.0, 700.0), Some((126.0, 700.0)), (153.0, 700.0));
        gapped.push_glyph("引言", start_at(153.0, 700.0), Some((153.0, 700.0)), (189.0, 700.0));
        assert_eq!(gapped.text, "第一章 引言");

        // An adjacent non-zero-width empty-text glyph mid-word does not insert a spurious space.
        let mut adjacent = McidText::default();
        adjacent.push_glyph("ab", start_at(72.0, 700.0), None, (90.0, 700.0));
        adjacent.push_glyph("", start_at(90.0, 700.0), Some((90.0, 700.0)), (99.0, 700.0));
        adjacent.push_glyph("c", start_at(99.0, 700.0), Some((99.0, 700.0)), (108.0, 700.0));
        assert_eq!(adjacent.text, "abc");
    }
}
