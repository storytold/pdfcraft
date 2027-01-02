//! Search & Redact patterns (Acrobat's Find Text ▸ Patterns, plus PdfCraft's IP address
//! patterns): phone numbers, email addresses, credit card numbers, US Social Security
//! numbers, dates and IBANs, and IP addresses. Each matcher works on a page's
//! text as characters and returns character ranges; callers map them to glyphs and areas.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pattern {
    Phone,
    Email,
    CreditCard,
    Ssn,
    Date,
    Iban,
    Ipv4,
    Ipv6,
}

pub const PATTERNS: [Pattern; 8] =
    [Pattern::Phone, Pattern::Email, Pattern::CreditCard, Pattern::Ssn, Pattern::Date, Pattern::Iban, Pattern::Ipv4, Pattern::Ipv6];

impl Pattern {
    pub fn label(self) -> &'static str {
        match self {
            Pattern::Phone => "Phone Numbers",
            Pattern::Email => "Email Addresses",
            Pattern::CreditCard => "Credit Cards",
            Pattern::Ssn => "Social Security Numbers",
            Pattern::Date => "Dates",
            Pattern::Iban => "IBAN Numbers",
            Pattern::Ipv4 => "IPv4 Addresses",
            Pattern::Ipv6 => "IPv6 Addresses",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Pattern::Phone => "phone",
            Pattern::Email => "email",
            Pattern::CreditCard => "credit-card",
            Pattern::Ssn => "ssn",
            Pattern::Date => "date",
            Pattern::Iban => "iban",
            Pattern::Ipv4 => "ipv4",
            Pattern::Ipv6 => "ipv6",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        PATTERNS.into_iter().find(|p| p.id() == id)
    }
}

fn digit(c: Option<&char>) -> bool {
    c.is_some_and(char::is_ascii_digit)
}

fn word(c: Option<&char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric())
}

/// Digits and the separators allowed between them, from `start`: (end, digit count).
fn digit_run(s: &[char], start: usize, seps: &[char], max_len: usize) -> (usize, usize) {
    let (mut i, mut n) = (start, 0);
    while i < s.len() && i - start < max_len {
        let c = s[i];
        if c.is_ascii_digit() {
            n += 1;
        } else if !(seps.contains(&c)
            && (digit(s.get(i + 1)) || s.get(i + 1) == Some(&'('))
            // A slash only ever joins two digits ("0426/123456").
            && (c != '/' || digit(s.get(i + 1)) && digit(i.checked_sub(1).and_then(|p| s.get(p))))
            || (c == '(' || c == ')') && seps.contains(&c))
        {
            break;
        }
        i += 1;
    }
    // Never end on a separator.
    while i > start && !s[i - 1].is_ascii_digit() {
        i -= 1;
    }
    (i, n)
}

/// Whether the separated digit run goes on past `k` in the direction `step` (1 or −1): the next
/// digit after `k` is reached through separators only.
fn run_continues(s: &[char], k: usize, step: isize, seps: &[char]) -> bool {
    let mut j = k;
    loop {
        let Some(c) = j.checked_add_signed(step).and_then(|j| s.get(j)) else { return false };
        if c.is_ascii_digit() {
            return true;
        }
        if !seps.contains(c) {
            return false;
        }
        j = j.wrapping_add_signed(step);
    }
}

/// Words that label the number after them as a phone number, lowercased ("Tel.", "cell.", "Fax:").
const PHONE_LABELS: [&str; 24] = [
    "tel",
    "tél",
    "tele",
    "telefon",
    "telefono",
    "teléfono",
    "telephone",
    "téléphone",
    "phone",
    "ph",
    "cell",
    "cel",
    "cellulare",
    "cellphone",
    "mobile",
    "mob",
    "mobil",
    "móvil",
    "movil",
    "handy",
    "fax",
    "tlf",
    "telf",
    "gsm",
];

/// Whether the text before `i` is a phone label, with one to four spaces, colons or dots between.
fn labelled(s: &[char], i: usize) -> bool {
    let before = |k: usize| k.checked_sub(1).and_then(|p| s.get(p)).copied();
    let mut j = i;
    while i - j < 4 && before(j).is_some_and(|c| matches!(c, ' ' | ':' | '.' | '\u{a0}')) {
        j -= 1;
    }
    let end = j;
    while end - j < 12 && before(j).is_some_and(char::is_alphabetic) {
        j -= 1;
    }
    if end == i || before(j).is_some_and(char::is_alphanumeric) {
        return false;
    }
    let label: String = s.get(j..end).unwrap_or_default().iter().flat_map(|c| c.to_lowercase()).collect();
    PHONE_LABELS.contains(&label.as_str())
}

fn phone(s: &[char], i: usize) -> Option<usize> {
    const SEPS: [char; 5] = [' ', '-', '.', '(', ')'];
    // A slash joins the area code to the number in Italian and German landlines ("0426/123456").
    const RUN_SEPS: [char; 6] = [' ', '-', '.', '(', ')', '/'];
    let start_ok = s[i] == '+' && digit(s.get(i + 1)) || s[i] == '(' && digit(s.get(i + 1)) || s[i].is_ascii_digit();
    if !start_ok || word(i.checked_sub(1).and_then(|p| s.get(p))) || s.get(i.wrapping_sub(1)) == Some(&'+') {
        return None;
    }
    // A phone number is a whole run of digit groups. The tail of a longer one (an IBAN, a
    // company or social security number) is not a phone number, however it is grouped (#1884).
    if run_continues(s, i, -1, &SEPS) {
        return None;
    }
    let plus = s[i] == '+';
    let first = if plus { i + 1 } else { i };
    let (end, n) = digit_run(s, first, &RUN_SEPS, 28);
    let run = s.get(first..end)?;
    let seps = run.iter().filter(|c| !c.is_ascii_digit()).count();
    // Grouped by at least one separator, or labelled ("cell. 3451234567", #3205), so plain
    // numbers never match; nor does the head of a run too long to be a phone number.
    if seps == 0 && !labelled(s, i) || digit(s.get(end)) || run_continues(s, end.checked_sub(1)?, 1, &SEPS) {
        return None;
    }
    let slash = run.contains(&'/');
    // Italian geographic numbers retain their initial 0 after +39. For a labelled number,
    // apply the national slash rule after that country code and an optional separating space.
    // AGCOM's E.164 plan gives geographic numbers 6 to 11 national digits (#3205).
    let slash_run = if plus && slash {
        if !labelled(s, i) || !(8..=13).contains(&n) {
            return None;
        }
        let national = run.strip_prefix(&['3', '9'])?;
        national.strip_prefix(&[' ']).unwrap_or(national)
    } else {
        run
    };
    // Only an area code beginning with 0 takes a slash, so "2024/123456" is no phone number;
    // and only one, right after it (not "0426/12/3456" or "0426 12/3456").
    if run.iter().filter(|c| **c == '/').count() > 1
        || slash
            && (slash_run.first() != Some(&'0') || !digit(slash_run.get(1)) || !slash_run.iter().take_while(|c| **c != '/').all(char::is_ascii_digit))
    {
        return None;
    }
    let ok = if plus {
        // E.164: a `+` country code and up to 15 digits in all ("+49 2151 123456").
        (8..=15).contains(&n)
    } else {
        // North American: 10 digits, 11 with a country code ("(555) 123-4567").
        let nanp = (10..=11).contains(&n) && !slash;
        // National with a trunk 0 and 6–14 more digits ("0211 123456", "01 23 45 67 89").
        // The first group needs two digits so decimals ("0.1234567") don't match, and
        // day-first dates ("01.10.2026") are left to the date pattern.
        let mut digits = run.iter().skip_while(|c| !c.is_ascii_digit());
        let trunk_zero = digits.clone().next() == Some(&'0');
        let lead = digits.by_ref().take_while(|c| c.is_ascii_digit()).count();
        let trunk = trunk_zero && (7..=15).contains(&n) && lead >= 2 && date(s, i).is_none();
        nanp || trunk
    };
    ok.then_some(end - i)
}

/// Scripts written without spaces between words (Chinese, Japanese, Korean, Thai, …): text in
/// them often runs straight into an address, so their letters never count as part of one.
fn spaceless(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1100..=0x11FF | 0x1780..=0x17FF | 0x2E80..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF
    )
}

/// A letter or digit of an address: ASCII, or of any script written with spaces, so
/// internationalized addresses (RFC 6531, IDN) such as "ayşe@örnek.com.tr" match.
fn address_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c.is_alphanumeric() && !spaceless(c)
}

fn email(s: &[char], i: usize) -> Option<usize> {
    let local = |c: &char| address_char(*c) || "._%+-".contains(*c);
    // A match starts at the first character of a run of local characters, which may be
    // punctuation ("_admin@host.com"), but the run needs a letter or digit.
    // An apostrophe ("o'brien@example.com") belongs to the local part but never starts it, so a
    // quote around an address ("'john@example.com'") stays outside the match.
    let inner = |c: &char| local(c) || *c == '\'';
    let before = |n: usize| i.checked_sub(n).and_then(|p| s.get(p));
    if !local(&s[i]) || before(1).is_some_and(local) || (before(1) == Some(&'\'') && before(2).is_some_and(inner)) {
        return None;
    }
    let mut j = i;
    while j < s.len() && inner(&s[j]) {
        j += 1;
    }
    if s.get(j) != Some(&'@') || !s[i..j].iter().any(|c| address_char(*c)) {
        return None;
    }
    let d0 = j + 1;
    let mut k = d0;
    while k < s.len() && (address_char(s[k]) || s[k] == '-' || s[k] == '.' && s.get(k + 1).is_some_and(|c| address_char(*c))) {
        k += 1;
    }
    let domain: String = s[d0..k].iter().collect();
    let tld = domain.rsplit('.').next().unwrap_or("");
    (domain.contains('.') && tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic)).then_some(k - i)
}

