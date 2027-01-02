//! Colours as sRGB through the colour space in force, for Convert colours: `g`/`rg`/`k`, and
//! `cs` + `sc`/`scn` through the space named. Device spaces, ICCBased by its component count (or
//! its Alternate), CalRGB and CalGray as their device kin, Lab through CIE XYZ with the
//! dictionary's white point, Indexed through its table, Separation and DeviceN through a Type 2
//! (exponential) tint transform into the alternate space. A sampled, stitching or PostScript tint
//! function has no transform here: its colour is a gray of the strongest tint's darkness, which
//! reads a light ink as black, so Convert colours can be told to leave such a colour as it is
//! (`keep_unknown_spots`), as it does a pattern.

use pdfcraft_cos::{Dict, Document, Object};

/// A colour space as far as a fill colour needs it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Space {
    Gray,
    Rgb,
    Cmyk,
    Lab {
        white: [f64; 3],
        range: [f64; 4],
    },
    Indexed {
        base: Box<Space>,
        hival: usize,
        table: Vec<u8>,
    },
    /// Separation and DeviceN: the number of inputs, the alternate space, and the tint
    /// transform when it is a Type 2 function.
    Tint {
        inputs: usize,
        alt: Box<Space>,
        exp: Option<Type2>,
    },
    Pattern,
}

/// Type 2 exponential interpolation parameters: `y_j = C0_j + t^N * (C1_j - C0_j)` on `Domain`,
/// clamped to `Range` if declared.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Type2 {
    c0: Vec<f64>,
    c1: Vec<f64>,
    n: f64,
    domain: [f64; 2],
    range: Vec<Option<[f64; 2]>>,
}

impl Space {
    /// How many numbers set a colour in this space.
    pub(crate) fn components(&self) -> usize {
        match self {
            Space::Gray => 1,
            Space::Rgb | Space::Lab { .. } => 3,
            Space::Cmyk => 4,
            Space::Indexed { .. } => 1,
            Space::Tint { inputs, .. } => *inputs,
            Space::Pattern => 0,
        }
    }
}

fn nums(doc: &Document, o: &Object) -> Vec<f64> {
    doc.resolve(o).as_array().map(|a| a.iter().filter_map(|v| doc.resolve(v).as_f64()).filter(|v| v.is_finite()).collect()).unwrap_or_default()
}

