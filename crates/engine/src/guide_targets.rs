//! The boxes on a page that a moved box can line up with (smart guides), in user space, and how
//! the page is shown, for [`crate::guides::snap_user`].

use crate::guides::PageFrame;
use crate::{Document, ObjectTarget};

/// What a smart-guide target is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GuideSource {
    /// A paragraph, image or added item, numbered as [`Document::editable_objects`] numbers them.
    Object(ObjectTarget),
    /// A comment (not a reply or a status), by its 0-based index on its page.
    Comment(usize),
    /// A form field's widget: the field's full name and the widget's 0-based place among the
    /// field's widgets.
    Field { name: String, widget: usize },
}

/// The boxes on one page smart guides can line up with.
#[derive(Clone, Debug, PartialEq)]
pub struct GuideTargets {
    /// How the page is shown: its crop box, rotation and shown size.
    pub frame: PageFrame,
    /// Each box, `[x0, y0, x1, y1]` in user space. A box whose numbers are not usable is still
    /// listed; the snapping skips it.
    pub boxes: Vec<(GuideSource, [f64; 4])>,
    /// Why the page's paragraphs, artwork and added items are missing from `boxes`, when they
    /// couldn't be read. Comments, fields and the page still snap.
    pub objects_unread: Option<String>,
    /// The page's hidden form field widgets, hidden by their flags or by the page's scripts. They
    /// are no targets, but they are on the page, so a caller may still name one.
    pub hidden: Vec<GuideSource>,
}

impl Document {
    /// The boxes on `page` (0-based) a moved box can line up with: editable paragraphs, images
    /// and added items, comments, and shown form field widgets, in user space, with the frame the
    /// page is shown through and the hidden widgets left out. A widget is shown as the viewer shows
    /// it: as the page's scripts last showed or hid its field, else by its own flags.
    pub fn guide_targets(&self, page: usize) -> Result<GuideTargets, String> {
        let info = self.info.pages.get(page).ok_or("the page no longer exists")?;
        let mut out = GuideTargets { frame: info.frame(), boxes: Vec::new(), objects_unread: None, hidden: Vec::new() };
        match self.editable_objects(page) {
            Ok(objects) => out.boxes.extend(objects.into_iter().map(|o| (GuideSource::Object(o.target), o.rect))),
            Err(why) => out.objects_unread = Some(why),
        }
        for c in self.info.annotations.iter().filter(|c| c.page == page && c.is_comment()) {
            out.boxes.push((GuideSource::Comment(c.index), c.shown_rect(info.rotation).map(f64::from)));
        }
        for field in self.form.iter() {
            for (i, w) in field.widgets.iter().enumerate().filter(|(_, w)| w.page == Some(page)) {
                let source = GuideSource::Field { name: field.name.clone(), widget: i };
                if !self.shown_by_scripts(&field.name).unwrap_or(!w.hidden) {
                    out.hidden.push(source);
                } else {
                    out.boxes.push((source, w.rect));
                }
            }
        }
        Ok(out)
    }
}
