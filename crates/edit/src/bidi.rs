//! Right-to-left text in Edit text (Hebrew, Arabic).
//!
//! A content stream draws glyphs left to right, so a producer writes a right-to-left line in
//! *visual* order: `בדיוק` is drawn, and read back from the stream, as `קוידב`. The
//! editor works on *logical* (typing) order instead: [`to_logical`] turns a line read from the
//! page into the order a person types it, and [`to_visual`] turns a line about to be written back
//! into the order it must be drawn in (UAX #9 through `unicode-bidi`).
//!
//! Visual order doesn't always determine one logical order (`abc 12 םולש` is both `abc שלום 12`
//! and `abc 12 שלום`), so [`to_logical`] tries a few readings and keeps the first that draws back
//! exactly as the page did. Lines without right-to-left characters are returned unchanged.
//!
//! Combining marks (Hebrew points, Arabic harakat) stay after their base character in both
//! orders. Brackets drawn in a right-to-left run are mirrored, as UAX #9 L4 mirrors them on
//! display.

use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Rtl,
    Ltr,
    Number,
    Neutral,
}

/// Letters, marks and punctuation of the right-to-left scripts' blocks (digits excepted).
pub(crate) fn is_rtl(c: char) -> bool {
    !is_digit(c) && matches!(u32::from(c), 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFC | 0x1_0800..=0x1_0FFF | 0x1_E800..=0x1_EFFF)
}

/// The Hebrew block and the Hebrew presentation forms.
pub(crate) fn is_hebrew(c: char) -> bool {
    matches!(u32::from(c), 0x0590..=0x05FF | 0xFB1D..=0xFB4F)
}

/// Hebrew points and cantillation marks (niqqud, te'amim): combining, drawn on their letter.
pub(crate) fn is_hebrew_mark(c: char) -> bool {
    matches!(u32::from(c), 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7 | 0xFB1E)
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, '\u{0660}'..='\u{0669}' | '\u{06F0}'..='\u{06F9}')
}

/// Combining marks that ride on the character before them.
pub(crate) fn is_mark(c: char) -> bool {
    is_hebrew_mark(c)
        || matches!(
            u32::from(c),
            0x0300..=0x036F | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x06E7..=0x06E8 | 0x06EA..=0x06ED | 0xFE20..=0xFE2F
        )
}

/// Direction marks, embeddings, overrides and isolates: they steer the reordering and are not drawn.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn mirrored(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        other => other,
    }
}

fn class(c: char) -> Class {
    if is_digit(c) {
        Class::Number
    } else if is_rtl(c) {
        Class::Rtl
    } else if c.is_alphabetic() {
        Class::Ltr
    } else {
        Class::Neutral
    }
}

/// A base character with the combining marks after it.
#[derive(Clone, Debug)]
struct Cluster {
    text: String,
    class: Class,
}

impl Cluster {
    /// The cluster with its base mirrored (marks stay as they are).
    fn mirror(&self) -> Cluster {
        let mut chars = self.text.chars();
        let mut text: String = chars.next().map(mirrored).into_iter().collect();
        text.extend(chars);
        Cluster { text, class: self.class }
    }

    /// The Unicode bidirectional class of the base character.
    fn bidi(&self) -> BidiClass {
        self.text.chars().next().map_or(BidiClass::ON, bidi_class)
    }
}

fn clusters(s: &str) -> Vec<Cluster> {
    let mut out: Vec<Cluster> = Vec::new();
    for c in s.chars() {
        match out.last_mut() {
            Some(last) if is_mark(c) => last.text.push(c),
            _ => out.push(Cluster { text: c.to_string(), class: class(c) }),
        }
    }
    out
}

/// Whether the line reads right to left as a whole: more right-to-left letters than
/// left-to-right ones. Counting (not the first strong character) gives the same answer for a
/// line in either order, so reading a line and writing it back agree on its direction.
pub(crate) fn rtl_base(text: &str) -> bool {
    let (mut r, mut l) = (0usize, 0usize);
    for c in text.chars() {
        match class(c) {
            Class::Rtl if !is_mark(c) => r = r.saturating_add(1),
            Class::Ltr if !is_mark(c) => l = l.saturating_add(1),
            _ => {}
        }
    }
    r > l
}

