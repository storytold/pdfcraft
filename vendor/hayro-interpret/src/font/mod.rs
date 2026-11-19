//! Interacting with the different kinds of PDF fonts.

use crate::context::Context;
use crate::context::InterpreterCache;
use crate::device::Device;
use crate::font::cid::Type0Font;
use crate::font::generated::{
    glyph_names, mac_expert, mac_os_roman, mac_roman, standard, win_ansi,
};
use crate::font::true_type::TrueTypeFont;
use crate::font::type1::Type1Font;
use crate::font::type3::Type3;
use crate::interpret::state::State;
use crate::{CMapResolverFn, CacheKey, FontResolverFn, InterpreterSettings, Paint};
use bitflags::bitflags;
use hayro_syntax::object::Name;
use hayro_syntax::object::dict::keys::SUBTYPE;
use hayro_syntax::object::dict::keys::*;
use hayro_syntax::object::{Dict, Stream};
use hayro_syntax::page::Resources;
use hayro_syntax::xref::XRef;
use kurbo::{Affine, BezPath, Vec2};
use outline::OutlineFont;
use skrifa::GlyphId;
use std::borrow::Cow;
use std::fmt::Debug;
use std::ops::Deref;
use std::rc::Rc;
use std::sync::Arc;

mod blob;
mod cid;
mod generated;
mod glyph_simulator;
pub(crate) mod outline;
mod standard_font;
mod true_type;
mod type1;
pub(crate) mod type3;

pub(crate) const UNITS_PER_EM: f32 = 1000.0;

pub(crate) fn stretch_glyph(path: BezPath, expected_width: f32, actual_width: f32) -> BezPath {
    if actual_width != 0.0 && actual_width != expected_width {
        let stretch_factor = expected_width / actual_width;
        Affine::scale_non_uniform(stretch_factor as f64, 1.0) * path
    } else {
        path
    }
}

/// A container for the bytes of a PDF file.
pub type FontData = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// Strip the 6-character subset prefix from a PostScript font name.
///
/// PDF subset fonts use names like "ABCDEF+TimesNewRoman". This function
/// returns `TimesNewRoman` from such a name, or the original name if no
/// valid prefix is found.
pub(crate) fn strip_subset_prefix(name: &str) -> &str {
    match name.split_once('+') {
        Some((prefix, rest)) if prefix.len() == 6 => rest,
        _ => name,
    }
}

/// Freakreader patch (math extraction): the longest `/BaseFont` (bytes) a glyph reports; a hostile
/// file can name a font in megabytes, and every glyph of it would carry the name.
const MAX_BASE_FONT_LEN: usize = 256;

