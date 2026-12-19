//! The Tesseract engine: an installed `tesseract` binary driven as an optional external
//! process (`tesseract <png> stdout -l <lang> [--psm 11] tsv`), never linked, never bundled,
//! never downloaded. The whole module is compiled out for wasm32, where nothing may spawn.
//!
//! Security posture (hard rules): the program path comes from the PATH or a user-configured
//! location, never from document data; the language code is allow-listed before it reaches a
//! process; the page image goes to a private temp file (a fresh 0700 directory holding a 0600
//! file on Unix) that is deleted afterwards; the run has a timeout and an output size cap; and
//! every failure comes back through [`OcrError`] with its cause named.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use super::{Line, OcrError, OcrImage, RecognizeOptions, Recognizer, Word, WordDirection};

/// How long one recognition may run before the process is killed.
const TIMEOUT: Duration = Duration::from_secs(120);
/// How much TSV output is accepted before the run is abandoned.
const MAX_OUTPUT: u64 = 64 * 1024 * 1024;
/// How much of the program's stderr is read back (its end): enough for a `--list-langs` list
/// printed there, small enough that error text stays a message, not a memory DoS.
const MAX_STDERR: u64 = 256 * 1024;
/// The most words one TSV reading may hold. Known limit: a reading with more words than this
/// is truncated at the cap — corrupt or runaway output must not become unbounded memory in
/// the word list, the text layer and the review UI.
pub const MAX_WORDS: usize = 50_000;
/// Tesseract's code for each language PdfCraft offers (ISO 639-1 → tessdata name). Only these
/// codes ever reach the process, whatever the settings say.
pub const LANGUAGE_CODES: &[(&str, &str)] = &[
    ("en", "eng"),
    ("de", "deu"),
    ("fr", "fra"),
    ("es", "spa"),
    ("it", "ita"),
    ("pt", "por"),
    ("ru", "rus"),
    ("zh", "chi_sim"),
    ("ja", "jpn"),
    ("ko", "kor"),
    ("ar", "ara"),
    ("nl", "nld"),
];

/// English names for [`LANGUAGE_CODES`] (dropdowns show code + name).
pub const LANGUAGE_NAMES: &[(&str, &str)] = &[
    ("en", "English"),
    ("de", "German"),
    ("fr", "French"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("ru", "Russian"),
    ("zh", "Chinese (Simplified)"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("ar", "Arabic"),
    ("nl", "Dutch"),
];

/// Map a settings language code to a Tesseract one: trimmed, case-insensitive, allow-listed;
/// anything unknown falls back to `"eng"`.
pub fn language_code(code: &str) -> &'static str {
    let c = code.trim().to_ascii_lowercase();
    LANGUAGE_CODES.iter().find(|(k, _)| *k == c).map(|(_, v)| *v).unwrap_or("eng")
}

/// Whether Tesseract reads every code of a settings language as it is named: each code, of a
/// set or alone, is allow-listed, none falling back to English.
#[must_use]
pub fn reads_language(language: &str) -> bool {
    if crate::languages::is_set(language) {
        return language_arg(language).is_ok();
    }
    let c = language.trim().to_ascii_lowercase();
    LANGUAGE_CODES.iter().any(|(k, _)| *k == c)
}

/// The `-l` value for a settings language. One code maps as [`language_code`] does. A set
/// (`en+fr`, see [`crate::languages`]) maps every code, refuses one that is not allow-listed
/// rather than reading without it, and joins the Tesseract codes with `+`.
///
/// # Errors
///
/// [`OcrError::Recognize`] for a malformed set or a code not in [`LANGUAGE_CODES`].
pub fn language_arg(language: &str) -> Result<String, OcrError> {
    if !crate::languages::is_set(language) {
        return Ok(language_code(language).to_string());
    }
    let mut out: Vec<&str> = Vec::new();
    for code in crate::languages::parse_set(language).map_err(OcrError::Recognize)? {
        let Some((_, tess)) = LANGUAGE_CODES.iter().find(|(k, _)| *k == code) else {
            let known: Vec<&str> = LANGUAGE_CODES.iter().map(|(k, _)| *k).collect();
            return Err(OcrError::Recognize(format!("Tesseract does not read language {code:?} here (it reads {})", known.join(", "))));
        };
        if !out.contains(tess) {
            out.push(tess);
        }
    }
    Ok(out.join("+"))
}

/// The packs in a `-l` value that `installed` (the program's languages) lacks. An installed
/// code counts as its pack whether it is the pack name (`eng`) or a settings code that maps to
/// it (`en`), so the check holds whichever form [`Recognizer::languages`] reports. Tesseract
/// given a set with a pack missing reads with the rest, so a set is run only when this is empty.
pub fn missing_packs(arg: &str, installed: &[(String, String)]) -> Vec<String> {
    let has = |pack: &str| installed.iter().any(|(have, _)| have == pack || LANGUAGE_CODES.iter().any(|(k, v)| k == have && *v == pack));
    arg.split('+').filter(|pack| !has(pack)).map(str::to_string).collect()
}

/// The packs in a `-l` value that a run's `stderr` says did not load: a pack `--list-langs`
/// reports can still be unreadable, and Tesseract then reads with the rest and exits normally.
/// Packs it tries on its own account (one pack naming another) are not counted.
fn unloaded_packs(arg: &str, stderr: &str) -> Vec<String> {
    let failed = |pack: &str| stderr.lines().any(|l| l.contains("Failed loading language") && l.contains(&format!("'{pack}'")));
    arg.split('+').filter(|pack| failed(pack)).map(str::to_string).collect()
}

/// The user-configured program location, when valid: `$PDFCRAFT_TESSERACT` (a user
/// preference, never taken from document data). An invalid value — relative, missing, a
/// directory, not executable — means unavailable: an explicit setting is never silently
/// replaced by a PATH search.
pub fn configured_path() -> Option<PathBuf> {
    let value = std::env::var_os("PDFCRAFT_TESSERACT")?;
    let program = PathBuf::from(value);
    program_is_executable(&program).then_some(program)
}

/// The program [`TesseractCli::find`] would run: a set `configured` location (the value of
/// `PDFCRAFT_TESSERACT`) decides alone, so an invalid one yields `None` and `search` (the PATH)
/// is not even consulted; only when nothing is configured does `search` decide.
fn locate(configured: Option<std::ffi::OsString>, search: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    match configured {
        Some(value) => Some(PathBuf::from(value)).filter(|program| program_is_executable(program)),
        None => search(),
    }
}

/// The first `tesseract` on the PATH that is an existing executable file. Entries that are not
/// absolute are refused: a relative PATH entry resolves against the caller's working
/// directory, which is neither stable nor a safe place to find a program. Also named by
/// `ocr_status` (the engine reports where it would look, without probing).
pub fn path_search() -> Option<PathBuf> {
    path_search_in(std::env::split_paths(&std::env::var_os("PATH")?))
}

/// [`path_search`] over an explicit directory list (so tests can pass one).
fn path_search_in(dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    for dir in dirs.filter(|d| d.is_absolute()) {
        for name in program_file_names() {
            let candidate = dir.join(name);
            if program_is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// The file names an installed `tesseract` binary goes by.
fn program_file_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["tesseract.exe"]
    }
    #[cfg(not(windows))]
    {
        &["tesseract"]
    }
}

/// Whether `program` is a usable program location (see [`program_is_executable`]); callers
/// that run a validated program by path (the engine's `--version` query) check it first.
pub fn program_is_usable(program: &Path) -> bool {
    program_is_executable(program)
}

/// Whether `program` is a usable configured location: an absolute path to an existing,
/// executable FILE (on Unix the executable bits must be set; elsewhere being a file is what
/// the OS requires). A directory or a missing file is simply unavailable — never a panic.
fn program_is_executable(program: &Path) -> bool {
    program.is_absolute() && program.is_file() && has_execute_permission(program)
}

/// Unix: an executable bit is set.
#[cfg(unix)]
fn has_execute_permission(program: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(program).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

/// Elsewhere, being a file is what the OS requires. A function of its own: inlined above, the
/// Windows build reduced to `if … { return false; } true`, which clippy's `needless_bool`
/// refuses (Rust 1.100).
#[cfg(not(unix))]
fn has_execute_permission(_program: &Path) -> bool {
    true
}

/// One row of Tesseract's TSV output. `level` 5 rows are the words; `conf` is −1 on the header
/// rows (page, block, paragraph, line), which are not words.
struct TsvRow<'a> {
    level: &'a str,
    block: u32,
    par: u32,
    line: u32,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    conf: f32,
    text: &'a str,
}

/// Parse one TSV row; `None` for anything unreadable (short rows, non-numeric fields), which
/// is skipped rather than trusted. A row with non-finite numbers, a negative width or height,
/// or a right or bottom edge that overflows is not a word either: geometry like that is output
/// corruption, and trusting it puts NaN or infinity into word boxes, on to the page and into
/// the direction its neighbours are read in.
fn tsv_row(row: &str) -> Option<TsvRow<'_>> {
    let c: Vec<&str> = row.split('\t').collect();
    if c.len() < 12 {
        return None;
    }
    let (block, par, line) = (c[2].trim().parse().ok()?, c[3].trim().parse().ok()?, c[4].trim().parse().ok()?);
    let (left, top): (f32, f32) = (c[6].trim().parse().ok()?, c[7].trim().parse().ok()?);
    let (width, height, conf): (f32, f32, f32) = (c[8].trim().parse().ok()?, c[9].trim().parse().ok()?, c[10].trim().parse().ok()?);
    if !left.is_finite() || !top.is_finite() || !width.is_finite() || !height.is_finite() || !conf.is_finite() {
        return None; // NaN/inf anywhere in the numbers
    }
    if width < 0.0 || height < 0.0 {
        return None; // a word box has a non-negative size
    }
    if !(left + width).is_finite() || !(top + height).is_finite() {
        return None; // finite numbers whose right or bottom edge is not
    }
    Some(TsvRow { level: c[0], block, par, line, left, top, width, height, conf, text: c[11] })
}

/// Parse `tesseract … tsv` output into lines of words. Rows with confidence −1 are the
/// structural header rows and never become words; consecutive word rows that share their
/// (block, paragraph, line) form one [`Line`], in output (reading) order. Confidence clamps
/// into 0–100. Known limit: past [`MAX_WORDS`] the rest of the reading is dropped (truncated,
/// not an error — the words before the cap are still placed).
pub fn parse_tsv(tsv: &str) -> Vec<Line> {
    parse_tsv_bounded(tsv).0
}

/// The parser utility keeps its bounded-prefix API; recognition also checks completeness.
fn parse_tsv_bounded(tsv: &str) -> (Vec<Line>, bool) {
    let mut lines: Vec<Line> = Vec::new();
    // Each line's block, for the lines whose direction their own words cannot show.
    let mut blocks: Vec<u32> = Vec::new();
    let mut key: Option<(u32, u32, u32)> = None;
    let mut words = 0usize;
    for row in tsv.lines() {
        let Some(r) = tsv_row(row) else { continue };
        if r.level != "5" || r.conf < 0.0 || r.text.trim().is_empty() {
            continue;
        }
        if words >= MAX_WORDS {
            orient(&mut lines, &blocks);
            return (lines, true);
        }
        let this = (r.block, r.par, r.line);
        if key != Some(this) {
            lines.push(Line::default());
            blocks.push(r.block);
            key = Some(this);
        }
        let word = Word::new(r.text, [r.left, r.top, r.left + r.width, r.top + r.height], "tesseract").with_confidence(r.conf.clamp(0.0, 100.0));
        if let Some(last) = lines.last_mut() {
            last.words.push(word);
            words += 1;
        }
    }
    orient(&mut lines, &blocks);
    (lines, false)
}

/// How much taller than wide a word's box must be to show a quarter turn. A word read sideways
/// is as long as its text and as wide as the text's height, so a long one is tall and thin; a
/// character stacked upright in a column (vertical Chinese or Japanese) fills a box of its own
/// em, about square. A short word read sideways can be about square too, so below this ratio
/// the box alone does not always rule a turn out ([`turn_possible`]).
const QUARTER_TURN_ASPECT: f32 = 1.5;

/// The most characters a word may have for its box to say nothing about a turn: one or two
/// letters are about as long as they are tall, or shorter, whichever way they are read.
const SHORT_WORD: usize = 2;

/// How many times taller than wide the median box of a line is (`None` without words). The
/// median word decides, so one wide or narrow word is outvoted. An even count takes the upper
/// median: a two-word line is judged by its longer box, so a short word beside it ("-", "I")
/// cannot undo a turn. The cost is that two upright words, one of them in an unusually tall
/// box, read as turned (#7254 review); single upright-stacking characters are exempt
/// ([`quarter_turned`]).
fn median_aspect(line: &Line) -> Option<f32> {
    let mut aspects: Vec<f32> = line
        .words
        .iter()
        .map(|w| {
            let width = (w.rect[2] - w.rect[0]).max(f32::MIN_POSITIVE);
            (w.rect[3] - w.rect[1]) / width
        })
        .collect();
    aspects.sort_by(f32::total_cmp);
    aspects.get(aspects.len() / 2).copied()
}

/// Whether a line's words are shaped like text turned a quarter rather than upright. Never for
/// a line of single upright-stacking characters ([`stacks_upright`]): a lone character reads
/// the same turned or not, so a tall box around one (a thin stroke such as 丨) is no evidence of
/// a turn, and a column of them stays upright. Several such characters in one tall box still
/// count.
fn quarter_turned(line: &Line) -> bool {
    let single_upright = |w: &Word| {
        let mut chars = w.text.chars();
        matches!((chars.next(), chars.next()), (Some(c), None) if stacks_upright(c))
    };
    !line.words.iter().all(single_upright) && median_aspect(line).is_some_and(|a| a >= QUARTER_TURN_ASPECT)
}

/// Whether `c` stands upright when stacked in a column: Han, kana, bopomofo, Hangul and their
/// punctuation and fullwidth forms.
fn stacks_upright(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..=0x11FF
        | 0x2E80..=0xA4CF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7FF
        | 0xF900..=0xFAFF
        | 0xFE10..=0xFE1F
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0x1AFF0..=0x1B2FF
        | 0x20000..=0x3FFFD)
}

