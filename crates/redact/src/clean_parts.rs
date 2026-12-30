//! The colour space and the layer of an image's cleared copy, without what they don't draw or show it
//! by. An ICC profile's stream, a calibrated space's dictionary, a tint function or a layer's membership
//! dictionary may hold any other entry, and one that leads to the image as it was (`/OriginalImage`,
//! `/Metadata`) would keep that image in a full save. As for the image itself, only entries known to
//! matter are copied. What holds nothing else stays the object it was, so the file still shares it.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ImageBudget, ObjRef, Object, Stream};

use crate::globals::followed;
use crate::image::plain_value;

/// The entries of an ICC profile, a calibrated or Lab space and a function whose values are numbers.
const NUMBERS: [&[u8]; 16] = [
    b"N",
    b"Range",
    b"WhitePoint",
    b"BlackPoint",
    b"Gamma",
    b"Matrix",
    b"FunctionType",
    b"Domain",
    b"Size",
    b"BitsPerSample",
    b"Order",
    b"Encode",
    b"Decode",
    b"C0",
    b"C1",
    b"Bounds",
];

/// How deep a colour space or a visibility expression is followed.
const MAX_DEPTH: usize = 64;

/// The most values copied for one image: far past any real space or layer, and an end to parts that
/// name each other over and over.
const MAX_VALUES: usize = 1 << 16;

/// The most a profile, a function or a lookup table may decode to.
const MAX_DECODED: usize = 16 << 20;

/// What one run cleaned, so images that share a part share its copy.
#[derive(Default)]
pub(crate) struct Cleaned {
    copies: HashMap<ObjRef, ObjRef>,
    /// The groups in the catalog's `/OCProperties`, once a layer was met.
    layers: Option<HashSet<ObjRef>>,
}

/// Cleans the `/ColorSpace` and `/OC` of a cleared copy's `dict`, as copied from the original.
pub(crate) fn clean(doc: &mut Document, dict: &mut Dict, run: &mut Cleaned, images: &mut ImageBudget) {
    let mut parts = Parts { doc, run, images, room: MAX_VALUES };
    if let Some(space) = dict.remove(b"ColorSpace") {
        dict.set(b"ColorSpace".to_vec(), parts.space(&space, 0));
    }
    if let Some(layer) = dict.remove(b"OC").map(|oc| parts.layer(&oc)).filter(|oc| *oc != Object::Null) {
        dict.set(b"OC".to_vec(), layer);
    }
}

/// Every method gives the clean form of the value it is named for, null for one of another kind.
struct Parts<'a> {
    doc: &'a mut Document,
    run: &'a mut Cleaned,
    images: &'a mut ImageBudget,
    /// How many more values this image may copy.
    room: usize,
}