/// Freakreader patch (math extraction): the name of the font program a font dictionary draws with,
/// as `/BaseFont` gives it. A Type 0 font's own `/BaseFont` may carry its CMap's name after the
/// font's (`CMMI10-Identity-H`), so the descendant's is read. A Type 3 font has no `/BaseFont`;
/// the obsolete `/Name` stands in for it.
fn base_font_name(dict: &Dict<'_>, subtype: &[u8]) -> Option<Arc<str>> {
    let name_of = |d: &Dict<'_>, key| d.get::<Name<'_>>(key).map(|n| n.as_str().to_string());
    let name = match subtype {
        TYPE0 => dict
            .get::<hayro_syntax::object::Array<'_>>(DESCENDANT_FONTS)
            .and_then(|a| a.iter::<Dict<'_>>().next())
            .and_then(|d| name_of(&d, BASE_FONT))
            .or_else(|| name_of(dict, BASE_FONT)),
        TYPE3 => name_of(dict, NAME),
        _ => name_of(dict, BASE_FONT),
    }?;
    let end = name.floor_char_boundary(MAX_BASE_FONT_LEN.min(name.len()));
    Some(Arc::from(&name[..end]))
}

use crate::util::hash128;
use hayro_cmap::{BfString, CMap, CMapName, CharacterCollection};
pub use outline::{FontProgram, FontProgramKind, OutlineFontData};
pub use standard_font::StandardFont;

/// A glyph that can be drawn.
pub enum Glyph<'a> {
    /// A glyph defined by an outline.
    Outline(OutlineGlyph),
    /// A type3 glyph, defined by PDF drawing instructions.
    Type3(Box<Type3Glyph<'a>>),
}

impl Glyph<'_> {
    /// Returns the Unicode code point for this glyph, if available.
    ///
    /// This method attempts to determine the Unicode character that this glyph
    /// represents. The exact fallback chain depends on the font type:
    ///
    /// **For Outline Fonts (Type1, TrueType, CFF):**
    /// 1. `ToUnicode` cmap
    /// 2. Glyph name → Unicode (via Adobe Glyph List)
    /// 3. Unicode naming conventions (e.g., "uni0041", "u0041")
    /// 4. Freakreader patch (100), Type1 and CFF fonts only: a name that only numbers its glyph, as
    ///    for Type3 fonts below
    ///
    /// **For CID Fonts (Type0):**
    /// 1. `ToUnicode` cmap
    ///
    ///
    /// **For Type3 Fonts:**
    /// 1. `ToUnicode` cmap
    /// 2. Freakreader patch: the `/Encoding` glyph name → Unicode (an Annex D.2 alias code reads as
    ///    the ordinary character)
    /// 3. Freakreader patch: a printable ASCII code (32–126) as itself
    /// 4. Freakreader patch (100): above 126, a name that only numbers its glyph (`C174`) as the
    ///    code's Latin-1 character, when the number is that code and every numbered name in the
    ///    font names its own code
    ///
    /// Returns `None` if the Unicode value could not be determined.
    ///
    /// Please note that this method is still somewhat experimental and might
    /// not work reliably in all cases.
    pub fn as_unicode(&self) -> Option<BfString> {
        match self {
            Glyph::Outline(g) => g.as_unicode(),
            Glyph::Type3(g) => g.as_unicode(),
        }
    }

    /// Freakreader patch (math extraction): the character code the content stream showed (one byte
    /// for a simple font, the CMap's code for a Type 0 font). TeX math fonts (CMMI, CMSY, CMEX)
    /// identify their symbols by this code.
    pub fn char_code(&self) -> u32 {
        match self {
            Glyph::Outline(g) => g.char_code(),
            Glyph::Type3(g) => g.char_code(),
        }
    }

    /// Freakreader patch (math extraction): identifies the glyph's font, whatever its kind; glyphs
    /// of one font share it (what [`OutlineGlyph::font_cache_key`] gives for outline fonts).
    pub fn font_cache_key(&self) -> u128 {
        match self {
            Glyph::Outline(g) => g.font_cache_key(),
            Glyph::Type3(g) => g.font_cache_key(),
        }
    }

    /// Freakreader patch (math extraction): the font program (kind and bytes) of an outline glyph;
    /// `None` for a Type 3 glyph, which is drawn by its own procedures.
    pub fn font_program(&self) -> Option<FontProgram> {
        match self {
            Glyph::Outline(g) => Some(g.font_program()),
            Glyph::Type3(_) => None,
        }
    }

    /// Freakreader patch (math extraction): the font dictionary's `/BaseFont`, as written, subset
    /// prefix included (`ABCDEF+CMMI10`); for a Type 0 font the descendant's, which names the
    /// font program. `None` for a Type 3 font (it has none) and for a font that names none.
    pub fn base_font(&self) -> Option<&str> {
        match self {
            Glyph::Outline(g) => g.base_font(),
            Glyph::Type3(g) => g.base_font(),
        }
    }

    /// Freakreader patch (math extraction): the glyph's name, as the font's `/Encoding` (with its
    /// `/Differences`) or built-in encoding gives it for the character code (`alpha`, `summationtext`).
    /// `None` when the font has no name for the code, as a Type 0 font has none.
    pub fn glyph_name(&self) -> Option<String> {
        match self {
            Glyph::Outline(g) => g.glyph_name(),
            Glyph::Type3(g) => g.glyph_name(),
        }
    }
}

/// An identifier that uniquely identifies a glyph, for caching purposes.
#[derive(Clone, Debug)]
pub struct GlyphIdentifier {
    id: GlyphId,
    font: OutlineFont,
}

impl CacheKey for GlyphIdentifier {
    fn cache_key(&self) -> u128 {
        hash128(&(self.id, self.font.cache_key()))
    }
}

/// A glyph defined by an outline.
#[derive(Clone, Debug)]
pub struct OutlineGlyph {
    pub(crate) id: GlyphId,
    pub(crate) font: OutlineFont,
    pub(crate) char_code: u32,
    /// Freakreader patch (math extraction): the font dictionary's `/BaseFont`, see [`Glyph::base_font`].
    pub(crate) base_font: Option<Arc<str>>,
}

impl OutlineGlyph {
    /// Return the outline of the glyph, assuming an upem value of 1000.
    pub fn outline(&self) -> BezPath {
        self.font.outline_glyph(self.id, self.char_code)
    }

    /// Return the identifier of the glyph. You can use this to calculate the cache key
    /// for the glyph.
    ///
    /// Note that the `glyph_transform` attribute is not considered in the cache key of
    /// the identifier, only the glyph ID and the font.
    pub fn identifier(&self) -> GlyphIdentifier {
        GlyphIdentifier {
            id: self.id,
            font: self.font.clone(),
        }
    }

    /// Returns the Unicode code point for this glyph, if available.
    ///
    /// See [`Glyph::as_unicode`] for details on the fallback chain used.
    pub fn as_unicode(&self) -> Option<BfString> {
        self.font.char_code_to_unicode(self.char_code)
    }

    /// Get raw font bytes and metadata for downstream use.
    ///
    /// Returns `None` for Type1 fonts.
    pub fn font_data(&self) -> Option<OutlineFontData> {
        self.font.font_data()
    }

    /// Get the glyph ID within the font.
    pub fn glyph_id(&self) -> GlyphId {
        self.id
    }

