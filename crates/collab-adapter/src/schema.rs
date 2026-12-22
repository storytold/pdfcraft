//! The document model in the terms the collaboration contracts speak: kinds, parents and bounds.
//!
//! A bound is what a change may carry, not what a file may contain: a PDF opened from a stranger
//! can hold anything, and the view never drops it. An edit over a bound is refused at command
//! entry, as RFC-0020 requires, so every replica refuses the same thing instead of writing a
//! comment one of them could not carry.

use crate::apply::AdapterError;

/// Comment text (`/Contents`): 64 KiB, the branch's `MAX_TEXT_BYTES` — a message stays under the
/// 256 KiB frame budget with its geometry.
pub const MAX_COMMENT_TEXT_BYTES: usize = 64 * 1024;

/// A comment's author (`/T`).
pub const MAX_AUTHOR_BYTES: usize = 256;

/// `/NM`, the comment's address (ADR-0002).
pub const MAX_ANNOTATION_NAME_BYTES: usize = 128;

/// A form field's fully qualified name.
pub const MAX_FIELD_NAME_BYTES: usize = 256;

/// A form field's value as one string.
pub const MAX_FIELD_VALUE_BYTES: usize = 64 * 1024;

/// A bookmark's title.
pub const MAX_OUTLINE_TITLE_BYTES: usize = 512;

/// How deep a bookmark may sit under another.
pub const MAX_OUTLINE_DEPTH: usize = 32;

/// A named destination's name.
pub const MAX_DEST_NAME_BYTES: usize = 128;

/// One page-label prefix.
pub const MAX_PAGE_LABEL_BYTES: usize = 1024;

/// A document-level name: a page template's name, or the file a Replace Pages change reads.
pub const MAX_DOCUMENT_NAME_BYTES: usize = 256;

/// The largest font size a text box change may carry, in points. A local mark and a body read
/// from the wire are refused over it alike.
pub const MAX_FONT_SIZE_PT: f64 = 1000.0;

/// The largest page side a blank page or a page box change may carry, in points: ISO 32000-2
/// Annex C's page-size limit. A local change and a body read from the wire are refused over it
/// alike.
pub const MAX_PAGE_PT: f64 = 14_400.0;

/// The smallest page side a box may leave, in points: what the engine accepts and every replica
/// shows.
pub const MIN_PAGE_PT: f64 = 1.0;

/// A link's URI.
pub const MAX_LINK_URI_BYTES: usize = 2048;

/// Pages a page-label tree and one page's link list may hold.
pub const MAX_PAGE_LABEL_RANGES: usize = 1024;

/// Links one page may hold.
pub const MAX_LINKS_PER_PAGE: usize = 1024;

/// Quadrilaterals one text-markup comment may carry.
pub const MAX_QUADS: usize = 4096;

/// Strokes one ink or freehand comment may carry.
pub const MAX_INK_STROKES: usize = 1024;

/// Points an ink comment may carry in total, across its strokes: one drawing stays under the
/// frame budget with its geometry.
pub const MAX_INK_POINTS: usize = 65_536;

/// The second line of a dynamic stamp (`by`), the stamp's "By …".
pub const MAX_STAMP_TEXT_BYTES: usize = 256;

/// One page as a structural operation carries it: RFC §16's blob gap. A larger page has no
/// channel and is refused, never truncated.
pub const MAX_PAGE_COPY_BYTES: usize = 160 * 1024;

/// What a node is in the PDF model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The document itself: the root the page tree, the form and the outline hang from.
    Document,
    /// A page of the page tree.
    Page,
    /// A comment (an annotation of a comment subtype).
    Annotation,
    /// A form field; its widgets sit on pages but the field is the node a change addresses.
    Field,
    /// A bookmark.
    OutlineItem,
    /// A named destination.
    Dest,
    /// A page-label range.
    PageLabel,
    /// A link annotation.
    Link,
}

impl Kind {
    /// The kind's name in the model's tables and in a refusal.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Page => "page",
            Self::Annotation => "annotation",
            Self::Field => "field",
            Self::OutlineItem => "outline item",
            Self::Dest => "destination",
            Self::PageLabel => "page label",
            Self::Link => "link",
        }
    }
}

