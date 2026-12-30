//! The colour space and the layer of an image's cleared copy, without what they don't draw or show it
//! by. An ICC profile's stream, a calibrated space's dictionary, a tint function or a layer's membership
//! dictionary may hold any other entry, and one that leads to the image as it was (`/OriginalImage`,
//! `/Metadata`) would keep that image in a full save. As for the image itself, only the entries each part
//! is defined by are copied, and only data of its own kind and length. A dictionary that holds nothing else
//! stays the object it was, so the file still shares it.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ImageBudget, ObjRef, Object, PdfString, Stream};

use crate::globals::followed;
use crate::image::{plain_value, space_components};

/// The entries that define an ICC profile, a calibrated or Lab space and a function, but for those that
/// name other parts.
const PROFILE_ENTRIES: [&[u8]; 2] = [b"N", b"Range"];
const CALIBRATED_ENTRIES: [&[u8]; 5] = [b"WhitePoint", b"BlackPoint", b"Gamma", b"Matrix", b"Range"];
const FUNCTION_ENTRIES: [&[u8]; 12] =
    [b"FunctionType", b"Domain", b"Range", b"Size", b"BitsPerSample", b"Order", b"Encode", b"Decode", b"C0", b"C1", b"N", b"Bounds"];

/// How deep a colour space or a visibility expression is followed.
const MAX_DEPTH: usize = 64;

/// The most values copied for one colour space or layer: far past any real one, and an end to parts that
/// name each other over and over.
const MAX_VALUES: usize = 1 << 16;

/// The most a profile, a function or a lookup table may decode to.
const MAX_DECODED: usize = 16 << 20;

/// What a stream in a colour space holds.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Role {
    Profile,
    /// A sampled function, of a table of this many bytes.
    Samples(usize),
    Calculator,
    /// An Indexed space's colours, of this many bytes.
    Lookup(usize),
}

impl Role {
    /// What of `data` is of this kind: a reader has no use for what follows. `None` when it is of another.
    fn own_data(self, mut data: Vec<u8>) -> Option<Vec<u8>> {
        let size = match self {
            Self::Profile => {
                // The size and the signature in the header (ICC.1:2022 §7.2.2 and §7.2.9).
                let size = usize::try_from(u32::from_be_bytes(*data.first_chunk()?)).ok()?;
                (data.get(36..40)? == b"acsp" && size >= 128).then_some(size)?
            }
            Self::Samples(size) | Self::Lookup(size) => size,
            Self::Calculator => return procedure(&data),
        };
        data.truncate(size);
        Some(data)
    }
}

/// What one run cleaned, so images that share a part share its copy.
#[derive(Default)]
pub(crate) struct Cleaned {
    /// Each stream that was read, in the role it had there, and the one to use for it.
    streams: HashMap<(ObjRef, Role), ObjRef>,
    /// The groups in the catalog's `/OCProperties`, once a layer was met.
    layers: Option<HashSet<ObjRef>>,
}

/// Cleans the `/ColorSpace` and `/OC` of a cleared copy's `dict`, as copied from the original. `None` when
/// the colour space can't be read, so the image can't be drawn in it.
pub(crate) fn clean(doc: &mut Document, dict: &mut Dict, run: &mut Cleaned, images: &mut ImageBudget) -> Option<()> {
    let mut parts = Parts { doc, run, images, room: MAX_VALUES };
    if let Some(space) = dict.remove(b"ColorSpace") {
        dict.set(b"ColorSpace".to_vec(), parts.space(&space, 0)?);
    }
    parts.room = MAX_VALUES;
    if let Some(layer) = dict.remove(b"OC").map(|oc| parts.layer(&oc)).filter(|oc| *oc != Object::Null) {
        dict.set(b"OC".to_vec(), layer);
    }
    Some(())
}

/// Every method gives the clean form of the value it is named for. For one of another kind, those of a
/// colour space give `None`, and those of a layer null.
struct Parts<'a> {
    doc: &'a mut Document,
    run: &'a mut Cleaned,
    images: &'a mut ImageBudget,
    /// How many more values this colour space or layer may copy.
    room: usize,
}

