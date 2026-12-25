//! Copy Image: find the picture under a point and hand it to the clipboard, as pixels or as a
//! file in its original format. A picture drawn through grouped
//! Form artwork (as Word, InDesign and many scanners write them) is found inside the group.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document as Cos, ObjRef, Object};

use crate::Document;

/// Clipboards copy the whole bitmap; past this many pixels a pixel copy is refused.
const MAX_COPY_PIXELS: u64 = 64_000_000;
/// How deep Form artwork is searched for its picture.
const MAX_FORM_DEPTH: usize = 12;

/// A picture on a page, with its index in [`Document::page_images`]. Form artwork is followed, under
/// its own index, by the picture a copy takes from it, at each place the artwork draws that.
pub type PagePicture = (usize, pdfcraft_edit::PageImage);

/// The topmost of `pictures` under user-space point `at` (`[x, y]`). `pictures` is bottom first,
/// as [`Document::page_pictures_job`] lists them, so the last one that holds `at` wins.
pub fn picture_at(pictures: &[PagePicture], at: [f64; 2]) -> Option<&PagePicture> {
    pictures.iter().rev().find(|(_, image)| image.contains(at))
}

/// The pictures on `page`, bottom first: raster images, and Form artwork that holds one.
fn pictures(cos: &Cos, page: usize) -> Vec<PagePicture> {
    let images = pdfcraft_edit::page_images(cos, page).unwrap_or_default();
    // Artwork drawn many times is searched once.
    let mut holds: HashMap<ObjRef, Option<ObjRef>> = HashMap::new();
    // The images inside artwork, by the page's `Do` that draws the artwork. Read only when some holds one.
    let mut inside: Option<HashMap<usize, Vec<pdfcraft_edit::PageImage>>> = None;
    let mut found = Vec::new();
    for (index, image) in images.into_iter().enumerate() {
        let Some(object) = image.object else { continue };
        if !image.is_form {
            found.push((index, image));
            continue;
        }
        let Some(picture) = *holds.entry(object).or_insert_with(|| picture_in_form(cos, object)) else { continue };
        let inside = inside.get_or_insert_with(|| {
            let mut by_do: HashMap<usize, Vec<_>> = HashMap::new();
            for i in pdfcraft_edit::reading_images(cos, page).unwrap_or_default() {
                by_do.entry(i.op).or_default().push(i);
            }
            by_do
        });
        let drawn = inside.remove(&image.op).unwrap_or_default();
        found.push((index, image));
        found.extend(drawn.into_iter().filter(|i| i.object == Some(picture)).map(|i| (index, i)));
    }
    found
}

impl Document {
    /// The topmost picture on `page` under user-space point `at`, as its index in
    /// [`Document::page_images`]: a raster image, or Form artwork that holds one.
    pub fn page_image_at(&self, page: usize, at: [f64; 2]) -> Option<usize> {
        let editor = self.editor.as_ref()?;
        self.page_images(page).iter().rposition(|i| {
            i.contains(at)
                && match (i.is_form, i.object) {
                    (false, Some(_)) => self.image_shows_at(i, at),
                    (true, Some(form)) => picture_in_form(&editor.cos, form).is_some(),
                    _ => false,
                }
        })
    }