/// A bounded property of a kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Property {
    /// A comment's text.
    Contents,
    /// A comment's author.
    Author,
    /// `nm` (a comment's `/NM`), or a field's or destination's name.
    Name,
    /// A form field's value.
    Value,
    /// A bookmark's title.
    Title,
    /// A link's URI.
    Uri,
    /// A page-label prefix.
    Prefix,
    /// One page carried whole.
    PageCopy,
    /// Comment quadrilaterals on one comment.
    Quads,
    /// Strokes one ink comment carries.
    Strokes,
    /// Points one ink comment carries, across its strokes.
    Points,
    /// A dynamic stamp's second line.
    StampText,
    /// Links on one page.
    Links,
    /// Page-label ranges in the document.
    Ranges,
    /// Bookmark nesting.
    Depth,
}

/// Whether a bound counts bytes or things.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Bytes,
    Count,
}

/// One row of the bounds table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bound {
    pub kind: Kind,
    pub property: Property,
    pub unit: Unit,
    pub max: usize,
}

/// The PDF model: which kinds exist, which may hold which, and what a change may carry.
///
/// A table, not a trait: the rows are constant and a contract implementation reads them; nothing
/// here is a second protocol.
pub struct PdfSchema;

impl PdfSchema {
    /// Which kind may hold which. The root is held by nothing.
    pub const PARENTS: &'static [(Kind, &'static [Kind])] = &[
        (Kind::Page, &[Kind::Document]),
        (Kind::Annotation, &[Kind::Page]),
        (Kind::Field, &[Kind::Document]),
        (Kind::OutlineItem, &[Kind::Document, Kind::OutlineItem]),
        (Kind::Dest, &[Kind::Document]),
        (Kind::PageLabel, &[Kind::Document]),
        (Kind::Link, &[Kind::Page]),
    ];

    /// Every bound the adapter enforces.
    pub const BOUNDS: &'static [Bound] = &[
        Bound { kind: Kind::Annotation, property: Property::Name, unit: Unit::Bytes, max: MAX_ANNOTATION_NAME_BYTES },
        Bound { kind: Kind::Annotation, property: Property::Contents, unit: Unit::Bytes, max: MAX_COMMENT_TEXT_BYTES },
        Bound { kind: Kind::Annotation, property: Property::Author, unit: Unit::Bytes, max: MAX_AUTHOR_BYTES },
        Bound { kind: Kind::Annotation, property: Property::Quads, unit: Unit::Count, max: MAX_QUADS },
        Bound { kind: Kind::Annotation, property: Property::Strokes, unit: Unit::Count, max: MAX_INK_STROKES },
        Bound { kind: Kind::Annotation, property: Property::Points, unit: Unit::Count, max: MAX_INK_POINTS },
        Bound { kind: Kind::Annotation, property: Property::StampText, unit: Unit::Bytes, max: MAX_STAMP_TEXT_BYTES },
        Bound { kind: Kind::Field, property: Property::Name, unit: Unit::Bytes, max: MAX_FIELD_NAME_BYTES },
        Bound { kind: Kind::Field, property: Property::Value, unit: Unit::Bytes, max: MAX_FIELD_VALUE_BYTES },
        Bound { kind: Kind::OutlineItem, property: Property::Title, unit: Unit::Bytes, max: MAX_OUTLINE_TITLE_BYTES },
        Bound { kind: Kind::OutlineItem, property: Property::Depth, unit: Unit::Count, max: MAX_OUTLINE_DEPTH },
        Bound { kind: Kind::Dest, property: Property::Name, unit: Unit::Bytes, max: MAX_DEST_NAME_BYTES },
        Bound { kind: Kind::PageLabel, property: Property::Prefix, unit: Unit::Bytes, max: MAX_PAGE_LABEL_BYTES },
        Bound { kind: Kind::Document, property: Property::Name, unit: Unit::Bytes, max: MAX_DOCUMENT_NAME_BYTES },
        Bound { kind: Kind::PageLabel, property: Property::Ranges, unit: Unit::Count, max: MAX_PAGE_LABEL_RANGES },
        Bound { kind: Kind::Link, property: Property::Uri, unit: Unit::Bytes, max: MAX_LINK_URI_BYTES },
        Bound { kind: Kind::Link, property: Property::Links, unit: Unit::Count, max: MAX_LINKS_PER_PAGE },
        Bound { kind: Kind::Page, property: Property::PageCopy, unit: Unit::Bytes, max: MAX_PAGE_COPY_BYTES },
    ];

    /// The kinds that may hold `child` (empty for the root).
    pub fn parents(child: Kind) -> &'static [Kind] {
        Self::PARENTS.iter().find(|(kind, _)| *kind == child).map(|(_, parents)| *parents).unwrap_or(&[])
    }

    /// Whether `parent` may hold `child`.
    pub fn contains(parent: Kind, child: Kind) -> bool {
        Self::parents(child).contains(&parent)
    }

    /// The bound of one property of one kind, if the model bounds it.
    pub fn bound(kind: Kind, property: Property) -> Option<Bound> {
        Self::BOUNDS.iter().copied().find(|bound| bound.kind == kind && bound.property == property)
    }

    /// Refuse a value over the kind's byte bound.
    pub fn check_bytes(kind: Kind, property: Property, value: &str) -> Result<(), AdapterError> {
        Self::check_len(kind, property, value.len())
    }

    /// Refuse a length over the kind's byte bound (a value that is not a string, such as a page
    /// copy).
    pub fn check_len(kind: Kind, property: Property, len: usize) -> Result<(), AdapterError> {
        let Some(bound) = Self::bound(kind, property) else { return Ok(()) };
        if len > bound.max {
            return Err(AdapterError::OverBound { what: describe(property), unit: Unit::Bytes, max: bound.max, got: len });
        }
        Ok(())
    }

    /// Refuse a count over the kind's count bound.
    pub fn check_count(kind: Kind, property: Property, count: usize) -> Result<(), AdapterError> {
        let Some(bound) = Self::bound(kind, property) else { return Ok(()) };
        if count > bound.max {
            return Err(AdapterError::OverBound { what: describe(property), unit: Unit::Count, max: bound.max, got: count });
        }
        Ok(())
    }

    /// Refuse a font size outside the model's range (finite and in `(0, MAX_FONT_SIZE_PT]`).
    pub fn check_font_size(size: f64) -> Result<(), AdapterError> {
        if size.is_finite() && size > 0.0 && size <= MAX_FONT_SIZE_PT {
            Ok(())
        } else {
            Err(AdapterError::Invalid(format!("the font size {size} is outside 0..={MAX_FONT_SIZE_PT} pt")))
        }
    }

    /// Refuse a page size outside Annex C's limit (finite and in `(0, MAX_PAGE_PT]`): a blank page
    /// is built from these numbers, so every replica must refuse the same ones.
    pub fn check_page_size(width: f64, height: f64) -> Result<(), AdapterError> {
        for (side, value) in [("width", width), ("height", height)] {
            if !(value.is_finite() && value > 0.0 && value <= MAX_PAGE_PT) {
                return Err(AdapterError::Invalid(format!("the page {side} {value} is outside 0..={MAX_PAGE_PT} pt")));
            }
        }
        Ok(())
    }

    /// Refuse a page box rectangle that is not four finite numbers enclosing at least a point.
    pub fn check_box_rect(rect: [f64; 4]) -> Result<(), AdapterError> {
        if !rect.iter().all(|number| number.is_finite()) {
            return Err(AdapterError::Invalid("the page box is not four finite numbers".into()));
        }
        if (rect[0] - rect[2]).abs() < MIN_PAGE_PT || (rect[1] - rect[3]).abs() < MIN_PAGE_PT {
            return Err(AdapterError::Invalid(format!("the page box is smaller than {MIN_PAGE_PT} pt")));
        }
        Ok(())
    }

    /// Refuse box margins that are not four finite, non-negative numbers.
    pub fn check_margins(margins: [f64; 4]) -> Result<(), AdapterError> {
        if margins.iter().all(|margin| margin.is_finite() && *margin >= 0.0) {
            Ok(())
        } else {
            Err(AdapterError::Invalid("the margins must be four finite numbers, zero or more".into()))
        }
    }
}

