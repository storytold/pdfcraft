//! National identification numbers: the UK National Insurance and NHS numbers, the Canadian
//! Social Insurance Number, the German tax ID and pension insurance number, the French social
//! security number (NIR) and the Australian Medicare card number. Each is matched in the forms
//! its issuer prints, compact or grouped, and kept only if its check digit holds (for the
//! National Insurance number, which has none, its prefix and suffix rules).

use super::{digit, luhn};

/// One way a number is written. In `template`, `d` is a digit, `L` an uppercase ASCII letter,
/// `x` a digit or the `A`/`B` of a Corsican département, and `_` a separator; every separator in
/// one match is the same character.
struct Form {
    template: &'static str,
    /// Matches only after a label ("SIN: 130692544"): the bare digits are too common.
    after_label: bool,
}

const fn form(template: &'static str) -> Form {
    Form { template, after_label: false }
}

const fn labelled(template: &'static str) -> Form {
    Form { template, after_label: true }
}

struct Id {
    /// Longest first.
    forms: &'static [Form],
    seps: &'static [char],
    /// Lowercase words, one of which a labelled form needs before it. Any form after one of them
    /// may also stand beside a number the size of its own end group, or look like a chart's
    /// scale.
    labels: &'static [&'static str],
    /// Whether the characters of a match, without its separators, are a valid number.
    valid: fn(&[char]) -> bool,
}

const SPACES: &[char] = &[' ', '\u{a0}'];

/// HMRC National Insurance Manual, NIM39110: two prefix letters, six digits and a suffix A to D.
const UK_NINO: Id =
    Id { forms: &[form("LL_dd_dd_dd_L"), form("LL_dddddd_L"), form("LLdddddd_L"), form("LLddddddL")], seps: SPACES, labels: &[], valid: uk_nino };

/// NHS Data Dictionary, NHS NUMBER: ten digits, printed 3-3-4, the last a modulus 11 check digit.
const UK_NHS: Id = Id { forms: &[form("ddd_ddd_dddd"), labelled("dddddddddd")], seps: SPACES, labels: &["nhs"], valid: uk_nhs };

/// Nine digits, printed 3-3-3, never starting with 0, the last a modulus 10 (Luhn) check digit
/// (CRA, rejected T4FHSA records, error 3; ESDC, Report on Hirings guide).
const CA_SIN: Id = Id {
    forms: &[form("ddd_ddd_ddd"), labelled("ddddddddd")],
    seps: &[' ', '\u{a0}', '-'],
    labels: &["sin", "nas", "insurance", "sociale"],
    valid: ca_sin,
};

/// ELSTER, "Prüfung der Steuer- und Steueridentifikationsnummer", 2.2; § 139b AO: eleven
/// digits, printed 2-3-3-3 (BZSt), the last an ISO/IEC 7064 MOD 11,10 check digit.
const DE_TAX_ID: Id = Id { forms: &[form("dd_ddd_ddd_ddd"), form("ddddddddddd")], seps: SPACES, labels: &["idnr", "id"], valid: de_tax_id };

/// § 2 VKVV: area number, birth date, initial of the birth name, serial and check digit,
/// printed "65 170839 J 08 8" or with the last three digits together.
const DE_PENSION: Id = Id {
    forms: &[form("dd_dddddd_L_dd_d"), form("dd_dddddd_L_ddd"), form("ddddddddLddd")],
    seps: SPACES,
    labels: &["vsnr", "rvnr"],
    valid: de_pension,
};

/// INSEE, NIR and CleNIR: sex, year and month of birth, département, commune, order number and
/// a two-digit key, printed "1 84 12 76 451 089 46".
const FR_NIR: Id = Id {
    forms: &[form("d_dd_dd_dx_ddd_ddd_dd"), form("ddddddxdddddd_dd"), form("ddddddxdddddddd")],
    seps: SPACES,
    labels: &["nir", "insee", "sociale"],
    valid: fr_nir,
};

/// Australian Digital Health Agency, HI Service conformance profile, appendix E: eight digits,
/// a check digit and an issue number, printed "2123 45670 1".
const AU_MEDICARE: Id = Id { forms: &[form("dddd_ddddd_d"), labelled("dddddddddd")], seps: SPACES, labels: &["medicare"], valid: au_medicare };