/// Whether a line that is not shaped like a quarter turn ([`quarter_turned`]) may still be one,
/// because its words are too short to tell: the median box is at least as tall as it is wide,
/// or no word has more than [`SHORT_WORD`] characters. Never for a line holding characters that
/// stack upright ([`stacks_upright`]), whose about-square boxes are how a column looks.
fn turn_possible(line: &Line) -> bool {
    let words = &line.words;
    !words.iter().any(|w| w.text.chars().any(stacks_upright))
        && (median_aspect(line).is_some_and(|a| a >= 1.0) || words.iter().all(|w| w.text.chars().count() <= SHORT_WORD))
}

/// Whether a line reads right to left, from its first strong character: the one Unicode's
/// bidirectional algorithm uses to decide a paragraph's direction. Characters that are not
/// strong — digits, separators, punctuation and spaces — are skipped, and text with no strong
/// character reads left to right. The classes come from Unicode's own data rather than from
/// script ranges, which would also catch Arabic numbers and marks (#7254 review): an
/// Arabic-Indic number like `١٫٥` holds no strong character, so it reads left to right.
fn reads_right_to_left(text: &str) -> bool {
    unicode_bidi::get_base_direction(text) == unicode_bidi::Direction::Rtl
}

/// What a line of two or more words shows about how it is turned, from where its words sit:
/// Tesseract lists a line's words in reading order, and reads text turned a quarter without
/// saying so (#7254), so the boxes alone would place it upright, squeezed into tall boxes and
/// out of order.
///
/// A line is turned when its words advance mostly down or up the image AND its median box is
/// shaped like a quarter turn ([`quarter_turned`]). A left-to-right line advancing down is
/// [`WordDirection::Down`] and one advancing up is [`WordDirection::Up`]; a right-to-left line
/// is the other way round. A line advancing mostly across is upright, and so is one advancing
/// down or up whose boxes rule a turn out, such as a column of upright characters.
///
/// `None` when the line shows nothing by itself: a single word, or words advancing down or up
/// that are too short to tell ([`turn_possible`]).
fn line_direction(line: &Line) -> Option<WordDirection> {
    let (first, last) = match line.words.as_slice() {
        [first, .., last] => (first, last),
        _ => return None,
    };
    let centre = |w: &Word| ((w.rect[0] + w.rect[2]) / 2.0, (w.rect[1] + w.rect[3]) / 2.0);
    let ((x0, y0), (x1, y1)) = (centre(first), centre(last));
    let (dx, dy) = (x1 - x0, y1 - y0);
    if dy.abs() <= 2.0 * dx.abs() {
        return Some(WordDirection::Across);
    }
    // Upright characters stacked in a column also advance down the image, but their about-square
    // boxes are no evidence of a turn: keep their orientation (#7254 review).
    if !quarter_turned(line) {
        return (!turn_possible(line)).then_some(WordDirection::Across);
    }
    // The glyphs turn with the reading direction in a left-to-right line, and the other way in
    // a right-to-left one: an Arabic line read upward is the mirror of a Latin line read upward,
    // its letters' tops still toward the right (#7254 review).
    let clockwise = (dy > 0.0) != reads_right_to_left(&line.text());
    Some(if clockwise { WordDirection::Down } else { WordDirection::Up })
}

/// Give every word its line's reading direction ([`line_direction`]). A line that shows none
/// by itself takes the one most of its block's other lines show, when its own boxes leave that
/// turn possible ([`quarter_turned`] or [`turn_possible`]): otherwise it stays upright. Such a
/// line casts no vote. A block with no turn of its own gets none from another block — a
/// page-wide vote would turn an upright word because something else on the page was sideways
/// (#7254 review). A word longer than [`SHORT_WORD`] characters in a box wider than tall stays
/// upright whatever its line or block does.
fn orient(lines: &mut [Line], blocks: &[u32]) {
    const ALL: [WordDirection; 3] = [WordDirection::Across, WordDirection::Down, WordDirection::Up];
    let known: Vec<Option<WordDirection>> = lines.iter().map(line_direction).collect();
    // Votes per block, in `ALL`'s order.
    let mut by_block: std::collections::HashMap<u32, [usize; 3]> = std::collections::HashMap::new();
    for (d, block) in known.iter().zip(blocks) {
        let Some(slot) = d.and_then(|d| ALL.iter().position(|a| *a == d)) else { continue };
        let votes = by_block.entry(*block).or_default();
        if let Some(v) = votes.get_mut(slot) {
            *v += 1;
        }
    }
    // The most voted direction, upright when several share the lead; `None` without votes.
    let winner = |votes: &[usize; 3]| {
        let best = votes.iter().copied().max().filter(|&b| b > 0)?;
        let mut leaders = ALL.iter().zip(votes).filter(|&(_, &v)| v == best).map(|(d, _)| *d);
        match (leaders.next(), leaders.next()) {
            (Some(only), None) => Some(only),
            _ => Some(WordDirection::Across),
        }
    };
    for (i, line) in lines.iter_mut().enumerate() {
        let direction = match known.get(i).copied().flatten() {
            Some(d) => d,
            None => {
                let inherited = blocks.get(i).and_then(|b| by_block.get(b)).and_then(winner);
                if quarter_turned(line) || turn_possible(line) { inherited.unwrap_or_default() } else { WordDirection::Across }
            }
        };
        for word in &mut line.words {
            // A longer word in a box wider than tall is not turned, whatever its line or block
            // does: a word read sideways is tall and thin.
            let wide_long = word.rect[2] - word.rect[0] > word.rect[3] - word.rect[1] && word.text.chars().count() > SHORT_WORD;
            word.direction = if wide_long { WordDirection::Across } else { direction };
        }
    }
}

/// How far two words' vertical centres may lie apart, in word heights (the smaller of the two),
/// and still sit on one row: half a height, which a descender or a capital's extra height on one
/// of them does not reach.
const ROW_CENTRE_TOLERANCE: f32 = 0.5;
/// The widest horizontal gap, in word heights (the smaller of the two), across which two aligned
/// words still join one row. Measured on a 300 dpi table scan: the column gaps along one row ran
/// from 4 to 8 word heights, so two heights (an ordinary word space is under one) would have left
/// the header "Item Description Qty Price" as four rows.
const ROW_GAP_LIMIT: f32 = 10.0;
/// How much taller than its neighbour a word may be and still share its row: twice. Beyond that
/// the two are not one line of text (a title beside a note), and the shorter one's centre can
/// fall within the taller one's tolerance by accident. Measured on a 300 dpi drawing: a 144 px
/// blob of line art read as a word sat on the baseline of a 43 px dimension, 24 px from it.
const ROW_HEIGHT_RATIO: f32 = 2.0;

