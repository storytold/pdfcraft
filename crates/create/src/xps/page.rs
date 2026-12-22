//! A `<FixedPage>` walked in document order and written as one PDF content stream plus its
//! resources (§10, §11, §13, §14).

use std::collections::HashMap;

use craft_opc::Package;
use craft_xml::El;
use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use super::{
    Brush, Matrix, Resources,
    brush::{ImageBrush, TileMode, Units},
    geom::{FillRule, Geometry, Point, num, resource_key},
    glyphs, property, resolve_part,
};

/// The XPS base units per PDF point: 96 dots per inch against 72 points per inch.
const SCALE: f64 = 72.0 / 96.0;

/// An image part once added to the PDF, with its pixel size and resolution.
#[derive(Clone)]
struct Image {
    name: String,
    px: (u32, u32),
    dpi: (f64, f64),
}

/// One page being converted: its content stream and the resources it names.
pub struct Renderer<'a> {
    package: &'a Package,
    part: &'a str,
    content: Vec<u8>,
    fonts: Dict,
    xobjects: Dict,
    extgstates: Dict,
    scopes: Vec<Resources>,
    images: HashMap<String, Image>,
}

impl<'a> Renderer<'a> {
    pub fn new(package: &'a Package, part: &'a str) -> Renderer<'a> {
        Renderer {
            package,
            part,
            content: Vec::new(),
            fonts: Dict::new(),
            xobjects: Dict::new(),
            extgstates: Dict::new(),
            scopes: Vec::new(),
            images: HashMap::new(),
        }
    }

    /// Render the FixedPage `xml`, adding its fonts and images to `doc`. Returns the page size
    /// in PDF points.
    pub fn render_page(&mut self, doc: &mut Document, xml: &El) -> Result<(f64, f64), String> {
        if xml.local() != "FixedPage" {
            return Err(format!("expected a FixedPage, found <{}>", xml.local()));
        }
        let width = self.number(xml, "Width")?.ok_or("the FixedPage has no Width")?;
        let height = self.number(xml, "Height")?.ok_or("the FixedPage has no Height")?;
        if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
            return Err(format!("the FixedPage size {width}×{height} is not valid"));
        }
        if width * SCALE > 14_400.0 || height * SCALE > 14_400.0 {
            return Err("the FixedPage is larger than a PDF page can be".into());
        }
        self.content.extend_from_slice(format!("q\n{} 0 0 {} 0 {} cm\n", num(SCALE), num(-SCALE), num(height * SCALE)).as_bytes());
        let pushed = property(xml, "Resources").is_some_and(|resources| self.push_resources(resources));
        let result = (|| {
            if let Some(m) = self.render_transform(xml)? {
                self.content.extend_from_slice(m.pdf().as_bytes());
                self.content.push(b'\n');
            }
            if let Some(clip) = xml.attr("Clip") {
                let geometry = self.geometry(Some(clip), None)?;
                self.clip_path(&geometry);
            }
            for child in super::content_children(xml) {
                self.render_element(doc, child)?;
            }
            Ok(())
        })();
        if pushed {
            self.scopes.pop();
        }
        self.content.extend_from_slice(b"Q\n");
        result.map(|()| (width * SCALE, height * SCALE))
    }

    /// The resources and content of the page, for the page tree.
    pub fn finish(self) -> (Dict, Vec<u8>) {
        let mut resources = Dict::new();
        if !self.fonts.is_empty() {
            resources.set(b"Font".to_vec(), Object::Dict(self.fonts));
        }
        if !self.xobjects.is_empty() {
            resources.set(b"XObject".to_vec(), Object::Dict(self.xobjects));
        }
        if !self.extgstates.is_empty() {
            resources.set(b"ExtGState".to_vec(), Object::Dict(self.extgstates));
        }
        (resources, self.content)
    }

    /// Render one visual element.
    fn render_element(&mut self, doc: &mut Document, el: &El) -> Result<(), String> {
        match el.local() {
            "Canvas" => self.render_canvas(doc, el),
            "Path" => self.render_path(doc, el),
            "Glyphs" => self.render_glyphs(doc, el),
            other => Err(format!("<{other}> isn't supported yet")),
        }
    }

    fn render_canvas(&mut self, doc: &mut Document, el: &El) -> Result<(), String> {
        let Some((opacity, pushed)) = self.begin(el)? else { return Ok(()) };
        let result = (|| {
            if opacity < 1.0 {
                // A group's opacity needs a transparency group; per-child alpha is not the same
                // result where children overlap.
                return Err("Canvas Opacity isn't supported yet".into());
            }
            for child in super::content_children(el) {
                self.render_element(doc, child)?;
            }
            Ok(())
        })();
        self.end(pushed);
        result
    }

    fn render_path(&mut self, doc: &mut Document, el: &El) -> Result<(), String> {
        let Some((opacity, pushed)) = self.begin(el)? else { return Ok(()) };
        let result = self.paint_path(doc, el, opacity);
        self.end(pushed);
        result
    }

    fn paint_path(&mut self, doc: &mut Document, el: &El, opacity: f64) -> Result<(), String> {
        let geometry = self.geometry(el.attr("Data"), property(el, "Data"))?;
        let fill = self.brush(el.attr("Fill"), property(el, "Fill"))?;
        let stroke = self.brush(el.attr("Stroke"), property(el, "Stroke"))?;
        if fill.is_none() && stroke.is_none() {
            return Ok(());
        }
        let rule = geometry.fill_rule;
        let Some(bounds) = geometry.bounds() else {
            return Ok(());
        };
        // Solid fill and stroke of one path paint together, unless their alphas differ, a
        // figure is excluded from the fill (it would disappear from the stroke), or a segment
        // is unstroked (the fill path would stroke it anyway).
        let both_solid =
            matches!(&fill, Some(Brush::Solid(_))) && matches!(&stroke, Some(Brush::Solid(_))) && geometry.all_filled() && geometry.all_stroked();
        let alphas = match (&fill, &stroke) {
            (Some(Brush::Solid(f)), Some(Brush::Solid(s))) => Some((f.alpha, s.alpha)),
            _ => None,
        };
        // A path's Opacity is the opacity of the whole path: painted on its own, the fill and the
        // stroke would each take it and overlap twice as opaque. That needs a transparency group.
        let together = both_solid && alphas.is_some_and(|(f, s)| f == s);
        if opacity < 1.0 && stroke.is_some() && fill.is_some() && !together && !geometry.path_ops(true).is_empty() {
            return Err("Opacity on a Path whose fill and stroke are painted apart isn't supported yet".into());
        }
        if let Some(Brush::Solid(color)) = &fill {
            let ops = geometry.path_ops(true);
            if !ops.is_empty() {
                self.set_alpha(opacity * color.alpha);
                self.content.extend_from_slice(color.rgb_operands().as_bytes());
                self.content.push(b'\n');
                self.content.extend_from_slice(ops.as_bytes());
                if together {
                    self.stroke_state(el)?;
                    if let Some(Brush::Solid(stroke)) = &stroke {
                        self.content.extend_from_slice(stroke.stroke_operands().as_bytes());
                        self.content.push(b'\n');
                    }
                    let operator = if rule == FillRule::EvenOdd { "B*" } else { "B" };
                    self.content.extend_from_slice(format!("{operator}\n").as_bytes());
                    return Ok(());
                }
                self.content.extend_from_slice(format!("{}\n", rule.fill()).as_bytes());
            }
        } else if let Some(Brush::Image(brush)) = &fill {
            let ops = geometry.path_ops(true);
            if !ops.is_empty() {
                self.content.extend_from_slice(b"q\n");
                self.content.extend_from_slice(ops.as_bytes());
                self.content.extend_from_slice(format!("{} n\n", if rule == FillRule::EvenOdd { "W*" } else { "W" }).as_bytes());
                self.set_alpha(opacity * brush.opacity);
                self.paint_image_brush(doc, brush, bounds)?;
                self.content.extend_from_slice(b"Q\n");
            }
        }
        match &stroke {
            Some(Brush::Solid(color)) => {
                self.stroke_state(el)?;
                self.set_alpha(opacity * color.alpha);
                self.content.extend_from_slice(color.stroke_operands().as_bytes());
                self.content.push(b'\n');
                self.content.extend_from_slice(geometry.path_ops(false).as_bytes());
                self.content.extend_from_slice(b"S\n");
            }
            Some(Brush::Image(_)) => return Err("stroking with an image brush isn't supported yet".into()),
            None => {}
        }
        Ok(())
    }

    fn render_glyphs(&mut self, doc: &mut Document, el: &El) -> Result<(), String> {
        let Some((opacity, pushed)) = self.begin(el)? else { return Ok(()) };
        let result = (|| {
            let brush = self.brush(el.attr("Fill"), property(el, "Fill"))?;
            let mut content = String::new();
            let mut context = glyphs::Context { package: self.package, page: self.part, doc, fonts: &mut self.fonts };
            glyphs::draw(el, brush.as_ref(), &mut context, &mut content)?;
            let alpha = opacity * brush.as_ref().map_or(1.0, |b| b.alpha());
            self.set_alpha(alpha);
            self.content.extend_from_slice(content.as_bytes());
            Ok(())
        })();
        self.end(pushed);
        result
    }

    /// Start an element: push its resource scope, save the graphics state, apply
    /// `RenderTransform` and `Clip`. Returns its opacity and whether a resource scope was
    /// pushed, or `None` when it is invisible.
    fn begin(&mut self, el: &El) -> Result<Option<(f64, bool)>, String> {
        let opacity = self.number(el, "Opacity")?.unwrap_or(1.0).clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return Ok(None);
        }
        if el.attr("OpacityMask").is_some() || property(el, "OpacityMask").is_some() {
            return Err("OpacityMask isn't supported yet".into());
        }
        let pushed = property(el, "Resources").is_some_and(|resources| self.push_resources(resources));
        self.content.extend_from_slice(b"q\n");
        if let Some(m) = self.render_transform(el)?
            && !m.is_identity()
        {
            self.content.extend_from_slice(m.pdf().as_bytes());
            self.content.push(b'\n');
        }
        if let Some(clip) = el.attr("Clip") {
            let geometry = self.geometry(Some(clip), None)?;
            self.clip_path(&geometry);
        } else if let Some(clip) = property(el, "Clip") {
            let geometry = self.geometry(None, Some(clip))?;
            self.clip_path(&geometry);
        }
        Ok(Some((opacity, pushed)))
    }

    /// End an element opened with [`Renderer::begin`].
    fn end(&mut self, pushed: bool) {
        self.content.extend_from_slice(b"Q\n");
        if pushed {
            self.scopes.pop();
        }
    }

    /// Emit `geometry` as a clip path. A geometry with no area (no figures, or only
    /// `IsFilled="false"` ones) clips everything away.
    fn clip_path(&mut self, geometry: &Geometry) {
        let ops = geometry.clip_ops();
        if ops.is_empty() {
            self.content.extend_from_slice(b"0 0 0 0 re W n\n");
            return;
        }
        self.content.extend_from_slice(ops.as_bytes());
        self.content.extend_from_slice(format!("{} n\n", if geometry.fill_rule == FillRule::EvenOdd { "W*" } else { "W" }).as_bytes());
    }

    /// The geometry of the `Data`-like attribute `value` or property element `property`.
    fn geometry(&self, value: Option<&str>, property: Option<&El>) -> Result<Geometry, String> {
        // `Geometry::from_data` bounds how deep references nest.
        let mut resolve = |key: &str| resource_in(&self.scopes, key);
        let element = property.and_then(|property| property.elements().find(|el| el.local().ends_with("Geometry") || el.local() == "GeometryGroup"));
        Geometry::from_data(element, value, &mut resolve)
    }

    /// The brush of the `Fill`-like attribute `value` or property element `property`.
    fn brush(&self, value: Option<&str>, property: Option<&El>) -> Result<Option<Brush>, String> {
        let mut depth = 0usize;
        let mut resolve = |key: &str| {
            depth = depth.saturating_add(1);
            if depth > 16 { None } else { resource_in(&self.scopes, key) }
        };
        let element = property.and_then(|property| property.elements().next());
        Brush::parse(element, value, &mut resolve)
    }

    /// The matrix of a `RenderTransform` value, resolving a resource reference.
    fn matrix(&self, text: &str) -> Result<Matrix, String> {
        if let Some(key) = resource_key(text) {
            let el = resource_in(&self.scopes, key).ok_or_else(|| format!("the matrix resource {key:?} is not defined"))?;
            return match el.local() {
                "MatrixTransform" => Matrix::parse(el.attr("Matrix").unwrap_or("1,0,0,1,0,0")),
                other => Err(format!("<{other}> is not a matrix")),
            };
        }
        Matrix::parse(text)
    }

    /// The `RenderTransform` of `el`: its attribute, or a `<…RenderTransform>` property element
    /// holding a `MatrixTransform`.
    fn render_transform(&self, el: &El) -> Result<Option<Matrix>, String> {
        if let Some(text) = el.attr("RenderTransform") {
            return self.matrix(text).map(Some);
        }
        let Some(property) = property(el, "RenderTransform") else {
            return Ok(None);
        };
        let Some(matrix) = property.elements().next() else {
            return Ok(None);
        };
        match matrix.local() {
            "MatrixTransform" => Matrix::parse(matrix.attr("Matrix").unwrap_or("1,0,0,1,0,0")).map(Some),
            other => Err(format!("<{other}> is not a matrix")),
        }
    }

    /// Push a `<ResourceDictionary>` (inside a `…Resources` property element) into scope.
    fn push_resources(&mut self, property: &El) -> bool {
        let Some(dictionary) = property.child("ResourceDictionary") else {
            return false;
        };
        let mut resources = Resources::new();
        for child in dictionary.elements() {
            if let Some(key) = child.attr_local("Key") {
                resources.insert(key.to_string(), child.clone());
            }
        }
        self.scopes.push(resources);
        true
    }

    /// Set the fill and stroke alpha through an ExtGState.
    fn set_alpha(&mut self, alpha: f64) {
        let name = self.extgstate(alpha.clamp(0.0, 1.0));
        self.content.extend_from_slice(format!("/{name} gs\n").as_bytes());
    }

    /// A named ExtGState for `alpha`, added once per distinct value.
    fn extgstate(&mut self, alpha: f64) -> String {
        let name = format!("GS{}", (alpha * 1000.0).round() as u32);
        if !self.extgstates.contains(name.as_bytes()) {
            let mut dict = Dict::new();
            dict.set(b"ca".to_vec(), Object::Real(alpha));
            dict.set(b"CA".to_vec(), Object::Real(alpha));
            self.extgstates.set(name.as_bytes().to_vec(), Object::Dict(dict));
        }
        name
    }

    /// The stroke state of a `<Path>`: width, caps, joins, miter limit and dash pattern.
    fn stroke_state(&mut self, el: &El) -> Result<(), String> {
        let thickness = self.number(el, "StrokeThickness")?.unwrap_or(1.0);
        if !(thickness.is_finite() && thickness >= 0.0) {
            return Err("the stroke thickness is not valid".into());
        }
        let cap = |value: Option<&str>, default: &str| -> Result<u8, String> {
            match value.unwrap_or(default) {
                "Flat" => Ok(0),
                "Round" => Ok(1),
                "Square" => Ok(2),
                other => Err(format!("the {other} line cap isn't supported")),
            }
        };
        let start = cap(el.attr("StrokeStartLineCap"), "Flat")?;
        let end = cap(el.attr("StrokeEndLineCap"), "Flat")?;
        if start != end {
            return Err("different start and end line caps aren't supported (PDF has one cap per path)".into());
        }
        let join = match el.attr("StrokeLineJoin").unwrap_or("Miter") {
            "Miter" => 0,
            "Round" => 1,
            "Bevel" => 2,
            other => return Err(format!("unknown StrokeLineJoin {other:?}")),
        };
        let miter = self.number(el, "StrokeMiterLimit")?.unwrap_or(10.0);
        let mut dash = match el.attr("StrokeDashArray") {
            Some(text) => super::geom::numbers(text).into_iter().map(|n| n * thickness).collect::<Vec<_>>(),
            None => Vec::new(),
        };
        // An all-zero dash array is solid in XPS but invalid in PDF.
        if dash.iter().all(|n| *n == 0.0) {
            dash.clear();
        }
        // PDF has one cap for both the ends of a path and of each dash.
        let line_cap = if dash.is_empty() {
            end
        } else {
            let dash_cap = cap(el.attr("StrokeDashCap"), "Flat")?;
            if dash_cap != end {
                return Err("different dash and line caps aren't supported (PDF has one cap per path)".into());
            }
            dash_cap
        };
        let offset = self.number(el, "StrokeDashOffset")?.unwrap_or(0.0) * thickness;
        self.content.extend_from_slice(format!("{} w\n{} J\n{} j\n{} M\n", num(thickness), line_cap, join, num(miter)).as_bytes());
        if dash.is_empty() {
            self.content.extend_from_slice(b"[] 0 d\n");
        } else {
            let values: Vec<String> = dash.iter().map(|n| num(*n)).collect();
            self.content.extend_from_slice(format!("[{}] {} d\n", values.join(" "), num(offset)).as_bytes());
        }
        Ok(())
    }

    /// Paint `brush` over the current clip.
    fn paint_image_brush(&mut self, doc: &mut Document, brush: &ImageBrush, bounds: (f64, f64, f64, f64)) -> Result<(), String> {
        if brush.tile_mode != TileMode::None {
            return Err(format!("ImageBrush TileMode {:?} isn't supported yet", brush.tile_mode));
        }
        let uri = brush.source.trim();
        if uri.starts_with('{') {
            return Err(format!("ImageSource {uri:?} isn't supported yet"));
        }
        let image = self.image(doc, uri)?;
        let (x0, y0, x1, y1) = bounds;
        let (bw, bh) = (x1 - x0, y1 - y0);
        if !(bw > 0.0 && bh > 0.0) {
            return Ok(());
        }
        let physical = (f64::from(image.px.0) * 96.0 / image.dpi.0, f64::from(image.px.1) * 96.0 / image.dpi.1);
        let viewbox = rect(brush.viewbox, brush.viewbox_units, (0.0, 0.0, physical.0, physical.1))?;
        let viewport = rect(brush.viewport, brush.viewport_units, (x0, y0, bw, bh))?;
        let (vx, vy, vw, vh) = viewbox;
        let (px, py, pw, ph) = viewport;
        if !(vw > 0.0 && vh > 0.0 && pw > 0.0 && ph > 0.0) {
            return Ok(());
        }
        let sx = pw / vw;
        let sy = ph / vh;
        let image_matrix = Matrix { a: physical.0 * sx, b: 0.0, c: 0.0, d: -physical.1 * sy, e: px - vx * sx, f: py - vy * sy + physical.1 * sy };
        let matrix = image_matrix.then(brush.transform);
        // The viewbox maps onto the viewport: content outside it is clipped (§13.4.1).
        self.viewport_clip(px, py, pw, ph, brush.transform);
        self.content.extend_from_slice(matrix.pdf().as_bytes());
        self.content.push(b'\n');
        self.content.extend_from_slice(format!("/{} Do\n", image.name).as_bytes());
        Ok(())
    }

    /// Clip to the rectangle `(x, y, w, h)` transformed by `m`.
    fn viewport_clip(&mut self, x: f64, y: f64, w: f64, h: f64, m: Matrix) {
        let corners = [Point::new(x, y).apply(m), Point::new(x + w, y).apply(m), Point::new(x + w, y + h).apply(m), Point::new(x, y + h).apply(m)];
        if let Some(first) = corners.first() {
            self.content.extend_from_slice(format!("{} {} m\n", num(first.x), num(first.y)).as_bytes());
            for corner in corners.iter().skip(1) {
                self.content.extend_from_slice(format!("{} {} l\n", num(corner.x), num(corner.y)).as_bytes());
            }
            self.content.extend_from_slice(b"h W n\n");
        }
    }

    /// The image part `uri` (relative to the page part) as a PDF image XObject.
    fn image(&mut self, doc: &mut Document, uri: &str) -> Result<Image, String> {
        let part = resolve_part(self.package, self.part, uri);
        if let Some(image) = self.images.get(&part) {
            return Ok(image.clone());
        }
        let bytes = self.package.get(&part).ok_or_else(|| format!("the image part {part} is missing"))?;
        let name = part.rsplit('/').next().unwrap_or(&part).to_string();
        let embedded = if bytes.starts_with(&[0xFF, 0xD8]) {
            crate::jpeg(&name, bytes)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            crate::png_image(&name, bytes)
        } else if crate::is_tiff(bytes) {
            crate::tiff_pages(&name, bytes, 1)
                .and_then(|mut pages| pages.pop().ok_or_else(|| crate::CreateError::Image(name.clone(), "the TIFF has no pages".into())))
        } else {
            Err(crate::CreateError::Image(name.clone(), "use a JPEG, PNG or TIFF image".into()))
        }
        .map_err(|e| e.to_string())?;
        let px = embedded.px;
        let dpi = embedded.dpi;
        let object: ObjRef = crate::add_image(doc, embedded, &mut Vec::new());
        let resource = format!("Im{}", self.images.len());
        self.xobjects.set(resource.as_bytes().to_vec(), Object::Ref(object));
        let image = Image { name: resource, px, dpi };
        self.images.insert(part, image.clone());
        Ok(image)
    }

    /// A numeric attribute of `el`, if present.
    fn number(&self, el: &El, name: &str) -> Result<Option<f64>, String> {
        super::brush::number(el, name)
    }
}

/// A `Viewbox`/`Viewport` rectangle in the given units, relative to `area` (its origin and size).
fn rect(values: [f64; 4], units: Units, area: (f64, f64, f64, f64)) -> Result<(f64, f64, f64, f64), String> {
    let [x, y, w, h] = values;
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w >= 0.0 && h >= 0.0) {
        return Err(format!("the brush rectangle {values:?} is not valid"));
    }
    Ok(match units {
        Units::Absolute => (x, y, w, h),
        Units::Relative => (area.0 + x * area.2, area.1 + y * area.3, w * area.2, h * area.3),
    })
}

/// Look `key` up from the innermost resource scope outwards.
fn resource_in(scopes: &[Resources], key: &str) -> Option<El> {
    scopes.iter().rev().find_map(|scope| scope.get(key).cloned())
}
