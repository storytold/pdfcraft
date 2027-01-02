//! Showing the pictures of a question: their textures, the chip of one that is being written, and one in a sent question.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use egui::{Color32, ColorImage, CornerRadius, Rect, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2};

use super::draft::Picture;
use super::face::{Colors, cut, icon_button_at, icons, regular, text_at};
use crate::i18n::fmt;

/// The longest side of a texture. A picture is never shown larger than this.
const SIDE: usize = 1024;
/// The most room a picture of a sent question takes.
const SHOWN: Vec2 = vec2(260.0, 180.0);
/// The height of a chip, as the chips beside it.
const CHIP: f32 = 28.0;
const THUMB: Vec2 = vec2(30.0, 20.0);

/// The textures of the pictures on screen, by file.
#[derive(Default)]
pub struct Textures(HashMap<PathBuf, Shown>);

struct Shown {
    /// The last pass that showed it.
    pass: u64,
    /// `None` for a file that is gone or is no picture.
    texture: Option<TextureHandle>,
}

impl Textures {
    pub fn get(&mut self, ctx: &egui::Context, png: &Path) -> Option<TextureHandle> {
        let pass = ctx.cumulative_pass_nr();
        if let Some(shown) = self.0.get_mut(png) {
            shown.pass = pass;
            return shown.texture.clone();
        }
        // What left the screen is let go when something new comes.
        self.0.retain(|_, shown| shown.pass + 1 >= pass);
        let texture = read(png).map(|image| ctx.load_texture("claude-picture", image, TextureOptions::LINEAR));
        self.0.insert(png.to_path_buf(), Shown { pass, texture: texture.clone() });
        texture
    }
}

fn read(png: &Path) -> Option<ColorImage> {
    let image = craft_image_codecs::decode(&std::fs::read(png).ok()?).ok()?;
    let size = [usize::try_from(image.width()).ok()?, usize::try_from(image.height()).ok()?];
    let rgba = image.to_rgba8();
    (size[0] > 0 && size[1] > 0 && rgba.len() == size[0] * size[1] * 4).then(|| shrink(ColorImage::from_rgba_unmultiplied(size, &rgba)))
}

/// `image` with its longer side at most [`SIDE`], each pixel the mean of those it stands for.
fn shrink(image: ColorImage) -> ColorImage {
    let [w, h] = image.size;
    let step = w.max(h).div_ceil(SIDE);
    if step <= 1 {
        return image;
    }
    let size = [w.div_ceil(step), h.div_ceil(step)];
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let (mut sum, mut count) = ([0_usize; 4], 0);
            for row in y * step..((y + 1) * step).min(h) {
                for pixel in &image.pixels[row * w + x * step..row * w + ((x + 1) * step).min(w)] {
                    sum.iter_mut().zip(pixel.to_array()).for_each(|(s, c)| *s += usize::from(c));
                    count += 1;
                }
            }
            let [r, g, b, a] = sum.map(|s| (s / count.max(1)) as u8);
            pixels.push(Color32::from_rgba_premultiplied(r, g, b, a));
        }
    }
    ColorImage::new(size, pixels)
}

fn name(picture: &Picture) -> String {
    fmt(tl!("Image {n}"), &[("n", &picture.n.to_string())])
}

/// How wide the chip of `picture` is.
pub(super) fn chip_width(ui: &Ui, picture: &Picture) -> f32 {
    4.0 + THUMB.x + 8.0 + cut(ui, &name(picture), regular(12.5), Color32::PLACEHOLDER, f32::INFINITY, 1).size().x + 4.0 + 26.0
}