pub(super) fn uk_nino_at(s: &[char], i: usize) -> Option<usize> {
    matched(&UK_NINO, s, i)
}

pub(super) fn uk_nhs_at(s: &[char], i: usize) -> Option<usize> {
    matched(&UK_NHS, s, i)
}

pub(super) fn ca_sin_at(s: &[char], i: usize) -> Option<usize> {
    matched(&CA_SIN, s, i)
}

pub(super) fn de_tax_id_at(s: &[char], i: usize) -> Option<usize> {
    matched(&DE_TAX_ID, s, i)
}

pub(super) fn de_pension_at(s: &[char], i: usize) -> Option<usize> {
    matched(&DE_PENSION, s, i)
}

pub(super) fn fr_nir_at(s: &[char], i: usize) -> Option<usize> {
    matched(&FR_NIR, s, i)
}

pub(super) fn au_medicare_at(s: &[char], i: usize) -> Option<usize> {
    matched(&AU_MEDICARE, s, i)
}

/// The length of the number `id` at `i`, standing alone: no letter or digit touches either end,
/// it doesn't follow a country calling code ("+1 555 222 3333" is a phone number), and it isn't
/// part of a longer run of numbers or a chart's scale. A run goes on through anything but a space
/// (a thousands comma, a decimal point, the hyphens of an ISBN), or through a space into a group of
/// the same size as the one beside it (a table row or chart axis, "222 276 371 322"). Page text
/// joins lines with a space, so a different number there is more likely the next line
/// ("SIN 130 692 544" above "12 Main Street") and doesn't stop the match. After a label
/// ("SIN 130 692 544" above "123 Main Street", "SIN: 100 150 200") only the first kind of run
/// does: the label says what the number is.
fn matched(id: &Id, s: &[char], i: usize) -> Option<usize> {
    if i.checked_sub(1).and_then(|p| s.get(p)).is_some_and(|c| c.is_alphanumeric()) || after_calling_code(s, i) {
        return None;
    }
    let mut label = None;
    let mut labelled = || *label.get_or_insert_with(|| after_label(s, i, id.labels));
    let before = run(s, i, -1, id.seps);
    if before == Some(Run::Joined) || before == Some(Run::SameSize) && !labelled() {
        return None;
    }
    for f in id.forms {
        let Some((n, chars)) = read(s, i, f.template, id.seps) else { continue };
        if s.get(i + n).is_some_and(|c| c.is_alphanumeric()) {
            continue;
        }
        let after = run(s, i + n - 1, 1, id.seps);
        if after == Some(Run::Joined) || f.after_label && !labelled() || !(id.valid)(&chars) {
            continue;
        }
        if (after == Some(Run::SameSize) || scale(&s[i..i + n])) && !labelled() {
            continue;
        }
        return Some(n);
    }
    None
}

/// How a number goes on into more digits past one of its ends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    /// Through anything but a space: one longer number.
    Joined,
    /// Through a space into a group as long as the number's own end group: a table row or axis.
    SameSize,
}

/// The digits from `k` in the direction `step` (1 or −1).
fn digits_from(s: &[char], k: usize, step: isize) -> usize {
    let mut n = 0;
    let mut j = Some(k);
    while let Some(at) = j
        && digit(s.get(at))
    {
        n += 1;
        j = at.checked_add_signed(step);
    }
    n
}

/// How the number whose end digit is at `k` goes on, in the direction `step`, into more digits,
/// if it does: through a hyphen, comma, full stop or one of `seps` other than a space, or through
/// a space into a group as long as the number's own end group.
fn run(s: &[char], k: usize, step: isize, seps: &[char]) -> Option<Run> {
    if !digit(s.get(k)) {
        return None;
    }
    let joint = *s.get(k.checked_add_signed(step)?)?;
    let next = k.checked_add_signed(2 * step)?;
    if !digit(s.get(next)) {
        return None;
    }
    if SPACES.contains(&joint) {
        (digits_from(s, next, step) == digits_from(s, k, -step)).then_some(Run::SameSize)
    } else {
        (matches!(joint, '-' | '\u{2010}' | '\u{2011}' | ',' | '.') || seps.contains(&joint)).then_some(Run::Joined)
    }
}

