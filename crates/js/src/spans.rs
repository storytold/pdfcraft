//! Conversion between Span arrays and the inline XHTML subset of PDF rich text.
use super::host::{arg, error, s};
use super::{Attribute, Context, JsArray, JsError, JsObject, JsResult, JsValue, ObjectInitializer, js_string};
use craft_xml::{El, Node};

const MAX_XML: usize = 256 * 1024;
const MAX_SPANS: usize = 1024;

fn unsupported() -> JsError {
    error("util.spansToXML / util.xmlToSpans: invalid or unsupported rich text style")
}

fn string(value: JsValue, max: usize) -> JsResult<String> {
    let v = value
        .as_string()
        .filter(|v| v.len() <= max)
        .ok_or_else(|| error("util.spansToXML / util.xmlToSpans requires a string within the length limit"))?;
    let text = v.to_std_string().map_err(|_| error("util.spansToXML / util.xmlToSpans requires valid Unicode"))?;
    if !text.chars().all(craft_xml::is_xml_char) {
        return Err(error("util.spansToXML / util.xmlToSpans received an invalid XML character"));
    }
    Ok(text)
}

fn array(v: JsValue) -> JsResult<JsArray> {
    JsArray::from_object(v.as_object().filter(JsObject::is_array).ok_or_else(|| error("util.spansToXML expected an array"))?)
}

fn rgb(v: JsValue, ctx: &mut Context) -> JsResult<[u8; 3]> {
    let a = array(v)?;
    let len = a.length(ctx)?;
    let channel = |v: JsValue| v.as_number().filter(|x| (0.0..=1.0).contains(x)).map(|x| (x * 255.0).round() as u8).ok_or_else(unsupported);
    match (string(a.get(0, ctx)?, 4)?.as_str(), len) {
        ("G", 2) => Ok([channel(a.get(1, ctx)?)?; 3]),
        ("RGB", 4) => Ok([channel(a.get(1, ctx)?)?, channel(a.get(2, ctx)?)?, channel(a.get(3, ctx)?)?]),
        _ => Err(unsupported()),
    }
}

fn weight(n: f64) -> JsResult<u16> {
    if (100.0..=900.0).contains(&n) && n % 100.0 == 0.0 { Ok(n as u16) } else { Err(unsupported()) }
}

fn size(n: f64) -> JsResult<f64> {
    if n > 0.0 && n.is_finite() { Ok(n) } else { Err(unsupported()) }
}

fn css(o: &JsObject, ctx: &mut Context) -> JsResult<String> {
    let mut css = String::new();
    for key in ["fontFamily", "fontStretch", "alignment", "superscript", "subscript"] {
        if !o.get(boa_engine::JsString::from(key), ctx)?.is_undefined() {
            return Err(unsupported());
        }
    }
    let w = o.get(js_string!("fontWeight"), ctx)?;
    if !w.is_undefined() {
        css.push_str(&format!("font-weight:{};", weight(w.as_number().ok_or_else(unsupported)?)?));
    }
    let style = o.get(js_string!("fontStyle"), ctx)?;
    if !style.is_undefined() {
        match string(style, 16)?.as_str() {
            "italic" => css.push_str("font-style:italic;"),
            "normal" => {}
            _ => return Err(unsupported()),
        }
    }
    let n = o.get(js_string!("textSize"), ctx)?;
    if !n.is_undefined() {
        css.push_str(&format!("font-size:{}pt;", size(n.as_number().ok_or_else(unsupported)?)?));
    }
    let c = o.get(js_string!("textColor"), ctx)?;
    if !c.is_undefined() {
        let [r, g, b] = rgb(c, ctx)?;
        css.push_str(&format!("color:#{r:02x}{g:02x}{b:02x};"));
    }
    let flag = |v: JsValue| if v.is_undefined() { Ok(false) } else { v.as_boolean().ok_or_else(unsupported) };
    match (flag(o.get(js_string!("underline"), ctx)?)?, flag(o.get(js_string!("strikethrough"), ctx)?)?) {
        (true, true) => css.push_str("text-decoration:underline line-through;"),
        (true, false) => css.push_str("text-decoration:underline;"),
        (false, true) => css.push_str("text-decoration:line-through;"),
        _ => {}
    }
    Ok(css)
}