    /// Freakreader patch (math extraction): the character code the content stream showed.
    pub fn char_code(&self) -> u32 {
        self.char_code
    }

    /// Freakreader patch (math extraction): see [`Glyph::base_font`].
    pub fn base_font(&self) -> Option<&str> {
        self.base_font.as_deref()
    }

    /// Freakreader patch (math extraction): see [`Glyph::glyph_name`]. A CFF font program without
    /// an encoding entry for the code names the glyph by its charset.
    pub fn glyph_name(&self) -> Option<String> {
        self.font.glyph_name(self.char_code, self.id)
    }

    /// Freakreader patch (math extraction): the font program this glyph is drawn from, of whatever
    /// kind. Unlike [`font_data`](Self::font_data), which stays `None` for a Type 1 font so that
    /// every caller of it still gets an OpenType or CFF program, this names the kind of the bytes
    /// (a Type 1 program is not an sfnt and no parser for one may be given it) and holds
    /// Type 1 programs too.
    pub fn font_program(&self) -> FontProgram {
        self.font.font_program()
    }

    /// Freakreader patch: whether this glyph belongs to a vertical-writing Type0 font.
    /// The glyph outline stays upright; text extraction must follow the font's advance axis.
    pub fn is_vertical(&self) -> bool {
        matches!(&self.font, OutlineFont::Type0(font) if !font.is_horizontal())
    }

    /// Get the advance width for this glyph.
    ///
    /// The advance width is how far to move horizontally after drawing
    /// this glyph before drawing the next one.
    pub fn advance_width(&self) -> Option<f32> {
        self.font.glyph_advance_width(self.char_code)
    }

    /// Freakreader patch: for a glyph of a vertical-writing Type0 font, its width w0 (the
    /// horizontal displacement from `/W` or `/DW`), which is how wide the glyph sits across the
    /// column (ISO 32000-2 §9.7.4.3). `None` for horizontal writing, where
    /// [`advance_width`](Self::advance_width) gives it.
    pub fn vertical_glyph_width(&self) -> Option<f32> {
        match &self.font {
            OutlineFont::Type0(font) if !font.is_horizontal() => {
                Some(font.code_horizontal_width(self.char_code))
            }
            _ => None,
        }
    }

    /// Get the cache key for this glyph's font.
    ///
    /// This identifies the font uniquely, even when `font_data()` returns `None`
    /// (e.g., for Type1 fonts). Useful for grouping glyphs by font.
    pub fn font_cache_key(&self) -> u128 {
        self.font.cache_key()
    }
}

/// A type3 glyph.
#[derive(Clone)]
pub struct Type3Glyph<'a> {
    pub(crate) font: Rc<Type3<'a>>,
    pub(crate) glyph_id: GlyphId,
    pub(crate) state: State<'a>,
    pub(crate) parent_resources: Resources<'a>,
    pub(crate) cache: InterpreterCache<'a>,
    pub(crate) xref: &'a XRef,
    pub(crate) settings: InterpreterSettings,
    pub(crate) nesting_depth: u32,
    pub(crate) char_code: u32,
    /// Freakreader patch (math extraction): the font's `/Name`, see [`Type3Glyph::base_font`].
    pub(crate) base_font: Option<Arc<str>>,
}

/// A glyph defined by PDF drawing instructions.
impl<'a> Type3Glyph<'a> {
    /// Draw the type3 glyph to the given device.
    pub fn interpret(
        &self,
        device: &mut impl Device<'a>,
        transform: Affine,
        glyph_transform: Affine,
        paint: &Paint<'a>,
    ) {
        self.font
            .render_glyph(self, transform, glyph_transform, paint, device);
    }

    /// Returns the Unicode code point for this glyph, if available: the `ToUnicode` cmap, then
    /// the `/Encoding` glyph name, a printable ASCII code, and a numbered glyph name at its own
    /// code (Freakreader patches).
    ///
    /// See [`Glyph::as_unicode`] for details on the fallback chain used.
    pub fn as_unicode(&self) -> Option<BfString> {
        self.font.char_code_to_unicode(self.char_code)
    }

    /// Freakreader patch: the advance width in glyph space (1000 units per em), from `/Widths`.
    pub fn advance_width(&self) -> Option<f32> {
        u8::try_from(self.char_code).ok().map(|c| self.font.glyph_width(c))
    }

    /// Freakreader patch (math extraction): the character code the content stream showed.
    pub fn char_code(&self) -> u32 {
        self.char_code
    }

    /// Freakreader patch (math extraction): a Type 3 font dictionary has no `/BaseFont` (Table 110),
    /// so this is the `/Name` it may carry (obsolete, but TeX's dvips writes one), or `None`.
    pub fn base_font(&self) -> Option<&str> {
        self.base_font.as_deref()
    }

    /// Freakreader patch (math extraction): identifies the font (not the glyph, as the
    /// [`CacheKey`] of the glyph does), as [`OutlineGlyph::font_cache_key`] does for outline fonts.
    pub fn font_cache_key(&self) -> u128 {
        self.font.cache_key()
    }