/// Whether the groups of a number are the labels of a chart's scale: three or more groups of
/// digits only, evenly spaced or each the same multiple of the one before ("200 150 100",
/// "256 512 1024").
fn scale(m: &[char]) -> bool {
    let groups: Vec<u64> = m
        .split(|c| !c.is_ascii_digit())
        .filter(|g| !g.is_empty())
        .map(|g| g.iter().fold(0, |n, c| n * 10 + u64::from(c.to_digit(10).unwrap_or(0))))
        .collect();
    let digits = m.iter().filter(|c| c.is_ascii_digit()).count();
    if groups.len() < 3 || m.iter().any(char::is_ascii_alphabetic) || digits != m.iter().filter(|c| !SPACES.contains(c) && **c != '-').count() {
        return false;
    }
    let even = groups.windows(3).all(|w| w[0] != w[1] && w[0] + w[2] == 2 * w[1]);
    let multiple = groups.windows(3).all(|w| w[0] != w[1] && w[0] > 0 && w[0] * w[2] == w[1] * w[1]);
    even || multiple
}

/// Whether "+" and one to three digits stand right before `i`, with one space between.
fn after_calling_code(s: &[char], i: usize) -> bool {
    let Some(end) = i.checked_sub(1) else { return false };
    if !SPACES.contains(&s[end]) {
        return false;
    }
    let n = end.checked_sub(1).map_or(0, |k| digits_from(s, k, -1));
    (1..=3).contains(&n) && end.checked_sub(n + 1).and_then(|p| s.get(p)) == Some(&'+')
}

/// The characters of `template` read at `i`, without separators, and the length read.
fn read(s: &[char], i: usize, template: &str, seps: &[char]) -> Option<(usize, Vec<char>)> {
    let mut j = i;
    let mut sep = None;
    let mut out = Vec::with_capacity(template.len());
    for t in template.chars() {
        let c = *s.get(j)?;
        j += 1;
        if t == '_' {
            if !seps.contains(&c) || sep.is_some_and(|p| p != c) {
                return None;
            }
            sep = Some(c);
            continue;
        }
        let ok = match t {
            'd' => c.is_ascii_digit(),
            'L' => c.is_ascii_uppercase(),
            'x' => c.is_ascii_digit() || c == 'A' || c == 'B',
            _ => false,
        };
        if !ok {
            return None;
        }
        out.push(c);
    }
    Some((j - i, out))
}

/// Words that may come between a label and its number ("NHS No.", "Medicare card number").
const FILLERS: [&str; 6] = ["no", "nr", "num", "number", "numéro", "card"];

/// Whether one of `labels` comes before `i`, up to two filler words between, each word
/// separated from the next by one to four spaces, colons, full stops, hyphens or "#".
fn after_label(s: &[char], i: usize, labels: &[&str]) -> bool {
    let mut end = i;
    for _ in 0..3 {
        let mut j = end;
        while end - j < 4 && j > 0 && matches!(s[j - 1], ' ' | '\u{a0}' | ':' | '.' | '-' | '#') {
            j -= 1;
        }
        let stop = j;
        while stop - j < 12 && j > 0 && s[j - 1].is_alphabetic() {
            j -= 1;
        }
        if j == stop || stop == end || j > 0 && s[j - 1].is_alphanumeric() {
            return false;
        }
        let word: String = s[j..stop].iter().flat_map(|c| c.to_lowercase()).collect();
        if labels.contains(&word.as_str()) {
            return true;
        }
        if !FILLERS.contains(&word.as_str()) {
            return false;
        }
        end = j;
    }
    false
}

fn digits(c: &[char]) -> Vec<u32> {
    c.iter().filter_map(|c| c.to_digit(10)).collect()
}

/// D, F, I, Q, U and V are never prefix letters, nor O the second; BG, GB, KN, NK, NT, TN and
/// ZZ are not used; the suffix is A, B, C or D.
fn uk_nino(c: &[char]) -> bool {
    let (a, b) = (c[0], c[1]);
    let prefix: String = [a, b].iter().collect();
    !"DFIQUV".contains(a)
        && !"DFIOQUV".contains(b)
        && !["BG", "GB", "KN", "NK", "NT", "TN", "ZZ"].contains(&prefix.as_str())
        && ('A'..='D').contains(&c[8])
}

