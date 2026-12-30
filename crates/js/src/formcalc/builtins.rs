use super::ast::Expr;
use super::dates::{
    MAX_DAYS, civil_from_days, current_local_day, days_from_civil, format_date, parse_date, parse_date_to_last_digit, parse_iso_date,
};
use super::parser::parse;
use super::value::{Val, fixed, is_numeric_text, parse_num};
use super::words::{WordStyle, decode_entities, word_num};
use super::{EVAL_TOO_LONG, Interp, MAX_STRING, R, STRING_TOO_LONG, XfaKind, is_limit};

/// `Encode(s, "html" | "xml")`: the markup characters by name and every character past ASCII
/// as a numeric reference, so "Á" is "&#xc1;" (XFA 3.3 p. 1124).
fn encode_markup(s: &str) -> R<String> {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_ascii() => out.push(c),
            c => out.push_str(&format!("&#x{:x};", u32::from(c))),
        }
        if out.len() > MAX_STRING {
            return Err(STRING_TOO_LONG.into());
        }
    }
    Ok(out)
}

/// A fresh version-4 UUID, in the compact or hyphenated FormCalc representation.
fn random_uuid(dashed: bool) -> R<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("Uuid: randomness unavailable: {e}"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // RFC 9562 variant
    let digits = format!("{:032x}", u128::from_be_bytes(bytes));
    if dashed { Ok(format!("{}-{}-{}-{}-{}", &digits[..8], &digits[8..12], &digits[12..16], &digits[16..20], &digits[20..])) } else { Ok(digits) }
}

/// English credit and debit suffixes on fixed-point numbers (XFA 3.3, p. 1178).
/// Both cases print an uppercase marker. Only uppercase pictures reserve its width.
struct AccountingPicture<'a> {
    digits: &'a str,
    marker: &'static str,
    blank: &'static str,
}

impl<'a> AccountingPicture<'a> {
    fn read(picture: &'a str) -> Option<Self> {
        let body = match picture.strip_prefix("num{").or_else(|| picture.strip_prefix("num(en_US){")) {
            Some(body) => body.strip_suffix('}')?,
            None => picture,
        };
        let (digits, suffix) = body.split_at_checked(body.len().checked_sub(2)?)?;
        let (marker, blank) = match suffix {
            "CR" => ("CR", "  "),
            "DB" => ("DB", "  "),
            "cr" => ("CR", ""),
            "db" => ("DB", ""),
            _ => return None,
        };
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        if !whole.ends_with('9') || !whole.bytes().all(|c| matches!(c, b'9' | b'z' | b',')) || !fraction.bytes().all(|c| c == b'9') {
            return None;
        }
        Some(Self { digits, marker, blank })
    }

    fn parse(&self, input: &str) -> Option<f64> {
        let (amount, negative) = match input.strip_suffix(self.marker) {
            Some(amount) => (amount, true),
            None => (input.strip_suffix(self.blank)?, false),
        };
        // Require the whole magnitude to match. Dropping non-digits here can reverse
        // the sign of a different marker, or accept a second sign.
        let mut bytes = amount.bytes().rev();
        for slot in self.digits.bytes().rev() {
            match (slot, bytes.next()) {
                (b'9' | b'z', Some(b'0'..=b'9')) | (b'z' | b',', None) => {}
                (b'.', Some(b'.')) | (b',', Some(b',')) => {}
                _ => return None,
            }
        }
        if bytes.next().is_some() || amount.starts_with(',') {
            return None;
        }
        let value = amount.replace(',', "").parse::<f64>().ok()?;
        value.is_finite().then_some(if negative { -value } else { value })
    }
}

