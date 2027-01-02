// ── built-in functions ──────────────────────────────────────────────────────────────────────

/// `NaiveDate::num_days_from_ce` of 1900-01-01 minus one: a civil date's day count rebased so
/// that 1900-01-01 is FormCalc day 1 (and 1970-01-01 is day 25_568).
const FORMCALC_EPOCH_FROM_CE: i64 = 693_595;

/// Days in one 400-year Gregorian cycle; the calendar repeats after it.
const DAYS_PER_400_YEARS: i64 = 146_097;

/// FormCalc's current calendar day, according to the host's local time zone.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn current_local_day() -> Option<i64> {
    use chrono::TimeZone;
    use std::time::{SystemTime, UNIX_EPOCH};

    // Date needs whole seconds only. Floor a pre-epoch instant to its second, too.
    let seconds = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok()?,
        Err(e) => -i64::try_from(e.duration().as_secs()).ok()? - i64::from(e.duration().subsec_nanos() != 0),
    };
    let utc = chrono::DateTime::from_timestamp(seconds, 0)?.naive_utc();
    local_day_at(utc, chrono::Local.offset_from_utc_datetime(&utc))
}

#[cfg(target_arch = "wasm32")]
pub(super) fn current_local_day() -> Option<i64> {
    // The browser supplies both the current instant and its offset (minutes west of UTC).
    let now = js_sys::Date::new_0();
    let (millis, minutes) = (now.get_time(), now.get_timezone_offset());
    if !millis.is_finite() || !minutes.is_finite() {
        return None;
    }
    let utc = chrono::DateTime::from_timestamp_millis(millis as i64)?.naive_utc();
    let offset = chrono::FixedOffset::west_opt((minutes as i32).checked_mul(60)?)?;
    local_day_at(utc, offset)
}

fn local_day_at(utc: chrono::NaiveDateTime, offset: chrono::FixedOffset) -> Option<i64> {
    use chrono::Datelike;
    let date = utc.checked_add_offset(offset)?.date();
    Some(days_from_civil(i64::from(date.year()), date.month(), date.day()))
}

#[cfg(test)]
#[test]
fn local_day_uses_the_offset_across_midnight() {
    let utc = chrono::NaiveDate::from_ymd_opt(2024, 3, 1).unwrap().and_hms_opt(0, 30, 0).unwrap();
    let west = chrono::FixedOffset::west_opt(2 * 3600).unwrap();
    let east = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
    assert_eq!(local_day_at(utc, west), Some(days_from_civil(2024, 2, 29)));
    assert_eq!(local_day_at(utc, east), Some(days_from_civil(2024, 3, 1)));
    let late = chrono::NaiveDate::from_ymd_opt(2024, 12, 31).unwrap().and_hms_opt(23, 30, 0).unwrap();
    assert_eq!(local_day_at(late, east), Some(days_from_civil(2025, 1, 1)));
}

/// Days from 1900-01-01 (day 1, as FormCalc counts) to a civil date.
///
/// chrono's `NaiveDate` stops near ±262143, but FormCalc accepts day numbers up to `MAX_DAYS`
/// (years past 270000). The calendar repeats every 400 years, so chrono converts the date
/// within its cycle and whole cycles are added back; the result matches the proleptic Gregorian
/// count for every year. Callers pass dates `parse_date`/`civil_from_days` already validated;
/// anything else reads as 0.
pub(super) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    use chrono::Datelike;
    let (cycles, year) = (i128::from(y.div_euclid(400)), y.rem_euclid(400));
    i32::try_from(year)
        .ok()
        .and_then(|year| chrono::NaiveDate::from_ymd_opt(year, m, d))
        .and_then(|date| {
            let days = i128::from(date.num_days_from_ce()) - i128::from(FORMCALC_EPOCH_FROM_CE) + cycles * i128::from(DAYS_PER_400_YEARS);
            i64::try_from(days).ok()
        })
        .unwrap_or(0)
}