/// The first nine digits weighted 10 down to 2; eleven minus the remainder mod 11 is the check
/// digit, 11 standing for 0 and 10 never issued.
fn uk_nhs(c: &[char]) -> bool {
    let d = digits(c);
    let sum: u32 = d[..9].iter().zip((2..=10).rev()).map(|(d, w)| d * w).sum();
    match 11 - sum % 11 {
        11 => d[9] == 0,
        10 => false,
        check => d[9] == check,
    }
}

fn ca_sin(c: &[char]) -> bool {
    let d = digits(c);
    d[0] != 0 && luhn(&d)
}

/// The first digit is not 0; in the first ten, one digit appears twice or three times and no
/// other repeats (three never all in a row: ELSTER's wording, "never at directly consecutive
/// positions", is read as not all three, which keeps the numbers the stricter reading drops);
/// the eleventh is the ISO/IEC 7064 MOD 11,10 check digit of the first ten.
fn de_tax_id(c: &[char]) -> bool {
    let d = digits(c);
    if d[0] == 0 {
        return false;
    }
    let mut count = [0u8; 10];
    for &x in &d[..10] {
        count[x as usize] += 1;
    }
    let repeated: Vec<usize> = (0..10).filter(|&k| count[k] > 1).collect();
    let [r] = repeated[..] else { return false };
    if count[r] > 3 || count[r] == 3 && d[..10].windows(3).any(|w| w.iter().all(|&x| x as usize == r)) {
        return false;
    }
    let mut product = 10;
    for &x in &d[..10] {
        let sum = match (x + product) % 10 {
            0 => 10,
            s => s,
        };
        product = sum * 2 % 11;
    }
    let check = match 11 - product {
        10 => 0,
        c => c,
    };
    d[10] == check
}

/// The letter replaced by its two-digit position in the alphabet, the twelve digits weighted
/// 2, 1, 2, 5, 7, 1, 2, 1, 2, 1, 2, 1; the digit sums of the products, added, mod 10 are the check
/// digit.
fn de_pension(c: &[char]) -> bool {
    let letter = c[8] as u32 - 'A' as u32 + 1;
    let mut d = digits(&c[..8]);
    d.extend([letter / 10, letter % 10]);
    d.extend(digits(&c[9..11]));
    let sum: u32 = d.iter().zip([2, 1, 2, 5, 7, 1, 2, 1, 2, 1, 2, 1]).map(|(d, w)| (d * w) / 10 + (d * w) % 10).sum();
    c[11].to_digit(10) == Some(sum % 10)
}

/// Sex 1 or 2; a département letter only as 2A or 2B; the key is 97 minus the 13-digit number
/// mod 97, A or B read as 0 and 1 000 000 (A) or 2 000 000 (B) taken off.
fn fr_nir(c: &[char]) -> bool {
    if !matches!(c[0], '1' | '2') || c[6].is_ascii_alphabetic() && c[5] != '2' {
        return false;
    }
    let mut n: u64 = c[..13].iter().fold(0, |n, c| n * 10 + u64::from(c.to_digit(10).unwrap_or(0)));
    n -= match c[6] {
        'A' => 1_000_000,
        'B' => 2_000_000,
        _ => 0,
    };
    let key = digits(&c[13..]);
    u64::from(key[0] * 10 + key[1]) == 97 - n % 97
}

/// The first digit 2 to 6; the first eight weighted 1, 3, 7, 9, 1, 3, 7, 9 and summed, mod 10,
/// are the ninth.
fn au_medicare(c: &[char]) -> bool {
    let d = digits(c);
    let sum: u32 = d[..8].iter().zip([1, 3, 7, 9, 1, 3, 7, 9]).map(|(d, w)| d * w).sum();
    (2..=6).contains(&d[0]) && d[8] == sum % 10
}

#[cfg(test)]
mod tests {
    use super::super::{PATTERNS, Pattern, find};

    fn found(p: Pattern, s: &str) -> Vec<String> {
        let c: Vec<char> = s.chars().collect();
        find(p, &c).into_iter().map(|r| c[r].iter().collect()).collect()
    }

    fn none(p: Pattern, s: &str) {
        assert_eq!(found(p, s), Vec::<String>::new(), "{p:?} in {s:?}");
    }