impl Parts<'_> {
    /// Takes `n` values out of the room, and as many steps out of the run's image allowance: `false` when
    /// there is no more, or at a `depth` too great.
    fn enter(&mut self, n: usize, depth: usize) -> bool {
        let left = self.room.checked_sub(n);
        self.room = left.unwrap_or(0);
        left.is_some() && depth <= MAX_DEPTH && self.images.spend(n as u64)
    }

    /// Takes the values of `o` out of the room before any of them is read: the items of an array, or one.
    fn enter_all(&mut self, o: &Object, depth: usize) -> bool {
        self.enter(followed(self.doc, o).as_array().map_or(1, Vec::len), depth)
    }

    /// `clean`, or `o` itself when it refers to just that.
    fn shared(&self, o: &Object, clean: Object) -> Object {
        if o.as_ref().is_some() && *followed(self.doc, o) == clean { o.clone() } else { clean }
    }

    /// A colour space (ISO 32000-2 §8.6). What follows the name of a device space means nothing.
    fn space(&mut self, o: &Object, depth: usize) -> Option<Object> {
        self.enter(1, depth).then_some(())?;
        let at = followed(self.doc, o);
        let clean = match &*at {
            Object::Name(_) => (*at).clone(),
            Object::Array(a) if a.first()?.as_name()? == b"ICCBased" => return self.icc_based(o, a),
            Object::Array(a) => {
                let mut clean = vec![Object::Name(a.first()?.as_name()?.into())];
                match a.first()?.as_name()? {
                    b"CalGray" | b"CalRGB" | b"Lab" => clean.push(self.calibrated(a.get(1)?)?),
                    b"Indexed" | b"I" => clean.extend(self.indexed(a, depth)?),
                    b"Separation" | b"DeviceN" => {
                        clean.extend([self.names(a.get(1)?)?, self.space(a.get(2)?, depth + 1)?, self.function(a.get(3)?, depth + 1)?]);
                    }
                    _ => {}
                }
                Object::Array(clean)
            }
            _ => return None,
        };
        Some(self.shared(o, clean))
    }

    /// The base, the highest index and the table of the Indexed space `a`.
    fn indexed(&mut self, a: &[Object], depth: usize) -> Option<[Object; 3]> {
        let base = self.space(a.get(1)?, depth + 1)?;
        let highest = Some(followed(self.doc, a.get(2)?)).filter(|n| n.as_f64().is_some())?;
        let colours = highest.as_f64()?.clamp(0.0, 255.0) as usize + 1;
        let size = colours.checked_mul(self.base_components(&base)?)?;
        let table = match &*followed(self.doc, a.get(3)?) {
            Object::String(table) => {
                let bytes = table.bytes.iter().copied().take(size).collect();
                self.shared(a.get(3)?, Object::String(PdfString { bytes, hex: table.hex }))
            }
            _ => self.stream(a.get(3)?, Dict::new(), Role::Lookup(size))?,
        };
        Some([base, (*highest).clone(), table])
    }

    /// How many components a colour of an Indexed space's table has.
    fn base_components(&self, base: &Object) -> Option<usize> {
        match followed(self.doc, base).as_array().map(Vec::as_slice) {
            Some([family, names, ..]) if family.as_name() == Some(b"DeviceN") => followed(self.doc, names).as_array().map(Vec::len),
            _ => space_components(self.doc, base),
        }
    }

    /// The ICCBased space `a`, which `o` refers to. One whose profile can't be used becomes the space a
    /// reader falls back to (ISO 32000-2 §8.6.5.5): the profile's `/Alternate`, or the device space of `/N`.
    fn icc_based(&mut self, o: &Object, a: &[Object]) -> Option<Object> {
        let at = followed(self.doc, a.get(1)?);
        let profile = at.as_dict()?;
        let alternate = profile.get(b"Alternate").and_then(|a| self.alternate(a));
        let part = alternate.clone().map(|space| (b"Alternate".as_slice(), space));
        let clean = self.defined_by(profile, &PROFILE_ENTRIES, part)?;
        if let Some(stream) = self.stream(a.get(1)?, clean, Role::Profile) {
            return Some(self.shared(o, Object::Array(vec![Object::name("ICCBased"), stream])));
        }
        let (components, device) = match profile.int(b"N")? {
            1 => (1, "DeviceGray"),
            3 => (3, "DeviceRGB"),
            4 => (4, "DeviceCMYK"),
            _ => return None,
        };
        alternate.filter(|space| space_components(self.doc, space) == Some(components)).or_else(|| Some(Object::name(device)))
    }

    /// A profile's `/Alternate`: a device or calibrated space, as another profile is no use there.
    fn alternate(&mut self, o: &Object) -> Option<Object> {
        let at = followed(self.doc, o);
        let family = at.as_array().and_then(|a| a.first()).unwrap_or(&at).as_name()?;
        let fits = matches!(family, b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK" | b"G" | b"RGB" | b"CMYK" | b"CalGray" | b"CalRGB" | b"Lab");
        if fits { self.space(o, 0) } else { None }
    }

    /// The dictionary of a calibrated or Lab space.
    fn calibrated(&mut self, o: &Object) -> Option<Object> {
        let clean = self.defined_by(followed(self.doc, o).as_dict()?, &CALIBRATED_ENTRIES, None)?;
        Some(self.shared(o, Object::Dict(clean)))
    }

    /// A tint function (ISO 32000-2 §7.10).
    fn function(&mut self, o: &Object, depth: usize) -> Option<Object> {
        self.enter(1, depth).then_some(())?;
        let at = followed(self.doc, o);
        let dict = at.as_dict()?;
        let clean = self.defined_by(dict, &FUNCTION_ENTRIES, None)?;
        match clean.int(b"FunctionType")? {
            0 => {
                let size = table_size(&clean)?;
                self.stream(o, clean, Role::Samples(size))
            }
            2 => Some(self.shared(o, Object::Dict(clean))),
            3 => {
                let functions = followed(self.doc, dict.get(b"Functions")?);
                let functions: Option<Vec<Object>> = functions.as_array()?.iter().map(|f| self.function(f, depth + 1)).collect();
                let part = Some((b"Functions".as_slice(), Object::Array(functions?)));
                let clean = self.defined_by(dict, &FUNCTION_ENTRIES, part)?;
                Some(self.shared(o, Object::Dict(clean)))
            }
            4 => self.stream(o, clean, Role::Calculator),
            _ => None,
        }
    }

    /// A copy of the stream `o` refers to, with only the entries `clean` and the data of its `role`, one a
    /// run for all that refer to it. Never the stream itself: its filters may leave some of it unread.
    fn stream(&mut self, o: &Object, clean: Dict, role: Role) -> Option<Object> {
        let key = (o.as_ref()?, role);
        if let Some(copy) = self.run.streams.get(&key) {
            return Some(Object::Ref(*copy));
        }
        let at = followed(self.doc, o);
        let Object::Stream(s) = &*at else { return None };
        // An image, which may be the original itself, is no part of a colour space.
        if s.dict.contains(b"Width") || s.dict.contains(b"Height") {
            return None;
        }
        let data = role.own_data(self.images.decode(self.doc, s, MAX_DECODED).ok()?)?;
        let copy = self.doc.add(Object::Stream(Stream::flate(clean, &data)));
        self.run.streams.insert(key, copy);
        Some(Object::Ref(copy))
    }

    /// `dict` with only its entries `keys` that are numbers, or arrays of them, and with `part` for the
    /// entry of that name.
    fn defined_by(&mut self, dict: &Dict, keys: &[&[u8]], part: Option<(&[u8], Object)>) -> Option<Dict> {
        self.enter(dict.iter().count(), 0).then_some(())?;
        let mut clean = Dict::new();
        for (key, value) in dict.iter() {
            let value = match &part {
                Some((name, part)) if *name == key.as_slice() => Some(part.clone()),
                _ if keys.contains(&key.as_slice()) => {
                    self.enter_all(value, 0).then_some(())?;
                    plain_value(self.doc, value)
                }
                _ => None,
            };
            if let Some(value) = value {
                clean.set(key.clone(), value);
            }
        }
        Some(clean)
    }

    /// A name, or an array of them.
    fn names(&mut self, o: &Object) -> Option<Object> {
        self.enter_all(o, 0).then_some(())?;
        let at = followed(self.doc, o);
        is_names(&at).then(|| self.shared(o, (*at).clone()))
    }

    /// An array of groups.
    fn groups(&mut self, o: &Object, a: &[Object]) -> Object {
        if !self.enter_all(o, 0) {
            return Object::Null;
        }
        let clean = Object::Array(a.iter().map(|o| self.group(o)).collect());
        self.shared(o, clean)
    }

    /// An image's `/OC`: a group, or a membership dictionary (ISO 32000-2 §8.11.2.2).
    fn layer(&mut self, o: &Object) -> Object {
        let at = followed(self.doc, o);
        let membership = at.as_dict().filter(|d| d.contains(b"OCGs") || d.contains(b"VE"));
        let Some(dict) = membership.filter(|_| !self.listed(o)) else { return self.group(o) };
        if !self.enter(dict.iter().count(), 0) {
            return Object::Null;
        }
        let mut clean = Dict::new();
        for (key, value) in dict.iter() {
            let value = match key.as_slice() {
                b"Type" | b"P" => self.names(value).unwrap_or(Object::Null),
                b"OCGs" => match followed(self.doc, value).as_array() {
                    Some(groups) => self.groups(value, groups),
                    None => self.group(value),
                },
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
        let Object::Array(a) = &*at else { return self.group(o) };
        let Some(operator @ Object::Name(_)) = a.first().filter(|_| self.enter_all(o, depth)) else { return Object::Null };
        let operands = a.iter().skip(1).map(|o| self.expression(o, depth + 1));
        let clean = Object::Array(std::iter::once(operator.clone()).chain(operands).collect());
        self.shared(o, clean)
    }

    /// A group, which is known by its reference, so it can't be copied: one the catalog lists, and so
    /// keeps in the file whatever the image does, or one that holds nothing but its name.
    fn group(&mut self, o: &Object) -> Object {
        let at = followed(self.doc, o);
        let Some(dict) = at.as_dict() else { return Object::Null };
        let keeps = self.listed(o)
            || dict.iter().all(|(key, value)| match key.as_slice() {
                b"Type" | b"Intent" => value.as_ref().is_none() && self.names(value).is_some(),
                b"Name" => matches!(value, Object::String(..)),
                _ => false,
            });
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

/// The procedure `data` starts with, a calculator function's (ISO 32000-2 §7.10.5), without its comments and
/// what follows its last brace. `None` when it isn't one, or has no end.
fn procedure(data: &[u8]) -> Option<Vec<u8>> {
    let mut kept = Vec::with_capacity(data.len());
    let (mut depth, mut comment) = (0_usize, false);
    for &b in data {
        comment = (comment || b == b'%') && !matches!(b, b'\r' | b'\n');
        if comment || (depth == 0 && b.is_ascii_whitespace()) {
            continue;
        }
        if !b.is_ascii() || (depth == 0 && b != b'{') {
            return None;
        }
        kept.push(b);
        match b {
            b'{' => depth += 1,
            b'}' if depth == 1 => return Some(kept),
            b'}' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// The bytes in the table of a sampled function (ISO 32000-2 §7.10.2), as its entries `dict` say.
fn table_size(dict: &Dict) -> Option<usize> {
    let whole = |n: &Object| usize::try_from(n.as_int()?).ok();
    let outputs = dict.get(b"Range")?.as_array()?.len() / 2;
    let size = dict.get(b"Size")?;
    let inputs = size.as_array().map_or(std::slice::from_ref(size), Vec::as_slice);
    let samples = inputs.iter().try_fold(outputs, |n, side| n.checked_mul(whole(side)?))?;
    Some(samples.checked_mul(whole(dict.get(b"BitsPerSample")?)?)?.div_ceil(8))
}

/// Whether `o` is a name or an array of names, none by reference.
fn is_names(o: &Object) -> bool {
    o.as_name().is_some() || o.as_array().is_some_and(|a| a.iter().all(|n| n.as_name().is_some()))
}
