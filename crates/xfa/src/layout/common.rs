use std::cell::{Cell, RefCell};

use super::items::{Action, BorderShape, Item, Rounded, Widget, WidgetBorder};
use super::{DataNode, DataPath, HashMap, HashSet, Layout, MAX_DEPTH, Node, Rect, Script, Template, Ui, data_path, date_letters, iso_to_pattern};
use crate::data::{canonical_to_pattern, data_date_letters, data_to_iso, fields_with_ids, is_time_field, time_letters};

/// The value of each field with an `id`, for the rich text that embeds it (floating fields,
/// XFA 3.3 pp. 221–222, p. 1222), with its data path and its template default: the data's value
/// as the field shows it (a multi-select list's picks on separate lines), else the default.
pub(crate) fn collect_values<'t>(tpl: &'t Template, data: Option<&DataNode>) -> HashMap<String, EmbedSource<'t>> {
    let mut out = HashMap::new();
    for (id, som, f) in fields_with_ids(tpl) {
        let path = data_path(tpl, &som);
        // Floating fields use the display picture, and the edit picture only without one (p. 221):
        // a time in a display picture this doesn't read stays as it is.
        // A date display picture stays with the date branch, whatever the edit picture is.
        let date_display = f.display_picture.as_deref().and_then(date_letters).is_some();
        let picture = if is_time_field(f) && f.data_picture.is_none() && !date_display {
            // A bind picture may reorder the components, so only assume canonical data without one.
            f.display_picture.as_deref().or(f.picture.as_deref()).and_then(time_letters).map(EmbedPicture::Time)
        } else if f.ui == Ui::DateTimeEdit {
            f.display_picture.as_deref().or(f.picture.as_deref()).and_then(date_letters).map(|p| EmbedPicture::Date(p, data_date_letters(f)))
        } else {
            (f.ui == Ui::NumericEdit && f.data_picture.is_none() && f.display_picture.is_none())
                .then_some(EmbedPicture::Decimal { plain_default: matches!(f.value, super::Value::Text(_)) })
        };
        let labels = (f.ui == Ui::ChoiceList && !f.item_values.is_empty()).then(|| ChoiceLabels::new(f));
        let mut src =
            EmbedSource { labels, path, default: f.value.plain().unwrap_or_default(), value: String::new(), picture, labelled: RefCell::new(None) };
        src.value = src.shown(src.data_value(data, &src.path));
        out.insert(id.to_string(), src);
    }
    out
}

/// Plain decimal display for canonical numeric data (#8368). Shift the point in the
/// original digits so a large integer never rounds through a binary float. Bound both
/// the work and the added zeros, even for an exponent supplied by a tiny data node.
pub(super) fn expand_exponent(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.len() > 128 {
        return None;
    }
    let (mantissa, power) = text.split_once(['e', 'E'])?;
    let shift = power.parse::<i32>().ok().filter(|n| (-128..=128).contains(n))?;
    let sign = if mantissa.starts_with('-') { "-" } else { "" };
    let unsigned = mantissa.strip_prefix(['+', '-']).unwrap_or(mantissa);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let point = i32::try_from(whole.len()).ok()?.checked_add(shift)?;
    let plain = if point <= 0 {
        format!("0.{}{digits}", "0".repeat(point.unsigned_abs() as usize))
    } else {
        let at = usize::try_from(point).ok()?;
        if at >= digits.len() {
            format!("{digits}{}", "0".repeat(at.saturating_sub(digits.len())))
        } else {
            format!("{}.{}", digits.get(..at)?, digits.get(at..)?)
        }
    };
    let (integer, decimals) = plain.split_once('.').unwrap_or((&plain, ""));
    let integer = integer.trim_start_matches('0');
    let decimals = decimals.trim_end_matches('0');
    let mut result = format!("{sign}{}", if integer.is_empty() { "0" } else { integer });
    if !decimals.is_empty() {
        result.push('.');
        result.push_str(decimals);
    }
    Some(result)
}