    #[test]
    fn uk_national_insurance_numbers_follow_the_prefix_and_suffix_rules() {
        assert_eq!(
            found(Pattern::UkNino, "NI AB 12 34 56 C, AB 123456 D, AB123456 A and AB123456B."),
            ["AB 12 34 56 C", "AB 123456 D", "AB123456 A", "AB123456B"]
        );
        // Unused prefixes (BG, GB, NK, TN, ZZ; D, F, I, Q, U, V first; O second), a suffix past D,
        // lowercase, mixed separators, and letters or digits touching either end.
        for s in [
            "GB 12 34 56 A",
            "BG123456A",
            "NK123456A",
            "TN123456A",
            "ZZ123456A",
            "DA123456A",
            "QQ 12 34 56 C",
            "VA123456A",
            "AO123456A",
            "AB123456E",
            "ab123456c",
            "AB 12 34\u{a0}56 C",
            "XAB123456C",
            "AB123456CD",
            "AB1234567C",
        ] {
            none(Pattern::UkNino, s);
        }
    }

    #[test]
    fn nhs_numbers_need_their_modulus_11_check_digit() {
        assert_eq!(found(Pattern::UkNhs, "NHS number 943 476 5919."), ["943 476 5919"]);
        // Unseparated, only after a label.
        assert_eq!(found(Pattern::UkNhs, "NHS No: 9434765919; NHS: 9434765919"), ["9434765919", "9434765919"]);
        // A wrong check digit; a number whose check would be 10, never issued; bare digits; a phone
        // number after its calling code; hyphens; a longer run.
        for s in ["943 476 5918", "100 000 0010", "id 9434765919", "+1 943 476 5919", "943-476-5919", "943 476 59190", "1943 476 5919"] {
            none(Pattern::UkNhs, s);
        }
        // A number inside a run of numbers the same size.
        none(Pattern::UkNhs, "sizes 512 943 476 5919 2048");
        none(Pattern::UkNhs, "VM Memory (MB) 256 512 1024");
        // Next to the number of another line, joined to it by a space.
        assert_eq!(found(Pattern::UkNhs, "Ward 12 943 476 5919 05/01/2024"), ["943 476 5919"]);
    }

    #[test]
    fn canadian_social_insurance_numbers_need_the_luhn_check() {
        assert_eq!(found(Pattern::CaSin, "SIN 130 692 544 or 130-692-544"), ["130 692 544", "130-692-544"]);
        assert_eq!(
            found(Pattern::CaSin, "SIN: 130692544. Social Insurance Number 130692544; NAS #130692544"),
            ["130692544", "130692544", "130692544"]
        );
        // A wrong check digit, a first digit of 0 (never issued), mixed separators, bare digits, and
        // ten digits.
        for s in ["130 692 545", "046 454 286", "130 692-544", "order 130692544", "130 692 5440"] {
            none(Pattern::CaSin, s);
        }
        // Three numbers in a table row or on a chart axis: the run goes on past them, through a
        // separator, a thousands comma or a decimal point.
        for s in ["140 254 222 276 371 322", "220 221 222 222 223 224 224 225", "9,142 895 267,101,325", "sections 801 802 802.01"] {
            none(Pattern::CaSin, s);
        }
        // An ISBN's hyphen, unlike a space, is never a line break; evenly spaced or doubling
        // numbers are a chart's scale.
        for s in ["ISBN 963-592-902-1", "packets 200 150 100 50 0", "Load 100 150 200"] {
            none(Pattern::CaSin, s);
        }
        // Lines before and after that start or end with a number of another size.
        assert_eq!(found(Pattern::CaSin, "Employee 1047 130 692 544 12 Main Street"), ["130 692 544"]);
        // A label outweighs a next line of the same size and a scale-like number.
        assert_eq!(found(Pattern::CaSin, "SIN 130 692 544 123 Main Street"), ["130 692 544"]);
        assert_eq!(found(Pattern::CaSin, "SIN: 100 150 200"), ["100 150 200"]);
        // Typeset with en dashes or full-width digits (#7893), read as hyphens and ASCII digits.
        assert_eq!(found(Pattern::CaSin, "SIN 130–692–544"), ["130–692–544"]);
        assert_eq!(found(Pattern::CaSin, "SIN １３０ ６９２ ５４４"), ["１３０ ６９２ ５４４"]);
        // ...but not a hyphen or comma into more digits.
        for s in ["SIN 130 692 544-1", "SIN 130 692 544,5"] {
            none(Pattern::CaSin, s);
        }
    }

