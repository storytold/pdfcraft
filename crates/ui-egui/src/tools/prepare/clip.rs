//! Copy and paste the selected fields while preparing a form (#1571).

use pdfcraft_engine::{Edit, FormField};
use pdfcraft_render::PageInfo;

use super::PrepareView;
use crate::canvas::DocView;

/// How far a pasted field lands from the one it copies, in points right and down on the page as shown.
const PASTE_STEP: f64 = 18.0;

/// Copy: remember the selected widgets and return the text to put on the clipboard (their
/// field names, one per line). Paste brings the fields back only while the clipboard still
/// holds that text, not after something else has been copied since. `None` with nothing selected.
pub(crate) fn copy_selected(prepare: &mut PrepareView, form: &[FormField]) -> Option<String> {
    prepare.selected.as_ref()?;
    let object = |name: &str, wi: usize| form.iter().find(|f| f.name == name).and_then(|f| f.widgets.get(wi)).map(|w| w.obj);
    prepare.copied = prepare.selected.iter().chain(prepare.also.iter()).map(|(n, wi)| (n.clone(), object(n, *wi))).collect();
    prepare.pastes.clear();
    prepare.clip = prepare.names().join("\n");
    Some(prepare.clip.clone())
}

/// Whether pasting `text` brings back the fields Copy took.
pub(crate) fn pastes_fields(prepare: &PrepareView, text: Option<&str>) -> bool {
    !prepare.copied.is_empty() && text.is_some_and(|t| t.replace("\r\n", "\n").trim_end() == prepare.clip.trim_end())
}

/// Paste: a copy of every copied field on the current page, as one undoable step. Each copy is a
/// field of its own with the next free name. On the page they came from the copies land one step
/// right and down, and each further paste one step more; on another page the first lands in
/// place. The copies are selected once the edit is applied.
pub(crate) fn paste_copied(view: &mut DocView, form: &[FormField], pages: &[PageInfo]) -> Option<Edit> {
    let current = view.current();
    let rotation = view.view.rotation;
    let prepare = &mut view.session.prepare;
    let mut sources: Vec<(String, Vec<usize>)> = Vec::new();
    let mut from_page = None;
    for (name, obj) in &prepare.copied {
        // By its object: a widget deleted since is skipped, and one that moved in the list is found.
        let Some(f) = form.iter().find(|f| &f.name == name) else { continue };
        let Some((wi, w)) = f.widgets.iter().enumerate().find(|(_, w)| Some(w.obj) == *obj) else { continue };
        from_page = from_page.or(w.page);
        match sources.iter_mut().find(|(n, _)| n == name) {
            Some((_, widgets)) => widgets.push(wi),
            None => sources.push((name.clone(), vec![wi])),
        }
    }
    if sources.is_empty() {
        return None;
    }
    let steps = paste_steps(&mut prepare.pastes, from_page, current);
    let d = PASTE_STEP * f64::from(steps);
    let (dx, dy) = unturned_step(d, rotation);
    let offset = match pages.get(current) {
        Some(p) => {
            let (o, m) = (p.view_to_user_f64(0.0, 0.0), p.view_to_user_f64(dx, dy));
            [m[0] - o[0], m[1] - o[1]]
        }
        None => [dx, -dy],
    };
    let mut edits: Vec<Edit> = sources.into_iter().map(|(name, widgets)| Edit::PasteField { name, widgets, page: current, offset }).collect();
    prepare.selected = None;
    prepare.also.clear();
    prepare.select_pasted = Some(form.len());
    if edits.len() == 1 {
        return edits.pop();
    }
    Some(Edit::Batch { label: "Paste fields".into(), edits })
}

/// Count pastes independently so visiting another destination starts in place.
fn paste_steps(pastes: &mut std::collections::HashMap<usize, u32>, from_page: Option<usize>, current: usize) -> u32 {
    let count = pastes.entry(current).or_default();
    let steps = count.saturating_add(u32::from(from_page == Some(current)));
    *count = count.saturating_add(1);
    steps
}

/// The step right and down by `d` on screen, in the page's unturned view, for a view turned
/// clockwise by `rotation` degrees (View ▸ Rotate View, which leaves the page's `/Rotate` alone).
fn unturned_step(d: f64, rotation: u16) -> (f64, f64) {
    match rotation % 360 {
        90 => (d, -d),
        180 => (-d, -d),
        270 => (-d, d),
        _ => (d, d),
    }
}

#[cfg(test)]
mod tests {
    use super::{paste_steps, unturned_step};

    #[test]
    fn paste_displacement_progresses_separately_on_each_page() {
        let mut pastes = Default::default();
        assert_eq!(paste_steps(&mut pastes, Some(0), 0), 1);
        assert_eq!(paste_steps(&mut pastes, Some(0), 1), 0);
        assert_eq!(paste_steps(&mut pastes, Some(0), 0), 2);
        assert_eq!(paste_steps(&mut pastes, Some(0), 1), 1);
        assert_eq!(paste_steps(&mut pastes, Some(0), 2), 0);
    }

    /// Turned clockwise by the view rotation, the unturned step is right and down again.
    #[test]
    fn the_paste_step_turns_back_with_the_view() {
        let turn = |(x, y): (f64, f64), r: u16| match r {
            90 => (-y, x),
            180 => (-x, -y),
            270 => (y, -x),
            _ => (x, y),
        };
        for r in [0, 90, 180, 270] {
            assert_eq!(turn(unturned_step(18.0, r), r), (18.0, 18.0), "{r}°");
        }
    }
}