/// What an embedded field shows: see [`collect_values`].
pub(crate) struct EmbedSource<'t> {
    pub(super) labels: Option<ChoiceLabels<'t>>,
    pub(super) path: DataPath,
    pub(super) default: String,
    /// The value of its first instance, as shown.
    pub(super) value: String,
    picture: Option<EmbedPicture>,
    /// A list's `value` with its saved values shown as labels, as far as the largest budget an
    /// embed has asked: made on the first embed, so a long saved value is not scanned again for
    /// each span that embeds the field (see [`EmbedSource::first_labelled`]).
    labelled: RefCell<Option<LabelCache>>,
}

enum EmbedPicture {
    /// Display pattern and optional data pattern.
    Date(String, Option<String>),
    Time(String),
    Decimal {
        plain_default: bool,
    },
}

/// A list's labelled value as far as one budget took it.
struct LabelCache {
    text: String,
    /// The budget `text` was made for: `text` is the first bytes of the whole, to a character
    /// boundary at or below it.
    budget: usize,
    /// `text` is the whole of the value as shown, not cut by `budget`.
    complete: bool,
}

/// Saved choices in display order. The first matching saved value wins; a saved value with no
/// label of its own (the saved list is longer than the shown one) is kept, without a label,
/// so that it still matches as written and keeps what it matched.
pub(super) struct ChoiceLabels<'t>(HashMap<&'t str, Option<&'t str>>);

impl<'t> ChoiceLabels<'t> {
    pub(super) fn new(f: &'t super::Field) -> Self {
        let mut labels = HashMap::new();
        for (i, code) in f.item_values.iter().enumerate() {
            labels.entry(code.as_str()).or_insert(f.items.get(i).map(String::as_str));
        }
        Self(labels)
    }

    /// The label of the item the saved value `code` names: one that matches as written wins
    /// over one that matches only once the spaces around the data are dropped.
    fn label(&self, code: &str) -> Option<&'t str> {
        self.0.get(code).or_else(|| self.0.get(code.trim())).copied().flatten()
    }

    /// `value`'s saved values, one per line, shown as their labels, one per line; unknown picks
    /// (and saved values with no label) stay as they are, bounded as in [`Self::display`].
    pub(super) fn lines(&self, value: &str, max: usize) -> String {
        self.substitute(value, max, false)
    }

    /// As [`Self::lines`], for text that shows the value as it is stored: a line with no label
    /// keeps its line ending, byte for byte.
    pub(super) fn display(&self, value: &str, max: usize) -> String {
        self.substitute(value, max, true)
    }

    /// As [`Self::display`], and whether all of `value` was shown (false when `max` cut it).
    fn display_checked(&self, value: &str, max: usize) -> (String, bool) {
        self.substitute_checked(value, max, true)
    }

    /// At most `max` bytes. Bound expansion while substituting long labels.
    fn substitute(&self, value: &str, max: usize, keep_ends: bool) -> String {
        self.substitute_checked(value, max, keep_ends).0
    }

    /// [`Self::substitute`], and whether it reached the end of `value`.
    fn substitute_checked(&self, value: &str, max: usize, keep_ends: bool) -> (String, bool) {
        // Appends at most what `max` leaves of `s`; false when `s` was cut.
        fn push(out: &mut String, s: &str, max: usize) -> bool {
            let part = crate::text::prefix(s, max.saturating_sub(out.len()));
            out.push_str(part);
            part.len() == s.len()
        }
        let mut out = String::new();
        let mut done = true;
        let mut rows = value.split_inclusive('\n').peekable();
        while let Some(raw) = rows.next() {
            if out.len() >= max {
                done = false;
                break;
            }
            let code = raw.strip_suffix('\n').map_or(raw, |c| c.strip_suffix('\r').unwrap_or(c));
            let more = rows.peek().is_some();
            let whole = match self.label(code) {
                Some(label) => push(&mut out, label, max) && (!more || push(&mut out, "\n", max)),
                None if keep_ends => push(&mut out, raw, max),
                None => push(&mut out, code, max) && (!more || push(&mut out, "\n", max)),
            };
            if !whole {
                done = false;
                break;
            }
        }
        (out, done)
    }
}