/// The colour space an operand of `cs` names: a device space, or a name in the resources'
/// `/ColorSpace` dictionary, or (inside arrays) a family.
pub(crate) fn space_of(doc: &Document, operand: &Object, cs_res: &Dict, depth: u8) -> Space {
    if depth > 8 {
        return Space::Gray;
    }
    let resolved = doc.resolve(operand);
    match &*resolved {
        Object::Name(n) => match n.as_slice() {
            b"DeviceGray" | b"G" | b"CalGray" => Space::Gray,
            b"DeviceRGB" | b"RGB" | b"CalRGB" => Space::Rgb,
            b"DeviceCMYK" | b"CMYK" => Space::Cmyk,
            b"Pattern" => Space::Pattern,
            other => match cs_res.get(other) {
                Some(o) => space_of(doc, o, cs_res, depth + 1),
                None => Space::Gray,
            },
        },
        Object::Array(a) => {
            let family_obj = a.first().map(|f| doc.resolve(f));
            let family = family_obj.as_deref().and_then(Object::as_name).unwrap_or_default();
            match family {
                b"ICCBased" => {
                    let stream = a.get(1).map(|s| doc.resolve(s));
                    let dict = stream.as_deref().and_then(|s| match s {
                        Object::Stream(st) => Some(&st.dict),
                        _ => None,
                    });
                    if let Some(alt) = dict.and_then(|d| d.get(b"Alternate")) {
                        return space_of(doc, alt, cs_res, depth + 1);
                    }
                    match dict.and_then(|d| d.get(b"N").and_then(|n| doc.resolve(n).as_int())) {
                        Some(1) => Space::Gray,
                        Some(4) => Space::Cmyk,
                        _ => Space::Rgb,
                    }
                }
                b"CalRGB" => Space::Rgb,
                b"CalGray" => Space::Gray,
                b"Lab" => {
                    let dict_obj = a.get(1).map(|d| doc.resolve(d));
                    let d = dict_obj.as_deref().and_then(Object::as_dict);
                    let wp = d.and_then(|d| d.get(b"WhitePoint")).map(|w| nums(doc, w)).unwrap_or_default();
                    let white = match wp.as_slice() {
                        [x, y, z] => [*x, *y, *z],
                        _ => [0.9505, 1.0, 1.089],
                    };
                    let r = d.and_then(|d| d.get(b"Range")).map(|w| nums(doc, w)).unwrap_or_default();
                    let range = match r.as_slice() {
                        [a0, a1, b0, b1] => [*a0, *a1, *b0, *b1],
                        _ => [-100.0, 100.0, -100.0, 100.0],
                    };
                    Space::Lab { white, range }
                }
                b"Indexed" | b"I" => {
                    let base = a.get(1).map(|b| space_of(doc, b, cs_res, depth + 1)).unwrap_or(Space::Rgb);
                    let hival = a.get(2).and_then(|h| doc.resolve(h).as_f64()).filter(|h| h.is_finite()).unwrap_or(0.0).clamp(0.0, 255.0) as usize;
                    let table = match a.get(3).map(|t| doc.resolve(t)) {
                        Some(t) => match &*t {
                            Object::String(s) => s.bytes.clone(),
                            Object::Stream(st) => st.decoded().unwrap_or_default(),
                            _ => Vec::new(),
                        },
                        None => Vec::new(),
                    };
                    Space::Indexed { base: Box::new(base), hival, table }
                }
                b"Separation" | b"DeviceN" => {
                    // The `/None` colorant paints nothing (ISO 32000-2, 8.6.6.4): given a colour
                    // of its own it would appear, so it stays what it is, as a pattern does.
                    let is_none = |o: &Object| doc.resolve(o).as_name() == Some(b"None");
                    let none = a.get(1).is_some_and(|names| {
                        is_none(names) || doc.resolve(names).as_array().is_some_and(|names| !names.is_empty() && names.iter().all(is_none))
                    });
                    if none {
                        return Space::Pattern;
                    }
                    let inputs = if family == b"Separation" {
                        1
                    } else {
                        a.get(1).map(|n| doc.resolve(n)).and_then(|n| n.as_array().map(Vec::len)).unwrap_or(1).max(1)
                    };
                    let alt = a.get(2).map(|b| space_of(doc, b, cs_res, depth + 1)).unwrap_or(Space::Gray);
                    let out_n = alt.components().max(1);
                    let exp = a.get(3).map(|f| doc.resolve(f)).and_then(|f| {
                        let d = match &*f {
                            Object::Dict(d) => d,
                            Object::Stream(s) => &s.dict,
                            _ => return None,
                        };
                        if d.get(b"FunctionType").and_then(|t| doc.resolve(t).as_int()) != Some(2) {
                            return None;
                        }
                        let mut c0 = d.get(b"C0").map(|v| nums(doc, v)).unwrap_or_default();
                        c0.resize(out_n, 0.0);
                        let mut c1 = d.get(b"C1").map(|v| nums(doc, v)).unwrap_or_default();
                        c1.resize(out_n, 1.0);
                        let domain = d
                            .get(b"Domain")
                            .and_then(|v| match &*doc.resolve(v) {
                                Object::Array(a) => match a.as_slice() {
                                    [lo, hi, ..] => {
                                        let lo = doc.resolve(lo).as_f64().filter(|x| x.is_finite())?;
                                        let hi = doc.resolve(hi).as_f64().filter(|x| x.is_finite())?;
                                        (lo <= hi).then_some([lo, hi])
                                    }
                                    _ => None,
                                },
                                _ => None,
                            })
                            .unwrap_or([0.0, 1.0]);
                        let range: Vec<Option<[f64; 2]>> = d
                            .get(b"Range")
                            .and_then(|v| match &*doc.resolve(v) {
                                Object::Array(a) => Some(
                                    a.as_chunks::<2>()
                                        .0
                                        .iter()
                                        .map(|[lo, hi]| {
                                            let lo = doc.resolve(lo).as_f64().filter(|x| x.is_finite())?;
                                            let hi = doc.resolve(hi).as_f64().filter(|x| x.is_finite())?;
                                            Some(if lo <= hi { [lo, hi] } else { [hi, lo] })
                                        })
                                        .collect(),
                                ),
                                _ => None,
                            })
                            .unwrap_or_default();
                        // ISO 32000-2 §7.10.3: N = 0 is always valid; N < 0 needs a Domain that excludes 0; fractional
                        // N requires Domain >= 0.
                        let domain_excludes_zero = domain[0] > 0.0 || domain[1] < 0.0;
                        let valid_n = |n: f64| n.is_finite() && (n >= 0.0 || domain_excludes_zero) && (n.fract() == 0.0 || domain[0] >= 0.0);
                        let n = d.get(b"N").and_then(|v| doc.resolve(v).as_f64()).filter(|&n| valid_n(n)).unwrap_or(1.0);
                        Some(Type2 { c0, c1, n, domain, range })
                    });
                    Space::Tint { inputs, alt: Box::new(alt), exp }
                }
                b"Pattern" => Space::Pattern,
                b"DeviceGray" | b"G" => Space::Gray,
                b"DeviceRGB" | b"RGB" => Space::Rgb,
                b"DeviceCMYK" | b"CMYK" => Space::Cmyk,
                _ => Space::Gray,
            }
        }
        _ => Space::Gray,
    }
}

