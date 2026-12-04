//! Real-world lengths typed as a drawing writes them: `55 5/8"`, `4'-7 1/2"`, `12'`, `1200mm`,
//! `1.2 m`, or a bare `55.625` in the caller's unit.
//!
//! The notation picks the unit, so someone copying `55 5/8"` off a plan does not convert it to
//! `55.625` and pick inches by hand. Anything not read in full is refused with the reason, never
//! guessed at: a calibration multiplies every reading on the page, so a misread length shows as
//! confidently wrong numbers rather than as an error.

/// Longest text read as a length, in characters. Real lengths are far shorter.
pub const MAX_LENGTH_TEXT: usize = 64;

/// Largest value read, in the unit the text names: a billion of any unit here is past any
/// drawing, and refusing it here names the cause instead of a scale-factor error later.
pub const MAX_LENGTH_VALUE: f64 = 1e9;

/// Why a typed length could not be read.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum LengthError {
    #[error("type the real length, for example 55 5/8\" or 4'-7 1/2\"")]
    Empty,
    #[error("a length is at most {MAX_LENGTH_TEXT} characters")]
    TooLong,
    #[error("couldn't read {input:?} as a length; try 55 5/8\", 4'-7 1/2\", 12', 1200mm, or a plain number like 55.625")]
    Unrecognised { input: String },
    #[error("{input:?} has a fraction divided by zero")]
    ZeroDenominator { input: String },
    /// Read correctly, but zero, negative or not finite: a different number is needed, not
    /// different typing.
    #[error("a length must be greater than zero, and {input:?} is not")]
    NotPositive { input: String },
    /// `4'-15"` is typed meaning `5'-3"`; normalising it would calibrate against a length the
    /// user did not write.
    #[error("{input:?} has {inches} inches after the feet; that part should be under 12")]
    InchesOutOfRange { input: String, inches: f64 },
    #[error("{input:?} is longer than any drawing measures; the most read is {MAX_LENGTH_VALUE}")]
    TooLarge { input: String },
}

/// The unit a typed length named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LengthUnit {
    Millimeter,
    Centimeter,
    Meter,
    Kilometer,
    Inch,
    /// Feet alone (`12'`, `12 ft`).
    Foot,
    /// Feet and inches together (`4'-7 1/2"`); the value is in feet.
    FeetInches,
    Yard,
    Mile,
}
impl LengthUnit {
    /// The unit label a [`crate::Scale`] carries for this unit. Feet and inches is `ft`: the
    /// value is in feet.
    pub fn label(self) -> &'static str {
        match self {
            Self::Millimeter => "mm",
            Self::Centimeter => "cm",
            Self::Meter => "m",
            Self::Kilometer => "km",
            Self::Inch => "in",
            Self::Foot | Self::FeetInches => "ft",
            Self::Yard => "yd",
            Self::Mile => "mi",
        }
    }
}

/// A typed length: its value in `unit` (feet for [`LengthUnit::FeetInches`]), and the unit the
/// text named, `None` for a bare number that is in the caller's unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypedLength {
    pub value: f64,
    pub unit: Option<LengthUnit>,
}

/// Unit words after a number, longest first within a family so `mm` is not read as `m`.
const METRIC: [(&str, LengthUnit); 4] =
    [("km", LengthUnit::Kilometer), ("mm", LengthUnit::Millimeter), ("cm", LengthUnit::Centimeter), ("m", LengthUnit::Meter)];
const IMPERIAL: [(&str, LengthUnit); 8] = [
    ("feet", LengthUnit::Foot),
    ("ft", LengthUnit::Foot),
    ("yards", LengthUnit::Yard),
    ("yard", LengthUnit::Yard),
    ("yd", LengthUnit::Yard),
    ("miles", LengthUnit::Mile),
    ("mile", LengthUnit::Mile),
    ("mi", LengthUnit::Mile),
];

/// Read `input` as a positive real-world length.
///
/// Typographic primes and curly quotes count as `'` and `"`, since text copied out of a PDF
/// usually has them. The hyphen in `4'-7 1/2"` separates feet from inches; it is not a sign.
/// Commas are thousands separators.
pub fn parse_length(input: &str) -> Result<TypedLength, LengthError> {
    if input.chars().count() > MAX_LENGTH_TEXT {
        return Err(LengthError::TooLong);
    }
    let norm: String = input
        .chars()
        .map(|c| match c {
            '\u{2032}' | '\u{2018}' | '\u{2019}' => '\'',
            '\u{2033}' | '\u{201C}' | '\u{201D}' => '"',
            c => c,
        })
        .collect();
    let s = norm.trim();
    if s.is_empty() {
        return Err(LengthError::Empty);
    }
    let unrecognised = || LengthError::Unrecognised { input: input.to_owned() };
    let parsed = read(s, input).ok_or_else(unrecognised)??;
    if !parsed.value.is_finite() || parsed.value <= 0.0 {
        return Err(LengthError::NotPositive { input: input.to_owned() });
    }
    if parsed.value > MAX_LENGTH_VALUE {
        return Err(LengthError::TooLarge { input: input.to_owned() });
    }
    Ok(parsed)
}