    /// Work that lists the pictures on `page`, bottom first, for another thread: it reads every
    /// drawing operator on the page, seconds on a dense one, so it must not run on the window
    /// thread. Look a point up with [`picture_at`].
    ///
    /// `None` when the document can't be read. The work reads the document as it is now: later
    /// edits aren't seen (key its answer by [`Document::edit_generation`]). It returns no pictures
    /// for a page that doesn't exist or can't be read.
    pub fn page_pictures_job(&self, page: usize) -> Option<impl FnOnce() -> Vec<PagePicture> + Send + 'static> {
        let cos = self.editor.as_ref()?.cos.clone();
        Some(move || crate::doc_state::guard_logged("reading page pictures", || pictures(&cos, page)).unwrap_or_default())
    }

    /// Copy Image in Original Format: picture `index` on `page` as a file (extension, bytes):
    /// a JPEG as stored in the PDF, otherwise a lossless PNG.
    pub fn page_image_copy_file(&self, page: usize, index: usize) -> Result<(&'static str, Vec<u8>), String> {
        let editor = self.editor.as_ref().ok_or("the document can't be read")?;
        let img = self.page_images(page).into_iter().nth(index).ok_or_else(|| format!("page {} has no image {}", page + 1, index + 1))?;
        let object = img.object.ok_or("the image has no object")?;
        let picture = if img.is_form { picture_in_form(&editor.cos, object).ok_or("this artwork holds no picture")? } else { object };
        pdfcraft_create::image_file(&editor.cos, picture)
    }

    /// Copy Image: picture `index` on `page` at its own resolution, as straight (unpremultiplied)
    /// RGBA pixels (width, height, pixels) for the clipboard. Soft masks become alpha.
    pub fn page_image_rgba(&self, page: usize, index: usize) -> Result<(u32, u32, Vec<u8>), String> {
        let (_, bytes) = self.page_image_copy_file(page, index)?;
        let opts = craft_image_codecs::DecodeOptions {
            limits: craft_image_codecs::Limits { max_pixels: MAX_COPY_PIXELS, max_alloc: MAX_COPY_PIXELS * 4, ..Default::default() },
            ..Default::default()
        };
        let img = craft_image_codecs::decode_with(&bytes, &opts).map_err(|e| match e {
            craft_image_codecs::CodecError::LimitExceeded(_) => "the image is too large to copy; use Save Image As".to_string(),
            other => other.to_string(),
        })?;
        let (w, h) = (img.width(), img.height());
        let raw = img.to_rgba8();
        Ok((w, h, raw))
    }

    /// Edit ▸ Copy of an added image (`index` among `page`'s added items): its picture as a file
    /// (extension, bytes), a JPEG or JPEG 2000 file as stored, otherwise a lossless PNG, for
    /// [`Edit::PasteContent`](crate::Edit::PasteContent). Refused when the document doesn't allow
    /// copying.
    pub fn added_image_file(&self, page: usize, index: usize) -> Result<(&'static str, Vec<u8>), String> {
        self.check_copying().map_err(|e| e.to_string())?;
        let editor = self.editor.as_ref().ok_or("the document can't be read")?;
        let item = self.added().iter().filter(|a| a.page == page).nth(index);
        let Some(pdfcraft_edit::Content::Image(img)) = item.map(|a| &a.content) else {
            return Err(format!("item {} on page {} is not an added image", index.saturating_add(1), page.saturating_add(1)));
        };
        picture_file(&editor.cos, img.image)
    }

    /// The edit that moves added item `index` of `page` onto page `to`, its box at `rect` (display
    /// space of `to`) pushed back inside that page if it reaches past an edge: the item is pasted
    /// there and deleted from `page`, as one undo step. A picture is drawn from the same image
    /// object (and is refused, as Copy is, when the document doesn't allow copying).
    pub fn move_content_to_page(&self, page: usize, index: usize, to: usize, rect: [f64; 4]) -> Result<crate::Edit, String> {
        if page == to {
            return Err(format!("the item is already on page {}", page.saturating_add(1)));
        }
        let target = self.info.pages.get(to).ok_or_else(|| format!("page {} doesn't exist", to.saturating_add(1)))?;
        let item = self.added().iter().filter(|a| a.page == page).nth(index);
        let Some(item) = item else {
            return Err(format!("page {} has no added item {}", page.saturating_add(1), index.saturating_add(1)));
        };
        let content = item.content.with_rect(fit_in_page(rect, f64::from(target.width), f64::from(target.height)));
        let file = match &content {
            pdfcraft_edit::Content::Text(_) => None,
            pdfcraft_edit::Content::Image(_) => {
                let (ext, bytes) = self.added_image_file(page, index)?;
                Some((format!("Moved image.{ext}"), std::sync::Arc::new(bytes)))
            }
        };
        Ok(crate::Edit::Batch {
            label: "Edit content".into(),
            edits: vec![crate::Edit::PasteContent { page: to, content, file }, crate::Edit::DeleteContent { page, index }],
        })
    }
}

/// `rect` moved, not resized, to lie inside a `w` × `h` page; a box larger than the page lines up
/// with its left and bottom edges.
fn fit_in_page(rect: [f64; 4], w: f64, h: f64) -> [f64; 4] {
    let shift = |lo: f64, hi: f64, max: f64| {
        if hi - lo >= max || lo < 0.0 {
            -lo
        } else if hi > max {
            max - hi
        } else {
            0.0
        }
    };
    let (dx, dy) = (shift(rect[0], rect[2], w), shift(rect[1], rect[3], h));
    [rect[0] + dx, rect[1] + dy, rect[2] + dx, rect[3] + dy]
}

/// An added image's picture as a file: [`pdfcraft_create::image_file`], except that a JPEG 2000
/// picture, which Add Image stores as the file it was given, is that file.
fn picture_file(cos: &Cos, image: ObjRef) -> Result<(&'static str, Vec<u8>), String> {
    match &*cos.get(image) {
        Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image") && s.dict.name(b"Filter") == Some(b"JPXDecode") => Ok(("jp2", s.raw.to_vec())),
        _ => pdfcraft_create::image_file(cos, image),
    }
}

