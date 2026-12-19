//! Reading a dictionary's values through references, the way the renderer reads them.
//!
//! Any value in a PDF may be given by reference (ISO 32000-2 §7.3.10), and the renderer reads every
//! key through it. [`Dict::name`] and [`Dict::int`] read only a value written in place, and
//! [`Document::resolve`] reads an unloadable object as null, so "absent" and "can't be read" look the
//! same. The getters of [`Read`] follow a chain of references and say which it was (#7791):
//!
//! - an absent key and `null`, given directly or by reference, are `Ok(None)` (§7.3.9). So is a
//!   reference to no object, or to an object of another generation, as [`Document::get`] reads it
//!   (§7.3.10, #1143);
//! - a reference the file holds but that can't be loaded, references that lead back to one already
//!   followed, more than [`MAX_REFERENCES`] of them in a row, and a value of the wrong type are an
//!   [`Unread`] error, never `None`. What an error means is the caller's choice.
//!
//! A value written in place is borrowed, not copied ([`Held`]).
//!
//! **Classifying and placing.** A read that classifies (`/Subtype`, `/Type`) follows a reference to
//! a reference, as the renderer does. A read that places content (`/Matrix`, `/BBox`) keeps the
//! one-hop rule of 4f107a6f4, since Poppler follows no further: it reads through these getters too,
//! and refuses a value whose [`Held::hops`] or [`Nums::hops`] is above 1. Nothing checks that for
//! it: a placing read has to.
//!
//! The getters are built from public `craft-pdf` API, and may move to `craft_pdf::cos::Document` as
//! inherent methods with the same names.

use std::fmt;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use craft_pdf::cos::{Dict, Document, ObjRef, Object};

/// How many references in a row a read follows: the one a key gives and 32 more, as many as the
/// renderer and [`Document::resolve`] follow.
pub const MAX_REFERENCES: usize = 33;

/// Why a value couldn't be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// The value, or what its references lead to, isn't of the type asked for.
    WrongType,
    /// The file holds this object, but it can't be loaded.
    Unloadable(ObjRef),
    /// This reference was already followed: the references go round in a cycle.
    Cycle(ObjRef),
    /// More than [`MAX_REFERENCES`] references in a row.
    TooDeep,
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unread::WrongType => write!(f, "a value of the wrong type"),
            Unread::Unloadable(r) => write!(f, "object {r} can't be loaded"),
            Unread::Cycle(r) => write!(f, "references go round in a cycle at {r}"),
            Unread::TooDeep => write!(f, "more than {MAX_REFERENCES} references in a row"),
        }
    }
}

impl std::error::Error for Unread {}

/// A value read through any references: borrowed when written in place, else the object the
/// document holds. It reads as `T`: an [`Object`], a [`Dict`] (a stream's counts), an array's
/// entries (`[Object]`) or a name's bytes (`[u8]`).
pub struct Held<'a, T: ?Sized = Object> {
    place: Place<'a>,
    hops: usize,
    shape: PhantomData<fn() -> *const T>,
}

enum Place<'a> {
    Direct(&'a Object),
    Resolved(Arc<Object>),
}

impl<'a, T: ?Sized> Held<'a, T> {
    fn new(place: Place<'a>, hops: usize) -> Self {
        Held { place, hops, shape: PhantomData }
    }

    /// The references followed to reach the value: 0 when it was written in place.
    pub fn hops(&self) -> usize {
        self.hops
    }

    /// The value as an object.
    pub fn object(&self) -> &Object {
        match &self.place {
            Place::Direct(o) => o,
            Place::Resolved(o) => o,
        }
    }

    /// The value as the document would share it: a copy when it was written in place.
    pub fn to_arc(&self) -> Arc<Object> {
        match &self.place {
            Place::Direct(o) => Arc::new((*o).clone()),
            Place::Resolved(o) => o.clone(),
        }
    }

    /// The same value, read as another type. Only the getters make a `Held` of a type they checked.
    fn shaped<U: ?Sized>(self) -> Held<'a, U> {
        Held { place: self.place, hops: self.hops, shape: PhantomData }
    }
}

impl<T: ?Sized> fmt::Debug for Held<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Held").field("object", self.object()).field("hops", &self.hops).finish()
    }
}

impl Deref for Held<'_, Object> {
    type Target = Object;

    fn deref(&self) -> &Object {
        self.object()
    }
}

