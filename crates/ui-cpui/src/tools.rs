//! What the tools share: applying an edit to the active document, the pages a command works on,
//! page ranges, and the conversions between the page view's points and PDF user space.

use pdfcraft_engine::Edit;
use pdfcraft_render::PageInfo;

use crate::app::Shell;
use crate::tab::Tab;
use crate::text::tr;

/// Applies an edit to the active document, and says what the engine said when it refused.
pub fn apply(shell: &mut Shell, edit: Edit) -> bool {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return false;
    };
    match shell.session.apply(id, edit) {
        Ok(()) => {
            shell.after_edit();
            true
        }
        Err(why) => {
            shell.say(why.to_string());
            false
        }
    }
}

/// The pages a page command works on: the pages picked in the Pages panel, or the current page.
pub fn target_pages(shell: &Shell) -> Vec<usize> {
    shell.active.and_then(|index| shell.tabs.get(index)).map(Tab::target_pages).unwrap_or_default()
}

/// The pages a range such as "1-3, 5" or "all" names, as 0-based indices; `None` when the text
/// is not a range of this document's pages.
pub fn parse_pages(text: &str, count: usize) -> Option<Vec<usize>> {
    let text = text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("all") {
        return Some((0..count).collect());
    }
    let mut pages = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        let (from, to) = match part.split_once('-') {
            Some((from, to)) => (from.trim().parse::<usize>().ok()?, to.trim().parse::<usize>().ok()?),
            None => {
                let page = part.parse::<usize>().ok()?;
                (page, page)
            }
        };
        if from == 0 || from > to || to > count {
            return None;
        }
        pages.extend(from - 1..to);
    }
    pages.sort_unstable();
    pages.dedup();
    Some(pages)
}

/// A range such as "1-3, 5" for these 0-based pages, which must be sorted.
pub fn range_text(pages: &[usize]) -> String {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &page in pages {
        match runs.last_mut() {
            Some((_, end)) if *end + 1 == page => *end = page,
            _ => runs.push((page, page)),
        }
    }
    runs.iter()
        .map(|(from, to)| if from == to { format!("{}", from + 1) } else { format!("{}-{}", from + 1, to + 1) })
        .collect::<Vec<String>>()
        .join(", ")
}

/// A point of a page in view space (points from the top-left of the page as shown, y down) as
/// PDF user space.
pub fn user_point(info: &PageInfo, x: f32, y: f32) -> [f64; 2] {
    let [x, y] = info.view_to_user(x, y);
    [f64::from(x), f64::from(y)]
}

/// A rectangle of a page in view space as the PDF user-space rectangle `[x0, y0, x1, y1]` the
/// engine takes, whatever order its corners come in.
pub fn user_rect(info: &PageInfo, rect: [f32; 4]) -> [f64; 4] {
    let a = user_point(info, rect[0], rect[1]);
    let b = user_point(info, rect[2], rect[3]);
    [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]
}

/// The name comments are signed with.
pub fn author(shell: &Shell) -> String {
    shell.settings.author.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_read_as_pages_of_the_document() {
        assert_eq!(parse_pages("1-3, 5", 7), Some(vec![0, 1, 2, 4]));
        assert_eq!(parse_pages("all", 3), Some(vec![0, 1, 2]));
        assert_eq!(parse_pages("", 2), Some(vec![0, 1]));
        assert_eq!(parse_pages("2-2", 3), Some(vec![1]));
    }

    #[test]
    fn a_range_outside_the_document_is_refused() {
        assert_eq!(parse_pages("0", 3), None);
        assert_eq!(parse_pages("4", 3), None);
        assert_eq!(parse_pages("3-1", 3), None);
        assert_eq!(parse_pages("a", 3), None);
    }

    #[test]
    fn pages_are_written_back_as_a_range() {
        assert_eq!(range_text(&[0, 1, 2, 4]), "1-3, 5");
        assert_eq!(range_text(&[3]), "4");
        assert_eq!(range_text(&[]), "");
    }
}