/// Maximal ranges that start and end with a `member` and hold only members and `bridge`s.
fn runs(cl: &[Cluster], member: impl Fn(&Cluster) -> bool, bridge: impl Fn(&[Cluster], usize) -> bool) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < cl.len() {
        if !cl.get(i).is_some_and(&member) {
            i += 1;
            continue;
        }
        let mut end = i;
        let mut j = i + 1;
        while let Some(c) = cl.get(j) {
            if member(c) {
                end = j;
            } else if !bridge(cl, j) {
                break;
            }
            j += 1;
        }
        out.push(i..end + 1);
        i = end + 1;
    }
    out
}

/// One separator between two digits (`1,000`, `12:30`, `3.5`, `1/2`, `5-6`) keeps a number whole.
fn number_separator(cl: &[Cluster], j: usize) -> bool {
    let digit = |k: Option<usize>| k.and_then(|k| cl.get(k)).is_some_and(|c| c.class == Class::Number);
    cl.get(j).is_some_and(|c| matches!(c.text.as_str(), "." | "," | ":" | "/" | "-" | "+")) && digit(j.checked_sub(1)) && digit(Some(j + 1))
}

fn reverse_mirrored(cl: &mut [Cluster]) {
    cl.reverse();
    for c in cl.iter_mut() {
        *c = c.mirror();
    }
}

/// One reading of `visual` in logical order. `wide` lets runs of the other direction swallow the
/// spaces and numbers between their words; narrow keeps numbers and words apart.
fn reading(visual: &[Cluster], rtl: bool, wide: bool) -> String {
    let mut cl = visual.to_vec();
    let number = |c: &Cluster| c.class == Class::Number;
    if rtl {
        // Everything reads right to left, except left-to-right words and numbers.
        reverse_mirrored(&mut cl);
        let ltr = |c: &Cluster| matches!(c.class, Class::Ltr | Class::Number);
        let bridge =
            |cl: &[Cluster], j: usize| cl.get(j).is_some_and(|c| c.class == Class::Neutral) && (wide || !neutral_between_word_and_number(cl, j));
        for r in runs(&cl, ltr, bridge) {
            if let Some(run) = cl.get_mut(r) {
                reverse_mirrored(run);
            }
        }
    } else {
        // Left to right, except right-to-left stretches; numbers inside those read left to right.
        let rtl_member = |c: &Cluster| c.class == Class::Rtl;
        let bridge = |cl: &[Cluster], j: usize| cl.get(j).is_some_and(|c| c.class == Class::Neutral || (wide && c.class == Class::Number));
        for r in runs(&cl, rtl_member, bridge) {
            if let Some(run) = cl.get_mut(r) {
                reverse_mirrored(run);
                for n in runs(run, number, number_separator) {
                    if let Some(num) = run.get_mut(n) {
                        reverse_mirrored(num);
                    }
                }
            }
        }
    }
    cl.iter().map(|c| c.text.as_str()).collect()
}

/// Whether the neutral at `j` sits between a left-to-right word on one side and a number on the
/// other (UAX #9 resolves such a space to the line's direction, splitting the run).
fn neutral_between_word_and_number(cl: &[Cluster], j: usize) -> bool {
    let strong = |mut k: usize, step: isize| -> Option<Class> {
        loop {
            k = k.checked_add_signed(step)?;
            match cl.get(k)?.class {
                Class::Neutral => continue,
                other => return Some(other),
            }
        }
    };
    matches!((strong(j, -1), strong(j, 1)), (Some(Class::Ltr), Some(Class::Number)) | (Some(Class::Number), Some(Class::Ltr)))
}

/// A reading of a right-to-left line that keeps apart numbers [`reading`] joins: a size
/// (`900 × 2100`) is two numbers, and joined into one run its width and height change places.
/// `rule` says, for the line in reading order, which clusters hold a left-to-right run together.
fn reading_numbers_apart(visual: &[Cluster], rule: fn(&[Cluster]) -> Vec<bool>) -> String {
    let mut cl = visual.to_vec();
    reverse_mirrored(&mut cl);
    let ltr = |c: &Cluster| matches!(c.class, Class::Ltr | Class::Number);
    let bridges = rule(&cl);
    for r in runs(&cl, ltr, |_, j| bridges.get(j) == Some(&true)) {
        if let Some(run) = cl.get_mut(r) {
            reverse_mirrored(run);
        }
    }
    cl.iter().map(|c| c.text.as_str()).collect()
}