/// The civil date (year, month, day) at FormCalc day number `n` (day 1 is 1900-01-01), for any
/// `n`: chrono converts the day within its 400-year cycle and the cycles are added back as years.
pub(super) fn civil_from_days(n: i64) -> (i64, u32, u32) {
    use chrono::Datelike;
    // Days since CE day 0 (0000-12-31), in i128 so no `n` overflows.
    let from_ce = i128::from(n) + i128::from(FORMCALC_EPOCH_FROM_CE);
    let (cycles, rest) = (from_ce.div_euclid(i128::from(DAYS_PER_400_YEARS)), from_ce.rem_euclid(i128::from(DAYS_PER_400_YEARS)));
    // `rest` is 0..146_097, so CE day `rest` lies in years 0..=400 (day 0 is 0000-12-31).
    let date = i32::try_from(rest).ok().and_then(chrono::NaiveDate::from_num_days_from_ce_opt);
    match date {
        Some(date) => {
            let y = i128::from(date.year()) + cycles * 400;
            (i64::try_from(y).unwrap_or(if y < 0 { i64::MIN } else { i64::MAX }), date.month(), date.day())
        }
        // Unreachable: every `rest` in 0..146_097 is a valid CE day.
        None => (1900, 1, 1),
    }
}

/// Day numbers (and years) beyond this are refused rather than computed.
pub(super) const MAX_DAYS: f64 = 1e8;

/// The century split of a two-digit year (`YY`), XFA picture clauses' default: `00` to `29` are
/// 2000 to 2029 and `30` to `99` are 1930 to 1999 (XFA 3.3, chapter 26, Picture Clause Reference,
/// p. 1171, which makes 30 the default and lets the century split be set otherwise).
const CENTURY_SPLIT: i64 = 30;

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// Characters of the longest month name: all a month token needs to read of the text.
const LONGEST_MONTH: usize = 9;

/// Parse `text` as a date by `picture` (`YYYY-MM-DD`, `MM/DD/YYYY`, `MMM D, YYYY`, …).
pub(super) fn parse_date(text: &str, picture: &str) -> Option<(i64, u32, u32)> {
    parse_picture(text, picture, false)
}

/// As [`parse_date`], but a year that ends the picture takes every digit there, so the years
/// past 9999 that `Num2Date` writes are not cut to four digits.
pub(super) fn parse_date_to_last_digit(text: &str, picture: &str) -> Option<(i64, u32, u32)> {
    parse_picture(text, picture, true)
}

fn parse_picture(text: &str, picture: &str, whole_final_year: bool) -> Option<(i64, u32, u32)> {
    let pic: Vec<char> = picture.chars().collect();
    let txt: Vec<char> = text.trim().chars().collect();
    let (mut y, mut m, mut d) = (None, None, None);
    let (mut i, mut j) = (0, 0);
    while i < pic.len() {
        let c = pic[i].to_ascii_uppercase();
        if c == 'Y' || c == 'M' || c == 'D' {
            let mut run = 1;
            while i + run < pic.len() && pic[i + run].to_ascii_uppercase() == c {
                run += 1;
            }
            i += run;
            if c == 'M' && run >= 3 {
                // Month name: only as much of the text as a name can be, so a picture of many
                // month tokens does not copy the rest of a long text for each of them.
                let rest: String = txt.get(j..).unwrap_or(&[]).iter().take(LONGEST_MONTH).collect();
                let lower = rest.to_ascii_lowercase();
                let found = MONTHS
                    .iter()
                    .position(|name| lower.starts_with(&name.to_ascii_lowercase()) || lower.starts_with(&name[..3].to_ascii_lowercase()));
                let k = found?;
                m = Some(k as u32 + 1);
                let full = MONTHS[k].to_ascii_lowercase();
                j += if lower.starts_with(&full) { full.chars().count() } else { 3 };
                continue;
            }
            let width = if c == 'Y' && whole_final_year && i == pic.len() {
                usize::MAX
            } else if run == 1 {
                2
            } else {
                run
            };
            let mut digits = String::new();
            while j < txt.len() && txt[j].is_ascii_digit() && digits.len() < width {
                digits.push(txt[j]);
                j += 1;
            }
            if digits.is_empty() {
                return None;
            }
            let v: i64 = digits.parse().ok()?;
            match c {
                'Y' => y = Some(if run <= 2 { if v < CENTURY_SPLIT { 2000 + v } else { 1900 + v } } else { v }),
                'M' => m = Some(v as u32),
                _ => d = Some(v as u32),
            }
        } else {
            if txt.get(j) != Some(&pic[i]) {
                return None;
            }
            i += 1;
            j += 1;
        }
    }
    let (y, m, d) = (y?, m.unwrap_or(1), d.unwrap_or(1));
    ((-200_000..=200_000).contains(&y) && (1..=12).contains(&m) && (1..=days_in(y, m)).contains(&d)).then_some((y, m, d))
}