    /// Freakreader patch (math extraction): the glyph name `/Encoding` gives the code, which is also
    /// the name of its glyph procedure in `/CharProcs`.
    pub fn glyph_name(&self) -> Option<String> {
        u8::try_from(self.char_code).ok().and_then(|c| self.font.glyph_name(c)).map(str::to_string)
    }
}

impl CacheKey for Type3Glyph<'_> {
    fn cache_key(&self) -> u128 {
        hash128(&(self.font.cache_key(), self.glyph_id))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Font<'a>(u128, FontType<'a>, Option<Arc<str>>);

impl<'a> Font<'a> {
    pub(crate) fn new(
        dict: &Dict<'a>,
        font_resolver: &FontResolverFn,
        cmap_resolver: &CMapResolverFn,
    ) -> Option<Self> {
        // Freakreader patch (94): a font dictionary whose `/Subtype` is missing or the empty name
        // (`/Subtype /`) is read as a Type 1 font, so its `/BaseFont` still picks the font: a
        // `/Courier-Bold` was drawn in the Helvetica fallback (PDFBOX-1988). `/Subtype` is
        // required (ISO 32000-2 §9.6.2.1, Table 109); other readers fall back to Type 1 this way.
        let subtype = dict.get::<Name<'_>>(SUBTYPE);
        let subtype: &[u8] = subtype.as_deref().unwrap_or(b"");
        let f_type = match subtype {
            b"" | TYPE1 | MM_TYPE1 => {
                FontType::Type1(Rc::new(Type1Font::new(dict, font_resolver, cmap_resolver)?))
            }
            // PDFBOX-5463: PDF viewers seem to accept OpenType as well.
            TRUE_TYPE | OPEN_TYPE => FontType::TrueType(Rc::new(TrueTypeFont::new(
                dict,
                font_resolver,
                cmap_resolver,
            )?)),
            TYPE0 => FontType::Type0(Rc::new(Type0Font::new(dict, font_resolver, cmap_resolver)?)),
            TYPE3 => FontType::Type3(Rc::new(Type3::new(dict, cmap_resolver)?)),
            f => {
                warn!(
                    "unimplemented font type {:?}",
                    std::str::from_utf8(f).unwrap_or("unknown type")
                );

                return None;
            }
        };

        let cache_key = dict.cache_key();

        Some(Self(cache_key, f_type, base_font_name(dict, subtype)))
    }

    /// Freakreader patch (90): whether this is a Type 3 font without `/Widths` (or
    /// `/FirstChar`/`/LastChar`), whose glyphs advance by their `d0`/`d1` widths.
    pub(crate) fn type3_widths_missing(&self) -> bool {
        matches!(&self.1, FontType::Type3(t) if t.widths_missing())
    }

    pub(crate) fn new_standard(
        standard_font: StandardFont,
        font_resolver: &FontResolverFn,
    ) -> Option<Self> {
        let font = Type1Font::new_standard(standard_font, font_resolver)?;

        Some(Self(
            0,
            FontType::Type1(Rc::new(font)),
            Some(Arc::from(standard_font.as_str())),
        ))
    }

    pub(crate) fn map_code(&self, code: u32) -> GlyphId {
        match &self.1 {
            FontType::Type1(f) => {
                debug_assert!(code <= u8::MAX as u32);

                f.map_code(code as u8)
            }
            FontType::TrueType(t) => {
                debug_assert!(code <= u8::MAX as u32);

                t.map_code(code as u8)
            }
            FontType::Type0(t) => t.map_code(code),
            FontType::Type3(t) => {
                debug_assert!(code <= u8::MAX as u32);

                t.map_code(code as u8)
            }
        }
    }

    pub(crate) fn get_glyph(
        &self,
        glyph: GlyphId,
        char_code: u32,
        ctx: &mut Context<'a>,
        resources: &Resources<'a>,
        origin_displacement: Vec2,
    ) -> (Glyph<'a>, Affine) {
        let glyph_transform = ctx.get().text_state.full_transform()
            * Affine::scale(1.0 / UNITS_PER_EM as f64)
            * Affine::translate(origin_displacement);

        let glyph = match &self.1 {
            FontType::Type1(t) => {
                let font = OutlineFont::Type1(t.clone());
                Glyph::Outline(OutlineGlyph {
                    id: glyph,
                    font,
                    char_code,
                    base_font: self.2.clone(),
                })
            }
            FontType::TrueType(t) => {
                let font = OutlineFont::TrueType(t.clone());
                Glyph::Outline(OutlineGlyph {
                    id: glyph,
                    font,
                    char_code,
                    base_font: self.2.clone(),
                })
            }
            FontType::Type0(t) => {
                let font = OutlineFont::Type0(t.clone());
                Glyph::Outline(OutlineGlyph {
                    id: glyph,
                    font,
                    char_code,
                    base_font: self.2.clone(),
                })
            }
            FontType::Type3(t) => {
                let nesting_depth = ctx.nesting_depth() + 1;
                let shape_glyph = Type3Glyph {
                    font: t.clone(),
                    glyph_id: glyph,
                    state: ctx.get().clone(),
                    parent_resources: resources.clone(),
                    cache: ctx.interpreter_cache.clone(),
                    xref: ctx.xref,
                    settings: ctx.settings.clone(),
                    nesting_depth,
                    char_code,
                    base_font: self.2.clone(),
                };

                Glyph::Type3(Box::new(shape_glyph))
            }
        };

        (glyph, glyph_transform)
    }