    #[test]
    fn german_tax_ids_need_one_repeated_digit_and_the_iso_7064_check() {
        assert_eq!(found(Pattern::DeTaxId, "IdNr. 86 095 742 719, 47036892816"), ["86 095 742 719", "47036892816"]);
        // A digit three times, two of them together, is issued; all three together is not.
        assert_eq!(found(Pattern::DeTaxId, "65102499798"), ["65102499798"]);
        // A wrong check digit, a leading 0 (ELSTER's test numbers), no repeated digit, three in a row,
        // other grouping, a longer run.
        for s in [
            "86 095 742 718",
            "02476291358",
            "12345678903",
            "88827964157",
            "860 957 427 19",
            "860957427190",
            "reference 86095742719-0",
            "reference 86095742719–0",
        ] {
            none(Pattern::DeTaxId, s);
        }
        // Labelled, it may sit above a line that starts with a number the size of its last group.
        for s in ["IdNr 86 095 742 719 123 Main Street", "Steuer-ID: 86 095 742 719 123 Main Street"] {
            assert_eq!(found(Pattern::DeTaxId, s), ["86 095 742 719"], "{s}");
        }
        none(Pattern::DeTaxId, "86 095 742 719 123 Main Street");
    }

    #[test]
    fn german_pension_insurance_numbers_need_their_check_digit() {
        assert_eq!(
            found(Pattern::DePension, "VSNR 15 070649 C 103, 15 070649 C 10 3 and 15070649C103"),
            ["15 070649 C 103", "15 070649 C 10 3", "15070649C103"]
        );
        for s in ["15 070649 C 104", "15 070649 c 103", "15 070649 C 1033", "X15070649C103"] {
            none(Pattern::DePension, s);
        }
        assert_eq!(found(Pattern::DePension, "RVNR 15 070649 C 103 123 Main Street"), ["15 070649 C 103"]);
    }

    #[test]
    fn french_social_security_numbers_need_their_key() {
        assert_eq!(
            found(Pattern::FrNir, "NIR 1 84 12 76 451 089 46, 1841276451089 46 or 184127645108946"),
            ["1 84 12 76 451 089 46", "1841276451089 46", "184127645108946"]
        );
        // Corsica: 2A and 2B count as 0 with 1 000 000 or 2 000 000 taken off.
        assert_eq!(found(Pattern::FrNir, "2 90 05 2A 004 123 52 / 290052B00412379"), ["2 90 05 2A 004 123 52", "290052B00412379"]);
        // A wrong key, a key computed as if 2A were 20, sex 3, a letter outside 2A/2B.
        for s in ["1 84 12 76 451 089 47", "2 90 05 2A 004 123 25", "3 84 12 76 451 089 43", "1 84 12 3A 451 089 54"] {
            none(Pattern::FrNir, s);
        }
        assert_eq!(found(Pattern::FrNir, "N° de sécurité sociale : 1 84 12 76 451 089 46 12 rue de la Paix"), ["1 84 12 76 451 089 46"]);
    }

    #[test]
    fn australian_medicare_numbers_need_their_check_digit() {
        assert_eq!(found(Pattern::AuMedicare, "Card 2123 45670 1"), ["2123 45670 1"]);
        assert_eq!(found(Pattern::AuMedicare, "Medicare card number: 2123456701"), ["2123456701"]);
        // A wrong check digit, a first digit outside 2 to 6, bare digits.
        for s in ["2123 45671 1", "7123 45675 1", "ref 2123456701"] {
            none(Pattern::AuMedicare, s);
        }
    }

    #[test]
    fn every_national_id_pattern_is_registered_with_its_own_id_and_label() {
        let ids = [Pattern::UkNino, Pattern::UkNhs, Pattern::CaSin, Pattern::DeTaxId, Pattern::DePension, Pattern::FrNir, Pattern::AuMedicare];
        for p in ids {
            assert!(PATTERNS.contains(&p), "{p:?} is not offered");
            assert_eq!(Pattern::from_id(p.id()), Some(p));
        }
        let mut labels: Vec<&str> = PATTERNS.iter().map(|p| p.label()).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), PATTERNS.len(), "two patterns share a label");
    }
}