/// FormCalc counts the first millisecond of a GMT day as one (XFA 3.3 pp. 1080, 1099).
/// The standard clock symbols are case-sensitive, including the two pairs of hour
/// symbols and the distinction between a zone name and an ISO offset (pp. 1173–1174).
pub(super) fn format_gmt_time(millis: f64, picture: &str, locale: &str) -> super::R<String> {
    use chrono::Timelike;

    if !(1.0..86_400_001.0).contains(&millis) {
        return Ok(String::new());
    }
    let elapsed = millis as u32 - 1;
    let Some(time) = chrono::NaiveTime::from_num_seconds_from_midnight_opt(elapsed / 1000, elapsed % 1000 * 1_000_000) else {
        return Ok(String::new());
    };
    let picture = picture.strip_prefix("time{").and_then(|p| p.strip_suffix('}')).unwrap_or(picture);
    let english = locale.is_empty() || locale.eq_ignore_ascii_case("en_US") || locale.eq_ignore_ascii_case("en-US");
    let picture = if picture.is_empty() { "h:MM:SS A" } else { picture };
    let mut chars = picture.chars().peekable();
    let mut out = String::new();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.next_if_eq(&c).is_some() {
                out.push(c);
            } else {
                quoted = !quoted;
            }
        } else if quoted || !c.is_ascii_alphabetic() && !matches!(c, '{' | '}' | '|') {
            out.push(c);
        } else {
            let mut width = 1;
            while chars.next_if_eq(&c).is_some() {
                width += 1;
            }
            let (pm, hour) = time.hour12();
            match (c, width) {
                ('A', 1) if english => out.push_str(if pm { "PM" } else { "AM" }),
                ('Z', 1) if english => out.push_str("GMT"),
                ('z', 1 | 2) => out.push('Z'),
                ('F', 3) => out.push_str(&format!("{:03}", time.nanosecond() / 1_000_000)),
                ('h' | 'k' | 'H' | 'K' | 'M' | 'S', 1 | 2) => {
                    let n = match c {
                        'h' => hour,
                        'k' => hour % 12,
                        'K' if time.hour() == 0 => 24,
                        'M' => time.minute(),
                        'S' => time.second(),
                        _ => time.hour(),
                    };
                    out.push_str(&format!("{n:0width$}"));
                }
                _ => return Err("Num2GMTime does not support this time picture or locale".into()),
            }
        }
        if out.len() > super::MAX_STRING {
            return Err(super::STRING_TOO_LONG.into());
        }
    }
    if quoted {
        return Err("an unterminated literal in the Num2GMTime picture".into());
    }
    Ok(out)
}

/// An ISO 8601 calendar date in one of the forms `IsoDate2Num` reads (XFA 3.3, ch. 25,
/// IsoDate2Num): `YYYY[MM[DD]]` or `YYYY[-MM[-DD]]`, alone or as the date half of a date-time
/// (`1997-07-16T20:20:20`). A month or day left out is the first one. Text after a `T` must be
/// an ISO 8601 time of day, so `1996-03T` and `1996-03Tnoon` are not dates.
pub(super) fn parse_iso_date(text: &str) -> Option<(i64, u32, u32)> {
    let text = text.trim();
    let date = match text.split_once('T') {
        Some((date, time)) if is_iso_time(time) => date,
        Some(_) => return None,
        None => text,
    };
    if date.len() > "YYYY-MM-DD".len() {
        return None;
    }
    let shape: String = date.chars().map(|c| if c.is_ascii_digit() { '9' } else { c }).collect();
    let picture = match shape.as_str() {
        "9999" => "YYYY",
        "999999" => "YYYYMM",
        "99999999" => "YYYYMMDD",
        "9999-99" => "YYYY-MM",
        "9999-99-99" => "YYYY-MM-DD",
        _ => return None,
    };
    parse_date(date, picture)
}