    pub(crate) fn code_advance(&self, code: u32) -> Vec2 {
        match &self.1 {
            FontType::Type1(t) => {
                debug_assert!(code <= u8::MAX as u32);

                Vec2::new(t.glyph_width(code as u8).unwrap_or(0.0) as f64, 0.0)
            }
            FontType::TrueType(t) => {
                debug_assert!(code <= u8::MAX as u32);

                Vec2::new(t.glyph_width(code as u8) as f64, 0.0)
            }
            FontType::Type0(t) => t.code_advance(code),
            FontType::Type3(t) => {
                debug_assert!(code <= u8::MAX as u32);

                Vec2::new(t.glyph_width(code as u8) as f64, 0.0)
            }
        }
    }

    pub(crate) fn origin_displacement(&self, code: u32) -> Vec2 {
        match &self.1 {
            FontType::Type1(_) => Vec2::default(),
            FontType::TrueType(_) => Vec2::default(),
            FontType::Type0(t) => t.origin_displacement(code),
            FontType::Type3(_) => Vec2::default(),
        }
    }

    pub(crate) fn read_code(&self, bytes: &[u8], offset: usize) -> (u32, usize) {
        match &self.1 {
            FontType::Type1(_) => (bytes[offset] as u32, 1),
            FontType::TrueType(_) => (bytes[offset] as u32, 1),
            FontType::Type0(t) => t.read_code(bytes, offset),
            FontType::Type3(_) => (bytes[offset] as u32, 1),
        }
    }

    pub(crate) fn is_horizontal(&self) -> bool {
        match &self.1 {
            FontType::Type1(_) => true,
            FontType::TrueType(_) => true,
            FontType::Type0(t) => t.is_horizontal(),
            FontType::Type3(_) => true,
        }
    }
}

impl CacheKey for Font<'_> {
    fn cache_key(&self) -> u128 {
        self.0
    }
}

#[derive(Clone, Debug)]
enum FontType<'a> {
    Type1(Rc<Type1Font>),
    TrueType(Rc<TrueTypeFont>),
    Type0(Rc<Type0Font>),
    Type3(Rc<Type3<'a>>),
}

#[derive(Debug)]
enum Encoding {
    Standard,
    MacRoman,
    WinAnsi,
    MacExpert,
    BuiltIn,
}

impl Encoding {
    fn map_code(&self, code: u8) -> Option<&'static str> {
        if code == 0 {
            return Some(".notdef");
        }
        match self {
            Self::Standard => standard::get(code),
            Self::MacRoman => mac_roman::get(code).or_else(|| mac_os_roman::get(code)),
            Self::WinAnsi => win_ansi::get(code),
            Self::MacExpert => mac_expert::get(code),
            Self::BuiltIn => None,
        }
    }

    /// Freakreader patch: the glyph name an Annex D.2 *alias code* reads as when the glyph is taken
    /// as text rather than looked up in a font program; `None` for every other code.
    ///
    /// Annex D.2 gives WinAnsiEncoding codes 0xA0 and 0xAD the glyph names `space` and `hyphen`,
    /// the same names it gives 0x20 and 0x2D, and MacRomanEncoding 0xCA `space`. The tables above
    /// call them `nbspace` and `sfthyphen`, whose Adobe Glyph List values U+00A0 and U+00AD are
    /// *formatting* characters, so extraction hid ink the reader can see: a soft hyphen is
    /// invisible, and text that drew one matched no search and no redaction pattern -- one corpus
    /// file alone produced 104 of them -- while a non-breaking space did not match the space a
    /// reader typed. pdftotext reads both codes as the ordinary character.
    ///
    /// Only the base table is aliased, in the text direction only. A `/Differences` entry naming
    /// `sfthyphen` or `nbspace` is a deliberate statement and keeps its glyph list value, which
    /// is what pdftotext does too; and glyph *lookup* is untouched, so a font program's own
    /// `sfthyphen` program is still found first.
    fn text_alias(&self, code: u8) -> Option<&'static str> {
        match (self, code) {
            (Self::WinAnsi, 0xA0) | (Self::MacRoman, 0xCA) => Some("space"),
            (Self::WinAnsi, 0xAD) => Some("hyphen"),
            _ => None,
        }
    }
}