impl Parts<'_> {
    /// Takes `n` values out of the room: `false` when there is no more, or at a `depth` too great.
    fn enter(&mut self, n: usize, depth: usize) -> bool {
        let left = self.room.checked_sub(n);
        self.room = left.unwrap_or(0);
        left.is_some() && depth <= MAX_DEPTH
    }

    /// `clean`, or `o` itself when it refers to just that.
    fn shared(&self, o: &Object, clean: Object) -> Object {
        if o.as_ref().is_some() && *followed(self.doc, o) == clean { o.clone() } else { clean }
    }

    /// A colour space (ISO 32000-2 §8.6). What follows the name of a device space means nothing.
    fn space(&mut self, o: &Object, depth: usize) -> Object {
        if !self.enter(1, depth) {
            return Object::Null;
        }
        let at = followed(self.doc, o);
        let clean = match &*at {
            Object::Name(_) => (*at).clone(),
            Object::Array(a) => {
                let Some(family) = a.first().and_then(Object::as_name) else { return Object::Null };
                let parts: &[fn(&mut Self, &Object, usize) -> Object] = match family {
                    b"ICCBased" | b"CalGray" | b"CalRGB" | b"Lab" => &[Self::definition],
                    b"Indexed" | b"I" => &[Self::space, Self::number, Self::lookup],
                    b"Separation" | b"DeviceN" => &[Self::names, Self::space, Self::definition],
                    _ => &[],
                };
                let rest = a.iter().skip(1).zip(parts).map(|(o, part)| part(self, o, depth + 1));
                Object::Array(a.iter().take(1).cloned().chain(rest).collect())
            }
            _ => return Object::Null,
        };
        self.shared(o, clean)
    }

    /// The dictionary or stream that defines a calibrated space, an ICC profile or a function.
    fn definition(&mut self, o: &Object, depth: usize) -> Object {
        if !self.enter(1, depth) {
            return Object::Null;
        }
        let at = followed(self.doc, o);
        let Some(dict) = at.as_dict() else { return Object::Null };
        let mut clean = Dict::new();
        for (key, value) in dict.iter() {
            let value = match key.as_slice() {
                b"Alternate" => self.space(value, depth + 1),
                b"Functions" => self.list(value, depth + 1, Self::definition),
                key if NUMBERS.contains(&key) => self.number(value, depth),
                _ => continue,
            };
            if value != Object::Null {
                clean.set(key.clone(), value);
            }
        }
        match &*at {
            Object::Stream(s) => self.stream(o, s, clean),
            _ => self.shared(o, Object::Dict(clean)),
        }
    }

    /// Stream `s`, which `o` refers to, with only the entries `clean`: `o` itself when it has no others,
    /// else a copy, one a run for all that refer to it. Data that can't be read is left out.
    fn stream(&mut self, o: &Object, s: &Stream, clean: Dict) -> Object {
        let Some(r) = o.as_ref() else { return Object::Null };
        let as_written = s.dict.iter().all(|(key, value)| match key.as_slice() {
            b"Length" => value.as_int().is_some(),
            b"Filter" => is_names(value),
            key => clean.get(key) == Some(value),
        });
        if as_written {
            return o.clone();
        }
        if let Some(copy) = self.run.copies.get(&r) {
            return Object::Ref(*copy);
        }
        let data = self.images.decode(self.doc, s, MAX_DECODED).unwrap_or_default();
        let copy = self.doc.add(Object::Stream(Stream::flate(clean, &data)));
        self.run.copies.insert(r, copy);
        Object::Ref(copy)
    }

    /// The table of an Indexed space, a string or a stream.
    fn lookup(&mut self, o: &Object, depth: usize) -> Object {
        match &*followed(self.doc, o) {
            table @ Object::String(..) => self.shared(o, table.clone()),
            _ => self.definition(o, depth),
        }
    }

    /// A number, or an array of them.
    fn number(&mut self, o: &Object, depth: usize) -> Object {
        let Some(value) = plain_value(self.doc, o) else { return Object::Null };
        let count = value.as_array().map_or(1, Vec::len);
        if self.enter(count, depth) { value } else { Object::Null }
    }

    /// A colorant's name, or an array of them.
    fn names(&mut self, o: &Object, depth: usize) -> Object {
        let at = followed(self.doc, o);
        if is_names(&at) && self.enter(at.as_array().map_or(1, Vec::len), depth) { self.shared(o, (*at).clone()) } else { Object::Null }
    }

    /// An array, each item cleaned as `item` does.
    fn list(&mut self, o: &Object, depth: usize, item: fn(&mut Self, &Object, usize) -> Object) -> Object {
        let at = followed(self.doc, o);
        let Object::Array(a) = &*at else { return Object::Null };
        let clean = Object::Array(a.iter().map(|o| item(self, o, depth)).collect());
        self.shared(o, clean)
    }

    /// An image's `/OC`: a group, or a membership dictionary (ISO 32000-2 §8.11.2.2).
    fn layer(&mut self, o: &Object) -> Object {
        let at = followed(self.doc, o);
        let membership = at.as_dict().filter(|d| d.contains(b"OCGs") || d.contains(b"VE"));
        let Some(dict) = membership.filter(|_| !self.listed(o)) else { return self.group(o, 0) };
        let mut clean = Dict::new();
        for (key, value) in dict.iter() {
            let value = match key.as_slice() {
                b"Type" | b"P" => self.names(value, 0),
                b"OCGs" if followed(self.doc, value).as_array().is_some() => self.list(value, 0, Self::group),
                b"OCGs" => self.group(value, 0),
                b"VE" => self.expression(value, 0),
                _ => continue,
            };
            if value != Object::Null {
                clean.set(key.clone(), value);
            }
        }
        self.shared(o, Object::Dict(clean))
    }

    /// A visibility expression: an operator and its operands, or a group.
    fn expression(&mut self, o: &Object, depth: usize) -> Object {
        let at = followed(self.doc, o);
        let Object::Array(a) = &*at else { return self.group(o, depth) };
        let Some(operator @ Object::Name(_)) = a.first().filter(|_| self.enter(1, depth)) else { return Object::Null };
        let operands = a.iter().skip(1).map(|o| self.expression(o, depth + 1));
        let clean = Object::Array(std::iter::once(operator.clone()).chain(operands).collect());
        self.shared(o, clean)
    }

    /// A group, which is known by its reference, so it can't be copied: one the catalog lists, and so
    /// keeps in the file whatever the image does, or one that holds nothing but its name.
    fn group(&mut self, o: &Object, depth: usize) -> Object {
        let named = |(key, value): (&Vec<u8>, &Object)| match key.as_slice() {
            b"Type" | b"Intent" => is_names(value),
            b"Name" => matches!(value, Object::String(..)),
            _ => false,
        };
        let keeps = self.enter(1, depth) && matches!(&*followed(self.doc, o), Object::Dict(d) if self.listed(o) || d.iter().all(named));
        if keeps { o.clone() } else { Object::Null }
    }

    /// Whether `o` refers to a group in the catalog's `/OCProperties`.
    fn listed(&mut self, o: &Object) -> bool {
        let doc = &*self.doc;
        let layers = self.run.layers.get_or_insert_with(|| {
            let entry = |of: &Object, key: &[u8]| Some(followed(doc, followed(doc, of).as_dict()?.get(key)?));
            let groups = doc.root().and_then(|root| entry(&*entry(&Object::Ref(root), b"OCProperties")?, b"OCGs"));
            groups.as_deref().and_then(Object::as_array).map(|a| a.iter().filter_map(Object::as_ref).collect()).unwrap_or_default()
        });
        o.as_ref().is_some_and(|r| layers.contains(&r))
    }
}

/// Whether `o` is a name or an array of names, none by reference.
fn is_names(o: &Object) -> bool {
    o.as_name().is_some() || o.as_array().is_some_and(|a| a.iter().all(|n| n.as_name().is_some()))
}