/// Whether `text` is an ISO 8601 time of day: `hh`, `hhmm`, `hhmmss`, `hh:mm` or `hh:mm:ss`, then
/// an optional fraction of a second and an optional `Z` or `±hh[[:]mm]` zone.
fn is_iso_time(text: &str) -> bool {
    let (time, zone) = text.find(['Z', 'z', '+', '-']).map_or((text, ""), |i| text.split_at(i));
    let zone_ok = if zone.is_empty() {
        true
    } else if let Some(offset) = zone.strip_prefix(['+', '-']) {
        time_fields(offset).is_some_and(|f| f.len() <= 2 && chrono::NaiveTime::from_hms_opt(f[0], f.get(1).copied().unwrap_or(0), 0).is_some())
    } else {
        zone.eq_ignore_ascii_case("z")
    };
    let (clock, fraction) = time.split_once(['.', ',']).map_or((time, None), |(c, f)| (c, Some(f)));
    let fraction_ok = fraction.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()));
    let clock_ok = time_fields(clock).is_some_and(|f| {
        // IsoDate2Num only keeps the date. Allow leap-second notation at any local
        // minute without rolling the date forward or consulting a leap-second table.
        let second = f.get(2).copied().unwrap_or(0);
        let checked_second = if second == 60 { 59 } else { second };
        (fraction.is_none() || f.len() == 3) && chrono::NaiveTime::from_hms_opt(f[0], f.get(1).copied().unwrap_or(0), checked_second).is_some()
    });
    zone_ok && fraction_ok && clock_ok
}

/// The one to three two-digit fields of `hh`, `hhmm`, `hhmmss`, `hh:mm` or `hh:mm:ss`.
fn time_fields(text: &str) -> Option<Vec<u32>> {
    if text.len() > "hh:mm:ss".len() {
        return None;
    }
    let fields: Vec<&str> = if text.contains(':') {
        text.split(':').collect()
    } else if text.is_ascii() && text.len().is_multiple_of(2) {
        (0..text.len()).step_by(2).map(|i| &text[i..i + 2]).collect()
    } else {
        return None;
    };
    if !(1..=3).contains(&fields.len()) || !fields.iter().all(|f| f.len() == 2 && f.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    fields.iter().map(|f| f.parse().ok()).collect()
}

/// Number of days in month `m` (1-12) of year `y`, leap years included.
pub(crate) fn days_in(y: i64, m: u32) -> u32 {
    // The length of the month from chrono (the first of the next month, less the first of this
    // one). An invalid month keeps the old 31-day default.
    // Month lengths repeat every 400 years, so the year within its cycle is enough (and always
    // in chrono's range, whatever `y` is).
    let y = y.rem_euclid(400);
    let first = |y: i64, m: u32| i32::try_from(y).ok().and_then(|y| chrono::NaiveDate::from_ymd_opt(y, m, 1));
    let next = if m == 12 { first(y + 1, 1) } else { first(y, m + 1) };
    match (first(y, m), next) {
        (Some(a), Some(b)) => (b - a).num_days() as u32,
        _ => 31,
    }
}

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

pub(super) fn format_date(y: i64, m: u32, d: u32, picture: &str) -> String {
    let pic: Vec<char> = picture.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < pic.len() {
        let c = pic[i].to_ascii_uppercase();
        if c == 'Y' || c == 'M' || c == 'D' {
            let mut run = 1;
            while i + run < pic.len() && pic[i + run].to_ascii_uppercase() == c {
                run += 1;
            }
            i += run;
            match (c, run) {
                ('Y', 1 | 2) => out.push_str(&format!("{:02}", y.rem_euclid(100))),
                ('Y', _) => out.push_str(&format!("{y:04}")),
                ('M', 1) => out.push_str(&m.to_string()),
                ('M', 2) => out.push_str(&format!("{m:02}")),
                ('M', 3) => out.push_str(MONTHS.get((m as usize).saturating_sub(1)).map_or("", |n| &n[..3])),
                ('M', _) => out.push_str(MONTHS.get((m as usize).saturating_sub(1)).copied().unwrap_or("")),
                ('D', 1) => out.push_str(&d.to_string()),
                (_, _) => out.push_str(&format!("{d:02}")),
            }
        } else if pic[i] == 'E' {
            let mut run = 1;
            while i + run < pic.len() && pic[i + run] == 'E' {
                run += 1;
            }
            i += run;
            // Day 1 (1900-01-01) was a Monday, so the serial modulo 7 indexes from Sunday.
            let weekday = days_from_civil(y, m, d).rem_euclid(7) as usize;
            match run {
                1 | 2 => out.push_str(&(weekday + 1).to_string()),
                3 => out.push_str(WEEKDAYS.get(weekday).map_or("", |n| &n[..3])),
                _ => out.push_str(WEEKDAYS.get(weekday).copied().unwrap_or("")),
            }
        } else {
            out.push(pic[i]);
            i += 1;
        }
    }
    out
}