/// The font stretch.
#[derive(Debug, Copy, Clone)]
pub enum FontStretch {
    /// Normal.
    Normal,
    /// Ultra condensed.
    UltraCondensed,
    /// Extra condensed.
    ExtraCondensed,
    /// Condensed.
    Condensed,
    /// Semi condensed.
    SemiCondensed,
    /// Semi expanded.
    SemiExpanded,
    /// Expanded.
    Expanded,
    /// Extra expanded.
    ExtraExpanded,
    /// Ultra expanded.
    UltraExpanded,
}

impl FontStretch {
    fn from_string(s: &str) -> Self {
        match s {
            "UltraCondensed" => Self::UltraCondensed,
            "ExtraCondensed" => Self::ExtraCondensed,
            "Condensed" => Self::Condensed,
            "SemiCondensed" => Self::SemiCondensed,
            "SemiExpanded" => Self::SemiExpanded,
            "Expanded" => Self::Expanded,
            "ExtraExpanded" => Self::ExtraExpanded,
            "UltraExpanded" => Self::UltraExpanded,
            _ => Self::Normal,
        }
    }
}

bitflags! {
    /// Bitflags describing various characteristics of fonts.
    #[derive(Debug)]
    pub(crate) struct FontFlags: u32 {
        const FIXED_PITCH = 1 << 0;
        const SERIF = 1 << 1;
        const SYMBOLIC = 1 << 2;
        const SCRIPT = 1 << 3;
        const NON_SYMBOLIC = 1 << 5;
        const ITALIC = 1 << 6;
        const ALL_CAP = 1 << 16;
        const SMALL_CAP = 1 << 17;
        const FORCE_BOLD = 1 << 18;
    }
}

/// A query for a font.
pub enum FontQuery {
    /// A query for one of the 14 PDF standard fonts.
    Standard(StandardFont),
    /// A query for a font that is not embedded in the PDF file.
    ///
    /// Note that this type of query is currently not supported,
    /// but will be implemented in the future.
    Fallback(FallbackFontQuery),
}

/// A query for a font with specific properties.
#[derive(Debug, Clone)]
pub struct FallbackFontQuery {
    /// The postscript name of the font.
    pub post_script_name: Option<String>,
    /// The name of the font.
    pub font_name: Option<String>,
    /// The family of the font.
    pub font_family: Option<String>,
    /// The stretch of the font.
    pub font_stretch: FontStretch,
    /// The weight of the font.
    pub font_weight: u32,
    /// Whether the font is monospaced.
    pub is_fixed_pitch: bool,
    /// Whether the font is serif.
    pub is_serif: bool,
    /// Whether the font is italic.
    pub is_italic: bool,
    /// Whether the font is bold.
    pub is_bold: bool,
    /// Whether the font is small cap.
    pub is_small_cap: bool,
    /// The character collection (registry/ordering) if this is a CID font.
    pub character_collection: Option<CharacterCollection>,
}