/// What a refusal calls the property.
pub const fn describe(property: Property) -> &'static str {
    match property {
        Property::Contents => "comment text",
        Property::Author => "comment author",
        Property::Name => "name",
        Property::Value => "field value",
        Property::Title => "bookmark title",
        Property::Uri => "link URI",
        Property::Prefix => "page-label prefix",
        Property::PageCopy => "page copy",
        Property::Quads => "quadrilaterals",
        Property::Strokes => "strokes",
        Property::Points => "stroke points",
        Property::StampText => "stamp text",
        Property::Links => "links",
        Property::Ranges => "page-label ranges",
        Property::Depth => "bookmark depth",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_says_what_may_hold_what() {
        assert!(PdfSchema::contains(Kind::Page, Kind::Annotation));
        assert!(PdfSchema::contains(Kind::Page, Kind::Link));
        assert!(PdfSchema::contains(Kind::Document, Kind::Field));
        assert!(PdfSchema::contains(Kind::OutlineItem, Kind::OutlineItem));
        assert!(!PdfSchema::contains(Kind::Annotation, Kind::Field));
        assert!(!PdfSchema::contains(Kind::Page, Kind::Page));
        assert!(PdfSchema::parents(Kind::Document).is_empty());
    }

    #[test]
    fn every_bounded_kind_has_a_parent_and_the_page_copy_is_the_rfc_limit() {
        for bound in PdfSchema::BOUNDS {
            assert!(
                bound.kind == Kind::Document || PdfSchema::contains(Kind::Document, bound.kind) || !PdfSchema::parents(bound.kind).is_empty(),
                "{} has no parent",
                bound.kind.name()
            );
        }
        let copy = PdfSchema::bound(Kind::Page, Property::PageCopy).expect("a page copy is bounded");
        assert_eq!((copy.unit, copy.max), (Unit::Bytes, 160 * 1024));
    }

    #[test]
    fn a_text_over_its_bound_is_refused_and_the_limit_itself_passes() {
        let at_limit = "x".repeat(MAX_COMMENT_TEXT_BYTES);
        assert!(PdfSchema::check_bytes(Kind::Annotation, Property::Contents, &at_limit).is_ok());
        let over = "x".repeat(MAX_COMMENT_TEXT_BYTES + 1);
        assert!(matches!(
            PdfSchema::check_bytes(Kind::Annotation, Property::Contents, &over),
            Err(AdapterError::OverBound { max, .. }) if max == MAX_COMMENT_TEXT_BYTES
        ));
        PdfSchema::check_count(Kind::Annotation, Property::Quads, MAX_QUADS).expect("the limit passes");
        assert!(PdfSchema::check_count(Kind::Annotation, Property::Quads, MAX_QUADS + 1).is_err());
    }

    #[test]
    fn a_page_outside_annex_c_or_a_box_smaller_than_a_point_is_refused() {
        PdfSchema::check_page_size(MAX_PAGE_PT, MAX_PAGE_PT).expect("the limit passes");
        assert!(PdfSchema::check_page_size(MAX_PAGE_PT + 1.0, 300.0).is_err());
        assert!(PdfSchema::check_page_size(0.0, 300.0).is_err());
        assert!(PdfSchema::check_page_size(f64::NAN, 300.0).is_err());

        PdfSchema::check_box_rect([0.0, 0.0, 200.0, 300.0]).expect("a page-sized box passes");
        assert!(PdfSchema::check_box_rect([10.0, 10.0, 10.5, 300.0]).is_err(), "a box narrower than a point is refused");
        assert!(PdfSchema::check_box_rect([0.0, 0.0, f64::INFINITY, 300.0]).is_err());

        PdfSchema::check_margins([0.0, 10.0, 20.0, 30.0]).expect("zero and positive margins pass");
        assert!(PdfSchema::check_margins([-1.0, 0.0, 0.0, 0.0]).is_err());
        assert!(PdfSchema::check_margins([0.0, f64::NAN, 0.0, 0.0]).is_err());
    }
}
