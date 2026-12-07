//! Brushes (§13): solid colours and image brushes, parsed from their markup and from the
//! abbreviated colour syntax of `Fill`/`Stroke` attributes.

use craft_xml::El;

use super::{Matrix, geom::resource_key};

/// A colour with alpha: sRGB components in 0..=1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub rgb: [f64; 3],
    pub alpha: f64,
}

impl Color {
    /// Parse the vector colour syntax (§15.2): `#RRGGBB`, `#AARRGGBB`, `sc#r,g,b` or
    /// `sc#a,r,g,b`. `ContextColor` needs an ICC profile and is refused.
    pub fn parse(text: &str) -> Result<Color, String> {
        let text = text.trim();
        if let Some(hex) = text.strip_prefix('#') {
            let value = u32::from_str_radix(hex, 16).map_err(|_| format!("bad colour {text:?}"))?;
            let byte = |shift: u32| f64::from((value >> shift) & 0xFF) / 255.0;
            return match hex.len() {
                6 => Ok(Color { rgb: [byte(16), byte(8), byte(0)], alpha: 1.0 }),
                8 => Ok(Color { rgb: [byte(16), byte(8), byte(0)], alpha: byte(24) }),
                _ => Err(format!("bad colour {text:?}")),
            };
        }
        if let Some(values) = text.strip_prefix("sc#") {
            let values = super::geom::numbers(values);
            let to_srgb = |v: f64| {
                let v = v.clamp(0.0, 1.0);
                if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
            };
            return match values.as_slice() {
                [r, g, b] => Ok(Color { rgb: [to_srgb(*r), to_srgb(*g), to_srgb(*b)], alpha: 1.0 }),
                [a, r, g, b] => Ok(Color { rgb: [to_srgb(*r), to_srgb(*g), to_srgb(*b)], alpha: a.clamp(0.0, 1.0) }),
                _ => Err(format!("bad colour {text:?}")),
            };
        }
        if text.starts_with("ContextColor") {
            return Err("ContextColor (ICC profile) colours aren't supported yet".into());
        }
        Err(format!("unknown colour {text:?}"))
    }

    /// The PDF `rg` operands.
    pub fn rgb_operands(self) -> String {
        format!("{} {} {} rg", super::geom::num(self.rgb[0]), super::geom::num(self.rgb[1]), super::geom::num(self.rgb[2]))
    }

    /// The PDF `RG` operands.
    pub fn stroke_operands(self) -> String {
        format!("{} {} {} RG", super::geom::num(self.rgb[0]), super::geom::num(self.rgb[1]), super::geom::num(self.rgb[2]))
    }
}

/// A parsed brush.
#[derive(Clone, Debug, PartialEq)]
pub enum Brush {
    Solid(Color),
    Image(ImageBrush),
}

impl Brush {
    /// The brush's own opacity, multiplied with the element's.
    pub fn alpha(&self) -> f64 {
        match self {
            Brush::Solid(color) => color.alpha,
            Brush::Image(image) => image.opacity,
        }
    }

    /// Parse a brush from the property element `el` or the attribute value `value`
    /// (`#RRGGBB`, `{StaticResource key}`…). `resolve` looks a resource key up in scope.
    pub fn parse(el: Option<&El>, value: Option<&str>, resolve: &mut dyn FnMut(&str) -> Option<El>) -> Result<Option<Brush>, String> {
        if let Some(value) = value {
            if let Some(key) = resource_key(value) {
                let el = resolve(key).ok_or_else(|| format!("the brush resource {key:?} is not defined"))?;
                return Brush::parse(Some(&el), None, resolve);
            }
            return Color::parse(value).map(|c| Some(Brush::Solid(c)));
        }
        let Some(el) = el else {
            return Ok(None);
        };
        match el.local() {
            "SolidColorBrush" => {
                let color = el.attr("Color").ok_or("a SolidColorBrush has no Color")?;
                let mut color = Color::parse(color)?;
                color.alpha *= number(el, "Opacity")?.unwrap_or(1.0).clamp(0.0, 1.0);
                Ok(Some(Brush::Solid(color)))
            }
            "ImageBrush" => Ok(Some(Brush::Image(ImageBrush::parse(el)?))),
            "VisualBrush" => Err("<VisualBrush> isn't supported yet".into()),
            "LinearGradientBrush" => Err("<LinearGradientBrush> isn't supported yet".into()),
            "RadialGradientBrush" => Err("<RadialGradientBrush> isn't supported yet".into()),
            other => Err(format!("<{other}> is not a brush")),
        }
    }
}