impl Interp<'_> {
    /// A built-in function: its result is never a string past [`MAX_STRING`], and work on
    /// long strings is charged to the step budget.
    pub(super) fn builtin(&mut self, name: &str, args: &[Expr]) -> R<Val> {
        let v = self.builtin_inner(name, args)?;
        if let Val::Str(s) = &v {
            if s.len() > MAX_STRING {
                return Err(STRING_TOO_LONG.into());
            }
            self.charge((s.len() / 256) as u64)?;
        }
        Ok(v)
    }

    fn builtin_inner(&mut self, name: &str, args: &[Expr]) -> R<Val> {
        let lower = name.to_ascii_lowercase();
        if let Some(value) = self.date_builtin(&lower, args)? {
            return Ok(value);
        }
        if let Some(value) = self.financial_builtin(&lower, args)? {
            return Ok(value);
        }
        if let Some(value) = self.unit_builtin(&lower, args)? {
            return Ok(value);
        }
        Ok(match lower.as_str() {
            // ── arithmetic
            // A null argument (an empty field) gives null, so the field showing it stays empty.
            "abs" => return Ok(self.arg_num_or_null(args, 0)?.map_or(Val::Null, |a| Val::Num(a.abs()))),
            "ceil" => return Ok(self.arg_num_or_null(args, 0)?.map_or(Val::Null, |a| Val::Num(a.ceil()))),
            "floor" => return Ok(self.arg_num_or_null(args, 0)?.map_or(Val::Null, |a| Val::Num(a.floor()))),
            "mod" => {
                let (a, b) = (self.arg_num_or_null(args, 0)?, self.arg_num_or_null(args, 1)?);
                let (Some(a), Some(b)) = (a, b) else { return Ok(Val::Null) };
                if b == 0.0 {
                    return Err("division by zero".into());
                }
                Val::Num(a - b * (a / b).trunc())
            }
            "round" => {
                let Some(a) = self.arg_num_or_null(args, 0)? else {
                    // The places are still evaluated, for what they do.
                    if args.len() > 1 {
                        self.arg(args, 1)?;
                    }
                    return Ok(Val::Null);
                };
                let places = if args.len() > 1 { self.arg_num(args, 1)?.clamp(0.0, 12.0) as i32 } else { 0 };
                let k = 10f64.powi(places);
                let scaled = a * k;
                if scaled.is_finite() { Val::Num(scaled.round() / k) } else { Val::Num(a) }
            }
            "count" => {
                // Non-null values and objects: an empty field doesn't count, a subform does.
                let vals = self.arg_values_keeping(args, true, false)?;
                let counts = |v: &Val| match v {
                    Val::Node(i) => self.node(*i).is_some_and(|n| !matches!(n.kind, XfaKind::Field | XfaKind::ExclGroup) || !n.value.is_empty()),
                    other => !self.is_null(other),
                };
                Val::Num(vals.iter().filter(|v| counts(v)).count() as f64)
            }
            "sum" | "avg" | "max" | "min" => {
                // Nulls are left out; with nothing left the result is null, not 0.
                let vals = self.arg_values(args)?;
                let nums: Vec<f64> = vals.iter().map(|v| self.to_num(v)).collect();
                match lower.as_str() {
                    "sum" => {
                        if nums.is_empty() {
                            Val::Null
                        } else {
                            Val::Num(nums.iter().sum())
                        }
                    }
                    "avg" => {
                        if nums.is_empty() {
                            Val::Null
                        } else {
                            Val::Num(nums.iter().sum::<f64>() / nums.len() as f64)
                        }
                    }
                    "max" => nums.iter().copied().fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x)))).map_or(Val::Null, Val::Num),
                    _ => nums.iter().copied().fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.min(x)))).map_or(Val::Null, Val::Num),
                }
            }
            // ── logical
            "choose" => {
                let i = self.arg_num(args, 0)?;
                if !i.is_finite() || i < 1.0 {
                    return Ok(Val::Null);
                }
                self.arg(args, i as usize)?
            }
            "exists" => {
                let Some(e) = args.first() else { return Ok(Val::Num(0.0)) };
                // A name that resolves to nothing is the answer "no"; a limit the lookup ran
                // into (time, steps, depth, size) still stops the script.
                match self.all_of(e) {
                    Ok(v) => Val::Num(if v.is_empty() { 0.0 } else { 1.0 }),
                    Err(e) if is_limit(&e) => return Err(e),
                    Err(_) => Val::Num(0.0),
                }
            }
            "hasvalue" => {
                let v = self.arg(args, 0)?;
                Val::Num(if self.is_null(&v) || matches!(&v, Val::Str(s) if s.trim().is_empty()) { 0.0 } else { 1.0 })
            }
            "oneof" => {
                let v = self.arg(args, 0)?;
                let rest = self.arg_values(args.get(1..).unwrap_or_default())?;
                let mut hit = false;
                for x in &rest {
                    // Each comparison copies and compares `v`: charged per item.
                    self.charge(self.cost(&v).saturating_add(self.cost(x)).saturating_add(1))?;
                    if self.binary("==", v.clone(), x.clone()).is_ok_and(|r| self.truthy(&r)) {
                        hit = true;
                        break;
                    }
                }
                Val::Num(if hit { 1.0 } else { 0.0 })
            }
            "within" => {
                let v = self.arg(args, 0)?;
                let (lo, hi) = (self.arg(args, 1)?, self.arg(args, 2)?);
                // Within propagates null only from the value being tested (XFA 3.3 p. 1119).
                if self.is_null(&v) {
                    return Ok(Val::Null);
                }
                let ok = self.binary(">=", v.clone(), lo).is_ok_and(|r| self.truthy(&r)) && self.binary("<=", v, hi).is_ok_and(|r| self.truthy(&r));
                Val::Num(if ok { 1.0 } else { 0.0 })
            }
            // ── strings
            "at" => {
                let (s, sub) = (self.arg_str_or_null(args, 0)?, self.arg_str_or_null(args, 1)?);
                let (Some(s), Some(sub)) = (s, sub) else { return Ok(Val::Null) };
                Val::Num(s.find(&sub).map_or(0.0, |b| s[..b].chars().count() as f64 + 1.0))
            }
            "concat" => {
                let mut out = String::new();
                let mut any_value = false;
                for i in 0..args.len() {
                    if let Some(s) = self.arg_str_or_null(args, i)? {
                        any_value = true;
                        out.push_str(&s);
                        if out.len() > MAX_STRING {
                            return Err(STRING_TOO_LONG.into());
                        }
                    }
                }
                if any_value { Val::Str(out) } else { Val::Null }
            }
            "left" => {
                let (s, k) = (self.arg_str_or_null(args, 0)?, self.arg_num_or_null(args, 1)?);
                let (Some(s), Some(k)) = (s, k) else { return Ok(Val::Null) };
                Val::Str(s.chars().take(k.max(0.0) as usize).collect())
            }
            "right" => {
                let (s, k) = (self.arg_str_or_null(args, 0)?, self.arg_num_or_null(args, 1)?);
                let (Some(s), Some(k)) = (s, k) else { return Ok(Val::Null) };
                let len = s.chars().count();
                Val::Str(s.chars().skip(len.saturating_sub(k.max(0.0) as usize)).collect())
            }
            "len" => self.arg_str_or_null(args, 0)?.map_or(Val::Null, |s| Val::Num(s.chars().count() as f64)),
            "lower" => self.arg_str_or_null(args, 0)?.map_or(Val::Null, |s| Val::Str(s.to_lowercase())),
            "upper" => self.arg_str_or_null(args, 0)?.map_or(Val::Null, |s| Val::Str(s.to_uppercase())),
            "ltrim" => self.arg_str_or_null(args, 0)?.map_or(Val::Null, |s| Val::Str(s.trim_start().to_string())),
            "rtrim" => self.arg_str_or_null(args, 0)?.map_or(Val::Null, |s| Val::Str(s.trim_end().to_string())),
            "space" => {
                let Some(k) = self.arg_num_or_null(args, 0)? else { return Ok(Val::Null) };
                let k = k.clamp(0.0, MAX_STRING as f64) as usize;
                Val::Str(" ".repeat(k))
            }
            "str" => {
                let v = self.arg_num_or_null(args, 0)?;
                let width = if args.len() > 1 { self.arg_num(args, 1)?.clamp(0.0, 1000.0) as usize } else { 10 };
                let prec = if args.len() > 2 { self.arg_num(args, 2)?.clamp(0.0, 20.0) as usize } else { 0 };
                let Some(v) = v else { return Ok(Val::Null) };
                let text = fixed(v, prec);
                Val::Str(if text.len() > width { "*".repeat(width) } else { format!("{text:>width$}") })
            }
            "substr" => {
                let s = self.arg_str_or_null(args, 0)?;
                let start = self.arg_num_or_null(args, 1)?;
                let len = self.arg_num_or_null(args, 2)?;
                let (Some(s), Some(start), Some(len)) = (s, start, len) else { return Ok(Val::Null) };
                let start = start.max(1.0) as usize;
                let len = len.max(0.0) as usize;
                Val::Str(s.chars().skip(start - 1).take(len).collect())
            }
            "stuff" => {
                let s = self.arg_str_or_null(args, 0)?;
                let start = self.arg_num_or_null(args, 1)?;
                let del = self.arg_num_or_null(args, 2)?;
                let ins = if args.len() > 3 { self.arg_str(args, 3)? } else { String::new() };
                let (Some(s), Some(start), Some(del)) = (s, start, del) else { return Ok(Val::Null) };
                let start = start.max(1.0) as usize;
                let del = del.max(0.0) as usize;
                let chars: Vec<char> = s.chars().collect();
                let a = start.saturating_sub(1).min(chars.len());
                let b = a.saturating_add(del).min(chars.len());
                let out: String = chars[..a].iter().chain(ins.chars().collect::<Vec<_>>().iter()).chain(chars[b..].iter()).collect();
                if out.len() > MAX_STRING {
                    return Err(STRING_TOO_LONG.into());
                }
                Val::Str(out)
            }
            "replace" => {
                let (s, old) = (self.arg_str_or_null(args, 0)?, self.arg_str_or_null(args, 1)?);
                let new = if args.len() > 2 { self.arg_str(args, 2)? } else { String::new() };
                let (Some(s), Some(old)) = (s, old) else { return Ok(Val::Null) };
                if old.is_empty() {
                    return Ok(Val::Str(s));
                }
                let grown = s.matches(old.as_str()).count().saturating_mul(new.len()).saturating_add(s.len());
                if grown > MAX_STRING {
                    return Err(STRING_TOO_LONG.into());
                }
                Val::Str(s.replace(&old, &new))
            }
            "wordnum" => {
                let v = self.arg_num_or_null(args, 0)?;
                let kind = if args.len() > 1 { self.arg_num_or_null(args, 1)? } else { Some(0.0) };
                // WordNum always spells in English, but a supplied locale still participates
                // in the null check. Evaluate it even when an earlier argument was null.
                if args.len() > 2 {
                    let locale = self.arg(args, 2)?;
                    if self.is_null(&locale) {
                        return Ok(Val::Null);
                    }
                }
                let (Some(v), Some(kind)) = (v, kind) else { return Ok(Val::Null) };
                let style = if kind == 1.0 {
                    WordStyle::Dollars
                } else if kind == 2.0 {
                    WordStyle::DollarsAndCents
                } else {
                    WordStyle::Number
                };
                Val::Str(word_num(v, style))
            }
            "uuid" => {
                let dashed = self.arg_num(args, 0)? == 1.0;
                Val::Str(random_uuid(dashed)?)
            }
            "encode" | "decode" => {
                let s = self.arg_str(args, 0)?;
                let kind = if args.len() > 1 { self.arg_str(args, 1)?.to_ascii_lowercase() } else { "url".into() };
                Val::Str(match (lower.as_str(), kind.as_str()) {
                    ("encode", "html" | "xml") => encode_markup(&s)?,
                    ("decode", "xml") => decode_entities(&s, false),
                    ("decode", "html") => decode_entities(&s, true),
                    ("encode", _) => s
                        .bytes()
                        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
                        .collect(),
                    (_, _) => {
                        let mut out = Vec::new();
                        let b = s.as_bytes();
                        let mut i = 0;
                        while i < b.len() {
                            if b[i] == b'%'
                                && let Some(h) = b
                                    .get(i + 1..i + 3)
                                    .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
                                    .and_then(|h| std::str::from_utf8(h).ok())
                                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                            {
                                out.push(h);
                                i += 3;
                            } else {
                                out.push(b[i]);
                                i += 1;
                            }
                        }
                        String::from_utf8_lossy(&out).into_owned()
                    }
                })
            }
            "format" => {
                // Number pictures: `9` digit, `z` optional digit, `,` separator, `.` point, `$`.
                let pic = self.arg_str(args, 0)?;
                let v = self.arg(args, 1)?;
                if pic.to_ascii_uppercase().contains("YY") || pic.to_ascii_uppercase().contains("DD") {
                    let text = self.to_str(&v);
                    let days = parse_num(&text).filter(|d| is_numeric_text(&text) && d.abs() < MAX_DAYS).map(|d| d as i64);
                    return Ok(match days {
                        Some(d) => {
                            let (y, m, dd) = civil_from_days(d);
                            Val::Str(format_date(y, m, dd, &pic))
                        }
                        None => parse_date(&text, "YYYY-MM-DD").map_or(Val::Str(text), |(y, m, d)| Val::Str(format_date(y, m, d, &pic))),
                    });
                }
                let num = self.to_num(&v);
                let decimals = pic.split_once('.').map_or(0, |(_, f)| f.chars().filter(|c| matches!(c, '9' | 'z' | 'Z')).count()).min(20);
                // `9` in the integer part forces a digit; `z` does not.
                let min_int = pic.split('.').next().map_or(0, |i| i.chars().filter(|c| *c == '9').count()).min(20);
                let width = min_int + if decimals > 0 { decimals + 1 } else { 0 };
                let grouped = pic.contains(',');
                let mut text = format!("{:0>width$}", fixed(num.abs(), decimals));
                if grouped {
                    let (int, frac) = text.split_once('.').map_or((text.as_str(), ""), |(a, b)| (a, b));
                    let mut g = String::new();
                    for (k, c) in int.chars().enumerate() {
                        if k > 0 && (int.len() - k) % 3 == 0 {
                            g.push(',');
                        }
                        g.push(c);
                    }
                    text = if frac.is_empty() { g } else { format!("{g}.{frac}") };
                }
                let nonzero = text.chars().any(|c| ('1'..='9').contains(&c));
                if pic.contains('$') {
                    text = format!("${text}");
                }
                if let Some(account) = AccountingPicture::read(&pic) {
                    text.push_str(if num < 0.0 && nonzero { account.marker } else { account.blank });
                } else if num < 0.0 && nonzero {
                    text = format!("-{text}");
                }
                Val::Str(text)
            }
            "parse" => {
                let pic = self.arg_str(args, 0)?;
                let s = self.arg_str(args, 1)?;
                if pic.to_ascii_uppercase().contains("YY") {
                    // The canonical form of a date is ISO.
                    return Ok(parse_date(&s, &pic).map_or(Val::Null, |(y, m, d)| Val::Str(format_date(y, m, d, "YYYY-MM-DD"))));
                }
                if let Some(account) = AccountingPicture::read(&pic) {
                    return Ok(account.parse(&s).map_or(Val::Null, Val::Num));
                }
                let cleaned: String = s.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
                parse_num(&cleaned).map_or(Val::Null, Val::Num)
            }
            "ref" => {
                let Some(e) = args.first() else { return Ok(Val::Null) };
                self.eval(e)?
            }
            "eval" => {
                let src = self.arg_str(args, 0)?;
                // Its syntax tree, many times the size of its source, is held while it runs and
                // kept for good if it declares a function: a run reads no more source through
                // Eval than one script may hold.
                self.evaluated = self.evaluated.saturating_add(src.len());
                if self.evaluated > crate::MAX_SCRIPT_BYTES {
                    return Err(EVAL_TOO_LONG.into());
                }
                self.charge((src.len() / 16) as u64)?;
                let body = parse(&src)?;
                let (_, v) = self.block(&body)?;
                v
            }
            "get" | "post" | "put" => return Err(format!("{name}: network access is not available to form scripts")),
            _ => return Err(format!("unknown function {name}")),
        })
    }

    fn date_builtin(&mut self, lower: &str, args: &[Expr]) -> R<Option<Val>> {
        // Date2Num must read the same default picture that Num2Date and DateFmt supply.
        const DEFAULT_DATE_PICTURE: &str = "MMM D, YYYY";

        // The conversion functions have a required input, with optional picture and locale
        // arguments. Omission selects defaults; an explicitly supplied null stays null. Read
        // each supported argument exactly once, in order, even if an earlier one was null.
        let (required, maximum) = match lower {
            "date" | "time" => (0, 0),
            "isodate2num" | "isotime2num" => (1, 1),
            "date2num" | "num2date" | "time2num" | "num2time" | "num2gmtime" => (1, 3),
            "datefmt" | "localdatefmt" | "timefmt" | "localtimefmt" => (0, 2),
            _ => return Ok(None),
        };
        let mut values = Vec::with_capacity(maximum);
        for i in 0..args.len().min(maximum).max(required) {
            values.push(self.arg(args, i)?);
        }
        // DateFmt's Returns rule refers only to mandatory arguments, of which it has none.
        if lower != "datefmt" && values.iter().any(|v| self.is_null(v)) {
            return Ok(Some(Val::Null));
        }
        let string = |i| values.get(i).map(|v| self.to_str(v));
        let number = |i| values.get(i).map_or(0.0, |v| self.to_num(v));
        let value = match lower {
            "date" => {
                current_local_day().map(|day| Val::Num(day as f64)).ok_or_else(|| "Date(): the current local day is unavailable".to_string())?
            }
            "time" => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
                    Val::Num(ms.rem_euclid(86_400_000) as f64)
                }
                #[cfg(target_arch = "wasm32")]
                {
                    Val::Num(0.0)
                }
            }
            "date2num" | "isodate2num" => {
                let s = string(0).unwrap_or_default();
                let parsed = if lower == "isodate2num" {
                    // Picture parsing accepts a matching prefix and would skip the ISO time check.
                    parse_iso_date(&s)
                } else {
                    let pictured = match string(1) {
                        Some(pic) => parse_date(&s, &pic),
                        None => parse_date_to_last_digit(&s, DEFAULT_DATE_PICTURE),
                    };
                    pictured.or_else(|| parse_date(&s, "YYYYMMDD")).or_else(|| parse_date(&s, "YYYY-MM-DD"))
                };
                parsed.map_or(Val::Num(0.0), |(y, m, d)| Val::Num(days_from_civil(y, m, d) as f64))
            }
            "num2date" => {
                let days = number(0);
                let pic = string(1).unwrap_or_else(|| DEFAULT_DATE_PICTURE.into());
                if !days.is_finite() || days.abs() >= MAX_DAYS {
                    return Ok(Some(Val::Null));
                }
                let (y, m, d) = civil_from_days(days as i64);
                Val::Str(format_date(y, m, d, &pic))
            }
            "datefmt" | "localdatefmt" => {
                let style = number(0);
                Val::Str(
                    match style as i32 {
                        1 => "M/D/YY",
                        3 => "MMMM D, YYYY",
                        4 => "EEEE, MMMM D, YYYY",
                        _ => DEFAULT_DATE_PICTURE,
                    }
                    .into(),
                )
            }
            "timefmt" | "localtimefmt" => Val::Str("HH:MM:SS".into()),
            "num2time" | "num2gmtime" => {
                let ms = number(0);
                if !ms.is_finite() || ms < 0.0 {
                    return Ok(Some(Val::Null));
                }
                let s = (ms / 1000.0) as u64;
                Val::Str(format!("{:02}:{:02}:{:02}", (s / 3600) % 24, (s / 60) % 60, s % 60))
            }
            "time2num" | "isotime2num" => {
                let s = string(0).unwrap_or_default();
                // ISO 8601 allows a leading "T", a trailing "Z" and fractional seconds.
                let t = s.trim();
                let t = t.strip_prefix(['T', 't']).unwrap_or(t);
                let t = t.strip_suffix(['Z', 'z']).unwrap_or(t);
                let mut parts = t.split(':');
                let mut whole = || parts.next().and_then(|p| p.trim().parse::<u64>().ok()).unwrap_or(0).min(1_000_000);
                let (h, m) = (whole(), whole());
                let sec =
                    parts.next().and_then(|p| p.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0).min(1_000_000.0);
                Val::Num(((h * 3600 + m * 60) * 1000) as f64 + (sec * 1000.0).round())
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    /// Evaluate every required argument in order, even after a null is encountered, so later
    /// arguments still have their side effects. An incomplete set cannot produce a number.
    fn required_numbers<const N: usize>(&mut self, args: &[Expr]) -> R<Option<[f64; N]>> {
        let mut values = [0.0; N];
        let mut complete = true;
        for (i, value) in values.iter_mut().enumerate() {
            match self.arg_num_or_null(args, i)? {
                Some(n) => *value = n,
                None => complete = false,
            }
        }
        Ok(complete.then_some(values))
    }

    fn financial_builtin(&mut self, lower: &str, args: &[Expr]) -> R<Option<Val>> {
        let value = match lower {
            "fv" => {
                let Some([p, r, k]) = self.required_numbers(args)? else { return Ok(Some(Val::Null)) };
                Val::Num(if r == 0.0 { p * k } else { p * (((1.0 + r).powf(k) - 1.0) / r) })
            }
            "pv" => {
                let Some([p, r, k]) = self.required_numbers(args)? else { return Ok(Some(Val::Null)) };
                Val::Num(if r == 0.0 { p * k } else { p * ((1.0 - (1.0 + r).powf(-k)) / r) })
            }
            "pmt" => {
                let Some([pv, r, k]) = self.required_numbers(args)? else { return Ok(Some(Val::Null)) };
                if k <= 0.0 {
                    return Err("Pmt needs a positive number of periods".into());
                }
                Val::Num(if r == 0.0 { pv / k } else { pv * r / (1.0 - (1.0 + r).powf(-k)) })
            }
            "term" => {
                let Some([p, r, fv]) = self.required_numbers(args)? else { return Ok(Some(Val::Null)) };
                if p <= 0.0 || r <= 0.0 || fv <= 0.0 {
                    return Err("Term needs positive arguments".into());
                }
                Val::Num(((fv * r / p) + 1.0).ln() / (1.0 + r).ln())
            }
            "cterm" => {
                let Some([r, fv, pv]) = self.required_numbers(args)? else { return Ok(Some(Val::Null)) };
                if r <= 0.0 || fv <= 0.0 || pv <= 0.0 {
                    return Err("CTerm needs positive arguments".into());
                }
                Val::Num((fv / pv).ln() / (1.0 + r).ln())
            }
            "rate" => {
                let Some([fv, pv, k]) = self.required_numbers(args)? else { return Ok(Some(Val::Null)) };
                if fv <= 0.0 || pv <= 0.0 || k <= 0.0 {
                    return Err("Rate needs positive arguments".into());
                }
                Val::Num((fv / pv).powf(1.0 / k) - 1.0)
            }
            "npv" => {
                let r = self.arg_num_or_null(args, 0)?;
                let flows = self.arg_values_keeping(args.get(1..).unwrap_or_default(), false, true)?;
                let Some(r) = r else { return Ok(Some(Val::Null)) };
                if flows.is_empty() || flows.iter().any(|v| self.is_null(v)) {
                    return Ok(Some(Val::Null));
                }
                Val::Num(flows.iter().enumerate().map(|(i, v)| self.to_num(v) / (1.0 + r).powi(i as i32 + 1)).sum())
            }
            "ipmt" | "ppmt" => {
                let Some([pv, annual, pmt, first, count]) = self.required_numbers(args)? else { return Ok(Some(Val::Null)) };
                let (first, count) = (first.max(1.0), count.max(1.0));
                // The rate is annual and the payments monthly (FormCalc specification, IPmt and PPmt).
                let r = annual / 12.0;
                // A payment below the first month's interest repays nothing, and both answer 0.
                // The margin covers rounding only: the three inputs, `annual / 12.0` and `pv * r`
                // each round by at most half an epsilon, so four epsilons of the interest absorb
                // them. `IPmt(35, 0.12, 0.35, 1, 12)` has `pv * r` = 0.35000000000000003, and its
                // payment still covers the interest. The epsilons multiply first, so an interest
                // near `f64::MAX` keeps a finite margin. An infinite or NaN product keeps a zero
                // margin, so it compares as before.
                let first_interest = pv * r;
                let margin = if first_interest.is_finite() { first_interest.abs() * (4.0 * f64::EPSILON) } else { 0.0 };
                if pmt < first_interest - margin {
                    return Ok(Some(Val::Num(0.0)));
                }
                let (mut balance, mut interest, mut principal) = (pv, 0.0, 0.0);
                for period in 1..=((first + count - 1.0).min(10_000.0) as u32) {
                    self.step()?;
                    let i = balance * r;
                    let p = (pmt - i).min(balance);
                    if period >= first as u32 {
                        interest += i;
                        principal += p;
                    }
                    balance -= p;
                    if balance <= 0.0 {
                        break;
                    }
                }
                Val::Num(if lower == "ipmt" { interest } else { principal })
            }
            "apr" => {
                let Some([principal, payment, periods]) = self.required_numbers(args)? else { return Ok(Some(Val::Null)) };
                if principal <= 0.0 || payment <= 0.0 || periods <= 0.0 {
                    return Err("Apr needs positive arguments".into());
                }
                // Bisection on the monthly rate.
                let (mut lo, mut hi) = (0.0f64, 1.0f64);
                for _ in 0..200 {
                    let mid = (lo + hi) / 2.0;
                    let pmt = if mid == 0.0 { principal / periods } else { principal * mid / (1.0 - (1.0 + mid).powf(-periods)) };
                    if pmt > payment {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                Val::Num((lo + hi) / 2.0 * 12.0)
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    fn unit_builtin(&mut self, lower: &str, args: &[Expr]) -> R<Option<Val>> {
        let value = match lower {
            "unittype" => {
                let s = self.arg_str(args, 0)?;
                let unit: String = s.trim().chars().skip_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+').collect();
                Val::Str(
                    match unit.trim().to_ascii_lowercase().as_str() {
                        "in" | "inch" | "inches" => "in",
                        "mm" | "millimeter" | "millimeters" => "mm",
                        "cm" | "centimeter" | "centimeters" => "cm",
                        "pt" | "point" | "points" => "pt",
                        "pc" | "pica" => "pc",
                        "mp" | "millipoint" | "millipoints" => "mp",
                        // An invalid unit is inches, as the spec says (XFA 3.3 p. 1148).
                        _ => "in",
                    }
                    .into(),
                )
            }
            "unitvalue" => {
                let s = self.arg_str(args, 0)?;
                let to = if args.len() > 1 { self.arg_str(args, 1)? } else { String::new() };
                let v = parse_num(&s).unwrap_or(0.0);
                let unit: String = s.trim().chars().skip_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+').collect();
                let per_in = |u: &str| match u.trim().to_ascii_lowercase().as_str() {
                    "mm" | "millimeter" | "millimeters" => 25.4,
                    "cm" | "centimeter" | "centimeters" => 2.54,
                    "pt" | "point" | "points" => 72.0,
                    "pc" | "pica" => 6.0,
                    "mp" | "millipoint" | "millipoints" => 72_000.0,
                    // No unit, or an invalid one, is inches: an invalid target converts to
                    // inches (XFA 3.3 p. 1149).
                    _ => 1.0,
                };
                let target = if to.trim().is_empty() { unit.clone() } else { to };
                Val::Num(v / per_in(&unit) * per_in(&target))
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}