/// Each pair of neighbouring clusters that aren't neutral, as their two indices.
fn neighbours(cl: &[Cluster]) -> impl Iterator<Item = (usize, usize)> {
    let solid = cl.iter().enumerate().filter(|(_, c)| c.class != Class::Neutral).map(|(i, _)| i);
    solid.clone().zip(solid.skip(1))
}

/// For a line with left-to-right letters: the runs [`reading`] makes at its widest, cut between
/// two numbers wherever something other than common separators (bidi class CS: `,` `.` `:` `/`, a
/// no-break space) lies between them: the `×` of a size, and equally the spaces of a list or the
/// hyphen of a range. Not beside a left-to-right letter, before, after or between the two: whether
/// `M10 × 50` was typed before or after its neighbours can't be told from where it is drawn, so
/// such numbers stay as [`reading`] has them, as does the rest of the line.
fn bridges_outside_sizes(cl: &[Cluster]) -> Vec<bool> {
    let mut bridges: Vec<bool> = cl.iter().map(|c| c.class == Class::Neutral).collect();
    let number = |k: usize| cl.get(k).is_some_and(|c| c.class == Class::Number);
    let letter_before = nearest_letter(cl.iter());
    let mut letter_after = nearest_letter(cl.iter().rev());
    letter_after.reverse();
    let ltr = |nearest: &[Option<BidiClass>], k: usize| nearest.get(k).copied().flatten() == Some(BidiClass::L);
    for (p, q) in neighbours(cl) {
        // The letter after `p` is the one after `q`, or one between them (a unit sign such as `㎜`).
        let by_ltr_letter = ltr(&letter_before, p) || ltr(&letter_after, p);
        let apart = number(p) && number(q) && !by_ltr_letter && cl.get(p + 1..q).is_some_and(|gap| !gap.iter().all(|c| c.bidi() == BidiClass::CS));
        if apart && let Some(between) = bridges.get_mut(p + 1..q) {
            between.fill(false);
        }
    }
    bridges
}

/// For a line without left-to-right letters: an estimate of the runs UAX #9 makes of its numbers.
/// It works from the drawn order, not the typing order the standard starts from. What lies
/// between two numbers holds them together only as a separator or sign inside a number (W4, W5):
/// one common separator (`1,250.50`, `12:30`, a no-break space) between numbers of one kind, and
/// one plus or hyphen (`5-6`) or any terminators (`900±2`) between European numbers. After an
/// Arabic letter, European digits are Arabic numbers (W2) and `5-6` is drawn `6-5`. Everything
/// else reads in the line's direction (N1, N2).
fn bridges_inside_numbers(cl: &[Cluster]) -> Vec<bool> {
    let letter_before = nearest_letter(cl.iter());
    let number = |k: usize| cl.get(k).is_some_and(|c| c.class == Class::Number);
    let european = |k: usize| cl.get(k).is_some_and(|c| c.bidi() == BidiClass::EN) && letter_before.get(k) != Some(&Some(BidiClass::AL));

    let mut bridges = vec![false; cl.len()];
    for (p, q) in neighbours(cl) {
        let Some(gap) = cl.get(p + 1..q).filter(|_| number(p) && number(q)) else { continue };
        let all = |class: BidiClass| gap.iter().all(|c| c.bidi() == class);
        let kinds = (european(p), european(q));
        let joined = (kinds.0 == kinds.1 && gap.len() == 1 && all(BidiClass::CS))
            || (kinds == (true, true) && (all(BidiClass::ET) || (gap.len() == 1 && all(BidiClass::ES))));
        if joined && let Some(between) = bridges.get_mut(p + 1..q) {
            between.fill(true);
        }
    }
    bridges
}

/// For each cluster, the bidirectional class of the nearest letter walked before it.
fn nearest_letter<'a>(walk: impl Iterator<Item = &'a Cluster>) -> Vec<Option<BidiClass>> {
    let mut seen = None;
    walk.map(|c| {
        let before = seen;
        seen = Some(c.bidi()).filter(|class| matches!(class, BidiClass::L | BidiClass::R | BidiClass::AL)).or(seen);
        before
    })
    .collect()
}