/// Regroup a sparse-text reading into rows. Under `--psm 11` Tesseract gives every scattered word
/// or short run of words a block of its own, so [`parse_tsv_bounded`] returns a row of separated
/// words (a table header, a form's fields) as one [`Line`] per word, in block order. Here those
/// lines are regrouped by geometry, each kept whole as one [`Piece`]: a piece joins the row whose
/// end ([`Row::end`]) has its vertical centre within [`ROW_CENTRE_TOLERANCE`] of its own, its gap
/// under [`ROW_GAP_LIMIT`] and its height within [`ROW_HEIGHT_RATIO`] of its own ([`row_fit`]),
/// left to right; rows come back top to bottom, and rows on one baseline (too far apart to join)
/// left to right. A line Tesseract assembled is never split: measured on a corpus, the height
/// test tore one word in seven of its multi-word lines away from its neighbours, where a leader
/// or a rule touching the word had stretched its box, and Tesseract's grouping was right. A
/// layout heuristic, kept to the sparse path: at `--psm 3` Tesseract's own lines stand. Known
/// limits: two unrelated callouts on one baseline within the gap limit (a drawing's two views)
/// read as one row, as do two callouts Tesseract itself joined, and two columns of prose come
/// back line-interleaved, since rows run across the page (sparse text is for drawings, forms and
/// labels, not columns).
fn group_into_rows(lines: Vec<Line>) -> Vec<Line> {
    let mut pieces: Vec<Piece> = lines.into_iter().filter(|l| !l.words.is_empty()).map(Piece::new).collect();
    // Left to right, so a row grows at its right end and only its end piece need be compared.
    pieces.sort_by(|a, b| a.left.total_cmp(&b.left).then(a.start.total_cmp(&b.start)));
    let mut rows: Vec<Row> = Vec::new();
    // The rows that can still take a piece: one whose rightmost piece ends more than the gap limit
    // before this piece's left edge can take no later piece either (they come in order of left
    // edge), so it closes for good, and the comparisons stay near linear in the piece count. The
    // limit is scaled by the height `row_fit` measures the row's end by, which is never less than
    // the unit it would use for a later piece, so no row closes that `row_fit` could still accept;
    // a row ending in a mark with no text in it is measured by the next piece, so it stays open.
    let mut open: Vec<usize> = Vec::new();
    for piece in pieces {
        open.retain(|&i| {
            rows.get(i).and_then(Row::end).is_some_and(|end| end.is_mark || piece.left - end.right <= ROW_GAP_LIMIT * end.anchor.height)
        });
        let best = open
            .iter()
            .filter_map(|&i| rows.get(i).and_then(|row| row_fit(row, &piece)).map(|drift| (i, drift)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        match best.and_then(|i| rows.get_mut(i)) {
            Some(row) => row.push(piece),
            None => {
                rows.push(Row::new(piece));
                open.push(rows.len() - 1);
            }
        }
    }
    rows.sort_by(|a, b| a.centre().total_cmp(&b.centre()));
    // Rows on one baseline read left to right: a run of rows each within the tolerance of every
    // row already in the run. Being within tolerance is not transitive (three rows each a little
    // lower than the last; a short row between two tall ones), so neither the neighbour nor the
    // first row alone bounds a run: a chain of such pairs would reverse rows that are not on one
    // baseline.
    let mut start = 0;
    for i in 1..=rows.len() {
        let same_baseline = match (rows.get(start..i), rows.get(i)) {
            (Some(run), Some(q)) => run.iter().all(|p| on_one_baseline(p, q)),
            _ => false,
        };
        if !same_baseline {
            if let Some(run) = rows.get_mut(start..i) {
                run.sort_by(|a, b| a.left().total_cmp(&b.left()));
            }
            start = i;
        }
    }
    rows.into_iter().map(|row| Line { words: row.pieces.into_iter().flat_map(|piece| piece.words).collect() }).collect()
}

/// One of Tesseract's lines, the unit the regrouping moves: its words stay together and in
/// Tesseract's order. Under `--psm 11` most pieces are one word. Its measures are taken once,
/// here, since every open row is measured against every piece that follows.
struct Piece {
    /// Never empty.
    words: Vec<Word>,
    /// The height that stands for the piece: its text word of median height (the lower of two
    /// middles), so one word whose box a touching line stretched (a 110 px box among 41 px
    /// neighbours) does not stand for the line; its mark of median height when the piece has no
    /// text (a dashed rule read as marks).
    height: f32,
    /// The vertical centre at the piece's start: of its leftmost word whose height is within
    /// [`ROW_HEIGHT_RATIO`] of `height` (the words `height` was taken from, less any stretched
    /// one). A row across a skewed scan slants, so a piece is measured where the next one meets
    /// it, not at its middle. Leftmost by position, not first in the line: Tesseract writes a
    /// right-to-left line's words right to left, so its first word is the piece's right end. Of
    /// such words sharing the edge, the upper one.
    start: f32,
    /// The vertical centre at the piece's end, of its rightmost such word (the upper of those
    /// sharing the edge).
    end: f32,
    /// The piece's left edge: its leftmost word's.
    left: f32,
    /// The piece's right edge: its rightmost word's.
    right: f32,
    /// Whether the piece is all marks (see [`is_mark`]): nothing in it says how tall its text is.
    is_mark: bool,
}

/// A height and a vertical centre, the two measures the row tests use.
#[derive(Clone, Copy)]
struct Measure {
    height: f32,
    centre: f32,
}

impl Piece {
    fn new(line: Line) -> Piece {
        let words = line.words;
        let centre = |w: &Word| (w.rect[1] + w.rect[3]) / 2.0;
        let text = words.iter().any(|w| !is_mark(w));
        let mut pool: Vec<&Word> = words.iter().filter(|w| !text || !is_mark(w)).collect();
        pool.sort_by(|a, b| height(a).total_cmp(&height(b)));
        let median = pool.get(pool.len().saturating_sub(1) / 2).map_or(0.0, |w| height(w));
        let ends = || words.iter().filter(|w| (!text || !is_mark(w)) && height(w) <= ROW_HEIGHT_RATIO * median);
        // Words sharing an edge (stacked) are told apart by the upper one, so the measure does not
        // depend on the order Tesseract wrote them in: `min_by` keeps the first of a tie, `max_by`
        // the last. Centres grow downward, so the upper word is the lesser by centre.
        let by_centre = |a: &&Word, b: &&Word| centre(a).total_cmp(&centre(b));
        let start = ends().min_by(|a, b| a.rect[0].total_cmp(&b.rect[0]).then_with(|| by_centre(a, b))).map_or(0.0, centre);
        let end = ends().max_by(|a, b| a.rect[2].total_cmp(&b.rect[2]).then_with(|| by_centre(a, b).reverse())).map_or(start, centre);
        let left = words.iter().map(|w| w.rect[0]).fold(f32::INFINITY, f32::min);
        let right = words.iter().map(|w| w.rect[2]).fold(f32::NEG_INFINITY, f32::max);
        Piece { words, height: median, start, end, left, right, is_mark: !text }
    }
}

/// A word's box height.
fn height(w: &Word) -> f32 {
    w.rect[3] - w.rect[1]
}

/// Whether a word is a mark: no letter or digit (the dash in `1.250 - 1.255`, a lone decimal
/// point), so its box says nothing about the height of the text it belongs to.
fn is_mark(w: &Word) -> bool {
    !w.text.chars().any(char::is_alphanumeric)
}

/// A row as it is built: its pieces in the order they joined, and the two its end is measured
/// by, kept as pieces join. A row's end is read for every piece that follows while the row is
/// open, so it must not cost a scan of the row: a sparse page can bring thousands of single-word
/// pieces, with a row open for each line of text across the page.
struct Row {
    /// Never empty.
    pieces: Vec<Piece>,
    /// The piece reaching furthest right (an index into `pieces`); the earlier one when two reach
    /// equally far, since only a piece that extends the row moves its end.
    rightmost: usize,
    /// The text piece (not a mark) reaching furthest right, when the row has text.
    rightmost_text: Option<usize>,
}

/// The end of a row, as [`row_fit`] measures it.
struct RowEnd {
    /// The row's right edge, its rightmost piece's: the next piece's gap is measured from it.
    right: f32,
    /// The height and vertical centre that stand for the row's end: the rightmost piece's measure,
    /// or the rightmost text piece's when that piece is a mark shorter than the text.
    anchor: Measure,
    /// Whether the end still counts as a mark, with no text height of its own.
    is_mark: bool,
}

impl Row {
    fn new(piece: Piece) -> Row {
        let rightmost_text = (!piece.is_mark).then_some(0);
        Row { pieces: vec![piece], rightmost: 0, rightmost_text }
    }

    /// Add a piece. It is the row's new end only when it reaches further right than the end so
    /// far: a piece can join inside the row's span (a word read apart under a line Tesseract had
    /// assembled) and must not move the end, or the gap the next piece is measured from. It does
    /// become the text a mark at the end is measured by when it is text reaching further right
    /// than the text so far (`A` at 0–80, a dash at 90–100 measured by `A`, then `F` at 30–85
    /// read apart under `A`'s line: the dash now stands in for `F`, the text nearest it), since
    /// the end's measure stands for the text closest to the end, not for the text that happened
    /// to join first.
    fn push(&mut self, piece: Piece) {
        let right_of = |i: usize| self.pieces.get(i).map_or(f32::NEG_INFINITY, |p| p.right);
        let extends = piece.right > right_of(self.rightmost);
        let extends_text = !piece.is_mark && self.rightmost_text.is_none_or(|i| piece.right > right_of(i));
        let i = self.pieces.len();
        if extends {
            self.rightmost = i;
        }
        if extends_text {
            self.rightmost_text = Some(i);
        }
        self.pieces.push(piece);
    }

    /// The row's end: its rightmost piece, not the one that joined last. A mark there shorter
    /// than the rightmost text (the dash ending `A -`) stands in for that text, so the row is
    /// measured by the text's height and centre and the end is treated as text; a mark taller
    /// than that text, or one in a row with no text (a leader fragment before its dimension),
    /// keeps its own box and stays a mark, to be measured by whatever follows. `None` for an
    /// empty row, which never occurs.
    fn end(&self) -> Option<RowEnd> {
        let end = self.pieces.get(self.rightmost)?;
        let right = end.right;
        let end_of = |p: &Piece| Measure { height: p.height, centre: p.end };
        if !end.is_mark {
            return Some(RowEnd { right, anchor: end_of(end), is_mark: false });
        }
        match self.rightmost_text.and_then(|i| self.pieces.get(i)) {
            Some(text) if end.height < text.height => Some(RowEnd { right, anchor: end_of(text), is_mark: false }),
            _ => Some(RowEnd { right, anchor: end_of(end), is_mark: true }),
        }
    }

    /// The pieces the row's baseline is measured by ([`Row::centre`], [`Row::height`]): its text
    /// pieces, or all of its pieces when it has no text (a row of marks). A mark says nothing
    /// about the height of the text it sits in, so counting it would shrink the row's measure: a
    /// 4 px dash joining a 20 px row would cut its height to 12 px and, with it, the tolerance
    /// that puts the row on one baseline with its neighbour, reordering two rows the dash has
    /// nothing to do with; a decimal point or a leader fragment sits at the baseline and would
    /// pull the row's centre down.
    fn measured(&self) -> impl Iterator<Item = &Piece> {
        let text = self.rightmost_text.is_some();
        self.pieces.iter().filter(move |p| !text || !p.is_mark)
    }

    /// The mean vertical centre of the row's measured pieces ([`Row::measured`]), each at the
    /// middle of its [`Piece::start`] and [`Piece::end`] (0 for an empty row, which never occurs).
    fn centre(&self) -> f32 {
        let (sum, n) = self.measured().fold((0.0, 0usize), |(s, n), p| (s + (p.start + p.end) / 2.0, n + 1));
        sum / n.max(1) as f32
    }

    /// The mean [`Piece::height`] of the row's measured pieces ([`Row::measured`]; 0 for an empty
    /// row, which never occurs).
    fn height(&self) -> f32 {
        let (sum, n) = self.measured().fold((0.0, 0usize), |(s, n), p| (s + p.height, n + 1));
        sum / n.max(1) as f32
    }

    /// Where the row starts: its first (leftmost) piece's left edge.
    fn left(&self) -> f32 {
        self.pieces.first().map_or(0.0, |p| p.left)
    }
}

/// Whether `next` can follow `row` (`None` when not), and how far its vertical centre drifts from
/// the row's end ([`Row::end`]) when it can, so the closest row wins. A piece is measured by its
/// text height and its centre where the two meet ([`Piece::height`], [`Piece::start`]). The height
/// that scales the tolerance and the gap is the smaller of the two, except for a mark shorter than
/// its neighbour, which has no text height of its own and is measured by the neighbour's; a mark
/// taller than the text beside it is a piece of line art and keeps to the size test. `next` may
/// overlap the row (a box read twice, boxes straddling a rule, a word inside a wider line's span):
/// a piece is never refused for starting too far left, so a row cannot split into two interleaved
/// rows.
fn row_fit(row: &Row, next: &Piece) -> Option<f32> {
    let end = row.end()?;
    let (last_height, next_height) = (end.anchor.height, next.height);
    let short_mark = (end.is_mark && last_height < next_height) || (next.is_mark && next_height < last_height);
    let unit = if short_mark { last_height.max(next_height) } else { last_height.min(next_height) };
    if !short_mark && last_height.max(next_height) > ROW_HEIGHT_RATIO * unit {
        return None; // not the same size of text
    }
    let drift = (next.start - end.anchor.centre).abs();
    let gap = next.left - end.right;
    (drift <= ROW_CENTRE_TOLERANCE * unit && gap <= ROW_GAP_LIMIT * unit).then_some(drift)
}

/// Whether two rows sit on one baseline: their centres within [`ROW_CENTRE_TOLERANCE`] of each
/// other, in heights of the shorter row.
fn on_one_baseline(p: &Row, q: &Row) -> bool {
    (q.centre() - p.centre()).abs() <= ROW_CENTRE_TOLERANCE * p.height().min(q.height())
}

/// Parse `tesseract --list-langs` output: the header line ("List of available languages…"),
/// then one code per line. Lines with spaces are not codes (a header, a warning) and are left
/// out.
pub fn parse_list_langs(out: &str) -> Vec<String> {
    out.lines()
        .skip_while(|l| !l.trim().is_empty() && l.trim().starts_with("List of available"))
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.contains(char::is_whitespace))
        .collect()
}

/// The languages a `--list-langs` run reported: its stdout, or, when that holds none, its
/// stderr (Tesseract 3.x prints the list there).
pub fn list_langs_from(stdout: &str, stderr: &str) -> Vec<String> {
    let codes = parse_list_langs(stdout);
    if codes.is_empty() { parse_list_langs(stderr) } else { codes }
}

/// The first non-empty line of what `tesseract --version` printed: on stdout, or on stderr
/// where older versions print it.
fn version_line(stdout: &str, stderr: &str) -> Option<String> {
    let first = |text: &str| text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned);
    first(stdout).or_else(|| first(stderr))
}

/// The Tesseract program. Build one (via [`TesseractCli::find`] for the PATH copy, or
/// [`TesseractCli::new`] for a user-configured path) and reuse it: `--list-langs` runs at most
/// once.
pub struct TesseractCli {
    program: PathBuf,
    /// The timeout and the output cap are fields so tests can shorten them.
    timeout: Duration,
    max_output: u64,
    /// Whether `--list-langs` has succeeded yet: 0 untried, 1 yes, 2 no.
    probed: AtomicU8,
    langs: Mutex<Vec<(String, String)>>,
}

impl TesseractCli {
    /// The program at `path` (a user preference; never taken from document data).
    pub fn new(program: PathBuf) -> TesseractCli {
        TesseractCli { program, timeout: TIMEOUT, max_output: MAX_OUTPUT, probed: AtomicU8::new(0), langs: Mutex::new(Vec::new()) }
    }

    /// The program this engine runs (`ocr_status` names it).
    pub fn program(&self) -> &std::path::Path {
        &self.program
    }

    /// The program at a user-configured `path`, if it is usable there: only an absolute path
    /// to an existing, executable file is accepted (a directory, a missing file or a relative
    /// path is unavailable, never a panic), and it must answer `--list-langs`.
    pub fn at(program: PathBuf) -> Option<TesseractCli> {
        if !program_is_executable(&program) {
            return None;
        }
        let t = TesseractCli::new(program);
        let langs = t.list_langs().ok()?;
        *t.langs.lock().unwrap_or_else(|e| e.into_inner()) = langs;
        t.probed.store(1, Ordering::Relaxed);
        Some(t)
    }

    /// The program this machine offers, if it answers `--list-langs`: the user-configured
    /// location ([`configured_path`] / `$PDFCRAFT_TESSERACT`) when valid, else the first
    /// absolute PATH entry that holds an executable `tesseract`.
    ///
    /// # The PATH-lookup risk
    ///
    /// Resolving through the PATH trusts every directory on it: a binary planted earlier on
    /// the PATH runs as a subprocess with this application's privileges — it sees the page
    /// image and anything the process can reach. The language code and the page image still
    /// never come from document data, but a user who handles untrusted documents should pin
    /// the exact program with `PDFCRAFT_TESSERACT`, which is validated (absolute, existing,
    /// executable file) before any process starts.
    ///
    /// A `PDFCRAFT_TESSERACT` that is set but invalid fails closed: it is never replaced by
    /// the PATH search.
    pub fn find() -> Option<TesseractCli> {
        TesseractCli::at(locate(std::env::var_os("PDFCRAFT_TESSERACT"), path_search)?)
    }

    /// Run `tesseract --list-langs` and parse it; also decides [`TesseractCli::available`].
    fn list_langs(&self) -> Result<Vec<(String, String)>, OcrError> {
        let (out, err) = self.run_capture(&["--list-langs"], self.timeout, self.max_output)?;
        let codes = list_langs_from(&out, &err);
        if codes.is_empty() {
            return Err(OcrError::NoTesseract("--list-langs reported no languages".into()));
        }
        Ok(codes
            .into_iter()
            .map(|c| {
                let name = LANGUAGE_NAMES.iter().find(|(k, _)| *k == c.as_str()).map(|(_, n)| (*n).to_string()).unwrap_or_else(|| c.clone());
                (c, name)
            })
            .collect())
    }

    /// The program's first `--version` line (named by `ocr_status`); `None` when the program
    /// does not answer. Not cached: status asks rarely, and a re-install mid-session should
    /// show up without a restart.
    pub fn version(&self) -> Option<String> {
        let (out, err) = self.run_capture(&["--version"], self.timeout, self.max_output).ok()?;
        version_line(&out, &err)
    }

    /// Run the program with fixed argv, its stdout in a private temp file, under `timeout`
    /// seconds and an output cap of `max_output` bytes. Returns the (capped) stdout, and what
    /// the program wrote to stderr (up to [`MAX_STDERR`] bytes, its end kept): some Tesseract
    /// versions print the `--list-langs` list there instead of on stdout.
    fn run_capture(&self, args: &[&str], timeout: Duration, max_output: u64) -> Result<(String, String), OcrError> {
        let dir = TempDir::create()?;
        let out_path = dir.path.join("out.txt");
        let err_path = dir.path.join("err.txt");
        let out_file = std::fs::File::create(&out_path).map_err(|e| OcrError::Process(format!("creating the output file failed: {e}")))?;
        // stderr goes to a file, not a pipe: an undrained pipe fills (around 64 KiB) and then
        // blocks the child mid-write, which a watcher can only read as a timeout. A file never
        // blocks; it is read back as a short tail after the run.
        let err_file = std::fs::File::create(&err_path).map_err(|e| OcrError::Process(format!("creating the error file failed: {e}")))?;
        // Known limit: only the direct child is killed at the timeout or on an early cap. A
        // wrapper script's children (grandchildren of this process) may survive the kill; the
        // cap and the timeout still bound what this run reads and how long it waits.
        let mut command = std::process::Command::new(&self.program);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            // `CREATE_NO_WINDOW`: tesseract is a console program and the app is not, so without
            // it Windows opens a console window for every run, which flashes up during OCR. The
            // output files above are unaffected.
            command.creation_flags(0x0800_0000);
        }
        let mut child =
            command
                .args(args)
                .stdin(std::process::Stdio::null())
                .stdout(out_file)
                .stderr(err_file)
                .current_dir(&dir.path)
                // A minimal environment: nothing from the document or the caller's shell beyond
                // what an installed tesseract needs — its data prefix, the PATH (bare-name lookup
                // and DLL loading), the Windows system root, and a temp dir it may write to.
                .env_clear()
                .envs(std::env::vars().filter(|(k, _)| {
                    k.eq_ignore_ascii_case("TESSDATA_PREFIX") || k.eq_ignore_ascii_case("PATH") || k.eq_ignore_ascii_case("SystemRoot")
                }))
                .env("TMP", &dir.path)
                .env("TEMP", &dir.path)
                .spawn()
                .map_err(|e| OcrError::NoTesseract(format!("{} could not start: {e}", self.program.display())))?;
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {
                    // The output caps are enforced while the child runs: a flood is killed as
                    // soon as a file passes its cap, not after it has finished writing. The
                    // read-back below caps what this run KEEPS of stderr; this cap bounds what
                    // the child can write there in the first place.
                    if std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0) > max_output
                        || std::fs::metadata(&err_path).map(|m| m.len()).unwrap_or(0) > MAX_STDERR
                    {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(OcrError::OutputTooLarge(max_output));
                    }
                    if started.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(OcrError::Timeout(timeout.as_secs()));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(OcrError::Process(format!("waiting for {} failed: {e}", self.program.display())));
                }
            }
        };
        let status = status?;
        // Whatever the exit, the stderr tail names the cause (capped: error text stays a
        // message, not a memory DoS).
        let stderr = std::fs::File::open(&err_path)
            .and_then(|mut f| {
                use std::io::{Read, Seek, SeekFrom};
                let len = f.metadata()?.len().min(MAX_STDERR);
                f.seek(SeekFrom::End(-(len as i64)))?;
                let mut buf = Vec::with_capacity(len as usize);
                f.take(len).read_to_end(&mut buf)?;
                Ok::<_, std::io::Error>(buf)
            })
            .unwrap_or_default();
        let stderr = String::from_utf8_lossy(&stderr).into_owned();
        // The message names only the end of it.
        let tail = stderr.char_indices().rev().nth(2047).map_or(0, |(i, _)| i);
        let note = stderr.get(tail..).unwrap_or_default().trim();
        if !status.success() {
            return Err(OcrError::Process(format!(
                "{} exited with {}: {}",
                self.program.display(),
                status.code().map(|c| c.to_string()).unwrap_or_else(|| "a signal".into()),
                if note.is_empty() { "no error message" } else { note }
            )));
        }
        let len = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
        if len > max_output {
            return Err(OcrError::OutputTooLarge(max_output));
        }
        let bytes = std::fs::read(&out_path).map_err(|e| OcrError::Process(format!("reading the output failed: {e}")))?;
        Ok((String::from_utf8_lossy(&bytes).into_owned(), stderr))
    }

    /// Retry `--list-langs` once (an install may have appeared since the last try).
    fn refresh(&self) -> Result<(), OcrError> {
        let langs = self.list_langs()?;
        *self.langs.lock().unwrap_or_else(|e| e.into_inner()) = langs;
        self.probed.store(1, Ordering::Relaxed);
        Ok(())
    }
}