fn luhn(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(k, d)| {
            if k % 2 == 1 {
                let x = d * 2;
                if x > 9 { x - 9 } else { x }
            } else {
                *d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

fn credit_card(s: &[char], i: usize) -> Option<usize> {
    if !s[i].is_ascii_digit() || digit(i.checked_sub(1).and_then(|p| s.get(p))) {
        return None;
    }
    // Room for the longest card (19 digits in groups, 23 characters) and a tail of up to four digits.
    let (end, n) = digit_run(s, i, &[' ', '-'], 29);
    // A run longer than that is some other, longer number.
    if end == i || run_continues(s, end - 1, 1, &[' ', '-']) {
        return None;
    }
    // The longest run may carry a trailing number (an expiry, a year, a CVV), so try it and then
    // each shorter run ending at a group boundary, longest first. The dropped tail is at most four
    // digits, so a longer number (an IBAN's digits) doesn't match on a prefix.
    let mut count = n;
    for e in (i + 1..=end).rev() {
        if n - count > 4 {
            break;
        }
        if !s.get(e - 1).is_some_and(char::is_ascii_digit) {
            continue;
        }
        let boundary = if e == end { !digit(s.get(end)) } else { matches!(s.get(e), Some(' ' | '-')) };
        if boundary && (13..=19).contains(&count) {
            let digits: Vec<u32> = s[i..e].iter().filter_map(|c| c.to_digit(10)).collect();
            if luhn(&digits) {
                return Some(e - i);
            }
        }
        count = count.saturating_sub(1);
    }
    None
}

fn ssn(s: &[char], i: usize) -> Option<usize> {
    if digit(i.checked_sub(1).and_then(|p| s.get(p))) {
        return None;
    }
    let g = |from: usize, n: usize| (from..from + n).all(|k| digit(s.get(k)));
    let sep = |k: usize| matches!(s.get(k), Some('-' | ' '));
    if !(g(i, 3) && sep(i + 3) && g(i + 4, 2) && sep(i + 6) && g(i + 7, 4)) || digit(s.get(i + 11)) {
        return None;
    }
    let area: String = s[i..i + 3].iter().collect();
    (area != "000" && area != "666" && !area.starts_with('9')).then_some(11)
}

/// Month names the date pattern knows: English, then the languages whose dates are written
/// "5 Ekim 2024" / "5. Oktober 2024" (day, month name, year).
const MONTHS: [[&str; 12]; 5] = [
    ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"],
    ["ocak", "şubat", "mart", "nisan", "mayıs", "haziran", "temmuz", "ağustos", "eylül", "ekim", "kasım", "aralık"],
    ["januar", "februar", "märz", "april", "mai", "juni", "juli", "august", "september", "oktober", "november", "dezember"],
    ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"],
    ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"],
];

/// Abbreviations that may end in a full stop, in the languages of [`MONTHS`] ("Sept.", "Ağu", "Okt.",
/// "déc."), and the Austrian names of January and February. Italian "set" is left out: it is an
/// English word too. Italian comes last: the month-first form leaves it out.
const MONTH_ABBREVIATIONS: [&[&str]; 5] = [
    &["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec"],
    &["oca", "şub", "mar", "nis", "may", "haz", "tem", "ağu", "eyl", "eki", "kas", "ara"],
    &["jän", "jänner", "feber", "febr", "mär", "mrz", "okt", "dez"],
    &["janv", "févr", "fév", "avr", "juil", "juill", "déc"],
    &["gen", "genn", "febbr", "mag", "magg", "giu", "lug", "ago", "sett", "ott", "dic"],
];

/// One lowercase character for `c`, with Turkish dotted and dotless i the same as i, so
/// "MAYIS", "Mayıs" and "EKİM" match and every character stays one character.
fn fold(c: char) -> char {
    match c {
        'I' | '\u{130}' | '\u{131}' => 'i',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

/// Characters `name` covers at `i`, when it stands there as a whole word (any case).
fn word_at(s: &[char], i: usize, name: &str) -> Option<usize> {
    let mut n = 0;
    for c in name.chars() {
        if s.get(i + n).copied().map(fold) != Some(fold(c)) {
            return None;
        }
        n += 1;
    }
    (!s.get(i + n).is_some_and(|c| c.is_alphabetic())).then_some(n)
}

/// A month name, or an abbreviation from `abbreviations` (optionally with a full stop), at `i`.
fn month_in(s: &[char], i: usize, abbreviations: &[&[&str]]) -> Option<usize> {
    if word(i.checked_sub(1).and_then(|p| s.get(p))) {
        return None;
    }
    if let Some(n) = MONTHS.iter().flatten().filter_map(|m| word_at(s, i, m)).max() {
        return Some(n);
    }
    let n = abbreviations.iter().copied().flatten().find_map(|m| word_at(s, i, m))?;
    Some(if s.get(i + n) == Some(&'.') { n + 1 } else { n })
}

fn number(s: &[char], i: usize, min: usize, max: usize) -> Option<usize> {
    let n = s[i.min(s.len())..].iter().take(max + 1).take_while(|c| c.is_ascii_digit()).count();
    (n >= min && n <= max).then_some(n)
}

/// How many spaces stand at `i`.
fn spaces(s: &[char], i: usize) -> usize {
    s.iter().skip(i).take_while(|c| **c == ' ').count()
}

/// Characters the ending of a day's ordinal number covers at `i`: "5th", "1er", "1°"; 0 without one.
fn ordinal(s: &[char], i: usize) -> usize {
    if matches!(s.get(i), Some('\u{b0}' | '\u{ba}')) {
        return 1;
    }
    ["st", "nd", "rd", "th", "er"].iter().find_map(|ending| word_at(s, i, ending)).unwrap_or(0)
}

/// Where the month name and the year after a day end, the day ending at `day`: " January 2024",
/// " of January, 2024", "-Jan-2024", "/Jan/24". The Italian short names ("gen", "mag", "ago") are
/// English words too, so they count only when `italian` is set: after a day written the Italian
/// way, not after an English or French ending or an "of" ("Intel laptop 12th gen 2024").
fn month_and_year(s: &[char], day: usize, italian: bool) -> Option<usize> {
    let abbreviations = if italian { &MONTH_ABBREVIATIONS[..] } else { &MONTH_ABBREVIATIONS[..MONTH_ABBREVIATIONS.len() - 1] };
    if let Some(sep @ ('-' | '/')) = s.get(day).copied() {
        let k = day + 1 + month_in(s, day + 1, abbreviations)?;
        if s.get(k) != Some(&sep) {
            return None;
        }
        return number(s, k + 1, 4, 4).or_else(|| number(s, k + 1, 2, 2)).map(|y| k + 1 + y);
    }
    let gap = spaces(s, day);
    if gap == 0 {
        return None;
    }
    let mut k = day + gap;
    let mut abbreviations = abbreviations;
    if let Some(of) = word_at(s, k, "of") {
        k += of + spaces(s, k + of);
        abbreviations = &MONTH_ABBREVIATIONS[..MONTH_ABBREVIATIONS.len() - 1];
    }
    k += month_in(s, k, abbreviations)?;
    k += usize::from(s.get(k) == Some(&','));
    k += spaces(s, k);
    number(s, k, 4, 4).map(|y| k + y)
}

fn date(s: &[char], i: usize) -> Option<usize> {
    if word(i.checked_sub(1).and_then(|p| s.get(p))) {
        return None;
    }
    // Numeric: m/d/yy(yy), m-d-yyyy, d.m.yyyy, yyyy-mm-dd.
    if let Some(a) = number(s, i, 1, 4) {
        let sep = s.get(i + a).copied();
        if matches!(sep, Some('-'..='/'))
            && let Some(b) = number(s, i + a + 1, 1, 2)
            && s.get(i + a + 1 + b).copied() == sep
            && let Some(c) = number(s, i + a + b + 2, if a == 4 { 1 } else { 2 }, if a == 4 { 2 } else { 4 })
            && (a <= 2 || a == 4)
            && !digit(s.get(i + a + b + 2 + c))
        {
            return Some(a + b + c + 2);
        }
        // "5 January 2024", "5 Ekim 2024", "5. Oktober 2024", "5th of January 2024", "05-Jan-2024".
        if a > 2 {
            return None;
        }
        let day = i + a + if s.get(i + a) == Some(&'.') { 1 } else { ordinal(s, i + a) };
        // An ending spelled in letters ("th", "er") is not Italian; "1°", "1º" and a bare day are
        // ("º", the masculine ordinal sign, counts as a letter for `is_alphabetic`).
        let italian = matches!(s.get(i + a), Some('\u{b0}' | '\u{ba}')) || !s.get(i + a).is_some_and(|c| c.is_alphabetic());
        return month_and_year(s, day, italian).map(|end| end - i);
    }
    // "January 5, 2024" / "Jan. 5 2024" / "January 5th, 2024".
    // Italian dates are written day first, and its short names ("gen", "mag", "ago") are English
    // words too, so they do not start a date here: "Intel Core i7 gen 12 2024".
    let m = month_in(s, i, &MONTH_ABBREVIATIONS[..MONTH_ABBREVIATIONS.len() - 1])?;
    let k = i + m + spaces(s, i + m);
    let d = number(s, k, 1, 2)?;
    let mut k2 = k + d + ordinal(s, k + d);
    if s.get(k2) == Some(&',') {
        k2 += 1;
    }
    k2 += spaces(s, k2);
    let y = number(s, k2, 4, 4)?;
    Some(k2 + y - i)
}

/// An IBAN (ISO 13616): a two-letter country code, two check digits and the rest
/// of the country's exact length in letters and digits, either compact or in the
/// printed groups of four. A space is accepted only after a full group, so an
/// ordinary word after a code ("BA37 leaves at noon") ends the run. Valid iff the
/// number is one modulo 97 after moving the first four characters to the end. The
/// country code must be in the registry, and an alphanumeric character glued to
/// the end rejects the match.
fn iban(s: &[char], i: usize) -> Option<usize> {
    if !(s.get(i).copied().is_some_and(|c| c.is_ascii_alphabetic())
        && s.get(i + 1).copied().is_some_and(|c| c.is_ascii_alphabetic())
        && s.get(i + 2).copied().is_some_and(|c| c.is_ascii_digit())
        && s.get(i + 3).copied().is_some_and(|c| c.is_ascii_digit()))
    {
        return None;
    }
    // Not the tail of a longer alphanumeric run.
    if s.get(i.wrapping_sub(1)).is_some_and(|c| c.is_alphanumeric()) {
        return None;
    }
    let country: String = s.iter().skip(i).take(2).map(char::to_ascii_uppercase).collect();
    let len = iban_length(&country)?;
    // The IBAN's characters uppercased, read up to the country's length.
    let mut digits = Vec::with_capacity(len);
    let mut j = i;
    let mut after_space = false;
    while digits.len() < len {
        match s.get(j) {
            Some(c) if c.is_ascii_alphanumeric() => {
                digits.push(c.to_ascii_uppercase());
                after_space = false;
            }
            // A single space between two groups of four.
            Some(&' ') if digits.len() % 4 == 0 && !after_space => after_space = true,
            _ => return None,
        }
        j += 1;
    }
    // Reject an IBAN glued directly to trailing alphanumerics ("...00ABC").
    // A space-separated suffix ("...00 123") is not part of the IBAN.
    if s.get(j).is_some_and(|c| c.is_alphanumeric()) {
        return None;
    }
    iban_check(&digits).then_some(j - i)
}

/// Whether `digits` is a valid IBAN: move the first four characters to the end,
/// replace letters by two digits (A = 10, ..., Z = 35), and the number must be
/// one modulo 97.
fn iban_check(digits: &[char]) -> bool {
    let mut rem = 0u32;
    for c in digits.iter().skip(4).chain(digits.iter().take(4)).copied() {
        let value = iban_value(c);
        // A letter stands for two decimal digits (A = 10, ..., Z = 35),
        // a digit for one.
        rem = if c.is_ascii_digit() { (rem * 10 + value) % 97 } else { (rem * 100 + value) % 97 };
    }
    rem == 1
}

/// The value of an IBAN character: a digit is itself, a letter is 10 (A) to 35 (Z).
fn iban_value(c: char) -> u32 {
    match c {
        '0'..='9' => c as u32 - '0' as u32,
        _ => c as u32 - 'A' as u32 + 10,
    }
}

/// The exact length of an IBAN for each country code of the SWIFT IBAN registry
/// (release 99, December 2024), counting letters and digits only. A country code
/// that is not listed has no IBANs, so nothing starting with it is matched.
const IBAN_LENGTHS: [(&str, usize); 89] = [
    ("AD", 24),
    ("AE", 23),
    ("AL", 28),
    ("AT", 20),
    ("AZ", 28),
    ("BA", 20),
    ("BE", 16),
    ("BG", 22),
    ("BH", 22),
    ("BI", 27),
    ("BR", 29),
    ("BY", 28),
    ("CH", 21),
    ("CR", 22),
    ("CY", 28),
    ("CZ", 24),
    ("DE", 22),
    ("DJ", 27),
    ("DK", 18),
    ("DO", 28),
    ("EE", 20),
    ("EG", 29),
    ("ES", 24),
    ("FI", 18),
    ("FK", 18),
    ("FO", 18),
    ("FR", 27),
    ("GB", 22),
    ("GE", 22),
    ("GI", 23),
    ("GL", 18),
    ("GR", 27),
    ("GT", 28),
    ("HN", 28),
    ("HR", 21),
    ("HU", 28),
    ("IE", 22),
    ("IL", 23),
    ("IQ", 23),
    ("IS", 26),
    ("IT", 27),
    ("JO", 30),
    ("KW", 30),
    ("KZ", 20),
    ("LB", 28),
    ("LC", 32),
    ("LI", 21),
    ("LT", 20),
    ("LU", 20),
    ("LV", 21),
    ("LY", 25),
    ("MC", 27),
    ("MD", 24),
    ("ME", 22),
    ("MK", 19),
    ("MN", 20),
    ("MR", 27),
    ("MT", 31),
    ("MU", 30),
    ("NI", 28),
    ("NL", 18),
    ("NO", 15),
    ("OM", 23),
    ("PK", 24),
    ("PL", 28),
    ("PS", 29),
    ("PT", 25),
    ("QA", 29),
    ("RO", 24),
    ("RS", 22),
    ("RU", 33),
    ("SA", 24),
    ("SC", 31),
    ("SD", 18),
    ("SE", 24),
    ("SI", 19),
    ("SK", 24),
    ("SM", 27),
    ("SO", 23),
    ("ST", 25),
    ("SV", 28),
    ("TL", 23),
    ("TN", 24),
    ("TR", 26),
    ("UA", 29),
    ("VA", 22),
    ("VG", 24),
    ("XK", 20),
    ("YE", 30),
];

/// The length of an IBAN of `country`, if the registry lists it.
fn iban_length(country: &str) -> Option<usize> {
    IBAN_LENGTHS.iter().find(|(code, _)| *code == country).map(|&(_, len)| len)
}

/// `c` as the matchers of numbers read it: a dash or hyphen variant as `-` (word processors put
/// an en dash or a non-breaking hyphen between digit groups), and a compatibility digit
/// (full-width, mathematical, segmented) as its ASCII digit (#7893). Native-script digits
/// (Arabic-Indic, Devanagari, …) are digits of their own and stay as they are.
fn fold_number_char(c: char) -> char {
    let ascii_digit = |zero: u32| char::from_digit((u32::from(c) - zero) % 10, 10).unwrap_or(c);
    match c {
        // Hyphen, non-breaking hyphen, figure dash, en dash, em dash, horizontal bar, minus sign,
        // small em dash, small hyphen-minus, full-width hyphen-minus.
        '\u{2010}'..='\u{2015}' | '\u{2212}' | '\u{FE58}' | '\u{FE63}' | '\u{FF0D}' => '-',
        '\u{FF10}'..='\u{FF19}' => ascii_digit(0xFF10),
        // Five styles of ten mathematical digits each.
        '\u{1D7CE}'..='\u{1D7FF}' => ascii_digit(0x1D7CE),
        '\u{1FBF0}'..='\u{1FBF9}' => ascii_digit(0x1FBF0),
        _ => c,
    }
}

/// `text` as the matchers of numbers read it, one character for one: compatibility digits as
/// ASCII digits, and a dash variant as `-` where a hyphen could join two groups of one number,
/// straight after a digit or a bracket and straight before a digit or `(` ("800–851–3420",
/// "+7(903)‑123‑45‑67"). Those are the places [`digit_run`] takes a hyphen.
///
/// A dash variant anywhere else stays as it is. One set off by spaces ("0761 8852 – 0") stands
/// between two things, and no matcher takes a hyphen there; read as `-` it would only make the
/// number before it the head of a longer run and the number after it the tail of one, which
/// the matchers refuse, and hide numbers that are found without it.
fn fold_numbers(text: &[char]) -> Vec<char> {
    let mut folded: Vec<char> = text.iter().copied().map(fold_number_char).collect();
    for i in 0..folded.len() {
        if folded[i] != '-' || text[i] == '-' {
            continue;
        }
        let after = i.checked_sub(1).and_then(|p| folded.get(p)).is_some_and(|c| c.is_ascii_digit() || matches!(c, '(' | ')'));
        let before = folded.get(i + 1).is_some_and(|c| c.is_ascii_digit() || *c == '(');
        if !(after && before) {
            folded[i] = text[i];
        }
    }
    folded
}

/// `text` with only the compatibility digits folded: a dash variant stays as it is, so no matcher
/// takes it as a hyphen, as before #7893.
fn fold_digits(text: &[char]) -> Vec<char> {
    text.iter().copied().map(|c| if fold_number_char(c) == '-' { c } else { fold_number_char(c) }).collect()
}

/// Whether `found`, a phone match of the reading with dash variants left as they are, is a whole
/// number of its own: a `+` country code, or the North American grouping (3-3-4, with a leading
/// country digit, or ten digits in one group). A run of digits that only has the length of a phone
/// number ("43 (1995) 1987") is the head of something else.
fn whole_phone(found: &[char]) -> bool {
    if found.first() == Some(&'+') {
        return true;
    }
    let groups: Vec<usize> = found.split(|c| !c.is_ascii_digit()).map(<[char]>::len).filter(|&n| n > 0).collect();
    matches!(groups.as_slice(), [3, 3, 4] | [1, 3, 3, 4] | [10])
}

fn ipv4(s: &[char], i: usize) -> Option<usize> {
    if !digit(s.get(i))
        || token(i.checked_sub(1).and_then(|p| s.get(p)))
        || s.get(i.wrapping_sub(1)) == Some(&'.') && digit(i.checked_sub(2).and_then(|p| s.get(p)))
    {
        return None;
    }
    let mut j = i;
    for octet in 0..4 {
        let start = j;
        let mut value: u32 = 0;
        while j < s.len() && digit(s.get(j)) && j - start < 3 {
            value = value * 10 + (s[j] as u32 - '0' as u32);
            j += 1;
        }
        if j == start || value > 255 || digit(s.get(j)) || j - start > 1 && s[start] == '0' {
            return None;
        }
        if octet < 3 {
            if s.get(j) != Some(&'.') {
                return None;
            }
            j += 1;
        }
    }
    if digit(s.get(j)) || token(s.get(j)) || s.get(j) == Some(&'.') && digit(s.get(j + 1)) || ipv6_dotted_tail(s, i, j) {
        return None;
    }
    Some(j - i)
}

fn hex_group(s: &[char], mut j: usize) -> Option<usize> {
    let start = j;
    while j < s.len() && s[j].is_ascii_hexdigit() && j - start < 4 {
        j += 1;
    }
    if j == start || s.get(j).is_some_and(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(j)
}

/// A character that belongs to an identifier-like token: a letter, a digit or `_`.
fn token(c: Option<&char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || *c == '_')
}

fn hex_tail(s: &[char], j: usize) -> bool {
    token(s.get(j)) || s.get(j) == Some(&':')
}

/// Whether the single `:` at `colon` ends a label ("IPv6:", "Address:"): the token before it is
/// not made of hex digits alone, so what follows the colon is a fresh address and not the
/// continuation of one. A token that itself follows a colon ("12g4" in "2001:db8:12g4:5678::9") is
/// a malformed group inside a colon-separated run, not a label.
fn label_colon(s: &[char], colon: usize) -> bool {
    let mut k = colon;
    let mut non_hex = false;
    while k > 0 && token(s.get(k - 1)) {
        k -= 1;
        non_hex |= !s[k].is_ascii_hexdigit();
    }
    k < colon && non_hex && (k == 0 || s[k - 1] != ':')
}

/// The longest text of an IPv6 address, in characters.
const IPV6_MAX_LEN: usize = 45;

/// Whether the IPv4 address at `i..end` is the dotted tail of an IPv6 address ("2001:db8::1:192.0.2.1"),
/// which the IPv6 scanner reads as one address with it.
fn ipv6_dotted_tail(s: &[char], i: usize, end: usize) -> bool {
    if i == 0 || s[i - 1] != ':' {
        return false;
    }
    let mut k = i;
    while k > 0 && i - k < IPV6_MAX_LEN && (s[k - 1].is_ascii_hexdigit() || s[k - 1] == ':') {
        k -= 1;
    }
    (k..i).any(|c| ipv6(s, c).is_some_and(|n| c + n >= end))
}

/// The dotted IPv4 tail starting at `start`, whose first octet is the hex group just read:
/// four decimal octets of at most three digits and at most 255, as in `ipv4`.
fn ipv4_tail(s: &[char], start: usize) -> Option<usize> {
    let mut j = start;
    for octet in 0..4 {
        let octet_start = j;
        let mut value: u32 = 0;
        while j < s.len() && digit(s.get(j)) && j - octet_start < 3 {
            value = value * 10 + (s[j] as u32 - '0' as u32);
            j += 1;
        }
        if j == octet_start || value > 255 || digit(s.get(j)) || j - octet_start > 1 && s[octet_start] == '0' {
            return None;
        }
        if octet < 3 {
            if s.get(j) != Some(&'.') {
                return None;
            }
            j += 1;
        }
    }
    Some(j)
}

fn ipv6(s: &[char], i: usize) -> Option<usize> {
    if i > 0 {
        let prev = s[i - 1];
        if token(Some(&prev)) || prev == '.' && digit(i.checked_sub(2).and_then(|p| s.get(p))) {
            return None;
        }
        // A ':' before the start is part of a longer colon run or address, unless it ends a label.
        if prev == ':' && !label_colon(s, i - 1) {
            return None;
        }
    }
    let mut j = i;
    let mut groups = 0usize;
    let mut compressed = false;
    let mut trailing_colon = false;
    if s.get(j) == Some(&':') {
        if s.get(j + 1) != Some(&':') {
            return None;
        }
        compressed = true;
        j += 2;
        if !s.get(j).is_some_and(|c| c.is_ascii_hexdigit()) {
            return (!hex_tail(s, j) && !(s.get(j) == Some(&'.') && digit(s.get(j + 1)))).then_some(j - i);
        }
    }
    loop {
        let start = j;
        let end = hex_group(s, j)?;
        if s.get(end) == Some(&'.') && digit(s.get(end + 1)) {
            j = ipv4_tail(s, start)?;
            groups += 2;
            break;
        }
        groups += 1;
        j = end;
        if s.get(j) != Some(&':') {
            break;
        }
        if s.get(j + 1) == Some(&':') {
            if compressed {
                return None;
            }
            compressed = true;
            j += 2;
            if !s.get(j).is_some_and(|c| c.is_ascii_hexdigit()) {
                break;
            }
        } else if s.get(j + 1).is_some_and(|c| c.is_ascii_hexdigit()) {
            j += 1;
        } else if token(s.get(j + 1)) {
            return None;
        } else {
            // A colon after the address ("2001:db8::1: failed") is punctuation, not part of it.
            trailing_colon = true;
            break;
        }
    }
    if compressed {
        if groups >= 8 {
            return None;
        }
    } else if groups != 8 {
        return None;
    }
    if (!trailing_colon && hex_tail(s, j)) || (s.get(j) == Some(&'.') && digit(s.get(j + 1))) {
        return None;
    }
    Some(j - i)
}

fn scan(f: fn(&[char], usize) -> Option<usize>, text: &[char]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        match f(text, i) {
            Some(n) if n > 0 => {
                out.push(i..i + n);
                i += n;
            }
            _ => i += 1,
        }
    }
    out
}

/// Character ranges of `text` matching `pattern`.
pub fn find(pattern: Pattern, text: &[char]) -> Vec<Range<usize>> {
    let f: fn(&[char], usize) -> Option<usize> = match pattern {
        Pattern::Phone => phone,
        Pattern::Email => email,
        Pattern::CreditCard => credit_card,
        Pattern::Ssn => ssn,
        Pattern::Date => date,
        Pattern::Iban => iban,
        Pattern::Ipv4 => ipv4,
        Pattern::Ipv6 => ipv6,
    };
    if !matches!(pattern, Pattern::Phone | Pattern::CreditCard | Pattern::Ssn) {
        return scan(f, text);
    }
    // The numeric patterns read a copy with dash and digit variants folded, one character for
    // one, so the ranges they return still index `text` (and so the same glyphs).
    let folded = fold_numbers(text);
    let mut out = scan(f, &folded);
    // A dash variant straight after or before a whole number ("555-123-4567—24 hours") is
    // punctuation or a range sign, and read as a hyphen it joins the number to the digits beside
    // it, a run too long for any matcher. So a whole number found with the variants left as they
    // are is kept where the folded reading found nothing covering it.
    let raw = fold_digits(text);
    if raw != folded {
        let overlaps = |a: &Range<usize>, b: &Range<usize>| a.start < b.end && b.start < a.end;
        let extra: Vec<Range<usize>> = scan(f, &raw)
            .into_iter()
            .filter(|r| (pattern != Pattern::Phone || whole_phone(&raw[r.clone()])) && !out.iter().any(|o| overlaps(o, r)))
            .collect();
        out.extend(extra);
        out.sort_by_key(|r| r.start);
    }
    out
}

/// The most entries a word list keeps (Find Text ▸ Multiple words or phrases).
pub const MAX_WORDS: usize = 1000;
/// The most characters an entry keeps.
pub const MAX_WORD_CHARS: usize = 256;

/// A word list from text with one word or phrase per line: trimmed, without empty lines or
/// repeats, in order, at most [`MAX_WORDS`] entries of at most [`MAX_WORD_CHARS`] characters.
pub fn word_list(text: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .map(|l| l.trim().chars().take(MAX_WORD_CHARS).collect::<String>())
        .filter(|w| !w.is_empty() && seen.insert(w.clone()))
        .take(MAX_WORDS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_lists_are_trimmed_unique_and_bounded() {
        assert_eq!(word_list("  John Smith \n\n\tACME\r\nJohn Smith\n  \nő ű"), ["John Smith", "ACME", "ő ű"]);
        let long = "é".repeat(MAX_WORD_CHARS + 10);
        assert_eq!(word_list(&long)[0].chars().count(), MAX_WORD_CHARS);
        let many: String = (0..MAX_WORDS + 50).map(|i| format!("w{i}\n")).collect();
        let list = word_list(&many);
        assert_eq!((list.len(), list.last().map(String::as_str)), (MAX_WORDS, Some("w999")));
        assert!(word_list("").is_empty());
    }

    fn found(p: Pattern, s: &str) -> Vec<String> {
        let c: Vec<char> = s.chars().collect();
        find(p, &c).into_iter().map(|r| c[r].iter().collect()).collect()
    }

    #[test]
    fn email_local_part_may_contain_an_apostrophe() {
        assert_eq!(found(Pattern::Email, "Mail o'brien@example.com today"), ["o'brien@example.com"]);
        assert_eq!(found(Pattern::Email, "Mail 'john@example.com' today"), ["john@example.com"]);
        // Only the leading quote stays outside; the whole local part is matched.
        assert_eq!(found(Pattern::Email, "Mail 'john'@example.com today"), ["john'@example.com"]);
    }

    #[test]
    fn phone_numbers() {
        assert_eq!(
            found(Pattern::Phone, "Call (555) 123-4567 or 555.987.6543, +1 555 222 3333; not 12345 or 5551234567890"),
            ["(555) 123-4567", "555.987.6543", "+1 555 222 3333"]
        );
        // #525: international numbers match whole; "+49" used to stay visible.
        assert_eq!(found(Pattern::Phone, "Tel. +49 2151 123456."), ["+49 2151 123456"]);
        assert_eq!(
            found(Pattern::Phone, "+44 20 7946 0018, +33 1 23 45 67 89, +49 (0) 2151 123456, (0211) 123456, 030 12345678, 01 23 45 67 89"),
            ["+44 20 7946 0018", "+33 1 23 45 67 89", "+49 (0) 2151 123456", "(0211) 123456", "030 12345678", "01 23 45 67 89"]
        );
        // Not phone numbers: day-first dates, decimals, unseparated, too short or too long.
        assert_eq!(
            found(
                Pattern::Phone,
                "on 01.10.2026 or 09-10-2026, ratio 0.1234567, id 0211123456, +4921511234567, +1 234 567, 0211 12, +49 1234 5678 9012 3456"
            ),
            Vec::<String>::new()
        );
    }

    /// #3205: Italian numbers written with a slash, and, after a phone label, without separators.
    #[test]
    fn slashed_and_labelled_unseparated_phone_numbers() {
        let lines = [
            "A tel. 0426 123456",
            "B tel. +39 0426 123456",
            "C cell. 345 1234567",
            "D cell. 3451234567",
            "E tel. 0426/123456",
            "F cell. 345.123.4567",
            "G tel. 0426.123456",
            "H cell. +393451234567",
            "Fax: 0211123456",
            "Telefono 0426/123456",
        ];
        assert_eq!(
            found(Pattern::Phone, &lines.join("\n")),
            [
                "0426 123456",
                "+39 0426 123456",
                "345 1234567",
                "3451234567",
                "0426/123456",
                "345.123.4567",
                "0426.123456",
                "+393451234567",
                "0211123456",
                "0426/123456"
            ]
        );
        // Without a label, or after a word that only ends like one, unseparated numbers stay
        // unmarked; a slash needs a trunk 0 and digits on both sides, and dates stay dates.
        assert_eq!(
            found(
                Pattern::Phone,
                "id 0211123456, +4921511234567, hotel 3451234567, prot. 2024/123456, on 01/10/2026, \
                 tel. 12345, tel 0426/ 123456, +39 0426/123456, tel 0426/12/3456, tel 0426 12/3456"
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    /// Labelled Italian geographic numbers match completely while dates and other digit runs stay unmarked.
    fn labelled_italian_international_slash_numbers_match_whole() {
        for (text, number) in [
            ("tel. +39 0426/123456", "+39 0426/123456"),
            ("Fax: +390426/123456", "+390426/123456"),
            ("Telefono +39 02/12345678", "+39 02/12345678"),
            ("tel. +39 02/1234", "+39 02/1234"),
            ("tel. +39 0426/1234567", "+39 0426/1234567"),
        ] {
            assert_eq!(found(Pattern::Phone, text), [number], "{text}");
        }
        for text in [
            "+39 0426/123456",
            "tel. +39 2024/123456",
            "tel. +39 0/123456789",
            "tel. +39 0426/12/3456",
            "tel. +39 0426 12/3456",
            "tel. +39 0426/ 123456",
            "tel. +39 02/123",
            "tel. +39 0426/12345678",
            "tel. +39 0426/1234567890",
            "tel. +39  0426/123456",
            "tel. +39-0426/123456",
            "tel. +39 -0426/123456",
            "tel. +40 0426/123456",
            "protocol 2024/123456",
            "on 01/10/2026",
        ] {
            assert!(found(Pattern::Phone, text).is_empty(), "{text}");
        }
    }

    #[test]
    fn the_tail_of_a_longer_number_is_not_a_phone_number() {
        // #1884: the last groups of a French social security number, an IBAN and a SIRET used
        // to be marked as phone numbers (and the start left visible). Example numbers.
        for s in ["NIR 1 85 05 78 006 084 36 end", "IBAN FR76 3000 6000 0112 3456 7890 189", "SIRET 123 456 782 00010"] {
            assert_eq!(found(Pattern::Phone, s), Vec::<String>::new(), "{s}");
        }
        assert_eq!(found(Pattern::Phone, "tel 01 23 45 67 89 / +33 1 23 45 67 89"), ["01 23 45 67 89", "+33 1 23 45 67 89"]);
        // Nor the head of a run too long to be one: 28 characters in, this one still goes on.
        assert_eq!(found(Pattern::Phone, "01 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7"), Vec::<String>::new());
    }

    #[test]
    fn emails() {
        assert_eq!(
            found(Pattern::Email, "Write to ada.lovelace+pdf@example.co.uk, or bob@host (no TLD) or x@y.z."),
            ["ada.lovelace+pdf@example.co.uk"]
        );
    }

    #[test]
    fn emails_with_a_leading_punctuation_character() {
        for lead in ["_", "-", ".", "%", "+"] {
            let address = format!("{lead}john@example.com");
            assert_eq!(found(Pattern::Email, &format!("Write to {address} now")), [address.as_str()], "lead {lead:?}");
        }
        // A run of local characters is still matched whole, never from its middle.
        assert_eq!(found(Pattern::Email, "a.b@x.com, foo_john@example.com"), ["a.b@x.com", "foo_john@example.com"]);
        // Punctuation alone is no local part.
        assert_eq!(found(Pattern::Email, "Write to ..@example.com or -@example.com"), Vec::<String>::new());
    }

    #[test]
    fn internationalized_emails() {
        assert_eq!(
            found(Pattern::Email, "Yazın: ayşe.yılmaz@örnek.com.tr, ÇAĞLAR@ŞİRKET.COM.TR; müller@bücher.de, иван@пример.рф, josé@correo.es."),
            ["ayşe.yılmaz@örnek.com.tr", "ÇAĞLAR@ŞİRKET.COM.TR", "müller@bücher.de", "иван@пример.рф", "josé@correo.es"]
        );
        // Text in scripts without spaces stays out of the address around it.
        assert_eq!(found(Pattern::Email, "メールはtaro@example.jpまで、联系support@example.cn谢谢"), ["taro@example.jp", "support@example.cn"]);
        // Still no address without a dot in the domain or with a one-letter or numeric TLD.
        assert_eq!(found(Pattern::Email, "ayşe@örnek, ş@ğ.ü, kişi@alan.123, a@b.c"), Vec::<String>::new());
    }

    /// `s` with each ASCII hyphen replaced by `dash`, and each ASCII digit by its full-width form
    /// when `wide`.
    fn typeset(s: &str, dash: char, wide: bool) -> String {
        s.chars()
            .map(|c| match c {
                '-' => dash,
                '0'..='9' if wide => char::from_u32(u32::from(c) - u32::from('0') + 0xFF10).unwrap(),
                _ => c,
            })
            .collect()
    }

    #[test]
    fn numbers_typeset_with_dash_variants_or_full_width_digits_are_found() {
        let cases = [
            (Pattern::Ssn, "SSN 321-54-9876 on file"),
            (Pattern::Phone, "Call (555) 123-4567 today"),
            (Pattern::Phone, "Tel. +49 2151-123456"),
            (Pattern::CreditCard, "Card 3782-822463-10005 used"),
        ];
        // En dash, em dash, non-breaking hyphen, minus sign, full-width hyphen-minus, and ASCII
        // hyphens between full-width digits.
        let variants = [('\u{2013}', false), ('\u{2014}', false), ('\u{2011}', false), ('\u{2212}', false), ('\u{FF0D}', true), ('-', true)];
        for (pattern, text) in cases {
            let ascii = found(pattern, text);
            assert_eq!(ascii.len(), 1, "{text}");
            for (dash, wide) in variants {
                // The match covers the same characters in the original text, variants and all.
                assert_eq!(found(pattern, &typeset(text, dash, wide)), [typeset(&ascii[0], dash, wide)], "{pattern:?} {dash:?} wide {wide}");
            }
        }
        // Mathematical and segmented digits are digits too.
        assert_eq!(found(Pattern::Ssn, "SSN \u{1D7F9}21-54-9876 and 3\u{1FBF2}1-54-9876"), ["\u{1D7F9}21-54-9876", "3\u{1FBF2}1-54-9876"]);
        // Folding keeps the rules: a full-width digit glued to either end of an SSN makes it part of
        // a longer number.
        assert_eq!(found(Pattern::Ssn, "\u{FF11}321-54-9876 and 321-54-9876\u{FF11}"), Vec::<String>::new());
    }

    #[test]
    fn a_dash_variant_that_joins_no_groups_is_left_as_it_is() {
        // Set off by spaces, a dash stands between two things. Read as a hyphen it would make
        // the number before it the head of a longer run, and the number would go unfound.
        for dash in ['\u{2013}', '\u{2014}', '\u{2212}', '\u{FF0D}'] {
            for text in [format!("Tel.: 0761 8852 {dash} 0"), format!("Fax: 0761 8852 {dash}666"), format!("Tel.: 0761 8852{dash} 0")] {
                assert_eq!(found(Pattern::Phone, &text), ["0761 8852"], "{text}");
            }
            let card = format!("Card 4111 1111 1111 1111 {dash} 12");
            assert_eq!(found(Pattern::CreditCard, &card), ["4111 1111 1111 1111"], "{card}");
        }
        // The same holds after a full stop, and for a dash that is doubled.
        assert_eq!(found(Pattern::Phone, "Tel. 0761 8852.\u{2013}0 and 0761 8852\u{2013}\u{2013}0"), ["0761 8852", "0761 8852"]);
        // Straight between two groups it is a hyphen: the number is found whole, and a longer run
        // of digit groups is still no phone number.
        assert_eq!(found(Pattern::Phone, "Tel.: 0761 8852\u{2013}0"), ["0761 8852\u{2013}0"]);
        assert_eq!(
            found(Pattern::Phone, "(202) 690\u{2013}7890 and +7(903)\u{2011}123\u{2011}45\u{2011}67"),
            ["(202) 690\u{2013}7890", "+7(903)\u{2011}123\u{2011}45\u{2011}67"]
        );
        assert_eq!(found(Pattern::Phone, "Vol. 43 (1995) 1987\u{2013}1999"), Vec::<String>::new());
        // Both in one line: the number's own dashes join its groups, the spaced one ends it.
        assert_eq!(found(Pattern::Phone, "Call 800\u{2013}851\u{2013}3420 \u{2013} 5"), ["800\u{2013}851\u{2013}3420"]);
        // A hyphen joins a group to a bracketed one on either side.
        assert_eq!(found(Pattern::Phone, "Call 1\u{2011}(800)\u{2011}555\u{2011}1234"), ["1\u{2011}(800)\u{2011}555\u{2011}1234"]);
    }

    #[test]
    fn a_whole_number_beside_a_dash_variant_is_still_found() {
        for dash in ['\u{2013}', '\u{2014}'] {
            for (text, want) in [
                ("Call 555-123-4567{}24 hours a day", vec!["555-123-4567"]),
                ("(555) 123-4567{}24 hours", vec!["(555) 123-4567"]),
                ("1-800-555-0199{}7 days", vec!["1-800-555-0199"]),
                ("555-123-4567{}555-987-6543", vec!["555-123-4567", "555-987-6543"]),
                ("(555) 123-4567{}(555) 987-6543", vec!["(555) 123-4567", "(555) 987-6543"]),
                ("555-123-4567{}4570", vec!["555-123-4567"]),
                ("+44 20 7946 0018{}0020", vec!["+44 20 7946 0018"]),
                ("2024{}555-123-4567", vec!["555-123-4567"]),
                ("Call 800\u{2013}851\u{2013}3420 and 800{}851{}3420", vec!["800\u{2013}851\u{2013}3420", "800{}851{}3420"]),
            ] {
                let text = text.replace("{}", &dash.to_string());
                let want: Vec<String> = want.iter().map(|w| w.replace("{}", &dash.to_string())).collect();
                assert_eq!(found(Pattern::Phone, &text), want, "{text}");
            }
            let cards = format!("4111 1111 1111 1111{dash}5500 0000 0000 0004");
            assert_eq!(found(Pattern::CreditCard, &cards), ["4111 1111 1111 1111", "5500 0000 0000 0004"]);
            // A reference with the length of a phone number is still not marked.
            assert_eq!(found(Pattern::Phone, &format!("Vol. 43 (1995) 1987{dash}1999")), Vec::<String>::new());
        }
    }

    #[test]
    fn number_chars_fold_to_ascii() {
        for c in ['\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}', '\u{FE58}', '\u{FE63}', '\u{FF0D}'] {
            assert_eq!(fold_number_char(c), '-', "{c:?}");
        }
        assert_eq!(fold_number_char('\u{FF10}'), '0');
        assert_eq!(fold_number_char('\u{FF19}'), '9');
        assert_eq!(fold_number_char('\u{1D7CE}'), '0');
        assert_eq!(fold_number_char('\u{1D7FF}'), '9');
        assert_eq!(fold_number_char('\u{1FBF9}'), '9');
        // Other characters, native-script digits among them, are left alone.
        for c in ['-', '7', 'a', '\u{0663}', '\u{00B2}', '\u{2460}', '\u{FF21}'] {
            assert_eq!(fold_number_char(c), c, "{c:?}");
        }
    }

    #[test]
    fn email_does_not_fold_dashes() {
        // Only the numeric patterns fold: an en dash is no hyphen in a domain name.
        assert_eq!(found(Pattern::Email, "Mail info@foo\u{2013}bar.com"), Vec::<String>::new());
    }

    #[test]
    fn credit_cards_need_a_valid_checksum() {
        assert_eq!(
            found(Pattern::CreditCard, "Visa 4111 1111 1111 1111, bad 4111 1111 1111 1112, amex 3782-822463-10005"),
            ["4111 1111 1111 1111", "3782-822463-10005"]
        );
    }

    #[test]
    fn credit_card_followed_by_another_number() {
        for tail in ["12/26", "2026", "123", "12 26"] {
            assert_eq!(found(Pattern::CreditCard, &format!("Card 4111 1111 1111 1111 {tail}")), ["4111 1111 1111 1111"], "tail {tail}");
        }
        assert_eq!(found(Pattern::CreditCard, "Card 3782-822463-10005 123"), ["3782-822463-10005"]);
        // A run that is not a card at any group boundary still matches nothing.
        assert_eq!(found(Pattern::CreditCard, "Card 4111 1111 1111 1112 12/26"), Vec::<String>::new());
        // A longer grouped number doesn't match on a card-shaped prefix.
        assert_eq!(found(Pattern::CreditCard, "IBAN 4111 1111 1111 1111 0000 0000"), Vec::<String>::new());
    }

    #[test]
    fn social_security_numbers() {
        assert_eq!(
            found(Pattern::Ssn, "SSN 123-45-6789 and 123 45 6789; invalid 000-12-3456, 666-12-3456, 912-12-3456, 1234-56-7890"),
            ["123-45-6789", "123 45 6789"]
        );
    }

    #[test]
    fn dates() {
        assert_eq!(
            found(Pattern::Date, "Due 10/01/2026, 2026-10-01, 1.10.26, March 5, 2024, Jan. 7 2025 and 5 June 2023; not 10/2026 or Mayday 12"),
            ["10/01/2026", "2026-10-01", "1.10.26", "March 5, 2024", "Jan. 7 2025", "5 June 2023"]
        );
    }

    #[test]
    fn dates_as_people_write_them() {
        for date in [
            "Sept. 5, 2026",
            "5 Sept 2026",
            "September 5th, 2026",
            "MAY 1ST 2026",
            "22nd June 2023",
            "5th of September 2026",
            "5 January, 2024",
            "05-Jan-2024",
            "5-Sept-24",
            "05/Jan/2024",
            "1er mars 2024",
            "12 déc. 2022",
            "14 juill. 2024",
            "3. Okt. 2025",
            "3. Febr. 2025",
            "6. Jänner 2024",
            "1° gennaio 2024",
            "7 ott 2024",
            "2 genn. 2024",
            "12 gen 2024",
            "1º gen 2024",
            "1º-gen-2024",
        ] {
            assert_eq!(found(Pattern::Date, &format!("Born {date}, in Rome.")), [date]);
        }
        let none = "5th May, 12 of 2024, 5th Avenue 2024, 05-Jan/2024, 05-Jan-202, 5than May 2024, Problem set 12 2024, 105th May 2024, Intel Core i7 gen 12 2024, mag 5 2024, Intel laptop 12th Gen 2024, 3rd of mag 2024, 5th-gen-2024";
        assert_eq!(found(Pattern::Date, none), Vec::<String>::new());
    }

    #[test]
    fn dates_with_turkish_month_names_in_any_case() {
        assert_eq!(
            found(Pattern::Date, "Tarih: 10 Ekim 2026, 3 Mayıs 2025, 5 Şubat 2024, 5 ŞUBAT 2024, 3 MAYIS 2025, 1 EKİM 2026 ve 9 kasım 2023."),
            ["10 Ekim 2026", "3 Mayıs 2025", "5 Şubat 2024", "5 ŞUBAT 2024", "3 MAYIS 2025", "1 EKİM 2026", "9 kasım 2023"]
        );
        assert_eq!(
            found(Pattern::Date, "12 Oca 2024, 7 Şub. 2025, 30 Ağu 2023, 1 ARA. 2022, 2 Haz 2021"),
            ["12 Oca 2024", "7 Şub. 2025", "30 Ağu 2023", "1 ARA. 2022", "2 Haz 2021"]
        );
        // Words that only start like a month, or a month without a day and year, stay.
        assert_eq!(
            found(Pattern::Date, "5 Martı 2024, Ekimde 2026, 3 Mayısta 2025, ara 2024, Kasım ayında, 12 Aralık, Aralık 2024"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn dates_with_german_french_and_italian_month_names() {
        assert_eq!(
            found(Pattern::Date, "am 10. Oktober 2026, 3 März 2025, le 14 juillet 2024, 1 août 2023, il 25 dicembre 2022"),
            ["10. Oktober 2026", "3 März 2025", "14 juillet 2024", "1 août 2023", "25 dicembre 2022"]
        );
        // "Mai" alone, a dotted day without a month and an unknown word are not dates.
        assert_eq!(found(Pattern::Date, "Mai 2024, Kapitel 5. Absatz 2024, 5 Oktoberfest 2024"), Vec::<String>::new());
    }

    #[test]
    fn case_folding_keeps_one_character_per_character() {
        let s: Vec<char> = "\u{130}\u{131}I\u{15E}".chars().collect();
        assert_eq!(s.iter().copied().map(fold).collect::<String>(), "iii\u{15F}");
    }

    #[test]
    fn iban_matches_compact_spaced_and_rejects_near_matches() {
        assert_eq!(Pattern::from_id("iban").map(Pattern::id), Some("iban"));

        // Spaced and compact IBANs match, a wrong check digit is rejected ("DE89
        // 3704 0044 0532 0130 00" and "DE89370400440532013000" match, "...01"
        // does not).
        if let Some(iban_pattern) = Pattern::from_id("iban") {
            // Spaced IBAN (valid German IBAN: DE89 3704 0044 0532 0130 00)
            assert_eq!(found(iban_pattern, "DE89 3704 0044 0532 0130 00"), vec!["DE89 3704 0044 0532 0130 00"]);
            // Compact IBAN (same number, no spaces)
            assert_eq!(found(iban_pattern, "DE89370400440532013000"), vec!["DE89370400440532013000"]);
            // Wrong check digit should not match (DE89...01 instead of DE89...00)
            assert_eq!(found(iban_pattern, "DE89 3704 0044 0532 0130 01"), Vec::<String>::new());
            // Near match: IBAN followed by extra digits should match only the IBAN
            assert_eq!(found(iban_pattern, "DE89 3704 0044 0532 0130 00 123"), vec!["DE89 3704 0044 0532 0130 00"]);
        }
    }

    #[test]
    fn iban_rejects_unknown_country_code_wrong_length_and_glued_tail() {
        if let Some(iban_pattern) = Pattern::from_id("iban") {
            // Unknown country code: the check digits pass mod-97, but ISO 13616 defines no length for XX.
            assert_eq!(found(iban_pattern, "XX65000000000000000000"), Vec::<String>::new());
            // DE is 22 characters long. This 15-character number passes mod-97 but has
            // the wrong national length, so it must be rejected.
            assert_eq!(found(iban_pattern, "DE8300000000000"), Vec::<String>::new());
            // A valid IBAN glued directly to trailing alphanumerics is not an IBAN.
            assert_eq!(found(iban_pattern, "DE89370400440532013000ABC"), Vec::<String>::new());
            assert_eq!(found(iban_pattern, "ABCDE89370400440532013000"), Vec::<String>::new());
            // Letters in place of the two check digits.
            assert_eq!(found(iban_pattern, "DEAB 3704 0044 0532 0130 00"), Vec::<String>::new());
            // A space-separated suffix does not glue to the IBAN.
            assert_eq!(found(iban_pattern, "DE89 3704 0044 0532 0130 00 123"), vec!["DE89 3704 0044 0532 0130 00"]);
        }
    }

    #[test]
    fn iban_accepts_spaces_only_between_groups_of_four() {
        // A code followed by ordinary words: the words end the run, so nothing is marked.
        for s in [
            "Flight BA37 leaves at noon from gate four",
            "Flight BA30 leaves at noon",
            "Gate BA45 leaves at noon",
            "BA72 have water are word",
            "GB00 their an her make that",
            "SI30 write can all more",
        ] {
            assert_eq!(found(Pattern::Iban, s), Vec::<String>::new(), "{s}");
        }
        // A valid IBAN with a space in the wrong place, or two spaces, is not marked.
        for s in ["DE89 3704 0044 0532 013 000", "DE89 3704 0044 0532 0 13000", "DE8 9370 4004 4053 2013 000", "DE89  3704 0044 0532 0130 00"] {
            assert_eq!(found(Pattern::Iban, s), Vec::<String>::new(), "{s}");
        }
        // Any group boundary may be a space or not, and the IBAN inside a sentence is marked alone.
        assert_eq!(found(Pattern::Iban, "DE893704 0044 0532013000"), vec!["DE893704 0044 0532013000"]);
        assert_eq!(found(Pattern::Iban, "Pay to DE89 3704 0044 0532 0130 00 today"), vec!["DE89 3704 0044 0532 0130 00"]);
    }

    /// One example IBAN per country of the SWIFT IBAN registry (release 99).
    const IBAN_REGISTRY_EXAMPLES: [&str; IBAN_LENGTHS.len()] = [
        "AD1200012030200359100100",
        "AE070331234567890123456",
        "AL47212110090000000235698741",
        "AT611904300234573201",
        "AZ21NABZ00000000137010001944",
        "BA391290079401028494",
        "BE68539007547034",
        "BG80BNBG96611020345678",
        "BH67BMAG00001299123456",
        "BI4210000100010000332045181",
        "BR1800360305000010009795493C1",
        "BY13NBRB3600900000002Z00AB00",
        "CH9300762011623852957",
        "CR05015202001026284066",
        "CY17002001280000001200527600",
        "CZ6508000000192000145399",
        "DE89370400440532013000",
        "DJ2100010000000154000100186",
        "DK5000400440116243",
        "DO28BAGR00000001212453611324",
        "EE382200221020145685",
        "EG380019000500000000263180002",
        "ES9121000418450200051332",
        "FI2112345600000785",
        "FK88SC123456789012",
        "FO6264600001631634",
        "FR1420041010050500013M02606",
        "GB29NWBK60161331926819",
        "GE29NB0000000101904917",
        "GI75NWBK000000007099453",
        "GL8964710001000206",
        "GR1601101250000000012300695",
        "GT82TRAJ01020000001210029690",
        "HN88CABF00000000000250005469",
        "HR1210010051863000160",
        "HU42117730161111101800000000",
        "IE29AIBK93115212345678",
        "IL620108000000099999999",
        "IQ98NBIQ850123456789012",
        "IS140159260076545510730339",
        "IT60X0542811101000000123456",
        "JO94CBJO0010000000000131000302",
        "KW81CBKU0000000000001234560101",
        "KZ86125KZT5004100100",
        "LB62099900000001001901229114",
        "LC55HEMM000100010012001200023015",
        "LI21088100002324013AA",
        "LT121000011101001000",
        "LU280019400644750000",
        "LV80BANK0000435195001",
        "LY83002048000020100120361",
        "MC5811222000010123456789030",
        "MD24AG000225100013104168",
        "ME25505000012345678951",
        "MK07250120000058984",
        "MN121234123456789123",
        "MR1300020001010000123456753",
        "MT84MALT011000012345MTLCAST001S",
        "MU17BOMM0101101030300200000MUR",
        "NI45BAPR00000013000003558124",
        "NL91ABNA0417164300",
        "NO9386011117947",
        "OM810180000001299123456",
        "PK36SCBL0000001123456702",
        "PL61109010140000071219812874",
        "PS92PALS000000000400123456702",
        "PT50000201231234567890154",
        "QA58DOHB00001234567890ABCDEFG",
        "RO49AAAA1B31007593840000",
        "RS35260005601001611379",
        "RU0304452522540817810538091310419",
        "SA0380000000608010167519",
        "SC18SSCB11010000000000001497USD",
        "SD2129010501234001",
        "SE4550000000058398257466",
        "SI56263300012039086",
        "SK3112000000198742637541",
        "SM86U0322509800000000270100",
        "SO211000001001000100141",
        "ST68000100010051845310112",
        "SV62CENR00000000000000700025",
        "TL380080012345678910157",
        "TN5910006035183598478831",
        "TR330006100519786457841326",
        "UA213223130000026007233566001",
        "VA59001123000012345678",
        "VG96VPVG0000012345678901",
        "XK051212012345678906",
        "YE15CBYE0001018861234567891234",
    ];

    /// `iban` in the printed form: groups of four separated by single spaces.
    fn printed(iban: &str) -> String {
        iban.chars().collect::<Vec<_>>().chunks(4).map(|group| group.iter().collect::<String>()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn iban_registry_examples_cover_every_country_and_length() {
        let from_examples: Vec<(&str, usize)> = IBAN_REGISTRY_EXAMPLES.iter().map(|e| (&e[..2], e.len())).collect();
        assert_eq!(from_examples.as_slice(), IBAN_LENGTHS.as_slice());
    }

    #[test]
    fn iban_matches_the_registry_example_of_every_country() {
        for example in IBAN_REGISTRY_EXAMPLES {
            assert_eq!(found(Pattern::Iban, example), vec![example], "compact {example}");
            let spaced = printed(example);
            assert_eq!(found(Pattern::Iban, &spaced), vec![spaced.clone()], "printed {spaced}");
        }
    }

    #[test]
    fn iban_rejects_a_registry_example_with_one_digit_changed() {
        for example in IBAN_REGISTRY_EXAMPLES {
            // The last digit becomes the next digit, so the country, the length and the layout stay the same.
            let Some(at) = example.rfind(|c: char| c.is_ascii_digit()) else { continue };
            let digit = example[at..=at].parse::<u32>().unwrap_or(0);
            let changed = format!("{}{}{}", &example[..at], (digit + 1) % 10, &example[at + 1..]);
            assert_eq!(found(Pattern::Iban, &changed), Vec::<String>::new(), "{changed}");
        }
    }

    #[test]
    fn ipv4_and_ipv6_patterns_match_valid_addresses() {
        assert_eq!(Pattern::from_id("ipv4").map(Pattern::id), Some("ipv4"));
        assert_eq!(Pattern::from_id("ipv6").map(Pattern::id), Some("ipv6"));

        if let Some(ipv4) = Pattern::from_id("ipv4") {
            assert_eq!(found(ipv4, "Host 192.168.0.1, backup 8.8.8.8 and loopback 127.0.0.1 today"), ["192.168.0.1", "8.8.8.8", "127.0.0.1"]);
            // An octet above 255, or too few or too many octets, is not an IPv4 address.
            assert_eq!(found(ipv4, "not 256.0.0.1, 300.10.20.30, 192.168.0 or 192.168.0.1.5"), Vec::<String>::new());
        }

        if let Some(ipv6) = Pattern::from_id("ipv6") {
            assert_eq!(
                found(ipv6, "Host 2001:db8::1, loopback ::1 and link fe80::1ff:fe23:4567:890a today"),
                ["2001:db8::1", "::1", "fe80::1ff:fe23:4567:890a"]
            );
            assert_eq!(found(ipv6, "full 2001:0db8:85a3:0000:0000:8a2e:0370:7334"), ["2001:0db8:85a3:0000:0000:8a2e:0370:7334"]);
            // A group that is too long, a non-hex digit or a second "::" is not an IPv6 address.
            assert_eq!(found(ipv6, "not 12345::1, 2001:db8::g1 or 2001:db8::1::2"), Vec::<String>::new());
        }
    }

    #[test]
    fn ipv6_does_not_start_inside_dotted_numeric_token() {
        // A hex group after a digit and a dot is inside a dotted numeric token, not a fresh IPv6 start.
        assert_eq!(found(Pattern::Ipv6, "192.168.0.1::"), Vec::<String>::new());
        assert_eq!(found(Pattern::Ipv6, "Host 192.168.0.1::1 today"), Vec::<String>::new());
        assert_eq!(found(Pattern::Ipv6, "(1::)"), ["1::"]);
        assert_eq!(found(Pattern::Ipv6, "::ffff:192.168.0.1"), ["::ffff:192.168.0.1"]);
    }

    #[test]
    fn ipv6_leading_double_colon_rejects_dot_digit_suffix() {
        // "::.1" is a dotted numeric token, not bare "::" followed by punctuation.
        assert_eq!(found(Pattern::Ipv6, "::.1"), Vec::<String>::new());
        assert_eq!(found(Pattern::Ipv6, "Host ::.1 today"), Vec::<String>::new());
        assert_eq!(found(Pattern::Ipv6, "::"), ["::"]);
    }

    #[test]
    fn ipv6_ends_before_a_colon_and_starts_after_a_label() {
        // A colon after the address is punctuation.
        assert_eq!(found(Pattern::Ipv6, "host 2001:db8::1: failed"), ["2001:db8::1"]);
        assert_eq!(found(Pattern::Ipv6, "Listen ::1: connection refused"), ["::1"]);
        assert_eq!(found(Pattern::Ipv6, "1:2:3:4:5:6:7:8: z"), ["1:2:3:4:5:6:7:8"]);
        // An address straight after a label is found, but not inside a longer run of groups.
        assert_eq!(found(Pattern::Ipv6, "IPv6:2001:db8::1"), ["2001:db8::1"]);
        assert_eq!(found(Pattern::Ipv6, "Address:fe80::1"), ["fe80::1"]);
        assert_eq!(found(Pattern::Ipv6, "1:2:3:4:5:6:7:8::"), Vec::<String>::new());
        assert_eq!(found(Pattern::Ipv6, "std::vector"), Vec::<String>::new());
    }

    #[test]
    fn ipv6_malformed_middle_group_does_not_leave_a_suffix_match() {
        // "12g4" is a malformed group inside the run, not a label, so "5678::9" is no address.
        for s in ["2001:db8:12g4:5678::9", "Host 2001:db8:12g4:5678::9 today", "2001:db8:xyz:5678::9"] {
            assert_eq!(found(Pattern::Ipv6, s), Vec::<String>::new(), "{s}");
        }
        // A label at the start of a token still ends in a fresh address.
        assert_eq!(found(Pattern::Ipv6, "addr IPv6:2001:db8::1"), ["2001:db8::1"]);
        assert_eq!(found(Pattern::Ipv6, "IPv6:2001:db8::1"), ["2001:db8::1"]);
    }

    #[test]
    fn ipv4_is_not_the_dotted_tail_of_an_ipv6_address() {
        for s in ["2001:db8:1:2:3:4:192.0.2.1", "Host ::ffff:192.0.2.1 today", "64:ff9b::192.0.2.1"] {
            assert_eq!(found(Pattern::Ipv4, s), Vec::<String>::new(), "{s}");
            assert_eq!(found(Pattern::Ipv6, s).len(), 1, "{s}");
        }
        assert_eq!(found(Pattern::Ipv6, "2001:db8:1:2:3:4:192.0.2.1"), ["2001:db8:1:2:3:4:192.0.2.1"]);
        // A standalone address after a label or before a port stays.
        assert_eq!(found(Pattern::Ipv4, "IPv4:192.0.2.1"), ["192.0.2.1"]);
        assert_eq!(found(Pattern::Ipv4, "host:192.0.2.1:8080"), ["192.0.2.1"]);
        assert_eq!(found(Pattern::Ipv4, "Bad:192.0.2.1"), ["192.0.2.1"]);
        assert_eq!(found(Pattern::Ipv4, "192.0.2.1:8080"), ["192.0.2.1"]);
        assert_eq!(found(Pattern::Ipv4, "1:2:3:192.0.2.1"), ["192.0.2.1"]);
    }

    #[test]
    fn ip_addresses_are_not_found_inside_identifiers_with_underscores() {
        for s in ["foo_1.2.3.4", "1.2.3.4_", "foo_1.2.3.4_bar"] {
            assert_eq!(found(Pattern::Ipv4, s), Vec::<String>::new(), "{s}");
        }
        for s in ["x_::1", "::1_", "x_fe80::1"] {
            assert_eq!(found(Pattern::Ipv6, s), Vec::<String>::new(), "{s}");
        }
        assert_eq!(found(Pattern::Ipv4, "(1.2.3.4)"), ["1.2.3.4"]);
    }

    #[test]
    fn ipv4_octets_reject_leading_zeros() {
        // A multi-digit octet starting with 0 is not a valid IPv4 octet, in any position.
        for s in ["01.2.3.4", "1.02.3.4", "1.2.03.4", "1.2.3.04", "00.0.0.0", "001.2.3.4", "192.168.001.1"] {
            assert_eq!(found(Pattern::Ipv4, s), Vec::<String>::new(), "{s}");
        }
        // The dotted tail of an IPv6 address rejects them too.
        for s in ["::ffff:01.2.3.4", "::ffff:1.02.3.4", "::ffff:1.2.03.4", "::ffff:1.2.3.04", "::ffff:192.168.001.1"] {
            assert_eq!(found(Pattern::Ipv6, s), Vec::<String>::new(), "{s}");
        }
        // A single zero octet stays valid, in both parsers.
        assert_eq!(found(Pattern::Ipv4, "0.0.0.0"), ["0.0.0.0"]);
        assert_eq!(found(Pattern::Ipv4, "192.168.0.1"), ["192.168.0.1"]);
        assert_eq!(found(Pattern::Ipv6, "::ffff:0.0.0.0"), ["::ffff:0.0.0.0"]);
        assert_eq!(found(Pattern::Ipv6, "::ffff:192.168.0.1"), ["::ffff:192.168.0.1"]);
    }
}