impl Deref for Held<'_, Dict> {
    type Target = Dict;

    fn deref(&self) -> &Dict {
        // [`Read::dict_of`] checked the type; the empty dictionary is never reached.
        self.object().as_dict().unwrap_or_else(|| EMPTY.get_or_init(Dict::new))
    }
}

impl Deref for Held<'_, [Object]> {
    type Target = [Object];

    fn deref(&self) -> &[Object] {
        // [`Read::array_of`] checked the type.
        self.object().as_array().map_or(&[], Vec::as_slice)
    }
}

impl Deref for Held<'_, [u8]> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // [`Read::name_of`] checked the type.
        self.object().as_name().unwrap_or_default()
    }
}

static EMPTY: OnceLock<Dict> = OnceLock::new();

/// An array of numbers read through any references, the array's and each entry's.
#[derive(Clone, Debug, PartialEq)]
pub struct Nums {
    values: Vec<f64>,
    hops: usize,
}

impl Nums {
    /// The most references followed to reach the array or any one entry: 0 when all were written in
    /// place.
    pub fn hops(&self) -> usize {
        self.hops
    }

    pub fn into_vec(self) -> Vec<f64> {
        self.values
    }
}

impl Deref for Nums {
    type Target = [f64];

    fn deref(&self) -> &[f64] {
        &self.values
    }
}

/// Getters that read a dictionary's values through references (see the [module](self)).
pub trait Read {
    /// `o`, or the object its references lead to; `None` for `null`.
    fn follow<'a>(&self, o: &'a Object) -> Result<Option<Held<'a>>, Unread>;

    /// `d[key]` of any type, through any references.
    fn value_of<'a>(&self, d: &'a Dict, key: &[u8]) -> Result<Option<Held<'a>>, Unread>;

    /// `d[key]` as a name.
    fn name_of<'a>(&self, d: &'a Dict, key: &[u8]) -> Result<Option<Held<'a, [u8]>>, Unread>;

    /// `d[key]` as an integer: a real with no fraction counts, as [`Object::as_int`] reads it.
    fn int_of(&self, d: &Dict, key: &[u8]) -> Result<Option<i64>, Unread>;

    /// `d[key]` as a number.
    fn num_of(&self, d: &Dict, key: &[u8]) -> Result<Option<f64>, Unread>;

    /// `d[key]` as an array of at most `max` numbers. Every entry is read the same way, and one
    /// that isn't a number (`null` included) is an error, not dropped. A longer array is
    /// [`Unread::WrongType`] before any entry is read, so a read on a hot path (`/Matrix`, `/BBox`)
    /// costs at most `max` entries whatever the file holds.
    fn nums_of(&self, d: &Dict, key: &[u8], max: usize) -> Result<Option<Nums>, Unread>;

    /// `d[key]` as an array.
    fn array_of<'a>(&self, d: &'a Dict, key: &[u8]) -> Result<Option<Held<'a, [Object]>>, Unread>;

    /// `d[key]` as a dictionary; a stream's dictionary counts, as [`Document::dict`] reads it.
    fn dict_of<'a>(&self, d: &'a Dict, key: &[u8]) -> Result<Option<Held<'a, Dict>>, Unread>;

    /// The last reference of the chain `d[key]` starts: the identity of the object reached, as
    /// `/Parent`, `/IRT` and `/Pg` are compared. `null` reads as `Ok(None)`; any other value written
    /// in place has no identity, and is [`Unread::WrongType`].
    ///
    /// Both sides of an identity comparison must be read the same way. An `/IRT` read with this
    /// gives the object its chain reaches, so the `/Annots` entry it is compared with is read with
    /// [`Read::target`], not as the entry's first reference: `6 0 R`, where object 6 is `7 0 R`,
    /// is 7 both ways.
    fn target_of(&self, d: &Dict, key: &[u8]) -> Result<Option<ObjRef>, Unread>;

    /// [`Read::target_of`] for a value already in hand, such as an array's entry: the last
    /// reference of the chain `o` starts. `null` reads as `Ok(None)`; any other value written in
    /// place has no identity, and is [`Unread::WrongType`].
    fn target(&self, o: &Object) -> Result<Option<ObjRef>, Unread>;
}