/// The value and unit of `s`, or `None` when it has no shape this reads.
fn read(s: &str, input: &str) -> Option<Result<TypedLength, LengthError>> {
    let named = |value: Result<f64, LengthError>, unit| Some(value.map(|value| TypedLength { value, unit: Some(unit) }));
    for (suffix, unit) in METRIC {
        if let Some(head) = strip_suffix_ci(s, suffix) {
            return named(decimal(head.trim(), input), unit);
        }
    }
    if let Some(idx) = s.find('\'') {
        return Some(feet_inches(s, idx, input));
    }
    if let Some(head) = strip_inch_marker(s) {
        return named(mixed(head.trim(), input), LengthUnit::Inch);
    }
    for (suffix, unit) in IMPERIAL {
        if let Some(head) = strip_suffix_ci(s, suffix) {
            return named(mixed(head.trim(), input), unit);
        }
    }
    Some(mixed(s, input).map(|value| TypedLength { value, unit: None }))
}

/// Feet before the first `'`, inches after it. One hyphen may separate them, and needs inches
/// after it; with inches present neither part takes a sign, since `-0'-6"` would otherwise
/// read as half a foot.
fn feet_inches(s: &str, idx: usize, input: &str) -> Result<TypedLength, LengthError> {
    let unrecognised = || LengthError::Unrecognised { input: input.to_owned() };
    let feet_txt = s.get(..idx).ok_or_else(unrecognised)?.trim();
    let rest = s.get(idx.saturating_add(1)..).ok_or_else(unrecognised)?.trim_start();
    let (separated, rest) = match rest.strip_prefix('-') {
        Some(after) => (true, after.trim()),
        None => (false, rest.trim()),
    };
    let feet = mixed(feet_txt, input)?;
    if rest.is_empty() {
        if separated {
            return Err(unrecognised());
        }
        return Ok(TypedLength { value: feet, unit: Some(LengthUnit::Foot) });
    }
    if [feet_txt, rest].iter().any(|part| part.starts_with(['-', '+'])) {
        return Err(unrecognised());
    }
    let inches = mixed(strip_inch_marker(rest).unwrap_or(rest).trim(), input)?;
    if !(0.0..12.0).contains(&inches) {
        return Err(LengthError::InchesOutOfRange { input: input.to_owned(), inches });
    }
    Ok(TypedLength { value: feet + inches / 12.0, unit: Some(LengthUnit::FeetInches) })
}

/// `s` without a case-insensitive `suffix`.
fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let head_len = s.len().checked_sub(suffix.len())?;
    let tail = s.get(head_len..)?;
    if tail.eq_ignore_ascii_case(suffix) { s.get(..head_len) } else { None }
}

/// `s` without a trailing inch marker (`"`, `in`, `inch`, `inches`), when it has one.
fn strip_inch_marker(s: &str) -> Option<&str> {
    if let Some(head) = s.strip_suffix('"') {
        return Some(head);
    }
    ["inches", "inch", "in"].into_iter().find_map(|suffix| strip_suffix_ci(s, suffix))
}

/// `55 5/8`, `5/8` or `55.625`. Only a lone fraction's numerator may carry a sign.
fn mixed(s: &str, input: &str) -> Result<f64, LengthError> {
    let unrecognised = || LengthError::Unrecognised { input: input.to_owned() };
    if s.is_empty() {
        return Err(unrecognised());
    }
    let Some(slash) = s.find('/') else {
        return decimal(s, input);
    };
    let head = s.get(..slash).ok_or_else(unrecognised)?;
    let start = head.char_indices().rfind(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i.saturating_add(c.len_utf8()));
    let whole_txt = s.get(..start).ok_or_else(unrecognised)?.trim();
    let (num, den) = s.get(start..).ok_or_else(unrecognised)?.split_once('/').ok_or_else(unrecognised)?;
    let (num, den) = (num.trim(), den.trim());
    // A sign belongs only on a lone numerator: `-0 1/2` or `-1/-2` would otherwise turn positive.
    let signed = |part: &str| part.starts_with(['-', '+']);
    if signed(den) || (!whole_txt.is_empty() && (signed(whole_txt) || signed(num))) {
        return Err(unrecognised());
    }
    let num = decimal(num, input)?;
    let den = decimal(den, input)?;
    if den == 0.0 {
        return Err(LengthError::ZeroDenominator { input: input.to_owned() });
    }
    let whole = if whole_txt.is_empty() { 0.0 } else { decimal(whole_txt, input)? };
    Ok(whole + num / den)
}