impl EmbedSource<'_> {
    /// The first instance's value as a list shows it, cut to `max` bytes; `None` for a field
    /// that is not a list with saved values. What is kept is no more than the largest `max`
    /// asked so far, and all the fields' kept results together take at most
    /// [`super::MAX_LABEL_CACHE`] bytes (`retained` counts them): past that the result is made
    /// for this ask only. A cut result is made again for an ask beyond the budget it was made for.
    pub(crate) fn first_labelled(&self, max: usize, retained: &Cell<usize>) -> Option<String> {
        let labels = self.labels.as_ref()?;
        let max = max.min(crate::text::MAX_EMBEDDED);
        let mut kept = self.labelled.borrow_mut();
        // What was made for a budget of `budget` bytes holds every byte an ask of `max <= budget`
        // can take; a cut result can be shorter than its budget (a character did not fit).
        if let Some(k) = kept.as_ref().filter(|k| k.complete || max <= k.budget) {
            return Some(crate::text::prefix(&k.text, max).to_string());
        }
        let (text, complete) = labels.display_checked(&self.value, max);
        let old = kept.as_ref().map_or(0, |k| k.text.len());
        let total = retained.get().saturating_sub(old).saturating_add(text.len());
        if total > super::MAX_LABEL_CACHE {
            return Some(text);
        }
        retained.set(total);
        let out = text.clone();
        *kept = Some(LabelCache { text, budget: max, complete });
        Some(out)
    }

    /// The value the data holds at `path` for this field, unless it is blank: a list's saved
    /// values keep their spaces (they may be part of a saved value; [`ChoiceLabels`] tries them
    /// as written first), only the blank lines around them and the line ending after the last
    /// go; any other value is trimmed.
    pub(super) fn data_value(&self, data: Option<&DataNode>, path: &DataPath) -> Option<String> {
        if self.labels.is_none() {
            return data_value(data, path);
        }
        let all = data.and_then(|d| d.value_at(path))?;
        let (mut start, mut end, mut at) = (None, 0, 0);
        for line in all.split_inclusive('\n') {
            if !line.trim().is_empty() {
                start.get_or_insert(at);
                end = at + line.trim_end_matches(['\r', '\n']).len();
            }
            at += line.len();
        }
        all.get(start?..end).map(str::to_string)
    }

    /// What the field shows for the data's value `data` (the default without one).
    pub(super) fn shown(&self, data: Option<String>) -> String {
        match (data, &self.picture) {
            // The page keeps rich defaults as authored, including any exponent.
            (None, Some(EmbedPicture::Decimal { plain_default: false })) => self.default.clone(),
            (value, Some(EmbedPicture::Decimal { .. })) => {
                let v = value.unwrap_or_else(|| self.default.clone());
                expand_exponent(&v).unwrap_or(v)
            }
            (value, Some(EmbedPicture::Time(pattern))) => canonical_to_pattern(value.as_deref().unwrap_or(&self.default), pattern),
            (Some(v), Some(EmbedPicture::Date(pattern, data_pattern))) => iso_to_pattern(&data_to_iso(&v, data_pattern.as_deref()), pattern),
            (Some(v), None) => v,
            // Template defaults are canonical dates (extended or basic ISO form), regardless
            // of how the field binds dates to its data node.
            (None, Some(EmbedPicture::Date(pattern, _))) => super::field::canonical_date_in(&self.default, pattern),
            (None, None) => self.default.clone(),
        }
    }
}

/// The names the template's fields, exclusion groups and the groups' member fields take as
/// written ([`clean_name`]): a name the layout makes up for a repeated field (`Cell4` →
/// `Cell4_2`) must not be one of these, or two fields would share it. (A group's radio buttons
/// are the group's PDF field; a member that isn't one is a PDF field with its own name.)
pub(super) fn collect_names(nodes: &[Node], out: &mut HashSet<String>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for n in nodes {
        match n {
            Node::Field(f) => {
                if let Some(name) = &f.common.name {
                    out.insert(clean_name(name));
                }
            }
            Node::ExclGroup(g) => {
                if let Some(name) = &g.common.name {
                    out.insert(clean_name(name));
                }
                // Its members are drawn as fields with their own names (`draw_field`), so a
                // repeat drawn before the group must not take one.
                for f in &g.fields {
                    if let Some(name) = &f.common.name {
                        out.insert(clean_name(name));
                    }
                }
            }
            Node::Subform(s) => {
                collect_names(&s.children, out, depth + 1);
                if let Some(ps) = &s.page_set {
                    for a in &ps.areas {
                        collect_names(&a.items, out, depth + 1);
                    }
                }
            }
            Node::Area(a) => collect_names(&a.children, out, depth + 1),
            Node::Draw(_) => {}
        }
    }
}