/// A line read from a content stream (drawn left to right), in logical order.
pub fn to_logical(visual: &str) -> String {
    if !visual.chars().any(is_rtl) {
        return visual.to_owned();
    }
    let cl = clusters(visual);
    let rtl = rtl_base(visual);
    let readings = [reading(&cl, rtl, true), reading(&cl, rtl, false)];
    // Readings that draw back exactly as the page did; of those, one whose brackets pair up
    // (`12 (PDF)`, not `PDF) 12)`), else the first. When neither does, on a right-to-left line,
    // one that keeps its numbers apart may. Its brackets must pair up, or it would take lines
    // from the mapping handled below. Drawing back doesn't prove a reading is what was typed,
    // only that it can be.
    let exact: Vec<&String> = readings.iter().filter(|r| to_visual(r) == visual).collect();
    let numbers_apart = || {
        let rule = if cl.iter().any(|c| c.bidi() == BidiClass::L) { bridges_outside_sizes } else { bridges_inside_numbers };
        rtl.then(|| reading_numbers_apart(&cl, rule)).filter(|r| balanced(r) && to_visual(r) == visual)
    };
    let chosen = match exact.iter().find(|r| balanced(r)).or(exact.first()) {
        Some(r) => (*r).clone(),
        None => numbers_apart().unwrap_or_else(|| readings[0].clone()),
    };
    // Some producers (LibreOffice) map a bracket drawn in a right-to-left run to the character it
    // stands for, not the shape drawn, so mirroring it again turns it inside out: `)טיוטה(`.
    let swapped: String = chosen.chars().map(mirrored).collect();
    if !balanced(&chosen) && balanced(&swapped) { swapped } else { chosen }
}

/// Whether every closing bracket closes an open one.
fn balanced(text: &str) -> bool {
    let mut open: Vec<char> = Vec::new();
    for c in text.chars() {
        match c {
            '(' | '[' | '{' => open.push(c),
            ')' | ']' | '}' if open.pop() != Some(mirrored(c)) => return false,
            _ => {}
        }
    }
    open.is_empty()
}