impl Recognizer for TesseractCli {
    fn id(&self) -> &'static str {
        "tesseract"
    }

    /// Whether the program answers `--list-langs` (remembered; one process at most after the
    /// first call).
    fn available(&self) -> bool {
        match self.probed.load(Ordering::Relaxed) {
            1 => true,
            2 => false,
            _ => self.refresh().is_ok(),
        }
    }

    fn languages(&self) -> Vec<(String, String)> {
        if self.probed.load(Ordering::Relaxed) == 2 {
            return Vec::new();
        }
        let langs = self.langs.lock().unwrap_or_else(|e| e.into_inner());
        if langs.is_empty() {
            drop(langs);
            return self.refresh().map_or(Vec::new(), |()| self.langs.lock().unwrap_or_else(|e| e.into_inner()).clone());
        }
        langs.clone()
    }

    /// Write the page as a PNG and read it back as TSV.
    fn recognize(&self, image: &OcrImage, options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
        let lang = language_arg(&options.language)?;
        if crate::languages::is_set(&lang) {
            let mut missing = missing_packs(&lang, &self.languages());
            // A pack may have been installed since the list was read.
            if !missing.is_empty() && self.refresh().is_ok() {
                missing = missing_packs(&lang, &self.languages());
            }
            if !missing.is_empty() {
                return Err(OcrError::Recognize(format!(
                    "the Tesseract language pack {} is not installed; a set of languages is read only when every pack is",
                    missing.join(", ")
                )));
            }
        }
        let png = encode_png(image)?;
        let dir = TempDir::create()?;
        let png_path = dir.path.join("page.png");
        {
            let mut f = std::fs::File::create(&png_path).map_err(|e| OcrError::Process(format!("creating the image file failed: {e}")))?;
            set_private(&mut f);
            f.write_all(&png).map_err(|e| OcrError::Process(format!("writing the image failed: {e}")))?;
        }
        // Fixed argv, no shell: tesseract <png> stdout -l <lang> [--psm 11] tsv. The options come
        // from the settings, never from document data, and each is its own argument
        // ([`option_args`]).
        let png_arg = png_path.to_string_lossy();
        let extra = option_args(options);
        let mut args: Vec<&str> = vec![png_arg.as_ref(), "stdout", "-l", &lang];
        args.extend(extra.iter().map(String::as_str));
        args.push("tsv");
        let (tsv, stderr) = self.run_capture(&args, self.timeout, self.max_output)?;
        let unloaded = unloaded_packs(&lang, &stderr);
        if !unloaded.is_empty() {
            return Err(OcrError::Recognize(format!(
                "the Tesseract language pack {} could not be loaded; the reading without it was rejected",
                unloaded.join(", ")
            )));
        }
        let (lines, truncated) = parse_tsv_bounded(&tsv);
        if truncated {
            return Err(OcrError::Recognize(format!("the {MAX_WORDS}-word limit was exceeded; the incomplete reading was rejected")));
        }
        // Sparse text comes back one block per scattered word; its rows are rebuilt from the
        // word boxes ([`group_into_rows`]). The default layout's lines are Tesseract's own.
        Ok(if options.sparse_text { group_into_rows(lines) } else { lines })
    }
}

/// What `options` add to the fixed command line, before the `tsv` config: `--psm 11` for sparse
/// text (find text wherever it lies; no column or paragraph layout assumed, which suits drawings,
/// forms and labels). Each is its own argv element; no shell ever sees them.
fn option_args(options: &RecognizeOptions) -> Vec<String> {
    if options.sparse_text { vec!["--psm".to_string(), "11".to_string()] } else { Vec::new() }
}

/// Encode an RGBA raster as PNG (the interchange format Tesseract reads best).
fn encode_png(image: &OcrImage) -> Result<Vec<u8>, OcrError> {
    let img = craft_image_codecs::Image::from_u8(image.width, image.height, craft_image_codecs::ChannelLayout::Rgba, image.rgba.clone())
        .map_err(|e| OcrError::Process(format!("encoding the page image failed: {e}")))?;
    craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default())
        .map_err(|e| OcrError::Process(format!("encoding the page image failed: {e}")))
}

/// Make a just-created file owner-only, where the OS supports it (Unix). Windows relies on the
/// user's private %TEMP% ACLs; the fresh directory keeps other sessions' files out of sight.
fn set_private(f: &mut std::fs::File) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = f;
}