/// `path` with the instance numbers `scope` gives the same names, segment by segment from the
/// root, up to where the two part: the instance of a repeating subform the text is laid out in.
pub(super) fn instance_path(path: &DataPath, scope: &DataPath) -> DataPath {
    let mut at = path.clone();
    for (seg, (name, index)) in at.iter_mut().zip(scope) {
        if seg.0 != *name {
            break;
        }
        seg.1 = *index;
    }
    at
}

/// The value a field shows from `data` at `path`: unless it is blank, the data's wins.
pub(super) fn data_value(data: Option<&DataNode>, path: &DataPath) -> Option<String> {
    data.and_then(|d| d.value_at(path)).map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

pub(super) fn clamp_opt(v: f64, min: Option<f64>, max: Option<f64>) -> f64 {
    let mut v = v;
    if let Some(m) = min {
        v = v.max(m);
    }
    if let Some(m) = max
        && m > 0.0
    {
        v = v.min(m);
    }
    v.max(0.0)
}

/// Does `node` flow through [`Layouter::flow_subform`] (either because it may be split across
/// pages or because it carries a page break or page-area target of its own)?
pub(super) fn flows_as_subform(node: &Node) -> bool {
    matches!(
        node,
        Node::Subform(s)
            if (matches!(s.layout, Layout::Tb | Layout::Table) && s.common.h.is_none())
                || s.break_before_page
                || s.break_after_page
                || s.break_before_target.is_some()
                || s.break_after_target.is_some()
                || s.overflow_target.is_some()
    )
}

/// Top and bottom of an item a page break must not cut (text, a picture, a field); `None`
/// for fills and lines, which are cut at the break.
pub(super) fn solid_extent(item: &Item) -> Option<(f64, f64)> {
    match item {
        Item::Text(s) => Some((s.baseline - s.face.size * 0.8, s.baseline + s.face.size * 0.2)),
        Item::Image { rect, .. } => Some((rect.y, rect.bottom())),
        Item::Widget(w) => Some((w.rect.y, w.rect.bottom())),
        Item::Turned(t) => Some(t.extent),
        Item::Fill { .. } | Item::Line { .. } | Item::Rounded(_) => None,
        Item::Only { item, .. } => solid_extent(item),
    }
}

/// `item` as the part above `cut` and the part below: solid items go whole to the side their
/// top is on, fills and lines crossing the cut are cut in two.
pub(super) fn divide(item: Item, cut: f64) -> (Option<Item>, Option<Item>) {
    if let Item::Only { views, item } = item {
        // Each part shows where the whole did.
        let wrap = |i: Item| Item::Only { views, item: Box::new(i) };
        let (a, b) = divide(*item, cut);
        return (a.map(wrap), b.map(wrap));
    }
    if let Some((top, _)) = solid_extent(&item) {
        return if top < cut - 0.01 { (Some(item), None) } else { (None, Some(item)) };
    }
    match item {
        Item::Fill { rect, color } => {
            if rect.bottom() <= cut + 0.01 {
                (Some(Item::Fill { rect, color }), None)
            } else if rect.y >= cut - 0.01 {
                (None, Some(Item::Fill { rect, color }))
            } else {
                let above = Rect::new(rect.x, rect.y, rect.w, cut - rect.y);
                let below = Rect::new(rect.x, cut, rect.w, rect.bottom() - cut);
                (Some(Item::Fill { rect: above, color }), Some(Item::Fill { rect: below, color }))
            }
        }
        Item::Line { from, to, width, color, dashed } => {
            let (lo, hi) = if from.1 <= to.1 { (from, to) } else { (to, from) };
            if lo.1 >= cut {
                (None, Some(Item::Line { from, to, width, color, dashed }))
            } else if hi.1 <= cut {
                (Some(Item::Line { from, to, width, color, dashed }), None)
            } else {
                // lo.1 < cut < hi.1, so the divisor is positive.
                let t = (cut - lo.1) / (hi.1 - lo.1);
                let mid = (lo.0 + (hi.0 - lo.0) * t, cut);
                (Some(Item::Line { from: lo, to: mid, width, color, dashed }), Some(Item::Line { from: mid, to: hi, width, color, dashed }))
            }
        }
        Item::Rounded(r) => {
            if r.rect.bottom() <= cut + 0.01 {
                (Some(Item::Rounded(r)), None)
            } else if r.rect.y >= cut - 0.01 {
                (None, Some(Item::Rounded(r)))
            } else {
                // Each part keeps the corners on its side, rounded no more than its own height
                // allows, and is open where it was cut.
                let [tl, tr, br, bl] = r.radii;
                let above = Rect::new(r.rect.x, r.rect.y, r.rect.w, cut - r.rect.y);
                let below = Rect::new(r.rect.x, cut, r.rect.w, r.rect.bottom() - cut);
                let fit = |v: f64, h: f64| v.min(h.max(0.0));
                let upper = Rounded { rect: above, radii: [fit(tl, above.h), fit(tr, above.h), 0.0, 0.0], open_bottom: true, ..(*r).clone() };
                let lower = Rounded { rect: below, radii: [0.0, 0.0, fit(br, below.h), fit(bl, below.h)], open_top: true, ..*r };
                (Some(Item::Rounded(Box::new(upper))), Some(Item::Rounded(Box::new(lower))))
            }
        }
        other => (Some(other), None),
    }
}

/// How much of a widget a page break must leave above it for the field to split there: a line of
/// its text.
pub(super) fn split_line(w: &Widget) -> f64 {
    (w.face.size * 1.2).max(1.0)
}

/// The rest of an empty field's widget below a page break: its box and the look of its border.
pub(super) type WidgetRest = (Rect, WidgetBorder);

/// An empty field's widget cut at `cut`: the widget down to the cut, and the rest of its box below
/// it to go on in the following content areas ([`widget_box`] draws each piece of it). A widget the
/// cut doesn't cross stays whole on its side, as does one with no room above the cut for a line of
/// its text: the second item is the widget when it all goes below.
pub(super) fn split_widget(item: Item, cut: f64) -> (Option<Item>, Option<Item>, Option<WidgetRest>) {
    let Item::Widget(mut w) = item else { return (Some(item), None, None) };
    let line = split_line(&w);
    if w.rect.bottom() <= cut + 0.01 {
        return (Some(Item::Widget(w)), None, None);
    }
    if w.rect.y + line > cut {
        return (None, Some(Item::Widget(w)), None);
    }
    let rest = Rect::new(w.rect.x, cut, w.rect.w, w.rect.bottom() - cut);
    w.rect.h = cut - w.rect.y;
    let border = w.border.clone();
    (Some(Item::Widget(w)), None, Some((rest, border)))
}

/// One piece of a split widget's box at `rect`: its fill, and its border closed on every side (a
/// border's default `break="close"`, XFA 3.3 pp. 629–630).
pub(super) fn widget_box(rect: Rect, border: &WidgetBorder) -> Vec<Item> {
    let mut items = Vec::new();
    if let Some(color) = border.fill {
        items.push(Item::Fill { rect, color });
    }
    if let Some(color) = border.color {
        let width = border.width.max(0.0);
        let i = width / 2.0;
        let (x0, y0, x1, y1) = (rect.x + i, rect.y + i, rect.right() - i, rect.bottom() - i);
        // The border's corners in drawing order: each edge joins two in a row.
        let corners: &[(f64, f64)] = match border.shape {
            BorderShape::Full => &[(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)],
            BorderShape::Underline => &[(x0, y1), (x1, y1)],
            BorderShape::None => &[],
        };
        items.extend(corners.windows(2).filter_map(|edge| match *edge {
            [from, to] => Some(Item::Line { from, to, width, color, dashed: false }),
            _ => None,
        }));
    }
    items
}

/// `item` moved by (`dx`, `dy`).
pub(super) fn moved(mut item: Item, dx: f64, dy: f64) -> Item {
    if let Item::Only { views, item: inner } = item {
        return Item::Only { views, item: Box::new(moved(*inner, dx, dy)) };
    }
    match &mut item {
        Item::Fill { rect, .. } | Item::Image { rect, .. } => {
            rect.x += dx;
            rect.y += dy;
        }
        Item::Rounded(r) => {
            r.rect.x += dx;
            r.rect.y += dy;
        }
        Item::Line { from, to, .. } => {
            *from = (from.0 + dx, from.1 + dy);
            *to = (to.0 + dx, to.1 + dy);
        }
        Item::Text(s) => {
            s.x += dx;
            s.baseline += dy;
        }
        Item::Widget(w) => {
            w.rect.x += dx;
            w.rect.y += dy;
        }
        Item::Turned(t) => {
            t.about = (t.about.0 + dx, t.about.1 + dy);
            t.extent = (t.extent.0 + dy, t.extent.1 + dy);
            t.items = std::mem::take(&mut t.items).into_iter().map(|i| moved(i, dx, dy)).collect();
        }
        // Taken apart above.
        Item::Only { .. } => {}
    }
    item
}

pub(super) fn is_row(node: &Node) -> bool {
    matches!(node, Node::Subform(s) if s.layout == Layout::Row)
}

/// The Acrobat date pattern for an XFA picture clause such as `date{YYYY-MM-DD}`.
pub(crate) fn date_pattern(picture: Option<&str>) -> String {
    picture.and_then(date_letters).unwrap_or_else(|| "yyyy-mm-dd".into())
}

/// A field's `formattedValue` for scripts: show a canonical date or time through its first
/// display picture. Keep the raw value when the picture or value is unsupported or unchanged.
pub fn formatted_value(picture: &str, raw: &str) -> Option<String> {
    if picture.trim_start().starts_with("time") {
        let pattern = crate::data::time_letters(picture)?;
        let shown = crate::data::canonical_to_pattern(raw, &pattern);
        return (shown != raw).then_some(shown);
    }
    let first = picture.split('|').next()?.trim();
    let rest = first.strip_prefix("date")?;
    if !rest.starts_with(['{', '(']) {
        return None;
    }
    let pattern = date_pattern(Some(first));
    // A picture with parts this can't show yet (month or weekday names, `MMM` or `EEE`) would
    // leave them as letters: the raw value stands then.
    let shows = |t: &String| !t.chars().all(|c| c.is_ascii_alphabetic()) || matches!(t.as_str(), "yyyy" | "yy" | "mm" | "m" | "dd" | "d");
    if !crate::data::date_tokens(&pattern).iter().all(shows) {
        return None;
    }
    // Only the ISO date's own shape (`2026-10-20`): `2026-1-2` is not one, and stands.
    let b = raw.as_bytes();
    let iso = b.len() == 10 && b.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() });
    if !iso {
        return None;
    }
    let shown = iso_to_pattern(raw, &pattern);
    (shown != raw).then_some(shown)
}