impl FallbackFontQuery {
    pub(crate) fn new(dict: &Dict<'_>) -> Self {
        Self::with_descriptor(dict, dict.get::<Dict<'_>>(FONT_DESC))
    }

    /// Freakreader patch: the query for the font `dict` names, with its style read from
    /// `descriptor`. A Type 0 font has no font descriptor of its own; its descendant CIDFont
    /// has it (ISO 32000-2 §9.7.4.1, §9.7.6.1).
    pub(crate) fn with_descriptor(dict: &Dict<'_>, descriptor: Option<Dict<'_>>) -> Self {
        let post_script_name = dict
            .get::<Name<'_>>(BASE_FONT)
            .map(|n| strip_subset_prefix(n.as_str()).to_string());

        let mut data = Self {
            post_script_name,
            ..Default::default()
        };

        if let Some(descriptor) = descriptor {
            data.font_name = dict
                .get::<Name<'_>>(FONT_NAME)
                .map(|n| strip_subset_prefix(n.as_str()).to_string());
            data.font_family = descriptor
                .get::<Name<'_>>(FONT_FAMILY)
                .map(|n| n.as_str().to_string());
            data.font_stretch = descriptor
                .get::<Name<'_>>(FONT_STRETCH)
                .map(|n| FontStretch::from_string(n.as_str()))
                .unwrap_or(FontStretch::Normal);
            data.font_weight = descriptor.get::<u32>(FONT_WEIGHT).unwrap_or(400);

            if let Some(flags) = descriptor
                .get::<u32>(FLAGS)
                .map(FontFlags::from_bits_truncate)
            {
                data.is_serif = flags.contains(FontFlags::SERIF);
                data.is_italic = flags.contains(FontFlags::ITALIC);
                data.is_small_cap = flags.contains(FontFlags::SMALL_CAP);
            }
        }

        data.is_italic |= data
            .post_script_name
            .as_ref()
            .is_some_and(|s| s.contains("Italic"));

        data.is_bold |= data
            .post_script_name
            .as_ref()
            .is_some_and(|s| s.contains("Bold"));

        data
    }

    /// Do a best-effort fallback to the 14 standard fonts based on the query.
    pub fn pick_standard_font(&self) -> StandardFont {
        if self.is_fixed_pitch {
            match (self.is_bold, self.is_italic) {
                (true, true) => StandardFont::CourierBoldOblique,
                (true, false) => StandardFont::CourierBold,
                (false, true) => StandardFont::CourierOblique,
                (false, false) => StandardFont::Courier,
            }
        } else if !self.is_serif {
            match (self.is_bold, self.is_italic) {
                (true, true) => StandardFont::HelveticaBoldOblique,
                (true, false) => StandardFont::HelveticaBold,
                (false, true) => StandardFont::HelveticaOblique,
                (false, false) => StandardFont::Helvetica,
            }
        } else {
            match (self.is_bold, self.is_italic) {
                (true, true) => StandardFont::TimesBoldItalic,
                (true, false) => StandardFont::TimesBold,
                (false, true) => StandardFont::TimesItalic,
                (false, false) => StandardFont::TimesRoman,
            }
        }
    }
}

impl Default for FallbackFontQuery {
    fn default() -> Self {
        Self {
            post_script_name: None,
            font_name: None,
            font_family: None,
            font_stretch: FontStretch::Normal,
            font_weight: 400,
            is_fixed_pitch: false,
            is_serif: false,
            is_italic: false,
            is_bold: false,
            is_small_cap: false,
            character_collection: None,
        }
    }
}

/// Convert a glyph name to a Unicode character, if possible.
/// An incomplete implementation of the Adobe Glyph List Specification
/// <https://github.com/adobe-type-tools/agl-specification>
pub(crate) fn glyph_name_to_unicode(name: &str) -> Option<char> {
    if let Some(unicode_str) = glyph_names::get(name) {
        return unicode_str.chars().next();
    }

    agl_unicode_from_name(name).or_else(|| {
        warn!("failed to map glyph name {} to unicode", name);

        None
    })
}

/// Freakreader patch: the text of a glyph name `glyph_name_to_unicode` doesn't know, by the
/// Adobe Glyph List Specification's full mapping: drop everything from the first `.`
/// (`hyphen.case`, `a.sc`), split the rest on `_` into components (`f_i`, `f_f_l`), and map each
/// one through the glyph list, as `uniXXXX[XXXX…]` (BMP values, four hex digits each) or as
/// `uXXXX` to `uXXXXXX`. A component it can't map, or a `uni` component with any group that
/// isn't a character, adds nothing; `None` when nothing is left.
pub(crate) fn glyph_name_to_text(name: &str) -> Option<BfString> {
    let hex = |h: &str| u32::from_str_radix(h, 16).ok().and_then(char::from_u32);
    // The specification's digits are uppercase only (`uni20ac` maps to nothing, review on
    // #3239).
    let upper_hex = |d: &str| d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'));
    let base = name.split('.').next().unwrap_or_default();
    let mut text = String::new();
    for part in base.split('_') {
        if let Some(s) = glyph_names::get(part) {
            text.push_str(s);
        } else if let Some(digits) = part
            .strip_prefix("uni")
            .filter(|d| !d.is_empty() && d.len() % 4 == 0 && upper_hex(d))
        {
            // All ASCII, so every fourth byte is a char boundary. A group that isn't a
            // character (a surrogate) makes the whole component map to nothing.
            let chars: Option<String> = (0..digits.len())
                .step_by(4)
                .map(|at| digits.get(at..at + 4).and_then(hex))
                .collect();
            text.extend(chars);
        } else if let Some(c) = part
            .strip_prefix('u')
            .filter(|d| (4..=6).contains(&d.len()) && upper_hex(d))
            .and_then(hex)
        {
            text.push(c);
        }
    }
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (None, _) => None,
        (Some(c), None) => Some(BfString::Char(c)),
        _ => Some(BfString::String(text)),
    }
}

/// Freakreader patch: the numbers a glyph name that only numbers its glyph gives (`C39`, `G27`,
/// `MT174`: one to three ASCII letters, then one to six decimal or hexadecimal digits), for
/// every split into letters and digits, read in decimal and in hexadecimal (`GA9` is `G` with
/// hex `A9`); nothing for any other name. Everything from the first `.` is dropped first, as
/// `glyph_name_to_text` drops it.
fn glyph_name_numbers(name: &str) -> impl Iterator<Item = u32> + '_ {
    let base = name.split('.').next().unwrap_or_default();
    (1..=3).flat_map(move |prefix| {
        // `from_str_radix` would also take a leading `+`: the number is digits only, and at
        // most six of them (a code is under 256, leading zeros as in `C0032`).
        let digits = base
            .get(..prefix)
            .zip(base.get(prefix..))
            .and_then(|(letters, digits)| {
                (letters.bytes().all(|b| b.is_ascii_alphabetic())
                    && (1..=6).contains(&digits.len())
                    && digits.bytes().all(|b| b.is_ascii_hexdigit()))
                .then_some(digits)
            });
        digits.into_iter().flat_map(|d| {
            [10, 16]
                .into_iter()
                .filter_map(move |radix| u32::from_str_radix(d, radix).ok())
        })
    })
}