/// A fresh directory under the system temp dir, deleted (with its contents) when dropped.
/// On Unix it is created 0700, so the page image inside is private.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn create() -> Result<TempDir, OcrError> {
        // The recognizer is shared across threads (`Arc`), so two `recognize` calls can run at
        // once, and on a coarse clock they can read the same nanosecond. One counter value per
        // attempt keeps the names of one process apart without trusting the clock.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        // Created owner-only in one step on Unix (no window in which the directory exists with
        // the default, wider mode); `create` refuses a path that already exists.
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        // Elsewhere the default mode stands (Windows relies on the user's private %TEMP% ACLs).
        #[cfg(not(unix))]
        let _ = &mut builder;
        // A leftover directory of an earlier process with the same pid can still take a name;
        // that one collision is retried with the next counter value, anything else is fatal.
        for _ in 0..4 {
            let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("pdfcraft-ocr-{}-{nanos}-{seq}", std::process::id()));
            match builder.create(&path) {
                Ok(()) => return Ok(TempDir { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(OcrError::Process(format!("creating the private temp directory failed: {e}"))),
            }
        }
        Err(OcrError::Process("creating the private temp directory failed: every candidate name already exists".into()))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The Unix process tests below build fake scripts and name their paths.
    #[cfg(unix)]
    use std::path::Path;

    /// Several directories alive at once never share a name: the recognizer is shared across
    /// threads (`Arc`), so two `recognize` calls can create their directories concurrently,
    /// and the counter in the name — not the clock alone — tells them apart.
    #[test]
    fn temp_directories_alive_at_once_have_distinct_names() {
        let dirs: Vec<TempDir> = (0..32).map(|_| TempDir::create().expect("create")).collect();
        let distinct: std::collections::BTreeSet<std::path::PathBuf> = dirs.iter().map(|d| d.path.clone()).collect();
        assert_eq!(distinct.len(), dirs.len(), "{:?}", dirs.iter().map(|d| &d.path).collect::<Vec<_>>());
    }

    /// A tiny image with one dark square (a synthetic "word"); the Unix process tests use it.
    #[cfg(unix)]
    fn blot(w: u32, h: u32, x0: u32, y0: u32, bw: u32, bh: u32) -> OcrImage {
        let mut rgba = vec![255u8; (w * h * 4) as usize];
        for y in y0..(y0 + bh).min(h) {
            for x in x0..(x0 + bw).min(w) {
                let o = ((y * w + x) * 4) as usize;
                rgba[o..o + 3].copy_from_slice(&[0, 0, 0]);
            }
        }
        OcrImage::new(w, h, rgba).unwrap()
    }

    /// The literal TSV fixture: two header rows (conf −1) and two lines of words.
    const TSV: &str = "level\tpage\tblock\tpar\tline\tword\tleft\ttop\twidth\theight\tconf\ttext
1\t1\t0\t0\t0\t0\t0\t0\t100\t50\t-1\t
5\t1\t1\t1\t1\t1\t10\t10\t40\t12\t96.5\tHello
5\t1\t1\t1\t1\t2\t55\t10\t30\t12\t91.0\tworld
5\t1\t1\t2\t2\t1\t10\t30\t20\t12\t42.123\tsecond";

    #[test]
    fn tsv_parses_words_into_lines() {
        let lines = parse_tsv(TSV);
        assert_eq!(lines.len(), 2, "two (block, par, line) groups: {lines:?}");
        let first = &lines[0].words;
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].text, "Hello");
        assert_eq!(first[0].rect, [10.0, 10.0, 50.0, 22.0], "left + width, top + height");
        assert_eq!(first[0].confidence, Some(96.5));
        assert_eq!(first[0].source, "tesseract");
        assert_eq!(first[1].text, "world");
        assert_eq!(lines[1].words.len(), 1, "a new par starts a new line");
        assert_eq!(lines[1].words[0].text, "second");
        assert_eq!(lines[1].words[0].confidence, Some(42.123));
    }

    /// #7254: Tesseract reads a page turned a quarter without saying so; its TSV boxes are
    /// tall, and a line's words follow one another down (or up) the image. The direction
    /// comes from that order, a one-word line takes its block's, and upright text is unchanged.
    #[test]
    fn tsv_keeps_the_direction_of_sideways_lines() {
        let tsv = "level\tpage\tblock\tpar\tline\tword\tleft\ttop\twidth\theight\tconf\ttext
5\t1\t1\t1\t1\t1\t900\t100\t20\t80\t95\tALPHA
5\t1\t1\t1\t1\t2\t900\t200\t20\t80\t95\tBRAVO
5\t1\t1\t1\t1\t3\t900\t300\t20\t90\t95\tCHARLIE
5\t1\t1\t1\t2\t1\t860\t100\t20\t60\t95\t12345
5\t1\t2\t1\t1\t1\t100\t900\t60\t20\t95\tHello
5\t1\t2\t1\t1\t2\t180\t900\t60\t20\t95\tworld
5\t1\t2\t1\t2\t1\t100\t940\t60\t20\t95\talone
5\t1\t3\t1\t1\t1\t50\t500\t20\t60\t95\tup
5\t1\t3\t1\t1\t2\t50\t400\t20\t60\t95\tward";
        let lines = parse_tsv(tsv);
        let directions: Vec<Vec<(&str, WordDirection)>> =
            lines.iter().map(|l| l.words.iter().map(|w| (w.text.as_str(), w.direction)).collect()).collect();
        use WordDirection::{Across, Down, Up};
        assert_eq!(
            directions,
            vec![
                vec![("ALPHA", Down), ("BRAVO", Down), ("CHARLIE", Down)],
                vec![("12345", Down)],
                vec![("Hello", Across), ("world", Across)],
                vec![("alone", Across)],
                vec![("up", Up), ("ward", Up)],
            ]
        );
        // A right-to-left line reads leftward and stays upright; a lone tall word on a page
        // with nothing else to go by stays upright too.
        let rtl = parse_tsv("5\t1\t1\t1\t1\t1\t200\t10\t60\t20\t95\tא\n5\t1\t1\t1\t1\t2\t100\t12\t60\t20\t95\tב");
        assert!(rtl[0].words.iter().all(|w| w.direction == Across), "{rtl:?}");
        let lone = parse_tsv("5\t1\t1\t1\t1\t1\t10\t10\t8\t20\t95\tI");
        assert_eq!(lone[0].words[0].direction, Across);
    }

    /// #7254 review: characters stacked upright in a column are no evidence of a turn, so they
    /// keep their orientation; and a right-to-left line turned a quarter reads the other way
    /// round from a left-to-right one, its letters' tops toward the same side of the image.
    #[test]
    fn tsv_keeps_upright_columns_and_right_to_left_turns_apart() {
        use WordDirection::{Across, Down, Up};
        // Vertical Japanese: three about-square characters running down one column.
        let cjk = parse_tsv(
            "5\t1\t1\t1\t1\t1\t100\t100\t40\t40\t95\t日
5\t1\t1\t1\t1\t2\t102\t150\t40\t40\t95\t本
5\t1\t1\t1\t1\t3\t101\t200\t40\t40\t95\t語",
        );
        assert!(cjk[0].words.iter().all(|w| w.direction == Across), "{cjk:?}");
        // A Hebrew line turned clockwise: its words read from the bottom up, letters' tops right.
        let clockwise = parse_tsv(
            "5\t1\t1\t1\t1\t1\t100\t300\t24\t90\t95\tאבג
5\t1\t1\t1\t1\t2\t100\t200\t24\t90\t95\tדהו",
        );
        assert!(clockwise[0].words.iter().all(|w| w.direction == Down), "{clockwise:?}");
        // The same line turned counter-clockwise: words read from the top down, letters' tops left.
        let counter = parse_tsv(
            "5\t1\t1\t1\t1\t1\t100\t200\t24\t90\t95\tאבג
5\t1\t1\t1\t1\t2\t100\t300\t24\t90\t95\tדהו",
        );
        assert!(counter[0].words.iter().all(|w| w.direction == Up), "{counter:?}");
        // The left-to-right turn is unchanged: down the image is still a clockwise turn.
        let latin = parse_tsv(
            "5\t1\t1\t1\t1\t1\t100\t200\t24\t90\t95\tALPHA
5\t1\t1\t1\t1\t2\t100\t300\t24\t90\t95\tBRAVO",
        );
        assert!(latin[0].words.iter().all(|w| w.direction == Down), "{latin:?}");
    }

    /// #7254 review: Arabic numeric separators (U+066B decimal, U+066C thousands) are Arabic
    /// numbers in Unicode's bidi algorithm, not strong right-to-left characters. A sideways
    /// line of Arabic-Indic numbers therefore reads like a left-to-right line: down the image
    /// is a clockwise turn, and up the image a counter-clockwise one.
    #[test]
    fn tsv_reads_a_sideways_line_of_arabic_numbers_as_left_to_right() {
        use WordDirection::{Down, Up};
        for (why, separator) in [("decimal", '\u{066B}'), ("thousands", '\u{066C}')] {
            let row = |top: u32, first: char| format!("5\t1\t1\t1\t1\t1\t100\t{top}\t20\t60\t95\t{first}{separator}\u{0665}");
            let down = parse_tsv(&format!("{}\n{}", row(100, '\u{0661}'), row(200, '\u{0662}')));
            assert!(down[0].words.iter().all(|w| w.direction == Down), "{why}, down: {down:?}");
            let up = parse_tsv(&format!("{}\n{}", row(200, '\u{0661}'), row(100, '\u{0662}')));
            assert!(up[0].words.iter().all(|w| w.direction == Up), "{why}, up: {up:?}");
        }
    }

    /// #7254 review: a two-word line is judged by its longer box, so one short word beside it
    /// (here a hyphen, as wide as the text is tall and only as long as the rule is thick)
    /// cannot undo the turn.
    #[test]
    fn tsv_keeps_a_two_word_turn_when_one_word_is_short() {
        let lines = parse_tsv(
            "5\t1\t1\t1\t1\t1\t100\t100\t80\t20\t95\t-
5\t1\t1\t1\t1\t2\t100\t200\t20\t80\t95\tWORD",
        );
        assert!(lines[0].words.iter().all(|w| w.direction == WordDirection::Down), "{lines:?}");
    }

    /// #7254 review: another block's turn is no evidence for this one. A lone upright word in
    /// its own block keeps its orientation even when a line elsewhere on the page is sideways.
    #[test]
    fn tsv_keeps_a_lone_word_upright_when_only_another_block_turned() {
        let lines = parse_tsv(
            "5\t1\t1\t1\t1\t1\t900\t100\t20\t80\t95\tALPHA
5\t1\t1\t1\t1\t2\t900\t200\t20\t80\t95\tBRAVO
5\t1\t2\t1\t1\t1\t100\t100\t8\t20\t95\tI",
        );
        assert!(lines[0].words.iter().all(|w| w.direction == WordDirection::Down), "{lines:?}");
        assert_eq!(lines[1].words[0].direction, WordDirection::Across, "block 2 has no turn of its own: {lines:?}");
    }

    /// #7254 review: a short word read sideways is about square, so its box cannot show the
    /// turn. In a turned block it follows the longer lines, and casts no upright vote against
    /// them; upright characters that stack, and words clearly wider than tall, do not follow.
    #[test]
    fn tsv_turns_short_words_with_their_block() {
        use WordDirection::{Across, Down};
        let lines = parse_tsv(
            "5\t1\t1\t1\t1\t1\t900\t100\t20\t80\t95\tALPHA
5\t1\t1\t1\t1\t2\t900\t200\t20\t80\t95\tBRAVO
5\t1\t1\t1\t2\t1\t860\t100\t20\t26\t95\tof
5\t1\t1\t1\t2\t2\t860\t140\t20\t26\t95\tit
5\t1\t1\t1\t3\t1\t820\t100\t20\t26\t95\tto
5\t1\t1\t1\t3\t2\t820\t140\t20\t26\t95\tbe
5\t1\t1\t1\t4\t1\t780\t100\t20\t28\t95\t12
5\t1\t1\t1\t5\t1\t740\t100\t20\t6\t95\tI
5\t1\t1\t1\t6\t1\t700\t100\t20\t20\t95\t日
5\t1\t1\t1\t7\t1\t600\t100\t80\t20\t95\talone",
        );
        let directions: Vec<WordDirection> = lines.iter().map(|l| l.words[0].direction).collect();
        assert_eq!(directions, vec![Down, Down, Down, Down, Down, Across, Across], "{lines:?}");
        assert!(lines.iter().take(3).all(|l| l.words.iter().all(|w| w.direction == Down)), "{lines:?}");
        // With no longer line to go by, the same short words stay upright.
        let lone = parse_tsv(
            "5\t1\t1\t1\t1\t1\t860\t100\t20\t26\t95\tof
5\t1\t1\t1\t1\t2\t860\t140\t20\t26\t95\tit
5\t1\t1\t1\t2\t1\t780\t100\t20\t28\t95\t12",
        );
        assert!(lone.iter().all(|l| l.words.iter().all(|w| w.direction == Across)), "{lone:?}");
    }

    /// #7254 review: single upright characters in tall thin boxes (a column of 丨) are no turn,
    /// alone or stacked; several characters in one tall box still read as turned.
    #[test]
    fn tsv_keeps_tall_single_cjk_characters_upright() {
        use WordDirection::{Across, Down};
        let column = parse_tsv(
            "5\t1\t1\t1\t1\t1\t100\t100\t8\t40\t95\t丨
5\t1\t1\t1\t1\t2\t100\t160\t8\t40\t95\t丨",
        );
        assert!(column[0].words.iter().all(|w| w.direction == Across), "{column:?}");
        // A lone one beside a turned line of its block stays upright too.
        let block = parse_tsv(
            "5\t1\t1\t1\t1\t1\t900\t100\t20\t80\t95\tALPHA
5\t1\t1\t1\t1\t2\t900\t200\t20\t80\t95\tBRAVO
5\t1\t1\t1\t2\t1\t860\t100\t8\t40\t95\t丨",
        );
        assert_eq!(block[1].words[0].direction, Across, "{block:?}");
        let several = parse_tsv(
            "5\t1\t1\t1\t1\t1\t100\t100\t20\t90\t95\t日本語
5\t1\t1\t1\t1\t2\t100\t200\t20\t90\t95\t日本語",
        );
        assert!(several[0].words.iter().all(|w| w.direction == Down), "{several:?}");
    }

    /// #7254 review: a long word in a box wider than tall stays upright even when its line
    /// (no direction of its own) or block is turned.
    #[test]
    fn tsv_keeps_a_wide_long_word_upright_in_a_turned_block() {
        use WordDirection::{Across, Down};
        let lines = parse_tsv(
            "5\t1\t1\t1\t1\t1\t900\t100\t20\t80\t95\tALPHA
5\t1\t1\t1\t1\t2\t900\t200\t20\t80\t95\tBRAVO
5\t1\t1\t1\t2\t1\t800\t100\t200\t20\t95\tHELLO
5\t1\t1\t1\t2\t2\t890\t140\t20\t24\t95\tok",
        );
        assert_eq!(lines[1].words[0].direction, Across, "{lines:?}");
        assert_eq!(lines[1].words[1].direction, Down, "{lines:?}");
    }

    /// #7254 review: a block with as many lines turned one way as the other says nothing, so a
    /// line that needs the block's direction stays upright.
    #[test]
    fn tsv_keeps_a_word_upright_when_its_block_is_tied_between_turns() {
        let lines = parse_tsv(
            "5\t1\t1\t1\t1\t1\t900\t100\t20\t80\t95\tALPHA
5\t1\t1\t1\t1\t2\t900\t200\t20\t80\t95\tBRAVO
5\t1\t1\t1\t2\t1\t500\t200\t20\t80\t95\tCHARLIE
5\t1\t1\t1\t2\t2\t500\t100\t20\t80\t95\tDELTA
5\t1\t1\t1\t3\t1\t100\t100\t20\t80\t95\tECHO",
        );
        assert_eq!(lines[2].words[0].direction, WordDirection::Across, "{lines:?}");
    }

    /// Conf −1 rows and level ≠ 5 rows are structure, not words; blank text is dropped.
    #[test]
    fn tsv_treats_header_rows_and_blank_text_as_not_words() {
        let tsv = "5\t1\t1\t1\t1\t1\t0\t0\t10\t10\t-1\tskipped\n\
                   4\t1\t1\t1\t1\t0\t0\t0\t10\t10\t95.0\tline row\n\
                   5\t1\t1\t1\t1\t1\t0\t0\t10\t10\t95.0\t   \n\
                   5\t1\t1\t1\t1\t2\t0\t0\t10\t10\t88\tkept";
        let lines = parse_tsv(tsv);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].words.len(), 1);
        assert_eq!(lines[0].words[0].text, "kept");
    }

    /// Garbage rows (short, non-numeric) are skipped; CRLF endings survive; boxes saturate
    /// instead of overflowing.
    #[test]
    fn tsv_skips_garbage_and_never_panics() {
        let lines = parse_tsv("not a tsv row\n\n5\t1\t1\n5\t1\t1\t1\t1\t1\tx\ty\tw\th\tzzz\ttext\r\n");
        assert!(lines.is_empty(), "{lines:?}");
        let big = parse_tsv(&format!("5\t1\t1\t1\t1\t1\t{}\t0\t{}\t10\t50\tbig", u32::MAX, u32::MAX));
        let rect = big[0].words[0].rect;
        assert!(rect[2].is_finite() && rect[3].is_finite(), "no overflow: {rect:?}");
        // A row whose text field is empty yields no words.
        assert!(parse_tsv("5\t1\t1\t1\t1\t1\t1\t1\t2\t2\t50\t\t").is_empty());
    }

    /// Non-finite numbers and negative sizes are not words: a row with NaN/inf coordinates or
    /// a negative width/height never reaches the output (and so never reaches the content
    /// stream). `1e39` overflows f32 to infinity, so it is refused the same way.
    #[test]
    fn tsv_rejects_non_finite_and_negative_geometry() {
        let row = |left: &str, top: &str, w: &str, h: &str, conf: &str| format!("5\t1\t1\t1\t1\t1\t{left}\t{top}\t{w}\t{h}\t{conf}\tword");
        for (why, r) in [
            ("NaN left", row("NaN", "0", "10", "10", "50")),
            ("NaN width", row("0", "0", "NaN", "10", "50")),
            ("NaN height", row("0", "0", "10", "NaN", "50")),
            ("NaN confidence", row("0", "0", "10", "10", "NaN")),
            ("inf left", row("inf", "0", "10", "10", "50")),
            ("inf width", row("0", "0", "inf", "10", "50")),
            ("1e39 width overflows to inf", row("0", "0", "1e39", "10", "50")),
            ("right edge overflows to inf", row("3e38", "0", "3e38", "10", "50")),
            ("bottom edge overflows to inf", row("0", "3e38", "10", "3e38", "50")),
            ("negative width", row("0", "0", "-10", "10", "50")),
            ("negative height", row("0", "0", "10", "-10", "50")),
        ] {
            let lines = parse_tsv(&r);
            assert!(lines.is_empty(), "{why}: {lines:?}");
        }
        // A sane row still parses.
        assert_eq!(parse_tsv(&row("0", "0", "10", "10", "50"))[0].words[0].text, "word");
    }

    /// Sparse text gives every scattered word its own block, so the parser returns a table's
    /// header as one line per word, in block order. Regrouped by geometry, the header is one row
    /// read left to right; a cell of two words stays together with the cells beside it; the two
    /// rows stay apart, the upper first; a word on the header's baseline but far beyond the gap
    /// limit is a row of its own, after the header; a second-row word stacked under a header word
    /// (aligned horizontally, not vertically) does not join the header; a blob of line art read
    /// as a word, four times the header's height and centred on its baseline, is a row of its
    /// own; and the dash of a dimension range, a few pixels tall, stays between its numbers. The
    /// boxes are a 300 dpi scan's, the blocks in an order that is not the rows'.
    #[test]
    fn sparse_rows_are_rebuilt_from_the_word_boxes() {
        let row = |block: u32, word: u32, left: u32, top: u32, w: u32, h: u32, text: &str| {
            format!("5\t1\t{block}\t1\t1\t{word}\t{left}\t{top}\t{w}\t{h}\t90\t{text}\n")
        };
        let tsv = [
            row(5, 1, 588, 423, 94, 32, "R1C1"),
            row(5, 2, 705, 424, 88, 31, "Bolts"),
            row(6, 1, 920, 423, 101, 32, "R1C2"),
            row(6, 2, 1037, 423, 165, 32, "Stainless"),
            row(6, 3, 1218, 424, 84, 31, "bolts"),
            row(6, 4, 1318, 424, 53, 31, "M8"),
            row(7, 1, 1440, 423, 101, 32, "R1C3"),
            row(7, 2, 1556, 425, 66, 30, "250"),
            row(8, 1, 3000, 349, 89, 31, "Total"),
            row(9, 1, 1780, 300, 400, 130, "blob"),
            row(10, 1, 1800, 423, 60, 30, "1.250"),
            row(11, 1, 1872, 437, 14, 4, "-"),
            row(10, 2, 1900, 423, 60, 30, "1.255"),
            row(1, 1, 588, 349, 74, 31, "Item"),
            row(2, 1, 920, 349, 202, 39, "Description"),
            row(3, 1, 1438, 348, 62, 40, "Qty"),
            row(4, 1, 1678, 349, 89, 31, "Price"),
        ]
        .concat();
        let parsed = parse_tsv(&tsv);
        assert_eq!(parsed.len(), 12, "one line per block (block 10 is split by block 11) before regrouping: {parsed:?}");
        let rows = group_into_rows(parsed);
        let texts: Vec<String> = rows.iter().map(Line::text).collect();
        assert_eq!(texts, ["Item Description Qty Price", "blob", "Total", "R1C1 Bolts R1C2 Stainless bolts M8 R1C3 250 1.250 - 1.255"], "{rows:?}");
        // The default layout is left as Tesseract grouped it: the parser alone does not regroup.
        assert_eq!(parse_tsv(&tsv).len(), 12);
    }

    /// A mark ending a row is measured by the text it ends, not by its own few pixels: the dash
    /// in `A - B` must not shrink the row's reach, so a next word that would join the row without
    /// the dash joins it with the dash too (the rows read as one line either way); and a mark that
    /// starts a row (a leader fragment before a dimension) is measured by the word that follows,
    /// so it joins the word even when the gap is many times the mark's own height. The boxes are
    /// the ones a review raised, in psm 11 style: one block per word.
    #[test]
    fn a_short_mark_does_not_close_its_row_early() {
        let row =
            |block: u32, left: u32, top: u32, w: u32, h: u32, text: &str| format!("5\t1\t{block}\t1\t1\t1\t{left}\t{top}\t{w}\t{h}\t90\t{text}\n");
        let a = row(1, 0, 0, 40, 30, "A");
        let dash = row(2, 50, 13, 10, 4, "-");
        let b = row(3, 260, 0, 40, 30, "B");
        let without_dash = group_into_rows(parse_tsv(&[a.clone(), b.clone()].concat()));
        assert_eq!(without_dash.iter().map(Line::text).collect::<Vec<_>>(), ["A B"], "{without_dash:?}");
        let with_dash = group_into_rows(parse_tsv(&[a, dash, b].concat()));
        assert_eq!(with_dash.iter().map(Line::text).collect::<Vec<_>>(), ["A - B"], "{with_dash:?}");
        // A lone mark: nothing of its own to measure by, so the word after it sets the scale.
        let leader = [row(1, 0, 13, 10, 4, "-"), row(2, 200, 0, 60, 30, "12.28in")].concat();
        let rows = group_into_rows(parse_tsv(&leader));
        assert_eq!(rows.iter().map(Line::text).collect::<Vec<_>>(), ["- 12.28in"], "{rows:?}");
    }

    /// Rows on one baseline read left to right, but the baseline is the run's first row's: three
    /// rows each a little lower than the one before, every neighbouring pair within the centre
    /// tolerance but the first and last not, do not chain into one run and come back reversed.
    /// Rows within the first row's tolerance still read left to right, and a row beyond it comes
    /// after them. The boxes are the ones a review raised: one block per word, far apart.
    #[test]
    fn baseline_runs_do_not_chain_across_distinct_rows() {
        let row =
            |block: u32, left: u32, top: u32, w: u32, h: u32, text: &str| format!("5\t1\t{block}\t1\t1\t1\t{left}\t{top}\t{w}\t{h}\t90\t{text}\n");
        let tsv = [row(1, 1000, 0, 40, 30, "top"), row(2, 500, 12, 40, 30, "middle"), row(3, 0, 24, 40, 30, "bottom")].concat();
        let rows = group_into_rows(parse_tsv(&tsv));
        let texts: Vec<String> = rows.iter().map(Line::text).collect();
        assert_eq!(rows.len(), 3, "too far apart to join: {rows:?}");
        let position = |t: &str| texts.iter().position(|x| x == t).unwrap();
        assert!(position("top") < position("bottom"), "distinct rows keep top before bottom: {texts:?}");
        assert!(position("middle") < position("bottom"), "{texts:?}");
        // Two rows within the first row's tolerance read left to right whatever their centres.
        let tsv = [row(1, 1000, 0, 40, 30, "right"), row(2, 0, 12, 40, 30, "left")].concat();
        let texts: Vec<String> = group_into_rows(parse_tsv(&tsv)).iter().map(Line::text).collect();
        assert_eq!(texts, ["left", "right"]);
    }

    /// A row joins a baseline run only when it sits within the tolerance of every row already in
    /// the run, not of the first alone: a tall row, a short row a little lower and a tall row lower
    /// still, where both the second and the third are within the first's tolerance but not within
    /// each other's. The first two read left to right as one baseline and the third comes after
    /// them. The boxes are the ones a review raised: one block per word, far apart.
    #[test]
    fn a_row_joins_a_baseline_run_only_if_it_fits_every_row_in_it() {
        let row =
            |block: u32, left: u32, top: u32, w: u32, h: u32, text: &str| format!("5\t1\t{block}\t1\t1\t1\t{left}\t{top}\t{w}\t{h}\t90\t{text}\n");
        let tsv = [row(1, 1000, 0, 40, 40, "A"), row(2, 500, 19, 40, 20, "B"), row(3, 0, 20, 40, 40, "C")].concat();
        let rows = group_into_rows(parse_tsv(&tsv));
        let texts: Vec<String> = rows.iter().map(Line::text).collect();
        assert_eq!(rows.len(), 3, "too far apart to join: {rows:?}");
        let position = |t: &str| texts.iter().position(|x| x == t).unwrap();
        assert!(position("B") < position("A"), "one baseline, left to right: {texts:?}");
        assert!(position("A") < position("C"), "C is not on B's baseline, so it comes after the run: {texts:?}");
    }

    /// A line Tesseract itself assembled is never split by the geometry: a drill note in which a
    /// touching leader line stretched one word's box to 110 px among 41 to 49 px neighbours (the
    /// height rule would tear it out), and a title in which one word's box a rule ran through is
    /// twice the height of the words beside it, stay whole and in Tesseract's order. The regrouping
    /// still joins other blocks to them: a count on the note's baseline after a column gap, and a
    /// word before the title that Tesseract gave a block of its own. The boxes are a 300 dpi scan's
    /// (the torn lines a corpus sweep found), the words changed.
    #[test]
    fn a_line_tesseract_assembled_stays_whole() {
        let row = |block: u32, line: u32, word: u32, left: u32, top: u32, w: u32, h: u32, text: &str| {
            format!("5\t1\t{block}\t1\t{line}\t{word}\t{left}\t{top}\t{w}\t{h}\t90\t{text}\n")
        };
        let note = [
            row(1, 1, 1, 100, 1001, 90, 49, "1/2"),
            row(1, 1, 2, 205, 940, 100, 110, "FLAT"),
            row(1, 1, 3, 320, 1009, 170, 41, "BOTTOM"),
            row(1, 1, 4, 505, 1009, 120, 41, "DRILL"),
            row(1, 1, 5, 640, 1001, 30, 49, "X"),
            row(1, 1, 6, 685, 1001, 70, 49, "3/4"),
            row(1, 1, 7, 770, 1009, 110, 41, "DEEP"),
            row(2, 1, 1, 1180, 1009, 60, 41, "2X"),
            row(3, 1, 1, 320, 1100, 300, 41, "FROM FAR SIDE"),
        ]
        .concat();
        let parsed = parse_tsv(&note);
        assert_eq!(parsed.len(), 3, "{parsed:?}");
        let texts: Vec<String> = group_into_rows(parsed).iter().map(Line::text).collect();
        assert_eq!(texts, ["1/2 FLAT BOTTOM DRILL X 3/4 DEEP 2X", "FROM FAR SIDE"]);
        let title = [
            row(5, 1, 1, 180, 400, 220, 133, "LINDER"),
            row(5, 1, 2, 420, 440, 110, 65, "ROD"),
            row(5, 1, 3, 550, 440, 300, 65, "EXTENSION"),
            row(4, 1, 1, 100, 440, 60, 65, "CY"),
        ]
        .concat();
        let texts: Vec<String> = group_into_rows(parse_tsv(&title)).iter().map(Line::text).collect();
        assert_eq!(texts, ["CY LINDER ROD EXTENSION"]);
        // A column header slanting across a skewed scan, in three of Tesseract's lines: measured at
        // its middle word, the first line's centre lies 24 px above where the second line meets it
        // (more than half a 40 px height), and the header would break there; measured at its end,
        // the header is one row. One box in the first and one in the third is stretched by the rule
        // under the header.
        let header = [
            row(1, 1, 1, 921, 485, 27, 41, "2"),
            row(1, 1, 2, 992, 489, 137, 46, "Dim3"),
            row(1, 1, 3, 1176, 500, 139, 46, "Dim"),
            row(1, 1, 4, 1291, 496, 28, 65, "4"),
            row(1, 1, 5, 1359, 510, 138, 47, "Dim5"),
            row(2, 1, 1, 1544, 520, 93, 44, "Dim"),
            row(2, 1, 2, 1655, 527, 27, 40, "6"),
            row(3, 1, 1, 1763, 532, 57, 43, "Dim"),
            row(3, 1, 2, 1839, 535, 26, 41, "7"),
            row(3, 1, 3, 1911, 506, 93, 79, "Dim"),
            row(3, 1, 4, 2020, 545, 28, 42, "8"),
        ]
        .concat();
        let texts: Vec<String> = group_into_rows(parse_tsv(&header)).iter().map(Line::text).collect();
        assert_eq!(texts, ["2 Dim3 Dim 4 Dim5 Dim 6 Dim 7 Dim 8"]);
    }

    /// A piece that joins a row inside its span (a word Tesseract read apart, under a line it had
    /// already assembled) does not move the row's end: the next piece is still measured against
    /// the piece that reaches furthest right, so what follows the row is the same with or without
    /// the interior piece. A piece that extends the row becomes its end. The boxes are the ones a
    /// review raised: an intact line `A B` across 0..180 centred at 18, a lone `C` inside it at
    /// 60..80 centred at 13, then `D` at 190 centred at 27, 9 px from B's centre and 14 from C's,
    /// against a tolerance of 10 for 20 px words.
    #[test]
    fn an_interior_piece_does_not_move_the_row_s_end() {
        let row = |block: u32, word: u32, left: u32, top: u32, w: u32, h: u32, text: &str| {
            format!("5\t1\t{block}\t1\t1\t{word}\t{left}\t{top}\t{w}\t{h}\t90\t{text}\n")
        };
        let ab = [row(1, 1, 0, 8, 80, 20, "A"), row(1, 2, 100, 8, 80, 20, "B")].concat();
        let d = row(3, 1, 190, 17, 40, 20, "D");
        let texts = |tsv: &str| group_into_rows(parse_tsv(tsv)).iter().map(Line::text).collect::<Vec<_>>();
        assert_eq!(texts(&[ab.clone(), d.clone()].concat()), ["A B D"]);
        let inside = row(2, 1, 60, 3, 20, 20, "C");
        assert_eq!(texts(&[ab.clone(), inside, d].concat()), ["A B C D"]);
        // The same C past B's right edge extends the row and is its end: D is 14 px from it.
        let beyond = row(2, 1, 185, 3, 20, 20, "C");
        assert_eq!(texts(&[ab, beyond, row(3, 1, 215, 17, 40, 20, "D")].concat()), ["A B C", "D"]);
    }

    /// The end a row keeps as pieces join is the end a scan of its pieces finds, after every
    /// join: the piece reaching furthest right, the earlier one on a tie, and the furthest-right
    /// text piece for a mark at the end. The sequence covers a tie, a piece inside the span, a
    /// short mark past the text (measured by the text), a taller mark (a mark still) and a text
    /// piece past both; a second row is marks only.
    #[test]
    fn a_row_s_kept_end_is_the_end_a_scan_of_its_pieces_finds() {
        let piece = |text: &str, rect: [f32; 4]| Piece::new(Line { words: vec![Word::new(text, rect, "tesseract")] });
        fn furthest<'a>(it: impl Iterator<Item = (usize, &'a Piece)>) -> Option<usize> {
            it.reduce(|a, b| if b.1.right > a.1.right { b } else { a }).map(|(i, _)| i)
        }
        let scan = |pieces: &[Piece]| {
            let end = furthest(pieces.iter().enumerate()).unwrap();
            let text = furthest(pieces.iter().enumerate().filter(|(_, p)| !p.is_mark));
            let end_of = |p: &Piece| (p.height, p.end);
            let (anchor, is_mark) = match (pieces[end].is_mark, text.map(|i| &pieces[i])) {
                (false, _) => (end_of(&pieces[end]), false),
                (true, Some(t)) if pieces[end].height < t.height => (end_of(t), false),
                _ => (end_of(&pieces[end]), true),
            };
            (end, text, pieces[end].right, anchor, is_mark)
        };
        let check = |row: &Row| {
            let (end, text, right, (height, centre), is_mark) = scan(&row.pieces);
            assert_eq!((row.rightmost, row.rightmost_text), (end, text), "{} pieces", row.pieces.len());
            let kept = row.end().unwrap();
            assert_eq!((kept.right, kept.anchor.height, kept.anchor.centre, kept.is_mark), (right, height, centre, is_mark));
        };
        let mut row = Row::new(piece("A", [0.0, 0.0, 80.0, 20.0]));
        check(&row);
        for p in [
            piece("B", [40.0, 0.0, 80.0, 20.0]),   // ties with A: A stays the end
            piece("C", [50.0, 2.0, 70.0, 22.0]),   // inside the span
            piece("-", [90.0, 8.0, 100.0, 12.0]),  // a short mark past the text: measured by A
            piece("F", [30.0, 1.0, 85.0, 21.0]),   // text inside the span past A: the dash's measure now
            piece(".", [95.0, 0.0, 130.0, 40.0]),  // a mark taller than the text: a mark still
            piece("D", [140.0, 1.0, 180.0, 21.0]), // text past both
            piece("E", [150.0, 1.0, 180.0, 21.0]), // ties with D
        ] {
            row.push(p);
            check(&row);
        }
        let mut marks = Row::new(piece("-", [0.0, 8.0, 10.0, 12.0]));
        check(&marks);
        marks.push(piece("-", [12.0, 8.0, 22.0, 12.0]));
        check(&marks);
        assert!(marks.end().unwrap().is_mark, "a row of marks ends in a mark");
    }

    /// A piece's ends are its leftmost and rightmost eligible words by position, whatever order
    /// Tesseract wrote them in: a right-to-left line comes with its words right to left, and
    /// taking the first and last words for the ends would measure the piece at the wrong edges.
    /// On a slanted row (one word's centre 15 px above the next's) a piece to the right of such a
    /// line joins it when measured at its right end and would be refused when measured at its
    /// left; the words stay in Tesseract's order. Two words stacked at one edge are measured by
    /// the upper one in either order, where the first or last of the tie would give a measure
    /// that depends on the order. The boxes are the ones two reviews raised.
    #[test]
    fn a_piece_s_ends_are_its_outer_words_whatever_their_order() {
        let word = |text: &str, rect: [f32; 4]| Word::new(text, rect, "tesseract");
        let right_to_left = Piece::new(Line { words: vec![word("B", [50.0, 25.0, 90.0, 45.0]), word("A", [0.0, 10.0, 40.0, 30.0])] });
        let left_to_right = Piece::new(Line { words: vec![word("A", [0.0, 10.0, 40.0, 30.0]), word("B", [50.0, 25.0, 90.0, 45.0])] });
        assert_eq!((right_to_left.start, right_to_left.end), (20.0, 35.0), "A's centre, then B's");
        assert_eq!((left_to_right.start, left_to_right.end), (20.0, 35.0));
        let ends = |a: Word, b: Word| {
            let pair = format!("{:?} and {:?}", a.rect, b.rect);
            let one = Piece::new(Line { words: vec![a.clone(), b.clone()] });
            let other = Piece::new(Line { words: vec![b, a] });
            assert_eq!((one.start, one.end), (other.start, other.end), "the order must not tell: {pair}");
            (one.start, one.end)
        };
        // X above Y, sharing the right edge: the end is X's centre either way (the last of the tie
        // would be Y's in one order).
        assert_eq!(ends(word("X", [0.0, 0.0, 100.0, 20.0]), word("Y", [60.0, 20.0, 100.0, 40.0])), (10.0, 10.0));
        // Sharing the left edge: the start is the upper word's (the first of the tie would be Y's in
        // one order).
        assert_eq!(ends(word("X", [0.0, 0.0, 40.0, 20.0]), word("Y", [0.0, 20.0, 100.0, 40.0])), (10.0, 30.0));
        let row = |block: u32, word: u32, left: u32, top: u32, w: u32, h: u32, text: &str| {
            format!("5\t1\t{block}\t1\t1\t{word}\t{left}\t{top}\t{w}\t{h}\t90\t{text}\n")
        };
        let line = [row(1, 1, 50, 25, 40, 20, "B"), row(1, 2, 0, 10, 40, 20, "A")].concat();
        let next = row(2, 1, 100, 29, 40, 20, "C");
        let rows = group_into_rows(parse_tsv(&[line, next].concat()));
        assert_eq!(rows.iter().map(Line::text).collect::<Vec<_>>(), ["B A C"], "C is 4 px from B's centre, 19 from A's: {rows:?}");
    }

    /// A mark joining a row must not change where the row stands against its neighbours: two
    /// 20 px words too far apart to join but 8 px apart in centre, within the tolerance, read
    /// left to right as one baseline, with or without a 4 px dash on the left word's row. The
    /// dash counted in the row's height would cut it from 20 px to 12, the tolerance from 10 px
    /// to 6, and the right word, higher by those 8 px, would read first. The boxes are the ones a
    /// review raised.
    #[test]
    fn a_short_dash_does_not_change_the_order_of_two_text_rows() {
        let row =
            |block: u32, left: u32, top: u32, w: u32, h: u32, text: &str| format!("5\t1\t{block}\t1\t1\t1\t{left}\t{top}\t{w}\t{h}\t90\t{text}\n");
        let a = row(1, 0, 10, 40, 20, "A");
        let b = row(2, 500, 2, 40, 20, "B");
        let dash = row(3, 50, 18, 10, 4, "-");
        let without_dash = group_into_rows(parse_tsv(&[a.clone(), b.clone()].concat()));
        assert_eq!(without_dash.iter().map(Line::text).collect::<Vec<_>>(), ["A", "B"], "{without_dash:?}");
        let with_dash = group_into_rows(parse_tsv(&[a, dash, b].concat()));
        assert_eq!(with_dash.iter().map(Line::text).collect::<Vec<_>>(), ["A -", "B"], "{with_dash:?}");
    }

    /// A reading longer than the word cap is truncated at [`MAX_WORDS`] (a known limit, not an
    /// error): the words before the cap are kept, the rest is dropped.
    #[test]
    fn tsv_truncates_readings_past_the_word_cap() {
        let mut tsv = String::new();
        for i in 0..MAX_WORDS + 5 {
            tsv.push_str(&format!("5\t1\t1\t1\t1\t{}\t{}\t10\t40\t12\t96.5\tw{i}\n", i % 7 + 1, i % 500));
        }
        let lines = parse_tsv(&tsv);
        let count: usize = lines.iter().map(|l| l.words.len()).sum();
        assert_eq!(count, MAX_WORDS, "truncated at the cap");
        assert_eq!(lines.last().and_then(|l| l.words.last()).map(|w| w.text.as_str()), Some(&*format!("w{}", MAX_WORDS - 1)));
    }

    #[test]
    fn language_table_maps_and_falls_back() {
        assert_eq!(language_code("en"), "eng");
        assert_eq!(language_code(" EN "), "eng", "trimmed, case-insensitive");
        assert_eq!(language_code("de"), "deu");
        assert_eq!(language_code("ZH"), "chi_sim");
        assert_eq!(language_code("ja"), "jpn");
        assert_eq!(language_code("ko"), "kor");
        assert_eq!(language_code("nl"), "nld");
        assert_eq!(language_code("klingon"), "eng", "unknown → eng");
        assert_eq!(language_code(""), "eng");
        // The security property: whatever the settings say, only allow-listed codes reach a
        // process.
        for code in ["en", "de", "fr", "es", "it", "pt", "ru", "zh", "ja", "ko", "ar", "nl", "klingon", "", " eng ", "EN/;rm"] {
            let mapped = language_code(code);
            assert!(LANGUAGE_CODES.iter().any(|(_, v)| *v == mapped), "{code:?} → {mapped:?} is not allow-listed");
        }
    }

    #[test]
    fn a_language_set_maps_every_code_and_refuses_an_unknown_one() {
        assert_eq!(language_arg("en+fr").unwrap(), "eng+fra");
        assert_eq!(language_arg(" ZH + en + zh ").unwrap(), "chi_sim+eng", "trimmed, case-insensitive, once each");
        // One code keeps the single-language fallback; in a set an unknown code is an error,
        // never a reading without it.
        assert_eq!(language_arg("klingon").unwrap(), "eng");
        assert!(language_arg("en+klingon").unwrap_err().to_string().contains("klingon"));
        assert!(language_arg("en+;rm").is_err());
        let all = LANGUAGE_CODES.iter().map(|(k, _)| *k).collect::<Vec<_>>().join("+");
        assert!(language_arg(&all).is_err(), "more languages than one reading combines");
    }

    #[test]
    fn a_set_is_short_of_every_pack_the_program_lacks() {
        let installed = |codes: &[&str]| codes.iter().map(|c| ((*c).to_string(), (*c).to_string())).collect::<Vec<_>>();
        assert!(missing_packs("eng+fra", &installed(&["eng", "fra", "osd"])).is_empty());
        assert_eq!(missing_packs("eng+fra+deu", &installed(&["eng"])), ["fra", "deu"]);
        assert_eq!(missing_packs("eng+fra", &[]).len(), 2, "a program that reported nothing has no pack");
    }

    /// `languages()` may report settings codes (`en`) rather than pack names (`eng`); a pack
    /// is installed either way, and an unmapped code never stands in for a pack.
    #[test]
    fn a_set_is_checked_against_settings_codes_too() {
        let installed = |codes: &[&str]| codes.iter().map(|c| ((*c).to_string(), (*c).to_string())).collect::<Vec<_>>();
        assert!(missing_packs("eng+fra", &installed(&["en", "fr"])).is_empty());
        assert!(missing_packs("chi_sim+eng", &installed(&["zh", "eng"])).is_empty(), "the two forms mix");
        assert_eq!(missing_packs("eng+deu", &installed(&["en", "osd", "klingon"])), ["deu"]);
    }

    #[test]
    fn list_langs_come_from_stderr_when_stdout_has_none() {
        let listing = "List of available languages in \"/usr/share/tessdata/\" (2):\neng\nosd\n";
        assert_eq!(list_langs_from(listing, ""), ["eng", "osd"]);
        assert_eq!(list_langs_from("", listing), ["eng", "osd"], "3.x prints the list on stderr");
        assert_eq!(list_langs_from("", "Error opening data file\n"), Vec::<String>::new(), "a warning is not a language");
        assert_eq!(list_langs_from("eng\n", "deu\n"), ["eng"], "stdout wins when it has the list");
    }

    /// The private temp directory is created owner-only (Unix) and removed on drop.
    #[test]
    fn temp_dir_is_private_and_removed() {
        let dir = TempDir::create().unwrap();
        let path = dir.path.clone();
        assert!(path.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
        }
        drop(dir);
        assert!(!path.exists());
    }

    /// A set `PDFCRAFT_TESSERACT` decides alone: when it is invalid, [`TesseractCli::find`] does
    /// not fall back to a PATH copy (which would run a program the user did not name); the PATH
    /// search only runs when nothing is configured.
    #[test]
    fn an_invalid_configured_program_fails_closed() {
        let Ok(real) = std::env::current_exe() else { return };
        let searched = std::cell::Cell::new(false);
        let on_path = || {
            searched.set(true);
            Some(real.clone())
        };
        assert_eq!(locate(None, on_path), Some(real.clone()), "nothing configured: the PATH search decides");
        assert!(searched.get());
        searched.set(false);
        assert_eq!(locate(Some(real.clone().into_os_string()), on_path), Some(real.clone()), "a valid location is used as is");
        assert!(!searched.get(), "and the PATH is not searched");
        let dir = real.parent().map(Path::to_path_buf).unwrap_or_default().into_os_string();
        for bad in [std::ffi::OsString::from("relative/tesseract"), std::ffi::OsString::from(""), dir, "/no/such/program-0123456789".into()] {
            assert_eq!(locate(Some(bad.clone()), on_path), None, "{bad:?} is invalid, so there is no program");
            assert!(!searched.get(), "{bad:?}: an invalid location never falls back to the PATH");
        }
    }

    #[test]
    fn the_version_comes_from_stdout_or_stderr() {
        assert_eq!(version_line("tesseract 5.4.0\n leptonica-1.84\n", ""), Some("tesseract 5.4.0".into()));
        assert_eq!(version_line("", "\ntesseract 4.0.0\n"), Some("tesseract 4.0.0".into()), "older versions print it on stderr");
        assert_eq!(version_line("  \n", ""), None);
    }

    #[test]
    fn list_langs_output_parses() {
        let out = "List of available languages in \"C:\\Program Files\\Tesseract-OCR\\tessdata/\" (2):\neng\nosd\n";
        assert_eq!(parse_list_langs(out), vec!["eng".to_string(), "osd".to_string()]);
        assert_eq!(parse_list_langs("List of available languages (1):\neng\n"), vec!["eng".to_string()]);
        assert!(parse_list_langs("").is_empty());
    }

    /// The real binary, when it is installed: a run end to end, with words that carry a
    /// confidence and the engine's name (skipped where `tesseract` is missing).
    #[test]
    fn recognize_runs_the_installed_binary() {
        let Some(t) = TesseractCli::find() else {
            eprintln!("skipped: the tesseract program is not installed");
            return;
        };
        assert_eq!(t.id(), "tesseract");
        assert!(t.available());
        // 300 dpi-ish block capitals, black on white.
        let (w, h, rgba) = hello_world_image();
        let image = OcrImage::new(w, h, rgba).unwrap();
        let lines = t.recognize(&image, &RecognizeOptions::default()).unwrap();
        let text: Vec<String> = lines.iter().map(Line::text).collect();
        assert!(text.iter().any(|t| t.to_uppercase().contains("HELL")), "{text:?}");
        let words: Vec<&Word> = lines.iter().flat_map(|l| &l.words).collect();
        assert!(words.iter().all(|w| w.source == "tesseract"));
        assert!(words.iter().all(|w| matches!(w.confidence, Some(c) if (0.0..=100.0).contains(&c))), "{words:?}");
    }

    /// A stand-in for the program in `dir`: it lists `eng` and `fra`, and a reading finds no
    /// words, writes `stderr` and exits normally.
    fn stand_in(dir: &TempDir, stderr: &str) -> TesseractCli {
        let (name, script) = if cfg!(windows) {
            (
                "stand-in.cmd",
                format!(
                    "@echo off\r\nif \"%~1\"==\"--list-langs\" goto langs\r\necho \"{stderr}\" 1>&2\r\nexit /b 0\r\n:langs\r\necho eng\r\necho fra\r\n"
                ),
            )
        } else {
            ("stand-in", format!("#!/bin/sh\nif [ \"$1\" = --list-langs ]; then echo eng; echo fra; else echo \"{stderr}\" >&2; fi\n"))
        };
        let path = dir.path.join(name);
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        make_executable(&path);
        TesseractCli::new(path)
    }

    fn read_with(t: &TesseractCli, language: &str) -> Result<Vec<Line>, OcrError> {
        let image = OcrImage::new(2, 2, vec![255; 16]).unwrap();
        t.recognize(&image, &RecognizeOptions { language: language.into(), ..Default::default() })
    }

    #[test]
    fn a_pack_installed_after_the_list_was_read_is_found() {
        let dir = TempDir::create().unwrap();
        let t = stand_in(&dir, "");
        *t.langs.lock().unwrap() = vec![("eng".into(), "English".into())];
        t.probed.store(1, Ordering::Relaxed);
        let read = read_with(&t, "en+fr");
        assert!(read.is_ok(), "{read:?}");
        assert!(read_with(&t, "en+de").unwrap_err().to_string().contains("deu"), "still missing");
    }

    #[test]
    fn a_reading_without_a_listed_pack_that_did_not_load_is_refused() {
        let dir = TempDir::create().unwrap();
        let err = read_with(&stand_in(&dir, "Failed loading language 'fra'"), "en+fr").unwrap_err().to_string();
        assert!(err.contains("fra") && !err.contains("eng"), "{err}");
        assert!(read_with(&stand_in(&dir, "Failed loading language 'fra_vert'"), "en+fr").is_ok(), "a pack not asked for");
    }

    /// A smoke test: the installed binary accepts the sparse-text arguments and the page still
    /// reads. It cannot tell the modes apart (one line of text reads the same either way); the
    /// difference is measured on drawings, not asserted here. Skipped where `tesseract` is missing.
    #[test]
    fn sparse_text_reaches_the_installed_binary() {
        let Some(t) = TesseractCli::find() else {
            eprintln!("skipped: the tesseract program is not installed");
            return;
        };
        let (w, h, rgba) = hello_world_image();
        let image = OcrImage::new(w, h, rgba).unwrap();
        let sparse = RecognizeOptions { sparse_text: true, ..Default::default() };
        let text: Vec<String> = t.recognize(&image, &sparse).unwrap().iter().map(Line::text).collect();
        assert!(text.iter().any(|t| t.to_uppercase().contains("HELL")), "{text:?}");
    }

    /// `available`/`languages` come from `--list-langs` (skipped without the binary).
    #[test]
    fn languages_come_from_list_langs() {
        let Some(t) = TesseractCli::find() else {
            eprintln!("skipped: the tesseract program is not installed");
            return;
        };
        let langs = t.languages();
        assert!(!langs.is_empty());
        assert!(langs.iter().all(|(c, n)| !c.is_empty() && !n.is_empty()), "{langs:?}");
    }

    #[cfg(unix)]
    #[test]
    fn recognize_refuses_a_truncated_reading() {
        let dir = TempDir::create().unwrap();
        let script = dir.path.join("synthetic-recognizer");
        let mut tsv = String::new();
        for i in 0..=MAX_WORDS {
            use std::fmt::Write as _;
            writeln!(tsv, "5\t1\t1\t1\t1\t{i}\t0\t0\t1\t1\t95\tword{i}").unwrap();
        }
        let exact = tsv.lines().take(MAX_WORDS).collect::<Vec<_>>().join("\n");
        std::fs::write(dir.path.join("reading.tsv"), tsv).unwrap();
        std::fs::write(&script, "#!/bin/sh\ncat \"$(dirname \"$0\")/reading.tsv\"\n").unwrap();
        make_executable(&script);
        let recognizer = TesseractCli::new(script);
        let result = recognizer.recognize(&blot(8, 8, 0, 0, 4, 4), &RecognizeOptions::default());
        let status = result.as_ref().map(|lines| lines.iter().map(|line| line.words.len()).sum::<usize>()).map_err(ToString::to_string);
        assert!(
            matches!(result, Err(OcrError::Recognize(ref reason)) if reason.contains("word limit")),
            "a capped reading must be reported, never accepted as complete: {status:?}"
        );
        std::fs::write(dir.path.join("reading.tsv"), exact).unwrap();
        let complete = recognizer.recognize(&blot(8, 8, 0, 0, 4, 4), &RecognizeOptions::default()).unwrap();
        assert_eq!(complete.iter().map(|line| line.words.len()).sum::<usize>(), MAX_WORDS);
    }

    /// A hung binary is killed at the timeout and reported (Unix: a fake `tesseract` script;
    /// this test needs a real process, so it is off the web and off Windows).
    #[cfg(unix)]
    #[test]
    fn a_hung_program_is_killed_at_the_timeout() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-ocr-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("tesseract-hang");
        std::fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
        make_executable(&script);
        let mut t = TesseractCli::new(script);
        t.timeout = Duration::from_millis(500);
        let started = Instant::now();
        let r = t.recognize(&blot(8, 8, 0, 0, 4, 4), &RecognizeOptions::default());
        assert!(matches!(r, Err(OcrError::Timeout(_))), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(10), "killed, not waited out");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Output past the cap kills the run EARLY, while the child is still writing (Unix only,
    /// same fake-script trick): the script floods far past the cap and would sleep for 30 s
    /// after; a cap checked only after the exit would come back as a timeout instead.
    #[cfg(unix)]
    #[test]
    fn flooding_output_is_capped_and_killed_early() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-ocr-test-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("tesseract-flood");
        std::fs::write(&script, "#!/bin/sh\nhead -c 100000000 /dev/zero | tr '\\0' 'x'\nsleep 30\n").unwrap();
        make_executable(&script);
        let mut t = TesseractCli::new(script);
        t.max_output = 1024;
        t.timeout = Duration::from_secs(20);
        let started = Instant::now();
        let r = t.recognize(&blot(8, 8, 0, 0, 4, 4), &RecognizeOptions::default());
        assert!(matches!(r, Err(OcrError::OutputTooLarge(_))), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(10), "killed early, at {:?}", started.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An stderr flood does not block the child, so it does not cause a false timeout (Unix
    /// only): the script writes megabytes of stderr — far more than a pipe would swallow —
    /// then exits successfully with a small output, which must come back as a reading.
    #[cfg(unix)]
    #[test]
    fn an_stderr_flood_does_not_cause_a_false_timeout() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-ocr-test-err-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("tesseract-err-flood");
        // (below MAX_STDERR, past which the child is stopped: `an_stderr_flood_is_killed_while_the_child_runs`)
        std::fs::write(&script, "#!/bin/sh\nhead -c 200000 /dev/zero | tr '\\0' 'e' >&2\necho flooded away\n").unwrap();
        make_executable(&script);
        let mut t = TesseractCli::new(script);
        t.timeout = Duration::from_secs(10);
        let r = t.recognize(&blot(8, 8, 0, 0, 4, 4), &RecognizeOptions::default());
        assert!(r.is_ok(), "stderr flood must not fail the run: {r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The child runs with a minimal environment (its data prefix, the PATH, the Windows
    /// system root, and a temp dir), never the caller's whole environ. This is checked with a
    /// script that prints its own environ as the "TSV" (Unix only).
    #[cfg(unix)]
    #[test]
    fn the_child_gets_a_minimal_environment() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-ocr-test-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("tesseract-env");
        std::fs::write(&script, "#!/bin/sh\nenv | grep -v '^_='\n").unwrap();
        make_executable(&script);
        let t = TesseractCli::new(script);
        let png = encode_png(&blot(8, 8, 0, 0, 4, 4)).unwrap();
        std::fs::write(dir.join("page.png"), png).unwrap();
        let png_arg = dir.join("page.png").to_string_lossy().into_owned();
        let (tsv, _) = t.run_capture(&[png_arg.as_str(), "stdout", "-l", "eng", "tsv"], t.timeout, t.max_output).unwrap();
        for (why, name) in [("the child's temp dir", "TMP="), ("temp", "TEMP="), ("lookup path", "PATH=")] {
            assert!(tsv.contains(name), "{why} must be passed: {tsv}");
        }
        // cargo always sets CARGO_* for the test process; env_clear must drop them.
        assert!(!tsv.contains("CARGO_"), "the caller's environment must not leak: {tsv}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The program starts without a console window (Windows): the app has no console, so a
    /// console program that isn't told otherwise gets a window of its own, which flashes up on
    /// every OCR run. PowerShell stands in for tesseract and reports, through the same output file
    /// a reading comes back in, its console's window and the processes attached to that console.
    /// Both are checked, because a program started without the flag by a process that has a
    /// console shares it instead, and that console may itself have no window.
    #[cfg(windows)]
    #[test]
    fn the_program_starts_without_a_console_window() {
        const PROBE: &str = r#"Add-Type -Namespace PdfCraftOcrProbe -Name Console -MemberDefinition '[DllImport("kernel32.dll")] public static extern System.IntPtr GetConsoleWindow(); [DllImport("kernel32.dll")] public static extern uint GetConsoleProcessList(uint[] ids, uint count);'
$ids = New-Object uint32[] 256
$n = [PdfCraftOcrProbe.Console]::GetConsoleProcessList($ids, 256)
"$([PdfCraftOcrProbe.Console]::GetConsoleWindow()) $($ids[0..($n-1)] -join ',')""#;
        let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let t = TesseractCli::new(root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
        let (text, _) = t.run_capture(&["-NoProfile", "-NonInteractive", "-Command", PROBE], t.timeout, t.max_output).unwrap();
        let (window, attached) = text.trim().split_once(' ').unwrap();
        assert_eq!(window, "0", "the program has a console window: {text}");
        let attached: Vec<u32> = attached.split(',').map(|id| id.parse().unwrap()).collect();
        assert!(!attached.is_empty() && !attached.contains(&std::process::id()), "the program shares this process's console: {text}");
    }

    #[cfg(unix)]
    fn make_executable(p: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
    }

    /// The temp directory and its contents are gone after a run (private files do not linger).
    #[cfg(unix)]
    #[test]
    fn temp_files_are_deleted_and_private() {
        let dir = TempDir::create().unwrap();
        assert!(dir.path.is_dir());
        std::fs::write(dir.path.join("x"), b"secret").unwrap();
        let p = dir.path.clone();
        drop(dir);
        assert!(!p.exists(), "the temp directory is deleted after use");
    }

    /// A configured program location is only usable as an absolute path to an existing,
    /// executable file: a relative path, a missing file and a directory are unavailable (and
    /// [`TesseractCli::at`] refuses them without spawning anything).
    #[test]
    fn a_configured_program_must_be_an_absolute_executable_file() {
        assert!(!program_is_executable(Path::new(".")), "relative");
        assert!(!program_is_executable(Path::new("definitely/missing/tesseract")), "missing");
        let temp = std::env::temp_dir();
        assert!(!program_is_executable(&temp), "a directory is not a program");
        let file = temp.join(format!("pdfcraft-ocr-not-a-program-{}", std::process::id()));
        std::fs::write(&file, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644));
            assert!(!program_is_executable(&file), "a file without executable bits is not a program");
        }
        #[cfg(not(unix))]
        assert!(program_is_executable(&file), "an existing file is usable on this platform");
        let _ = std::fs::remove_file(&file);
        // `at` validates before any process starts, so these are None and not panics.
        assert!(TesseractCli::at(PathBuf::from(".")).is_none());
        assert!(TesseractCli::at(temp).is_none());
        assert!(TesseractCli::at(PathBuf::from("definitely/missing/tesseract")).is_none());
    }

    /// The PATH search resolves through absolute entries only and skips relative ones: a
    /// relative PATH entry would resolve against the caller's working directory.
    #[test]
    fn path_search_skips_relative_entries() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-ocr-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join(program_file_names()[0]);
        std::fs::write(&program, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755));
        }
        let found = path_search_in([PathBuf::from("relative/dir"), PathBuf::from("definitely/missing"), dir.clone()].into_iter());
        assert_eq!(found.as_deref(), Some(program.as_path()), "the absolute entry with the program wins, relative entries are skipped");
        let none = path_search_in([PathBuf::from("relative/dir")].into_iter());
        assert_eq!(none, None, "only relative entries: nothing is found");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "HELLO" as blocky 5×7 glyphs, 8 pixels per dot with wide tracking, at roughly 300 dpi
    /// scale (each dot ~10 px): big enough for Tesseract's word detector.
    fn hello_world_image() -> (u32, u32, Vec<u8>) {
        const GLYPHS: &[&str] = &[
            "X...X", "X...X", "X...X", "XXXXX", "X...X", "X...X", "X...X", // H
        ];
        // Draw the five glyphs of HELLO with per-letter shapes for E, L, L, O.
        const E: &[&str] = &["XXXXX", "X....", "X....", "XXXX.", "X....", "X....", "XXXXX"];
        const L: &[&str] = &["X....", "X....", "X....", "X....", "X....", "X....", "XXXXX"];
        const O: &[&str] = &[".XXX.", "X...X", "X...X", "X...X", "X...X", "X...X", ".XXX."];
        let letters: [&[&str]; 5] = [GLYPHS, E, L, L, O];
        let (dot, x0, y0, advance) = (8u32, 40u32, 40u32, 7u32 * 8);
        let w = x0 * 2 + advance * 5;
        let h = y0 * 2 + 7 * dot;
        let mut rgba = vec![255u8; (w * h * 4) as usize];
        for (i, rows) in letters.iter().enumerate() {
            for (ry, row) in rows.iter().enumerate() {
                for (rx, b) in row.bytes().enumerate() {
                    if b != b'X' {
                        continue;
                    }
                    for dy in 0..dot {
                        for dx in 0..dot {
                            let x = x0 + i as u32 * advance + rx as u32 * dot + dx;
                            let y = y0 + ry as u32 * dot + dy;
                            let o = ((y * w + x) * 4) as usize;
                            rgba[o..o + 3].copy_from_slice(&[0, 0, 0]);
                        }
                    }
                }
            }
        }
        (w, h, rgba)
    }
}

#[cfg(all(test, unix))]
mod process_tests {
    use super::*;

    /// A stderr flood is killed at the cap while the child still runs, not accepted until it
    /// exits (an endless writer would otherwise run out the whole timeout and fill the disk).
    /// The fixture needs a Unix shell, like the other process fixtures.
    #[test]
    fn a_stderr_flood_is_killed_while_the_child_runs() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-tesseract-flood-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("flood-tesseract");
        std::fs::write(&program, "#!/bin/sh\nwhile true; do echo aaaaaaaaaaaaaaaaaaaaaaaa >&2; done\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&program).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&program, perms).unwrap();
        let t = TesseractCli::new(program);
        let started = std::time::Instant::now();
        let err = t.run_capture(&["--list-langs"], Duration::from_secs(60), 1024 * 1024).unwrap_err();
        assert!(matches!(err, OcrError::OutputTooLarge(_)), "{err}");
        assert!(started.elapsed() < Duration::from_secs(30), "killed at the cap, not at the timeout");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