/// Draws the chip of a picture that is being written about; returns whether its remove button was clicked.
pub(super) fn chip(ui: &mut Ui, rect: Rect, picture: &Picture, textures: &mut Textures) -> bool {
    let c = Colors::of(ui);
    let name = name(picture);
    ui.painter().rect_filled(rect, CornerRadius::same(6), c.fill);
    let thumb = Rect::from_min_size(pos2(rect.left() + 4.0, rect.center().y - THUMB.y / 2.0), THUMB);
    if let Some(texture) = textures.get(ui.ctx(), &picture.png) {
        // The middle of the picture, so that it fills the thumbnail.
        let size = texture.size_vec2();
        let part = THUMB * (size / THUMB).min_elem() / size;
        let uv = Rect::from_center_size(pos2(0.5, 0.5), part);
        egui::Image::new(&texture).uv(uv).corner_radius(3).paint_at(ui, thumb);
    }
    text_at(ui, thumb.right() + 8.0, rect.center().y, cut(ui, &name, regular(12.5), c.text, f32::INFINITY, 1));
    let body = ui.interact(rect.with_max_x(rect.right() - 26.0), ui.scope_id().with(("claude picture", picture.n)), egui::Sense::hover());
    body.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, name.clone()));
    let remove = Rect::from_center_size(rect.right_center() - vec2(14.0, 0.0), Vec2::splat(24.0));
    let label = fmt(tl!("Remove {name}"), &[("name", &name)]);
    ui.push_id(("claude picture", picture.n), |ui| icon_button_at(ui, remove, icons::CLOSE, &label, 12.0, true)).inner.clicked()
}

/// Draws the chips of `pictures` in rows from the top of `ui`; returns the number of one to remove.
pub(super) fn chips(ui: &mut Ui, pictures: &[Picture], textures: &mut Textures) -> Option<usize> {
    let mut removed = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        for picture in pictures {
            let (_, rect) = ui.allocate_space(vec2(chip_width(ui, picture), CHIP));
            if chip(ui, rect, picture, textures) {
                removed = Some(picture.n);
            }
        }
    });
    removed
}

/// A picture of a sent question, or what stands for one whose file is gone.
pub(super) struct Sent {
    name: String,
    texture: Option<TextureHandle>,
    pub size: Vec2,
}

impl Sent {
    pub fn new(ui: &Ui, picture: &Picture, room: f32, textures: &mut Textures) -> Self {
        let texture = textures.get(ui.ctx(), &picture.png);
        let Some(texture) = texture else {
            let name = format!("{} {}", super::draft::marker(picture.n), tl!("Picture not found"));
            let size = cut(ui, &name, regular(13.0), Color32::PLACEHOLDER, room, 2).size();
            return Sent { name, texture: None, size };
        };
        let natural = texture.size_vec2() / ui.pixels_per_point();
        let most = vec2(SHOWN.x.min(room), SHOWN.y);
        Sent { name: name(picture), size: natural * (most / natural).min_elem().min(1.0), texture: Some(texture) }
    }

    pub fn show(&self, ui: &mut Ui) {
        let (id, rect) = ui.allocate_space(self.size);
        match &self.texture {
            Some(texture) => egui::Image::new(texture).corner_radius(6).paint_at(ui, rect),
            None => {
                let text = cut(ui, &self.name, regular(13.0), Colors::of(ui).muted, self.size.x + 1.0, 2);
                ui.painter().galley(rect.min, text, Color32::PLACEHOLDER);
            }
        }
        let role = if self.texture.is_some() { egui::Role::Image } else { egui::Role::Label };
        ui.interact(rect, id, egui::Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(role, true, self.name.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_picture_is_shrunk_and_keeps_its_shape() {
        let image = shrink(ColorImage::filled([5000, 1250], Color32::RED));
        assert!(image.size[0] <= SIDE && image.size[0] / image.size[1] == 4);
        assert!(image.pixels.iter().all(|p| *p == Color32::RED));
    }

    #[test]
    fn a_file_that_is_no_picture_has_no_texture() {
        let dir = crate::claude::tmp::dir();
        let file = dir.path().join("a.png");
        std::fs::write(&file, "not a picture").unwrap();
        assert!(read(&file).is_none() && read(&dir.path().join("gone.png")).is_none());
    }
}