pub(crate) fn to_xml(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let list = array(arg(args, 0))?;
    let len = list.length(ctx)?;
    if len > MAX_SPANS as u64 {
        return Err(error("util.spansToXML: too many spans"));
    }
    let mut xml = String::from(r#"<body xmlns="http://www.w3.org/1999/xhtml"><p>"#);
    for i in 0..len {
        let o = list.get(i, ctx)?.as_object().ok_or_else(|| error("util.spansToXML needs Span objects"))?;
        let text = string(o.get(js_string!("text"), ctx)?, MAX_XML)?;
        xml.push_str(&format!("<span style=\"{}\">", css(&o, ctx)?));
        craft_xml::push_esc(&mut xml, &text);
        xml.push_str("</span>");
        if xml.len() + "</p></body>".len() > MAX_XML {
            return Err(error("util.spansToXML: XML too large"));
        }
    }
    xml.push_str("</p></body>");
    Ok(s(&xml))
}

#[derive(Clone, Copy, Default)]
struct Style {
    weight: Option<u16>,
    size: Option<f64>,
    color: Option<[u8; 3]>,
    italic: bool,
    underline: bool,
    strike: bool,
}

impl Style {
    fn apply(&mut self, css: &str) -> JsResult<()> {
        for rule in css.split(';').map(str::trim).filter(|r| !r.is_empty()) {
            let (key, v) = rule.split_once(':').ok_or_else(unsupported)?;
            let v = v.trim();
            match key.trim() {
                "font-weight" => {
                    self.weight = Some(match v {
                        "bold" => 700,
                        "normal" => 400,
                        _ => weight(v.parse().map_err(|_| unsupported())?)?,
                    })
                }
                "font-style" if matches!(v, "italic" | "normal") => self.italic = v == "italic",
                "font-size" => self.size = Some(size(v.strip_suffix("pt").and_then(|v| v.parse().ok()).ok_or_else(unsupported)?)?),
                "color" if v.starts_with('#') && v.len() == 7 && v[1..].bytes().all(|b| b.is_ascii_hexdigit()) => {
                    let [_, r, g, b] = u32::from_str_radix(&v[1..], 16).map_err(|_| unsupported())?.to_be_bytes();
                    self.color = Some([r, g, b]);
                }
                "text-decoration" => {
                    self.underline = false;
                    self.strike = false;
                    for word in v.split_whitespace() {
                        match word {
                            "none" => {}
                            "underline" => self.underline = true,
                            "line-through" => self.strike = true,
                            _ => return Err(unsupported()),
                        }
                    }
                }
                _ => return Err(unsupported()),
            }
        }
        Ok(())
    }

    fn span(self, text: &str, ctx: &mut Context) -> JsValue {
        let color = self
            .color
            .map(|[r, g, b]| JsArray::from_iter([s("RGB"), (r as f64 / 255.0).into(), (g as f64 / 255.0).into(), (b as f64 / 255.0).into()], ctx));
        let mut obj = ObjectInitializer::new(ctx);
        obj.property(js_string!("text"), s(text), Attribute::all())
            .property(js_string!("fontWeight"), self.weight.unwrap_or(400), Attribute::all())
            .property(js_string!("fontStyle"), s(if self.italic { "italic" } else { "normal" }), Attribute::all())
            .property(js_string!("underline"), self.underline, Attribute::all())
            .property(js_string!("strikethrough"), self.strike, Attribute::all());
        if let Some(size) = self.size {
            obj.property(js_string!("textSize"), size, Attribute::all());
        }
        if let Some(color) = color {
            obj.property(js_string!("textColor"), color, Attribute::all());
        }
        obj.build().into()
    }
}

fn runs(el: &El, mut style: Style, out: &mut Vec<JsValue>, ctx: &mut Context) -> JsResult<()> {
    for (name, value) in &el.attrs {
        match name.as_str() {
            "style" => style.apply(value)?,
            "xmlns" if value == "http://www.w3.org/1999/xhtml" => {}
            "xmlns:xfa" | "xfa:APIVersion" | "xfa:spec" => {}
            _ => return Err(unsupported()),
        }
    }
    if el.name == "span" && el.children.is_empty() {
        out.push(style.span("", ctx));
    }
    let mut paragraph = false;
    for node in &el.children {
        if out.len() >= MAX_SPANS {
            return Err(error("util.xmlToSpans: too many spans"));
        }
        match node {
            Node::Text(t) if el.name == "body" && t.trim().is_empty() => {}
            Node::Text(t) => out.push(style.span(t, ctx)),
            Node::El(e) if e.name == "p" && el.name == "body" => {
                if paragraph {
                    out.push(style.span("\r", ctx));
                }
                paragraph = true;
                runs(e, style, out, ctx)?;
            }
            Node::El(e) if e.name == "span" => {
                runs(e, style, out, ctx)?;
            }
            Node::El(e) if e.name == "br" && e.attrs.is_empty() && e.children.is_empty() => out.push(style.span("\r", ctx)),
            _ => return Err(unsupported()),
        }
    }
    Ok(())
}

pub(crate) fn from_xml(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let xml = string(arg(args, 0), MAX_XML)?;
    let opts = craft_xml::Options {
        doctype: craft_xml::Doctype::Reject,
        limits: craft_xml::Limits {
            max_input: MAX_XML,
            max_depth: 24,
            max_nodes: 4096,
            max_attrs: 16,
            max_attrs_total: 4096,
            ..craft_xml::Limits::DEFAULT
        },
        ..Default::default()
    }
    .strict();
    let root = opts.parse(xml.as_bytes()).map_err(|_| error("util.xmlToSpans: invalid or oversized XML"))?;
    if root.name != "body" {
        return Err(error("util.xmlToSpans needs an XHTML body"));
    }
    let mut out = Vec::new();
    runs(&root, Style::default(), &mut out, ctx)?;
    Ok(JsArray::from_iter(out, ctx).into())
}