/// A line in logical order, in the order it must be drawn (left to right), without the bidi
/// controls fonts can't draw.
pub fn to_visual(logical: &str) -> String {
    let text: String = logical.chars().filter(|c| !is_bidi_control(*c)).collect();
    if !text.chars().any(is_rtl) {
        return text;
    }
    let level = if rtl_base(&text) { Level::rtl() } else { Level::ltr() };
    let info = BidiInfo::new(&text, Some(level));
    let mut out = String::with_capacity(text.len());
    for para in &info.paragraphs {
        let (levels, runs) = info.visual_runs(para, para.range.clone());
        for run in runs {
            let rtl = levels.get(run.start).is_some_and(|l| l.is_rtl());
            // Runs lie on character boundaries; a missing slice is skipped, never a panic.
            let Some(piece) = text.get(run) else { continue };
            if rtl {
                for c in clusters(piece).iter().rev() {
                    out.push_str(&c.mirror().text);
                }
            } else {
                out.push_str(piece);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a producer writes into the content stream for `logical`.
    fn drawn(logical: &str) -> String {
        to_visual(logical)
    }

    #[test]
    fn the_reported_word_reads_back_in_typing_order() {
        // The report: Edit text showed "בדיוק" (exactly) reversed.
        assert_eq!(drawn("בדיוק"), "קוידב");
        assert_eq!(to_logical("קוידב"), "בדיוק");
    }

    #[test]
    fn hebrew_sentences_numbers_latin_and_brackets_round_trip() {
        for logical in [
            "שלום עולם",
            "עמוד 12 מתוך 40",
            "מחיר: 1,250.50 ₪",
            "השעה 12:30",
            "קובץ PDF חדש",
            "שלום (עולם)",
            "ראו [1] ו-[2]",
            "גרסה 2.0 של PdfCraft נוסחה",
            "hello שלום עולם world",
            "abc שלום def",
            "שלום abc def עולם",
            "Report: דוח שנתי 2026",
            "שלום עולם, עמוד 12 (PDF)",
            "פרק 3 (מבוא)",
            "שָׁלוֹם עוֹלָם",
            "مرحبا بالعالم",
        ] {
            let visual = drawn(logical);
            assert_ne!(visual, logical, "{logical:?} should be reordered");
            assert_eq!(to_visual(&to_logical(&visual)), visual, "{logical:?} drawn as {visual:?}");
            assert_eq!(to_logical(&visual), logical, "{logical:?} drawn as {visual:?}");
        }
    }

    #[test]
    fn numbers_on_a_right_to_left_line_keep_their_typed_order() {
        for logical in [
            // A door's size: read back as "2100 × 900", its width and height change places.
            "مقاس 900 × 2100 مم",
            "بند (3) 900 × 2100 مم",
            // After an Arabic letter a hyphen doesn't join two numbers.
            "من 1.5-2.5 متر",
            // After a Hebrew one a range, a tolerance and a thousands separator each stay one
            // number, and a size stays two. (The Arabic-Indic range is what the reading in use
            // before gets wrong on these lines.)
            "מידות ١٢-٣٤ או 5-6 מ״מ",
            "מידות ١٢-٣٤ או 900±2 מ״מ",
            "מידות ١٢-٣٤ או 1,200 מ״מ",
            "מידות ١٢-٣٤ או 900 × 2100 מ״מ",
            "מידות 12,١٢ מ״מ",
            // On a line with Latin words too, where drawing references and fasteners stay as they are.
            "تفصيل ٣/101A وقطاع ٤/102B مقاس 900×2100 مم",
            "مسامير M10 × 50 و M8 × 40 مقاس 900 × 2100 مم",
            "الباب D-01 مقاس 1,200 × 2,100 مم",
            "باب D01 من 5-6 قطع بسماكة 20±1 مم",
        ] {
            let visual = drawn(logical);
            assert_ne!(visual, logical, "{logical:?} should be reordered");
            assert_eq!(to_logical(&visual), logical, "{logical:?} drawn as {visual:?}");
        }
    }

    #[test]
    fn numbers_beside_a_left_to_right_letter_are_left_as_they_were_read() {
        // Whether the word or the number was typed first can't be told from the page. When one
        // of these lines comes to read as typed, it belongs in the test above.
        for logical in [
            "الطابق 2 - W-01 - (3 نوافذ)",
            "الباب D-01، 900 × 2100 مم",
            "مقاس الباب ㎜: 900 × 2100",
            "مقاس 10\u{A0}㎜ × 20 (10 قطع)",
            "باب 900 × 2100/60min (45 مم)",
        ] {
            let visual = drawn(logical);
            assert_eq!(to_logical(&visual), reading(&clusters(&visual), true, true), "{logical:?} drawn as {visual:?}");
        }
    }

    #[test]
    fn ambiguous_lines_still_draw_back_the_same() {
        // "abc 12 םולש" is both "abc שלום 12" and "abc 12 שלום"; either must draw the same.
        for logical in ["abc שלום 12", "שלום 12 abc", "a (ב) c", "דוח Report 2026", "(1) שלום"] {
            let visual = drawn(logical);
            assert_eq!(to_visual(&to_logical(&visual)), visual, "{logical:?}");
        }
    }

    #[test]
    fn brackets_mapped_to_their_logical_character_pair_up() {
        // LibreOffice draws "(טיוטה)" with ToUnicode giving the logical brackets: `)הטויט(`.
        assert_eq!(to_logical(")הטויט("), "(טיוטה)");
        // Brackets mapped to the shape drawn read the same.
        assert_eq!(to_logical("(הטויט)"), "(טיוטה)");
    }

    #[test]
    fn left_to_right_text_is_untouched() {
        for s in ["", "Hello, world (1)", "日本語のテキスト", "Ünïcödé 12:30"] {
            assert_eq!(to_logical(s), s);
            assert_eq!(to_visual(s), s);
        }
    }

    #[test]
    fn points_stay_on_their_letter() {
        // Each point follows its letter in both orders.
        let visual = drawn("שָׁלוֹם");
        let first = visual.chars().next();
        assert_eq!(first, Some('ם'));
        assert!(visual.contains("לוֹ") || visual.contains("וֹל"), "{visual:?}");
        assert_eq!(to_logical(&visual), "שָׁלוֹם");
    }

    #[test]
    fn controls_are_not_drawn_and_hostile_input_does_not_panic() {
        assert_eq!(to_visual("\u{200F}שלום\u{202B}"), "םולש");
        for s in ["\u{05B8}", "\u{05B8}\u{05B8}א", "(((", "א\u{0300}", "1-", "-1א", "א\n\tב", "\u{202E}abc"] {
            let _ = to_visual(&to_logical(s));
        }
        let long = "שלום 12 abc (x) ".repeat(2_000);
        assert_eq!(to_visual(&to_logical(&to_visual(&long))), to_visual(&long));
    }
}