/// Freakreader patch: whether every glyph name in a simple font's encoding that only numbers its
/// glyph (see `glyph_name_numbers`) names the very code it sits at, in decimal or hexadecimal.
/// Names the glyph list or its `uni`/`u` forms read are not numbered names. A font whose names
/// number something else (`/Differences [1 /C70 /C105 …]`, a glyph's order in the subset)
/// fails, and so does one where a single name numbers another code: there a name that happens
/// to match its code (`/MT40` at 0x40, `/C1` at 233 beside `/C70` at 70, review on #3239) is a
/// coincidence, not evidence. A subset that counts its glyphs in order of first use from code 1
/// (`/Differences [1 /C1 /C2 … /C80]`) names its own codes too, but the counter says nothing
/// about the characters (`/C65` is the 65th glyph used, not `A`): a numbered name at a C0
/// control code (below 32), which no text shows, gives such a counter away and fails the font.
pub(crate) fn numbered_names_name_their_codes<'a>(
    names: impl IntoIterator<Item = (u8, &'a str)>,
) -> bool {
    names
        .into_iter()
        .filter(|(_, name)| {
            glyph_names::get(name).is_none()
                && unicode_from_name(name).is_none()
                && glyph_name_to_text(name).is_none()
        })
        .all(|(code, name)| {
            let mut numbers = glyph_name_numbers(name).peekable();
            numbers.peek().is_none() || (code >= 0x20 && numbers.any(|n| n == u32::from(code)))
        })
}

/// Freakreader patch: the text of a glyph name outside the glyph list that only numbers its glyph
/// (see `glyph_name_numbers`) when that number is the very code the glyph is shown with: the
/// code's Latin-1 character, for codes above 127 too (`C174` reads `®`), as pdftotext, PDFium
/// and MuPDF read it. The name and the code then agree, so nothing is guessed from an
/// encoding table. A number naming another code (`/C1` at 233, review on #3239) and a control
/// character read as nothing. Callers apply it only in a font where
/// `numbered_names_name_their_codes` holds.
pub(crate) fn numbered_glyph_name_at_its_code(name: &str, code: u8) -> Option<BfString> {
    let c = char::from(code);
    if c.is_control() {
        return None;
    }
    glyph_name_numbers(name)
        .any(|n| n == u32::from(code))
        .then_some(BfString::Char(c))
}

/// Freakreader patch (92): the character a `uniXXXX` or `uXXXX` to `uXXXXXX` glyph name stands
/// for, by the Adobe Glyph List Specification: `uni` and exactly four uppercase hex digits, or
/// `u` and four to six; a value in the surrogate range or past U+10FFFF is no character. The
/// text of a glyph goes by this rule, so `uni65`, `uni20ac` and `u41` read as nothing, as they
/// do in [`glyph_name_to_text`].
pub(crate) fn agl_unicode_from_name(name: &str) -> Option<char> {
    let upper_hex = |d: &str| d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'));
    let digits = name
        .strip_prefix("uni")
        .filter(|d| d.len() == 4)
        .or_else(|| {
            name.strip_prefix('u')
                .filter(|d| (4..=6).contains(&d.len()))
        })
        .filter(|d| upper_hex(d))?;
    u32::from_str_radix(digits, 16)
        .ok()
        .and_then(char::from_u32)
}

/// Upstream's lenient reading of a `uni…` or `u…` name (any number of hex digits, either case),
/// kept for finding a glyph in a font: Freakreader patch (92) reads text by
/// [`agl_unicode_from_name`] instead.
pub(crate) fn unicode_from_name(name: &str) -> Option<char> {
    let convert = |input: &str| u32::from_str_radix(input, 16).ok().and_then(char::from_u32);

    name.starts_with("uni")
        .then(|| name.get(3..).and_then(convert))
        .or_else(|| {
            name.starts_with("u")
                .then(|| name.get(1..).and_then(convert))
        })
        .flatten()
}

pub(crate) fn read_to_unicode(dict: &Dict<'_>, cmap_resolver: &CMapResolverFn) -> Option<CMap> {
    dict.get::<Stream<'_>>(TO_UNICODE)
        .and_then(|s| s.decoded().ok())
        // See PDFJS-11915, where `Identity-H` is used for `ToUnicode`. I don't
        // believe it's valid, but at least mupdf seems to be able to deal with it.
        .or_else(|| {
            dict.get::<Name<'_>>(TO_UNICODE)
                .and_then(|name| (cmap_resolver)(CMapName::from_bytes(name.as_ref())))
                .map(|d| Cow::Owned(d.to_vec()))
        })
        .and_then(|data| {
            let cmap_resolver = cmap_resolver.clone();
            CMap::parse(&data, move |name| (cmap_resolver)(name))
        })
}

// When mapping to glyphs, some fonts might only have a glyph for the "normalized"
// name.
pub(crate) fn normalized_glyph_name(mut name: &str) -> &str {
    if name == "nbspace" {
        name = "space";
    }

    if name == "sfthyphen" {
        name = "hyphen";
    }

    name
}