/// The native PDF action a button's click script amounts to (a reset, print, save or link),
/// else the script itself to run; `None` without a click script.
pub(super) fn button_action(scripts: &[Script]) -> Option<Action> {
    let s = scripts.iter().find(|s| s.activity == "click")?;
    let t = &s.text;
    // Only a single-statement idiom becomes a native PDF action; anything else is run by the
    // XFA scripting engine.
    let one = t.trim().trim_end_matches(';');
    let single = !one.contains(';') && !one.contains('\n');
    if !single {
        return (!t.trim().is_empty()).then(|| Action::Script(t.clone()));
    }
    if t.contains("resetData") {
        Some(Action::Reset)
    } else if t.contains("host.print") || t.contains("execMenuItem(\"Print\")") {
        Some(Action::Print)
    } else if t.contains("SaveAs") || t.contains("execMenuItem(\"Save\")") {
        Some(Action::SaveAs)
    } else if let Some(i) = t.find("launchURL(") {
        let rest = &t[i + "launchURL(".len()..];
        let q = rest.find(['"', '\''])?;
        let quote = rest[q..].chars().next()?;
        let body = &rest[q + 1..];
        let end = body.find(quote)?;
        Some(Action::Url(body[..end].to_string()))
    } else if t.trim().is_empty() {
        None
    } else {
        Some(Action::Script(t.clone()))
    }
}

/// A PDF field name: no periods (they separate hierarchy levels), no control characters.
pub(super) fn clean_name(name: &str) -> String {
    let s: String = name.chars().filter(|c| !c.is_control()).map(|c| if c == '.' { '_' } else { c }).collect();
    let s = s.trim().to_string();
    if s.is_empty() { "field".into() } else { s }
}
