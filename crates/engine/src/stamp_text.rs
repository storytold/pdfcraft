//! The text a dynamic stamp writes: `{name}`, `{date}` and `{time}`, each optionally formatted
//! (`{date:YYYY-MM-DD}`), filled in from a [`StampDate`].
//!
//! The filling is a free function over a [`StampDate`] so a dialog can show the very text a
//! placement will write, without owning a `Session` (the Create Custom Stamp dialog's preview).

/// The local date and time a dynamic stamp writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StampDate {
    pub year: u32,
    /// 1–12.
    pub month: u32,
    pub day: u32,
    /// 0–23.
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

const SHORT_MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const FULL_MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

impl StampDate {
    /// The date as the built-in dynamic stamps write it: "Oct 02, 2026".
    pub fn date(self) -> String {
        let month = SHORT_MONTHS.get(self.month.clamp(1, 12) as usize - 1).copied().unwrap_or("Jan");
        format!("{month} {:02}, {}", self.day, self.year)
    }

    /// The time as the built-in dynamic stamps write it: "2:14 pm".
    pub fn time(self) -> String {
        let hour = self.hour % 12;
        let hour = if hour == 0 { 12 } else { hour };
        format!("{hour}:{:02} {}", self.minute, if self.hour < 12 { "am" } else { "pm" })
    }

    /// `format` with the date tokens filled in: `YYYY` `YY` `MMMM` `MMM` `MM` `M` `DD` `D` `HH`
    /// `H` `hh` `h` `mm` `ss` `A` `a`. Any other character is copied.
    pub fn format(self, format: &str) -> String {
        let month = |full: bool| {
            let at = self.month.clamp(1, 12) as usize - 1;
            if full { FULL_MONTHS[at] } else { SHORT_MONTHS[at] }
        };
        let hour12 = {
            let h = self.hour % 12;
            if h == 0 { 12 } else { h }
        };
        let mut out = String::new();
        let mut rest = format;
        while let Some(c) = rest.chars().next() {
            let done = [
                ("YYYY", format!("{:04}", self.year)),
                ("MMMM", month(true).to_owned()),
                ("MMM", month(false).to_owned()),
                ("MM", format!("{:02}", self.month)),
                ("DD", format!("{:02}", self.day)),
                ("HH", format!("{:02}", self.hour)),
                ("hh", format!("{hour12:02}")),
                ("mm", format!("{:02}", self.minute)),
                ("ss", format!("{:02}", self.second)),
                ("YY", format!("{:02}", self.year % 100)),
                ("M", self.month.to_string()),
                ("D", self.day.to_string()),
                ("H", self.hour.to_string()),
                ("h", hour12.to_string()),
                ("A", if self.hour < 12 { "AM" } else { "PM" }.to_owned()),
                ("a", if self.hour < 12 { "am" } else { "pm" }.to_owned()),
            ]
            .into_iter()
            .find(|(token, _)| rest.starts_with(token));
            match done {
                Some((token, text)) => {
                    out.push_str(&text);
                    rest = &rest[token.len()..];
                }
                None => {
                    out.push(c);
                    rest = rest.get(c.len_utf8()..).unwrap_or_default();
                }
            }
        }
        out
    }
}

/// `template` with `{name}` (the `author`), `{date}`, `{time}`, `{date:format}` and
/// `{time:format}` filled in from `date`. A placeholder with no closing `}` stays as written.
/// Cut to [`MAX_STAMP_LINE`](crate::MAX_STAMP_LINE) characters.
pub fn stamp_text(template: &str, author: &str, date: StampDate) -> String {
    // One pass over the template, so a placeholder the author's name happens to contain
    // (`Ada {date}`) stays as written rather than being filled in too.
    let mut filled = String::new();
    let mut rest = template.trim();
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("{name}") {
            filled.push_str(author.trim());
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{date}") {
            filled.push_str(&date.date());
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{time}") {
            filled.push_str(&date.time());
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{date:").or_else(|| rest.strip_prefix("{time:")) {
            rest = match after.find('}') {
                Some(end) => {
                    filled.push_str(&date.format(&after[..end]));
                    &after[end + 1..]
                }
                None => {
                    filled.push('{');
                    &rest[1..]
                }
            };
        } else {
            filled.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
        }
    }
    filled.chars().take(crate::MAX_STAMP_LINE).collect()
}

#[cfg(test)]
mod tests {
    use super::{StampDate, stamp_text};

    /// 2023-11-14 22:13:20, the clock the stamp tests use.
    fn date() -> StampDate {
        StampDate { year: 2023, month: 11, day: 14, hour: 22, minute: 13, second: 20 }
    }

    #[test]
    fn the_built_in_forms_read_as_the_dynamic_stamps_write_them() {
        assert_eq!(date().date(), "Nov 14, 2023");
        assert_eq!(date().time(), "10:13 pm");
        // Midnight is 12 am, noon is 12 pm.
        assert_eq!(StampDate { hour: 0, ..date() }.time(), "12:13 am");
        assert_eq!(StampDate { hour: 12, ..date() }.time(), "12:13 pm");
    }

    #[test]
    fn a_template_fills_every_placeholder_and_keeps_other_text() {
        assert_eq!(stamp_text("Received {date} {time} by {name}", " Ada ", date()), "Received Nov 14, 2023 10:13 pm by Ada");
        assert_eq!(stamp_text("{date:YYYY-MM-DD}", "", date()), "2023-11-14");
        assert_eq!(stamp_text("{time:HH:mm:ss}", "", date()), "22:13:20");
        // A placeholder inside the author's name is kept as written.
        assert_eq!(stamp_text("By {name}", "Ada {date}", date()), "By Ada {date}");
        // An unclosed placeholder stays as written.
        assert_eq!(stamp_text("{date:YYYY", "", date()), "{date:YYYY");
    }
}