/// A plain decimal; `inf` and `nan`, which Rust's float parser takes, are not lengths.
/// Commas are read only as thousands separators in whole groups of three (`1,200`).
fn decimal(s: &str, input: &str) -> Result<f64, LengthError> {
    let unrecognised = || LengthError::Unrecognised { input: input.to_owned() };
    if !grouped(s.trim()) {
        return Err(unrecognised());
    }
    let cleaned: String = s.chars().filter(|c| *c != ',').collect();
    let cleaned = cleaned.trim();
    if !cleaned.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')) {
        return Err(unrecognised());
    }
    cleaned.parse::<f64>().map_err(|_| unrecognised())
}

/// Whether every comma in `s` separates a whole group of three digits in its integer part.
fn grouped(s: &str) -> bool {
    if !s.contains(',') {
        return true;
    }
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    let int_end = unsigned.find(['.', 'e', 'E']).unwrap_or(unsigned.len());
    let (int, tail) = unsigned.split_at_checked(int_end).unwrap_or((unsigned, ""));
    if tail.contains(',') {
        return false;
    }
    let mut groups = int.split(',');
    let first_ok = groups.next().is_some_and(|g| (1..=3).contains(&g.len()) && g.bytes().all(|b| b.is_ascii_digit()));
    first_ok && groups.all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::float_cmp)]
mod tests {
    use super::*;

    fn ok(s: &str) -> TypedLength {
        parse_length(s).unwrap_or_else(|e| panic!("{s:?} should parse: {e}"))
    }
    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn inches_with_a_fraction_read_as_written() {
        let p = ok("55 5/8\"");
        assert!(near(p.value, 55.625), "{}", p.value);
        assert_eq!(p.unit, Some(LengthUnit::Inch));
        assert!(near(ok("5/8\"").value, 0.625));
        assert!(near(ok("7 1/2 in").value, 7.5));
    }

    #[test]
    fn feet_and_inches_with_hyphen_space_or_nothing_between() {
        for s in ["4'-7 1/2\"", "4' 7 1/2\"", "4'7 1/2\""] {
            let p = ok(s);
            assert!(near(p.value, 4.625), "{s:?} gave {}", p.value);
            assert_eq!(p.unit, Some(LengthUnit::FeetInches), "{s:?}");
            assert_eq!(LengthUnit::FeetInches.label(), "ft");
        }
    }

    #[test]
    fn feet_alone() {
        for s in ["12'", "12 ft", "12 feet"] {
            let p = ok(s);
            assert_eq!((p.value, p.unit), (12.0, Some(LengthUnit::Foot)), "{s:?}");
        }
    }

    #[test]
    fn metric_suffixes_and_mm_is_not_m() {
        assert_eq!(ok("1200mm").unit, Some(LengthUnit::Millimeter));
        assert!(near(ok("1200mm").value, 1200.0));
        assert_eq!(ok("1.2 m").unit, Some(LengthUnit::Meter));
        assert_eq!(ok("30 CM").unit, Some(LengthUnit::Centimeter));
        assert_eq!(ok("1.5 km").unit, Some(LengthUnit::Kilometer));
        assert!(near(ok("1,200mm").value, 1200.0));
    }

    #[test]
    fn yards_and_miles() {
        for s in ["2 yd", "2 yard", "2 yards"] {
            assert_eq!(ok(s).unit, Some(LengthUnit::Yard), "{s}");
        }
        for s in ["2 mi", "2 mile", "2 miles"] {
            assert_eq!(ok(s).unit, Some(LengthUnit::Mile), "{s}");
        }
    }

    #[test]
    fn a_bare_number_names_no_unit() {
        let p = ok("55.625");
        assert!(near(p.value, 55.625));
        assert_eq!(p.unit, None);
        assert!(near(ok("55 5/8").value, 55.625));
    }

    #[test]
    fn typographic_quotes_mean_feet_and_inches() {
        assert!(near(ok("55 5/8\u{2033}").value, 55.625));
        assert!(near(ok("55 5/8\u{201D}").value, 55.625));
        let p = ok("4\u{2032}-7 1/2\u{2033}");
        assert_eq!((p.unit, near(p.value, 4.625)), (Some(LengthUnit::FeetInches), true));
    }