/// What a chain of references starting at `first` leads to: the object, unless null, the last
/// reference followed, and how many were.
fn chase(doc: &Document, first: ObjRef) -> Result<(Option<Arc<Object>>, ObjRef, usize), Unread> {
    let mut seen = [first; MAX_REFERENCES];
    let mut r = first;
    for hops in 1..=MAX_REFERENCES {
        if seen.get(..hops - 1).is_some_and(|before| before.contains(&r)) {
            return Err(Unread::Cycle(r));
        }
        if let Some(slot) = seen.get_mut(hops - 1) {
            *slot = r;
        }
        let o = doc.get(r);
        match &*o {
            Object::Ref(next) => r = *next,
            // `get` reads null for a reference to no object, to another generation and to one it
            // can't load. Only the last is an error: the slot accepts the reference, and loading fails.
            Object::Null if doc.accepted_generations(r.num).contains(&r.generation) && doc.try_get(r.num).is_err() => {
                return Err(Unread::Unloadable(r));
            }
            Object::Null => return Ok((None, r, hops)),
            _ => return Ok((Some(o), r, hops)),
        }
    }
    // The last object read may lead back into the chain: a ring exactly as long as the limit.
    if seen.contains(&r) {
        return Err(Unread::Cycle(r));
    }
    Err(Unread::TooDeep)
}

/// `held` read as `T` when `fits` says it is one, else [`Unread::WrongType`].
fn typed<'a, T: ?Sized>(held: Option<Held<'a>>, fits: impl Fn(&Object) -> bool) -> Result<Option<Held<'a, T>>, Unread> {
    match held {
        None => Ok(None),
        Some(h) if fits(h.object()) => Ok(Some(h.shaped())),
        Some(_) => Err(Unread::WrongType),
    }
}

impl Read for Document {
    fn follow<'a>(&self, o: &'a Object) -> Result<Option<Held<'a>>, Unread> {
        match o {
            Object::Null => Ok(None),
            Object::Ref(r) => {
                let (held, _, hops) = chase(self, *r)?;
                Ok(held.map(|o| Held::new(Place::Resolved(o), hops)))
            }
            direct => Ok(Some(Held::new(Place::Direct(direct), 0))),
        }
    }

    fn value_of<'a>(&self, d: &'a Dict, key: &[u8]) -> Result<Option<Held<'a>>, Unread> {
        d.get(key).map_or(Ok(None), |o| self.follow(o))
    }

    fn name_of<'a>(&self, d: &'a Dict, key: &[u8]) -> Result<Option<Held<'a, [u8]>>, Unread> {
        typed(self.value_of(d, key)?, |o| matches!(o, Object::Name(_)))
    }

    fn int_of(&self, d: &Dict, key: &[u8]) -> Result<Option<i64>, Unread> {
        self.value_of(d, key)?.map(|h| h.as_int().ok_or(Unread::WrongType)).transpose()
    }

    fn num_of(&self, d: &Dict, key: &[u8]) -> Result<Option<f64>, Unread> {
        self.value_of(d, key)?.map(|h| h.as_f64().ok_or(Unread::WrongType)).transpose()
    }

    fn nums_of(&self, d: &Dict, key: &[u8], max: usize) -> Result<Option<Nums>, Unread> {
        let Some(array) = self.array_of(d, key)? else { return Ok(None) };
        if array.len() > max {
            return Err(Unread::WrongType);
        }
        let mut hops = array.hops();
        let mut values = Vec::with_capacity(array.len());
        for entry in array.iter() {
            let n = self.follow(entry)?.ok_or(Unread::WrongType)?;
            hops = hops.max(n.hops());
            values.push(n.as_f64().ok_or(Unread::WrongType)?);
        }
        Ok(Some(Nums { values, hops }))
    }

    fn array_of<'a>(&self, d: &'a Dict, key: &[u8]) -> Result<Option<Held<'a, [Object]>>, Unread> {
        typed(self.value_of(d, key)?, |o| matches!(o, Object::Array(_)))
    }

    fn dict_of<'a>(&self, d: &'a Dict, key: &[u8]) -> Result<Option<Held<'a, Dict>>, Unread> {
        typed(self.value_of(d, key)?, |o| matches!(o, Object::Dict(_) | Object::Stream(_)))
    }

    fn target_of(&self, d: &Dict, key: &[u8]) -> Result<Option<ObjRef>, Unread> {
        d.get(key).map_or(Ok(None), |o| self.target(o))
    }

    fn target(&self, o: &Object) -> Result<Option<ObjRef>, Unread> {
        match o {
            Object::Null => Ok(None),
            Object::Ref(r) => {
                let (held, last, _) = chase(self, *r)?;
                Ok(held.map(|_| last))
            }
            _ => Err(Unread::WrongType),
        }
    }
}
