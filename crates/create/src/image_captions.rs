//! Place a selectable source filename in a strip below each imported image.

use super::{CreateError, Dict, Document, ImagePage, MAX_SIDE, Object, TextFont, text_font};

#[derive(Default)]
pub(super) struct CaptionFonts {
    helvetica: Option<TextFont>,
    inter: Option<TextFont>,
}

impl CaptionFonts {
    pub(super) fn caption(&mut self, doc: &mut Document, name: &str) -> Result<Caption<'_>, CreateError> {
        // Input can come from the CLI, a browser or a native picker. A caption never needs the parent path.
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
        let text: String = name.chars().map(|c| if c.is_control() { ' ' } else { text_font::drawn_as(c) }).collect();
        let font = if pdfcraft_fonts::first_undrawable(&text).is_none() {
            self.helvetica.get_or_insert_with(|| TextFont::helvetica(doc))
        } else {
            if let Some((_, c)) = text_font::first_missing(&text) {
                return Err(CreateError::Invalid(format!(
                    "the filename caption contains a character the bundled font cannot draw (U+{:04X})",
                    u32::from(c)
                )));
            }
            match &mut self.inter {
                Some(font) => font,
                slot @ None => slot.insert(TextFont::inter(doc)?),
            }
        };
        Ok(Caption { text, font })
    }
}

pub(super) struct Caption<'a> {
    text: String,
    font: &'a TextFont,
}

type Placement = ((f64, f64), (f64, f64, f64, f64));

impl Caption<'_> {
    pub(super) fn place(
        &self,
        page: ImagePage,
        (width, height): (f64, f64),
        (image_w, image_h): (f64, f64),
        res: &mut Dict,
        content: &mut Vec<u8>,
    ) -> Result<Placement, CreateError> {
        let advance = self.font.width(&self.text, 1.0);
        let normal_size = 11.0;
        // An image-sized page grows to fit its caption. A fixed sheet retains its paper size and orientation.
        let (pw, ph) = match page {
            ImagePage::Image => (width.max((advance + 1.0) * normal_size).min(MAX_SIDE), (height + normal_size * 2.0).min(MAX_SIDE)),
            ImagePage::Fixed { .. } => (width, height),
        };
        let size = normal_size.min(ph / 4.0).min(pw / (advance + 1.0));
        let strip = size * 2.0;
        let scale = ((ph - strip) / image_h).min(1.0);
        let (dw, dh) = (image_w * scale, image_h * scale);
        let caption_x = (pw - advance * size) / 2.0;
        let mut fonts = Dict::new();
        fonts.set(b"F1".to_vec(), Object::Ref(self.font.font()));
        res.set(b"Font".to_vec(), Object::Dict(fonts));
        content.extend(format!("BT /F1 {size:.5} Tf {caption_x:.3} {:.3} Td ", size * 0.6).bytes());
        content.extend(self.font.show(&self.text)?);
        content.extend_from_slice(b" Tj ET\n");
        Ok(((pw, ph), (dw, dh, (pw - dw) / 2.0, strip + (ph - strip - dh) / 2.0)))
    }
}