fn clamp01(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

/// CMYK to sRGB, the usual multiplicative approximation (no ICC profile).
pub(crate) fn cmyk(c: f64, m: f64, y: f64, k: f64) -> [f64; 3] {
    let (c, m, y, k) = (clamp01(c), clamp01(m), clamp01(y), clamp01(k));
    [(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)]
}

/// CIE L*a*b* (with the dictionary's white point) to sRGB, through XYZ and the D65 sRGB matrix.
fn lab(white: [f64; 3], l: f64, a: f64, b: f64) -> [f64; 3] {
    let m = (l + 16.0) / 116.0;
    let (ll, mm, nn) = (m + a / 500.0, m, m - b / 200.0);
    let g = |x: f64| if x >= 6.0 / 29.0 { x * x * x } else { 108.0 / 841.0 * (x - 4.0 / 29.0) };
    let (xw, yw, zw) = (white[0].max(1e-6), white[1].max(1e-6), white[2].max(1e-6));
    let (x, y, z) = (xw * g(ll), yw * g(mm), zw * g(nn));
    // Scale the white point to D65 before the sRGB matrix (a plain von Kries over XYZ).
    let (x, y, z) = (x * 0.9505 / xw, y / yw, z * 1.089 / zw);
    let lin = [3.2406 * x - 1.5372 * y - 0.4986 * z, -0.9689 * x + 1.8758 * y + 0.0415 * z, 0.0557 * x - 0.2040 * y + 1.0570 * z];
    lin.map(|c| {
        let c = clamp01(c);
        if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
    })
}

/// The sRGB of `values` in `space` (missing values read as 0; a pattern reads as black).
pub(crate) fn rgb(space: &Space, values: &[f64]) -> [f64; 3] {
    let v = |i: usize| values.get(i).copied().filter(|x| x.is_finite()).unwrap_or(0.0);
    match space {
        Space::Gray => {
            let g = clamp01(v(0));
            [g, g, g]
        }
        Space::Rgb => [clamp01(v(0)), clamp01(v(1)), clamp01(v(2))],
        Space::Cmyk => cmyk(v(0), v(1), v(2), v(3)),
        Space::Lab { white, range } => {
            let l = v(0).clamp(0.0, 100.0);
            let a = v(1).clamp(range[0].min(range[1]), range[1].max(range[0]));
            let b = v(2).clamp(range[2].min(range[3]), range[3].max(range[2]));
            lab(*white, l, a, b)
        }
        Space::Indexed { base, hival, table } => {
            let n = base.components().max(1);
            let i = (v(0).clamp(0.0, *hival as f64).round() as usize).min(*hival);
            let vals: Vec<f64> = (0..n).map(|k| table.get(i * n + k).map(|b| *b as f64 / 255.0).unwrap_or(0.0)).collect();
            // Lab tables hold the L*, a*, b* range in bytes; the others are 0..1 already.
            match &**base {
                Space::Lab { range, .. } => {
                    let scaled = [
                        vals.first().copied().unwrap_or(0.0) * 100.0,
                        range[0] + vals.get(1).copied().unwrap_or(0.0) * (range[1] - range[0]),
                        range[2] + vals.get(2).copied().unwrap_or(0.0) * (range[3] - range[2]),
                    ];
                    rgb(base, &scaled)
                }
                _ => rgb(base, &vals),
            }
        }
        Space::Tint { inputs, alt, exp } => match exp {
            Some(f) => {
                let t = v(0).clamp(f.domain[0], f.domain[1]);
                let k = if f.n == 1.0 { t } else { t.powf(f.n) };
                let out: Vec<f64> =
                    f.c0.iter()
                        .zip(&f.c1)
                        .enumerate()
                        .map(|(j, (a, b))| {
                            let y = if k.is_finite() { a + k * (b - a) } else { *a };
                            let y = if y.is_finite() { y } else { 0.0 };
                            match f.range.get(j).and_then(|r| *r) {
                                Some([lo, hi]) => y.clamp(lo, hi),
                                None => y,
                            }
                        })
                        .collect();
                rgb(alt, &out)
            }
            // No usable transform: the darkness of the strongest tint, in the alternate space's ink.
            None => {
                let t = (0..*inputs).map(v).fold(0.0, f64::max);
                let g = 1.0 - clamp01(t);
                [g, g, g]
            }
        },
        Space::Pattern => [0.0, 0.0, 0.0],
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_cos::{Dict, Document, Object, PdfString};

    use super::{Space, rgb, space_of};

    #[test]
    fn preserves_negative_type2_exponent_when_domain_excludes_zero() {
        let doc = Document::new_empty();
        let cs_res = Dict::new();
        let mut tint = Dict::new();
        tint.set(b"FunctionType".to_vec(), Object::Int(2));
        tint.set(b"Domain".to_vec(), Object::Array(vec![Object::Real(0.25), Object::Real(1.0)]));
        tint.set(b"C0".to_vec(), Object::Array(vec![Object::Real(0.0), Object::Real(0.0), Object::Real(0.0)]));
        tint.set(b"C1".to_vec(), Object::Array(vec![Object::Real(0.2), Object::Real(0.2), Object::Real(0.2)]));
        tint.set(b"N".to_vec(), Object::Real(-1.0));
        let sep = Object::Array(vec![Object::name("Separation"), Object::name("Spot"), Object::name("DeviceRGB"), Object::Dict(tint.clone())]);
        let space = space_of(&doc, &sep, &cs_res, 0);
        let c = rgb(&space, &[0.5]);
        assert!((c[0] - 0.4).abs() < 1e-6 && (c[1] - 0.4).abs() < 1e-6 && (c[2] - 0.4).abs() < 1e-6, "{c:?}");

        tint.set(
            b"Range".to_vec(),
            Object::Array(vec![Object::Real(0.0), Object::Real(0.3), Object::Real(0.0), Object::Real(1.0), Object::Real(0.0), Object::Real(1.0)]),
        );
        let ranged = space_of(
            &doc,
            &Object::Array(vec![Object::name("Separation"), Object::name("Spot"), Object::name("DeviceRGB"), Object::Dict(tint)]),
            &cs_res,
            0,
        );
        let rc = rgb(&ranged, &[0.5]);
        assert!((rc[0] - 0.3).abs() < 1e-6 && (rc[1] - 0.4).abs() < 1e-6 && (rc[2] - 0.4).abs() < 1e-6, "{rc:?}");
    }

    #[test]
    fn zero_type2_exponent_over_default_domain_gives_c1() {
        let doc = Document::new_empty();
        let cs_res = Dict::new();
        let mut tint = Dict::new();
        tint.set(b"FunctionType".to_vec(), Object::Int(2));
        tint.set(b"Domain".to_vec(), Object::Array(vec![Object::Real(0.0), Object::Real(1.0)]));
        tint.set(b"C0".to_vec(), Object::Array(vec![Object::Real(0.0), Object::Real(0.0), Object::Real(0.0)]));
        tint.set(b"C1".to_vec(), Object::Array(vec![Object::Real(1.0), Object::Real(0.5), Object::Real(0.25)]));
        tint.set(b"N".to_vec(), Object::Int(0));
        let sep = Object::Array(vec![Object::name("Separation"), Object::name("Spot"), Object::name("DeviceRGB"), Object::Dict(tint)]);
        let space = space_of(&doc, &sep, &cs_res, 0);
        for t in [0.0, 0.25, 1.0] {
            let c = rgb(&space, &[t]);
            assert!((c[0] - 1.0).abs() < 1e-6 && (c[1] - 0.5).abs() < 1e-6 && (c[2] - 0.25).abs() < 1e-6, "{t}: {c:?}");
        }
    }

    #[test]
    fn resolves_nested_resource_colour_spaces_and_type2_tint_defaults() {
        let doc = Document::new_empty();
        let mut cs_res = Dict::new();
        cs_res.set(b"CSBase".to_vec(), Object::name("DeviceRGB"));
        cs_res.set(
            b"CSIdx".to_vec(),
            Object::Array(vec![
                Object::name("Indexed"),
                Object::name("CSBase"),
                Object::Int(1),
                Object::String(PdfString::literal(vec![0, 0, 0, 255, 0, 0])),
            ]),
        );
        let space = space_of(&doc, &Object::name("CSIdx"), &cs_res, 0);
        assert_eq!(rgb(&space, &[1.0]), [1.0, 0.0, 0.0]);

        let mut tint = Dict::new();
        tint.set(b"FunctionType".to_vec(), Object::Int(2));
        tint.set(b"C0".to_vec(), Object::Array(vec![Object::Real(0.0)]));
        tint.set(b"C1".to_vec(), Object::Array(vec![Object::Real(0.2), Object::Real(0.4), Object::Real(0.8)]));
        tint.set(b"N".to_vec(), Object::Real(-2.0));
        let sep = Object::Array(vec![Object::name("Separation"), Object::name("Spot"), Object::name("CSBase"), Object::Dict(tint)]);
        let sep_space = space_of(&doc, &sep, &cs_res, 0);
        let c = rgb(&sep_space, &[0.5]);
        assert!((c[0] - 0.1).abs() < 1e-6 && (c[1] - 0.2).abs() < 1e-6 && (c[2] - 0.4).abs() < 1e-6, "{c:?}");

        cs_res.set(b"CycleA".to_vec(), Object::name("CycleB"));
        cs_res.set(b"CycleB".to_vec(), Object::name("CycleA"));
        assert_eq!(space_of(&doc, &Object::name("CycleA"), &cs_res, 0), Space::Gray);

        let lab = Space::Lab { white: [0.9505, 1.0, 1.089], range: [-100.0, 100.0, -100.0, 100.0] };
        assert!(rgb(&lab, &[f64::NAN, f64::NAN, f64::NAN]).iter().all(|v| v.is_finite()));
        assert!(rgb(&sep_space, &[f64::NAN]).iter().all(|v| v.is_finite()));
    }

    #[test]
    fn type2_non_finite_range_entry_does_not_shift_later_channel_bounds() {
        let doc = Document::new_empty();
        let cs_res = Dict::new();
        let mut tint = Dict::new();
        tint.set(b"FunctionType".to_vec(), Object::Int(2));
        tint.set(b"C0".to_vec(), Object::Array(vec![Object::Real(0.0), Object::Real(0.0), Object::Real(0.0)]));
        tint.set(b"C1".to_vec(), Object::Array(vec![Object::Real(1.0), Object::Real(1.0), Object::Real(1.0)]));
        tint.set(b"N".to_vec(), Object::Real(1.0));
        tint.set(
            b"Range".to_vec(),
            Object::Array(vec![
                Object::Real(0.0),
                Object::Real(f64::INFINITY),
                Object::Real(0.2),
                Object::Real(0.3),
                Object::Real(0.6),
                Object::Real(0.7),
            ]),
        );
        let sep = Object::Array(vec![Object::name("Separation"), Object::name("Spot"), Object::name("DeviceRGB"), Object::Dict(tint)]);
        let space = space_of(&doc, &sep, &cs_res, 0);
        let c = rgb(&space, &[0.5]);
        assert!((c[0] - 0.5).abs() < 1e-6 && (c[1] - 0.3).abs() < 1e-6 && (c[2] - 0.6).abs() < 1e-6, "{c:?}");
    }
}
