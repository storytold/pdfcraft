//! The boxes on a page that a moved box can line up with (smart guides), in user space, and how
//! the page is shown, for [`crate::guides::snap_user`].

use pdfcraft_geom::Rotation;
use pdfcraft_render::PageInfo;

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
    /// The page's hidden form field widgets. They are no targets, but they are on the page, so a
    /// caller may still name one.
    pub hidden: Vec<GuideSource>,
}

/// How `info`'s page is shown, as [`PageInfo::user_to_view_f64`] maps it.
pub fn page_frame(info: &PageInfo) -> PageFrame {
    PageFrame {
        crop: info.crop.map(f64::from),
        rotation: Rotation::from_degrees(i64::from(info.rotation)),
        size: [f64::from(info.width), f64::from(info.height)],
    }
}

impl Document {
    /// The boxes on `page` (0-based) a moved box can line up with: editable paragraphs, images
    /// and added items, comments, and visible form field widgets, in user space, with the frame
    /// the page is shown through and the hidden widgets left out.
    pub fn guide_targets(&self, page: usize) -> Result<GuideTargets, String> {
        let info = self.info.pages.get(page).ok_or("the page no longer exists")?;
        let mut out = GuideTargets { frame: page_frame(info), boxes: Vec::new(), objects_unread: None, hidden: Vec::new() };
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
                if w.hidden {
                    out.hidden.push(source);
                } else {
                    out.boxes.push((source, w.rect));
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frame snapping uses shows every point where the viewer draws it, for each rotation, a
    /// crop box away from the origin and a `/UserUnit` that scales the shown size: the two maps
    /// are written twice (geometry can't depend on the renderer), so this keeps them together.
    #[test]
    fn the_snapping_frame_shows_points_where_the_viewer_draws_them() {
        for rotation in [0u16, 90, 180, 270] {
            let turned = rotation % 180 == 90;
            let (w, h) = if turned { (440.0, 300.0) } else { (300.0, 440.0) };
            let info = PageInfo { width: w * 2.0, height: h * 2.0, label: String::new(), crop: [-30.0, 25.0, 270.0, 465.0], rotation };
            let frame = page_frame(&info);
            for p in [[-30.0, 25.0], [270.0, 465.0], [12.5, 300.25], [100.0, 40.0]] {
                let (ours, theirs) = (frame.to_view(p), info.user_to_view_f64(p[0], p[1]));
                assert!(ours.iter().zip(theirs).all(|(a, b)| (a - b).abs() < 1e-9), "{rotation}: {p:?} -> {ours:?} vs {theirs:?}");
                let back = frame.to_user(ours);
                assert!(back.iter().zip(p).all(|(a, b)| (a - b).abs() < 1e-9), "{rotation}: {p:?} came back as {back:?}");
            }
        }
    }
}