/// Where `Viewbox`/`Viewport` numbers are measured (§13.4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Units {
    /// 1/96 inch (for the viewbox: the image's physical size).
    Absolute,
    /// A fraction of the bounding box (for the viewbox: of the image; for the viewport: of the
    /// element).
    Relative,
}

impl Units {
    fn parse(text: Option<&str>) -> Result<Units, String> {
        match text.unwrap_or("Absolute") {
            "Absolute" => Ok(Units::Absolute),
            "RelativeToBoundingBox" => Ok(Units::Relative),
            other => Err(format!("unknown brush units {other:?}")),
        }
    }
}

/// How an image brush repeats (§13.4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileMode {
    None,
    Tile,
    FlipX,
    FlipY,
    FlipXY,
}

impl TileMode {
    fn parse(text: Option<&str>) -> Result<TileMode, String> {
        match text.unwrap_or("None") {
            "None" => Ok(TileMode::None),
            "Tile" => Ok(TileMode::Tile),
            "FlipX" => Ok(TileMode::FlipX),
            "FlipY" => Ok(TileMode::FlipY),
            "FlipXY" => Ok(TileMode::FlipXY),
            other => Err(format!("unknown TileMode {other:?}")),
        }
    }
}

/// An `<ImageBrush>`.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageBrush {
    /// `ImageSource` as written: a URI relative to the page part.
    pub source: String,
    pub viewbox: [f64; 4],
    pub viewport: [f64; 4],
    pub viewbox_units: Units,
    pub viewport_units: Units,
    pub tile_mode: TileMode,
    pub transform: Matrix,
    pub opacity: f64,
}

impl ImageBrush {
    fn parse(el: &El) -> Result<ImageBrush, String> {
        let rect = |name: &str| -> Result<[f64; 4], String> {
            let text = el.attr(name).ok_or_else(|| format!("an ImageBrush has no {name}"))?;
            let values = super::geom::numbers(text);
            match values.as_slice() {
                [x, y, w, h] => Ok([*x, *y, *w, *h]),
                _ => Err(format!("{name} needs 4 numbers, found {} in {text:?}", values.len())),
            }
        };
        let transform = match el.attr("Transform") {
            Some(text) => Matrix::parse(text)?,
            None => match super::property(el, "Transform") {
                Some(property) => {
                    let matrix = property.elements().next().ok_or("an ImageBrush.Transform has no transform")?;
                    if matrix.local() != "MatrixTransform" {
                        return Err(format!("<{}> is not a matrix", matrix.local()));
                    }
                    Matrix::parse(matrix.attr("Matrix").unwrap_or("1,0,0,1,0,0"))?
                }
                None => Matrix::IDENTITY,
            },
        };
        Ok(ImageBrush {
            source: el.attr("ImageSource").ok_or("an ImageBrush has no ImageSource")?.to_string(),
            viewbox: rect("Viewbox")?,
            viewport: rect("Viewport")?,
            viewbox_units: Units::parse(el.attr("ViewboxUnits"))?,
            viewport_units: Units::parse(el.attr("ViewportUnits"))?,
            tile_mode: TileMode::parse(el.attr("TileMode"))?,
            transform,
            opacity: number(el, "Opacity")?.unwrap_or(1.0).clamp(0.0, 1.0),
        })
    }
}

/// A numeric attribute of `el`, if present.
pub fn number(el: &El, name: &str) -> Result<Option<f64>, String> {
    match el.attr(name) {
        Some(text) => match super::geom::numbers(text).as_slice() {
            [n] => Ok(Some(*n)),
            _ => Err(format!("{name}={text:?} is not a number")),
        },
        None => Ok(None),
    }
}