    #[test]
    fn an_inch_part_of_12_or_more_is_refused_not_carried() {
        match parse_length("4'-15\"") {
            Err(LengthError::InchesOutOfRange { inches, .. }) => assert!(near(inches, 15.0)),
            other => panic!("expected InchesOutOfRange, got {other:?}"),
        }
    }

    #[test]
    fn zero_negative_and_zero_denominators_are_refused_by_name() {
        for s in ["0", "-5", "0 mm", "-4'"] {
            assert!(matches!(parse_length(s), Err(LengthError::NotPositive { .. })), "{s}");
        }
        assert!(matches!(parse_length("5/0\""), Err(LengthError::ZeroDenominator { .. })));
        assert_eq!(parse_length("   "), Err(LengthError::Empty));
    }

    #[test]
    fn unreadable_text_is_refused_rather_than_guessed() {
        for s in ["abc", "5 5", "\"", "1/2/3", "55 5/8 furlongs", "inf", "NaN m", "infinity\"", "1e400 mm", "5'6'7\""] {
            assert!(parse_length(s).is_err(), "{s:?} should not have parsed");
        }
        // Rust's float parser takes these; they are words, not lengths that came out too big.
        for s in ["inf", "NaN m", "infinity\""] {
            assert!(matches!(parse_length(s), Err(LengthError::Unrecognised { .. })), "{s:?}");
        }
        let msg = parse_length("abc").map(|_| ()).unwrap_err().to_string();
        assert!(msg.contains("55 5/8") && msg.contains("1200mm"), "{msg}");
    }

    #[test]
    fn a_sign_or_a_second_hyphen_with_feet_and_inches_is_refused() {
        for s in ["-0'-6\"", "+4'-6\"", "4'--3\"", "4'--0\"", "4'-+3\"", "4'- -3\""] {
            assert!(matches!(parse_length(s), Err(LengthError::Unrecognised { .. })), "{s:?} gave {:?}", parse_length(s));
        }
    }

    #[test]
    fn a_length_past_any_drawing_is_refused_by_name() {
        for s in ["1e300 ft", "2e9 mm", "1000000001"] {
            assert!(matches!(parse_length(s), Err(LengthError::TooLarge { .. })), "{s:?} gave {:?}", parse_length(s));
        }
        assert!(near(ok("1e9 mm").value, 1e9));
    }

    #[test]
    fn long_or_multibyte_input_is_refused_without_panicking() {
        assert_eq!(parse_length(&"9".repeat(MAX_LENGTH_TEXT + 1)), Err(LengthError::TooLong));
        for s in ["é'", "'é", "5 é/8\"", "\u{2033}\u{2032}", "ü mm", "/", "'", "-'-\""] {
            assert!(parse_length(s).is_err(), "{s:?}");
        }
    }

    #[test]
    fn a_hyphen_after_the_feet_needs_inches_after_it() {
        for s in ["12'-", "12' -", "12'- "] {
            assert!(matches!(parse_length(s), Err(LengthError::Unrecognised { .. })), "{s:?} gave {:?}", parse_length(s));
        }
        assert!(near(ok("12'").value, 12.0));
        assert!(near(ok("12'-6\"").value, 12.5));
    }

    #[test]
    fn a_no_break_space_before_the_fraction_reads_like_a_space() {
        for s in ["55\u{a0}5/8\"", "55\u{2009}5/8 in"] {
            assert!(near(ok(s).value, 55.625), "{s:?}");
        }
    }

    #[test]
    fn a_sign_inside_a_mixed_number_or_under_the_bar_is_refused() {
        for s in ["-0 1/2\"", "-1 3/2\"", "1 -1/2\"", "+1 1/2\"", "-1/-2\"", "1/+2"] {
            assert!(matches!(parse_length(s), Err(LengthError::Unrecognised { .. })), "{s:?} gave {:?}", parse_length(s));
        }
        assert!(near(ok("1 1/2\"").value, 1.5));
    }

    #[test]
    fn a_comma_counts_only_between_whole_groups_of_three() {
        for s in ["1,2mm", "1,5 m", "12,00", "1,2345 mm", ",100mm", "100,mm", "1.2,5 mm", "1,,200mm"] {
            assert!(matches!(parse_length(s), Err(LengthError::Unrecognised { .. })), "{s:?} gave {:?}", parse_length(s));
        }
        assert!(near(ok("1,200mm").value, 1200.0));
        assert!(near(ok("12,345,678.5").value, 12_345_678.5));
    }
}