/// Whether image object `image` in `cos` is the picture `file` (as [`picture_file`] writes it).
/// The sizes are compared first, so an unrelated image is not re-encoded to find out.
pub(crate) fn is_picture(cos: &Cos, image: ObjRef, file: &[u8]) -> bool {
    let size = |s: &pdfcraft_cos::Stream| {
        Some((u32::try_from(int_of(cos, &s.dict, b"Width")?).ok()?, u32::try_from(int_of(cos, &s.dict, b"Height")?).ok()?))
    };
    // The object at that number now, not one of an earlier generation of it.
    if cos.generation(image.num) != image.generation {
        return false;
    }
    let stored = match &*cos.get(image) {
        // A JPEG 2000 picture is stored as its file.
        Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image") && s.dict.name(b"Filter") == Some(b"JPXDecode") => return s.raw[..] == *file,
        Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image") => size(s),
        _ => return false,
    };
    let given = craft_image_codecs::probe_size(file).ok().or_else(|| craft_image_codecs::decode(file).ok().map(|img| (img.width(), img.height())));
    stored.is_some() && stored == given && picture_file(cos, image).is_ok_and(|(_, data)| data == file)
}

/// The image object an added image in `cos` already draws picture `file` from, if any: where a
/// second paste from another document finds the first one's.
pub(crate) fn added_picture(cos: &Cos, file: &[u8]) -> Option<ObjRef> {
    let mut seen = std::collections::HashSet::new();
    pdfcraft_edit::list_added(cos).into_iter().find_map(|a| match a.content {
        pdfcraft_edit::Content::Image(img) if seen.insert(img.image) && is_picture(cos, img.image, file) => Some(img.image),
        _ => None,
    })
}

/// Integer entry `key` of `d`, written in place or as a reference to it (an image's `/Width` and
/// `/Height` can be either).
pub(crate) fn int_of(cos: &Cos, d: &Dict, key: &[u8]) -> Option<i64> {
    d.get(key).and_then(|v| cos.resolve(v).as_int())
}

/// The largest raster image Form `form` draws through its resources (nested Forms included).
pub(crate) fn picture_in_form(cos: &Cos, form: ObjRef) -> Option<ObjRef> {
    let mut seen = HashSet::from([form]);
    let mut best: Option<(u64, ObjRef)> = None;
    let res = resources(cos, form)?;
    collect(cos, &res, 0, &mut seen, &mut best);
    best.map(|(_, r)| r)
}

fn resources(cos: &Cos, stream: ObjRef) -> Option<Dict> {
    match &*cos.get(stream) {
        Object::Stream(s) => s.dict.get(b"Resources").map(|r| cos.resolve(r)).and_then(|r| r.as_dict().cloned()),
        _ => None,
    }
}

fn collect(cos: &Cos, res: &Dict, depth: usize, seen: &mut HashSet<ObjRef>, best: &mut Option<(u64, ObjRef)>) {
    if depth > MAX_FORM_DEPTH {
        return;
    }
    let Some(xobjects) = res.get(b"XObject").map(|x| cos.resolve(x)).and_then(|x| x.as_dict().cloned()) else { return };
    for (_, v) in xobjects.iter() {
        let Some(r) = v.as_ref() else { continue };
        if !seen.insert(r) {
            continue;
        }
        let obj = cos.get(r);
        let Object::Stream(s) = &*obj else { continue };
        match s.dict.get(b"Subtype").map(|t| cos.resolve(t)).as_deref().and_then(Object::as_name) {
            Some(b"Image") => {
                let px = |k: &[u8]| u64::try_from(int_of(cos, &s.dict, k).unwrap_or(0)).unwrap_or(0);
                let size = px(b"Width").saturating_mul(px(b"Height"));
                if size > 0 && best.is_none_or(|(b, _)| size > b) {
                    *best = Some((size, r));
                }
            }
            Some(b"Form") => {
                if let Some(inner) = resources(cos, r) {
                    collect(cos, &inner, depth + 1, seen, best);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod move_tests {
    use super::fit_in_page;

    #[test]
    fn a_box_is_pushed_back_inside_the_page() {
        let page = (300.0, 400.0);
        let fit = |r| fit_in_page(r, page.0, page.1);
        assert_eq!(fit([10.0, 20.0, 110.0, 40.0]), [10.0, 20.0, 110.0, 40.0], "inside: untouched");
        assert_eq!(fit([-30.0, 20.0, 70.0, 40.0]), [0.0, 20.0, 100.0, 40.0], "past the left edge");
        assert_eq!(fit([250.0, 390.0, 350.0, 410.0]), [200.0, 380.0, 300.0, 400.0], "past the right and top edges");
        assert_eq!(fit([20.0, -500.0, 60.0, 900.0]), [20.0, 0.0, 60.0, 1400.0], "taller than the page: lines up with the bottom");
    }
}
