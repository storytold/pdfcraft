//! PDF layout mapping into the shared extracted-text Markdown writer.
use super::flow::{BULLETS, DASHES};
use super::layout::{Cell, Item, Page, Run, items};
use craft_markdown::extracted::{ListMarker, TableCell, Writer};

#[cfg(test)]
pub(crate) use craft_markdown::extracted::{emphasis, paragraph};

impl TableCell for Cell {
    fn text(&self) -> &str {
        &self.text
    }
    fn bold(&self) -> bool {
        self.bold
    }
    fn italic(&self) -> bool {
        self.italic
    }
    fn span(&self) -> usize {
        self.span
    }
}

/// One run of an item's text as the shared writer takes it: text, bold, italic.
type ItemRun = (String, bool, bool);

/// The bullet item a paragraph is, or `None` when it stays a paragraph: a bullet run of its own
/// (Word draws one in a symbol font, a tab stop before the item's text, which
/// `flow::bullet_items` pairs with it), or a leading bullet glyph followed by a space. A dash or
/// an ASCII character never starts an item by its text alone: `- text`, `* text` and `*word`
/// stay escaped paragraphs, and so does a number drawn apart from its text, which the layout
/// never joins to it as one paragraph.
fn bullet_item_runs(runs: &[Run]) -> Option<Vec<ItemRun>> {
    let t = runs.first()?.text.trim_start();
    let glyph = t.chars().next()?;
    let lead = if runs.len() > 1 && t.trim().chars().count() == 1 && (BULLETS.contains(&glyph) || DASHES.contains(&glyph)) {
        // A bullet run of its own: dropped whole.
        ""
    } else if BULLETS.contains(&glyph) && !glyph.is_ascii() && t.get(glyph.len_utf8()..).is_some_and(|rest| rest.starts_with(char::is_whitespace)) {
        // A leading bullet glyph, its following space dropped with it.
        t.get(glyph.len_utf8()..).unwrap_or_default().trim_start()
    } else {
        return None;
    };
    let mapped =
        runs.iter().enumerate().map(|(i, r)| (if i == 0 { lead.to_string() } else { r.text.clone() }, r.block.bold, r.block.italic)).collect();
    Some(mapped)
}

/// Markdown (CommonMark with pipe tables), retaining PDF reading order and heading detection.
/// Image omission is this export's policy; formatting and syntax live in the shared writer.
pub fn markdown(pages: &[Page]) -> String {
    let mut writer = Writer::new();
    for item in items(pages) {
        match item {
            Item::Para(runs, level) => {
                // A body paragraph that is a bullet item writes one list item (#8589): the
                // bullet is the marker, the text after it the item. Everything else, headings
                // included, is a paragraph as before.
                if let Some(item) = (level == 0).then(|| bullet_item_runs(&runs)).flatten() {
                    let item: Vec<(&str, bool, bool)> = item.iter().map(|(t, b, i)| (t.as_str(), *b, *i)).collect();
                    writer.list_item(&item, ListMarker::Bullet, 0);
                } else {
                    // Heading weight comes from the heading marker, as in the HTML export.
                    let runs: Vec<_> = runs.iter().map(|r| (r.text.as_str(), r.block.bold && level == 0, r.block.italic)).collect();
                    writer.paragraph(&runs, level);
                }
            }
            Item::Table(table) => writer.table(&table.rows),
            Item::Img(_) => {}
            Item::PageBreak => writer.page_break(),
        }
    }
    writer.finish()
}

#[cfg(test)]
mod tests {
    use super::paragraph;

    #[test]
    fn empty_or_control_run_does_not_split_styled_runs() {
        assert_eq!(paragraph(&[("hello", true, false), ("", false, false), ("world", true, false)]), "**helloworld**");
        assert_eq!(paragraph(&[("hello", true, false), ("\u{1}", false, false), ("world", true, false)]), "**helloworld**");
    }

    #[test]
    fn empty_styled_run_does_not_affect_neighbor_emphasis() {
        assert_eq!(paragraph(&[("x", true, false), ("", false, true)]), "**x**");
        assert_eq!(paragraph(&[("foo", false, false), (".", true, false), ("", true, true), ("bar", false, false)]), "foo<strong>.</strong>bar");
        // Empty/control runs between differently styled runs still look ahead to the next non-empty run.
        assert_eq!(paragraph(&[("bold", true, false), ("", false, false), ("italic", false, true)]), "<strong>bold</strong>*italic*");
        assert_eq!(paragraph(&[("bold", true, false), ("\u{1}", false, false), (" italic", false, true)]), "**bold** *italic*");
        // Leading empty/control runs do not affect the opening delimiter.
        assert_eq!(paragraph(&[("", false, true), ("\u{1}", true, false), ("lead", true, false)]), "**lead**");
        // All-empty/control paragraphs produce empty output.
        assert_eq!(paragraph(&[("", true, false), ("\u{1}", false, true), ("\u{7f}", false, false)]), "");
    }
}

#[cfg(test)]
#[test]
fn shared_table_span_limit_matches_layout_contract() {
    assert_eq!(craft_markdown::extracted::MAX_SPAN, super::layout::MAX_COLS);
}
