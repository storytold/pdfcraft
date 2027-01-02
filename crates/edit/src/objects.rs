//! Mixed-object inventory and atomic translation in Edit a PDF. Source indexes are resolved
//! together before mutation. Added content appears once, not again as a paragraph/image.

use std::collections::{BTreeMap, BTreeSet};

use pdfcraft_content::{Matrix, Op, Pieces};
use pdfcraft_cos::{DecodeBudget, Dict, Document, Object};

use crate::text::ContentStream;
use crate::{Content, EditError};

mod clip;
pub use clip::{CopiedObjects, copy_objects, copy_objects_with_layers, paste_objects, paste_objects_with_layers};

/// Everything a page can list can be selected and moved together: a move reads the page a fixed
/// number of times, whatever the number of objects.
pub const MAX_MOVE_OBJECTS: usize = MAX_PAGE_OBJECTS;
const MAX_PAGE_OBJECTS: usize = 10_000;
const MAX_COORDINATE: f64 = 1e9;
const MAX_CONTENT_BYTES: usize = 128 * 1024 * 1024;

/// The source inventory of an editable item. Indexes are zero-based within that inventory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ObjectKind {
    Added,
    Text,
    Image,
    Graphic,
}

impl ObjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Text => "text",
            Self::Image => "image",
            Self::Graphic => "graphic",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectTarget {
    pub kind: ObjectKind,
    pub index: usize,
}

/// An item recognised by Edit a PDF. Geometry is in the page's user space; a Form is one
/// grouped artwork item. Its nested content is kept intact, not selected again separately.
#[derive(Clone, Debug, PartialEq)]
pub struct EditableObject {
    pub target: ObjectTarget,
    pub rect: [f64; 4],
    pub content_type: &'static str,
    pub text: Option<String>,
    /// The painted boxes of the individual paths grouped in a graphic; empty for other objects.
    pub members: Vec<[f64; 4]>,
    /// The visible boxes of those members, limited by their clips and the page crop.
    pub visible_members: Vec<[f64; 4]>,
    /// The resize-fit boxes of a graphic: members limited by clips that move with it.
    pub resize_rects: Vec<[f64; 4]>,
}

fn valid_rect(rect: [f64; 4]) -> bool {
    rect.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) && rect[2] > rect[0] && rect[3] > rect[1]
}

pub fn editable_objects(doc: &Document, page: usize) -> Result<Vec<EditableObject>, EditError> {
    object_inventory(doc, page).map(|inventory| inventory.objects)
}

/// How many pasted graphics did not become visible, selectable objects on the destination page.
/// A pasted graphic is found by the new or changed graphics it produces after `before`, so valid
/// grouping of several pasted graphics does not count as a loss and bounding-box overlap alone
/// does not hide one clipped away or classified as page background.
pub struct PastedGraphicsLoss {
    /// Pasted graphics whose moved rectangle lies wholly outside the destination crop.
    pub placement: usize,
    /// Pasted graphics that are not selectable on the destination page: outside the crop, or
    /// classified as page background instead of listed.
    pub selection: usize,
    /// Pasted graphics whose visible members did not all match listed graphics. Kept apart from
    /// the per-graphic `selection` count so one graphic is not counted twice.
    pub member_loss: usize,
}

/// Pasted graphics whose moved rectangle lies wholly outside the destination crop.
pub fn pasted_graphics_placement_loss(graphics: &[[f64; 4]], offset: [f64; 2], crop: Option<[f64; 4]>) -> usize {
    graphics
        .iter()
        .filter(|r| {
            let moved = [r[0] + offset[0], r[1] + offset[1], r[2] + offset[0], r[3] + offset[1]];
            let visible = match crop {
                Some(crop) => [moved[0].max(crop[0]), moved[1].max(crop[1]), moved[2].min(crop[2]), moved[3].min(crop[3])],
                None => moved,
            };
            visible[2] <= visible[0] || visible[3] <= visible[1]
        })
        .count()
}

pub fn pasted_graphics_loss(
    before: &[EditableObject],
    after: &[EditableObject],
    graphics: &[[f64; 4]],
    offset: [f64; 2],
    crop: Option<[f64; 4]>,
) -> PastedGraphicsLoss {
    let approx = |a: [f64; 4], b: [f64; 4]| (0..4).all(|i| (a[i] - b[i]).abs() <= 1e-6);
    let old: Vec<[f64; 4]> = before.iter().filter(|o| o.target.kind == ObjectKind::Graphic).map(|o| o.rect).collect();
    let mut old_used = vec![false; old.len()];
    let mut cursor = 0usize;
    let mut old_left = old.len();
    let mut fresh = Vec::new();
    for rect in after.iter().filter(|o| o.target.kind == ObjectKind::Graphic).map(|o| o.rect) {
        if old_left == 0 {
            fresh.push((rect, false));
            continue;
        }
        if cursor < old.len() && !old_used[cursor] && approx(old[cursor], rect) {
            old_used[cursor] = true;
            old_left -= 1;
            while cursor < old.len() && old_used[cursor] {
                cursor += 1;
            }
            continue;
        }
        if let Some(pos) = old.iter().enumerate().position(|(i, r)| !old_used[i] && approx(*r, rect)) {
            old_used[pos] = true;
            old_left -= 1;
            if pos == cursor {
                while cursor < old.len() && old_used[cursor] {
                    cursor += 1;
                }
            }
        } else {
            fresh.push((rect, false));
        }
    }
    let mut loss = PastedGraphicsLoss { placement: 0, selection: 0, member_loss: 0 };
    let mut placed: Vec<Option<[f64; 4]>> = Vec::with_capacity(graphics.len());
    for r in graphics {
        let moved = [r[0] + offset[0], r[1] + offset[1], r[2] + offset[0], r[3] + offset[1]];
        let visible = match crop {
            Some(crop) => [moved[0].max(crop[0]), moved[1].max(crop[1]), moved[2].min(crop[2]), moved[3].min(crop[3])],
            None => moved,
        };
        if visible[2] <= visible[0] || visible[3] <= visible[1] {
            loss.placement += 1;
            loss.selection += 1;
            placed.push(None);
        } else {
            placed.push(Some(visible));
        }
    }
    // A listed graphic represents a pasted rectangle only when it is that rectangle, or when the
    // paste merged several pasted rectangles into exactly their union. Plain overlap does not
    // make a background rectangle selectable through another graphic.
    let mut matched = vec![false; placed.len()];
    for (rect, used) in &mut fresh {
        if let Some(i) = placed.iter().enumerate().find_map(|(i, visible)| (!matched[i] && visible.is_some_and(|v| approx(*rect, v))).then_some(i)) {
            matched[i] = true;
            *used = true;
        }
    }
    for (rect, used) in &mut fresh {
        if *used {
            continue;
        }
        let inside: Vec<usize> = placed
            .iter()
            .enumerate()
            .filter_map(|(i, visible)| {
                (!matched[i]
                    && visible.is_some_and(|v| v[0] >= rect[0] - 1e-6 && v[1] >= rect[1] - 1e-6 && v[2] <= rect[2] + 1e-6 && v[3] <= rect[3] + 1e-6))
                .then_some(i)
            })
            .collect();
        if inside.is_empty() {
            continue;
        }
        let union = inside.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |mut u, &i| {
            let v = placed[i].unwrap_or(*rect);
            u[0] = u[0].min(v[0]);
            u[1] = u[1].min(v[1]);
            u[2] = u[2].max(v[2]);
            u[3] = u[3].max(v[3]);
            u
        });
        if approx(union, *rect) {
            for i in inside {
                matched[i] = true;
            }
            *used = true;
        }
    }
    // Several listed pieces that together cover one placed rectangle are that rectangle.
    for (i, visible) in placed.iter().enumerate() {
        let Some(v) = visible else { continue };
        if matched[i] {
            continue;
        }
        let inside: Vec<usize> = (0..fresh.len())
            .filter(|&j| {
                let (r, used) = fresh[j];
                !used && r[0] >= v[0] - 1e-6 && r[1] >= v[1] - 1e-6 && r[2] <= v[2] + 1e-6 && r[3] <= v[3] + 1e-6
            })
            .collect();
        if inside.is_empty() {
            continue;
        }
        let union = inside.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |mut u, &j| {
            let r = fresh[j].0;
            u[0] = u[0].min(r[0]);
            u[1] = u[1].min(r[1]);
            u[2] = u[2].max(r[2]);
            u[3] = u[3].max(r[3]);
            u
        });
        if approx(union, *v) {
            matched[i] = true;
            for j in inside {
                fresh[j].1 = true;
            }
        }
    }
    loss.selection += placed.iter().enumerate().filter(|(i, visible)| visible.is_some() && !matched[*i]).count();
    loss
}

/// Whether two boxes are the same up to rounding.
fn rects_close(a: [f64; 4], b: [f64; 4]) -> bool {
    (0..4).all(|i| (a[i] - b[i]).abs() <= 1e-6)
}

/// The smallest box holding all of `rects`.
fn union_of(rects: impl IntoIterator<Item = [f64; 4]>) -> [f64; 4] {
    rects.into_iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |mut u, r| {
        u[0] = u[0].min(r[0]);
        u[1] = u[1].min(r[1]);
        u[2] = u[2].max(r[2]);
        u[3] = u[3].max(r[3]);
        u
    })
}

/// The boxes of a graphic's members: its own box when it lists none, the visible ones when they
/// are all known.
fn graphic_members(object: &EditableObject) -> Vec<[f64; 4]> {
    if object.members.is_empty() {
        vec![object.rect]
    } else if object.visible_members.len() == object.members.len() {
        object.visible_members.clone()
    } else {
        object.members.clone()
    }
}

/// Move the box `r` by `offset` and clip it to `crop`.
fn visible_rect(r: [f64; 4], offset: [f64; 2], crop: Option<[f64; 4]>) -> [f64; 4] {
    let moved = [r[0] + offset[0], r[1] + offset[1], r[2] + offset[0], r[3] + offset[1]];
    match crop {
        Some(crop) => [moved[0].max(crop[0]), moved[1].max(crop[1]), moved[2].min(crop[2]), moved[3].min(crop[3])],
        None => moved,
    }
}

/// Step `cursor` past the entries of `used` that are taken.
fn skip_used(used: &[bool], cursor: &mut usize) {
    while *cursor < used.len() && used[*cursor] {
        *cursor += 1;
    }
}

/// A graphic that is new on the destination page.
struct FreshGraphic {
    rect: [f64; 4],
    members: Vec<[f64; 4]>,
    used: bool,
}

/// The graphics of `after` that `before` did not list.
fn fresh_graphics(before: &[EditableObject], after: &[EditableObject], crop: Option<[f64; 4]>) -> Vec<FreshGraphic> {
    let old: Vec<[f64; 4]> = before.iter().filter(|o| o.target.kind == ObjectKind::Graphic).map(|o| o.rect).collect();
    let mut old_used = vec![false; old.len()];
    let mut cursor = 0usize;
    let mut old_left = old.len();
    let mut fresh: Vec<FreshGraphic> = Vec::new();
    for object in after.iter().filter(|o| o.target.kind == ObjectKind::Graphic) {
        let rect = object.rect;
        // The destination scanner reports each member where it lies before the page crop;
        // expected members are clipped to the destination crop, so clip destination members too.
        let members: Vec<[f64; 4]> = graphic_members(object)
            .into_iter()
            .map(|m| match crop {
                Some(crop) => [m[0].max(crop[0]), m[1].max(crop[1]), m[2].min(crop[2]), m[3].min(crop[3])],
                None => m,
            })
            .filter(|m| m[2] > m[0] && m[3] > m[1])
            .collect();
        if old_left == 0 {
            fresh.push(FreshGraphic { rect, members, used: false });
            continue;
        }
        if cursor < old.len() && !old_used[cursor] && rects_close(old[cursor], rect) {
            old_used[cursor] = true;
            old_left -= 1;
            skip_used(&old_used, &mut cursor);
            continue;
        }
        if let Some(pos) = old.iter().enumerate().position(|(i, r)| !old_used[i] && rects_close(*r, rect)) {
            old_used[pos] = true;
            old_left -= 1;
            if pos == cursor {
                skip_used(&old_used, &mut cursor);
            }
        } else {
            fresh.push(FreshGraphic { rect, members, used: false });
        }
    }
    fresh
}

/// A copied graphic as it should appear on the destination page.
struct PlacedGraphic {
    visible: [f64; 4],
    members: Vec<[f64; 4]>,
}

/// A copied graphic's members as they appear on the destination page.
struct PlacedMembers {
    members: Vec<[f64; 4]>,
    /// A member lies wholly outside the source page's crop.
    source_missing: bool,
    /// A member lies wholly outside the destination's crop.
    off_crop: bool,
}

/// Where the members of the copied `object` appear on the destination page.
fn placed_members(object: &EditableObject, offset: [f64; 2], crop: Option<[f64; 4]>, source_crop: [f64; 4]) -> PlacedMembers {
    let source_members = graphic_members(object);
    let mut placed = PlacedMembers { members: Vec::with_capacity(source_members.len()), source_missing: false, off_crop: false };
    for member in source_members {
        // The source page clips the copied artwork to its crop box before it is pasted; a
        // member wholly hidden there is lost, and a partly visible one keeps its clipped box.
        let source = [member[0].max(source_crop[0]), member[1].max(source_crop[1]), member[2].min(source_crop[2]), member[3].min(source_crop[3])];
        if source[2] <= source[0] || source[3] <= source[1] {
            placed.source_missing = true;
            break;
        }
        let m = visible_rect(source, offset, crop);
        if m[2] <= m[0] || m[3] <= m[1] {
            placed.off_crop = true;
            continue;
        }
        placed.members.push(m);
    }
    placed
}

/// Where each copied graphic should appear on the destination page (`None` when it can't), and
/// whether its loss is already counted. Adds the placement and selection losses found on the way.
fn place_copies(
    copied: &[EditableObject],
    offset: [f64; 2],
    crop: Option<[f64; 4]>,
    source_crop: [f64; 4],
    loss: &mut PastedGraphicsLoss,
) -> (Vec<Option<PlacedGraphic>>, Vec<bool>) {
    let mut placed: Vec<Option<PlacedGraphic>> = Vec::new();
    let mut counted = Vec::new();
    for object in copied.iter().filter(|o| o.target.kind == ObjectKind::Graphic) {
        let visible = visible_rect(object.rect, offset, crop);
        if visible[2] <= visible[0] || visible[3] <= visible[1] {
            loss.placement += 1;
            loss.selection += 1;
            placed.push(None);
            counted.push(true);
            continue;
        }
        let PlacedMembers { members, source_missing, off_crop } = placed_members(object, offset, crop, source_crop);
        if source_missing {
            loss.selection += 1;
            placed.push(None);
            counted.push(true);
        } else if off_crop {
            // Missing members outside the destination crop are placement-only loss only when the
            // remaining visible members stay selectable; unmatched visible members mark a member
            // validation failure so the paste gate refuses them without counting the graphic twice.
            loss.placement += 1;
            loss.selection += 1;
            counted.push(true);
            if members.is_empty() {
                placed.push(None);
            } else {
                placed.push(Some(PlacedGraphic { visible: union_of(members.iter().copied()), members }));
            }
        } else {
            placed.push(Some(PlacedGraphic { visible, members }));
            counted.push(false);
        }
    }
    (placed, counted)
}

/// Whether the members `dest` are those of `source`, in some order.
fn members_match(source: &[[f64; 4]], dest: &[[f64; 4]]) -> bool {
    if source.len() != dest.len() {
        return false;
    }
    let mut used = vec![false; dest.len()];
    let mut cursor = 0usize;
    for m in source {
        let found = dest
            .iter()
            .enumerate()
            .skip(cursor)
            .position(|(j, d)| !used[j] && rects_close(*m, *d))
            .map(|offset| cursor + offset)
            .or_else(|| dest.iter().enumerate().position(|(j, d)| !used[j] && rects_close(*m, *d)));
        let Some(j) = found else { return false };
        used[j] = true;
        if j >= cursor {
            cursor = j + 1;
        }
        skip_used(&used, &mut cursor);
    }
    true
}

/// Match each placed graphic with the new graphic of the same box and members.
fn match_whole_graphics(placed: &[Option<PlacedGraphic>], fresh: &mut [FreshGraphic], matched: &mut [bool]) {
    for graphic in fresh.iter_mut().filter(|f| !f.used) {
        let candidate = placed.iter().enumerate().find_map(|(i, p)| {
            (!matched[i] && p.as_ref().is_some_and(|p| rects_close(graphic.rect, p.visible) && members_match(&p.members, &graphic.members)))
                .then_some(i)
        });
        if let Some(i) = candidate {
            matched[i] = true;
            graphic.used = true;
        }
    }
}

/// The unused new graphics lying inside `member` when together they cover it, as their indexes.
fn pieces_covering(member: [f64; 4], fresh: &[FreshGraphic], used_here: &[bool]) -> Option<Vec<usize>> {
    let area = |r: [f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
    let inside: Vec<usize> = (0..fresh.len())
        .filter(|&j| {
            let r = fresh[j].rect;
            !fresh[j].used
                && !used_here[j]
                && r[0] >= member[0] - 1e-6
                && r[1] >= member[1] - 1e-6
                && r[2] <= member[2] + 1e-6
                && r[3] <= member[3] + 1e-6
        })
        .collect();
    let union = union_of(inside.iter().map(|&j| fresh[j].rect));
    let covered = inside.iter().map(|&j| area(fresh[j].rect)).sum::<f64>();
    if inside.is_empty() || !rects_close(union, member) || (covered - area(member)).abs() > 1e-6 * area(member).max(1.0) {
        None
    } else {
        Some(inside)
    }
}

/// The new graphics that together make up all of `members`, as a flag per new graphic.
fn graphics_covering_members(members: &[[f64; 4]], fresh: &[FreshGraphic]) -> Option<Vec<bool>> {
    let mut used_here = vec![false; fresh.len()];
    let mut pending = vec![false; members.len()];
    for (mi, member) in members.iter().enumerate() {
        if let Some(j) = (0..fresh.len()).find(|&j| !fresh[j].used && !used_here[j] && rects_close(fresh[j].rect, *member)) {
            used_here[j] = true;
        } else {
            pending[mi] = true;
        }
    }
    for (mi, member) in members.iter().enumerate() {
        if !pending[mi] {
            continue;
        }
        match pieces_covering(*member, fresh, &used_here) {
            Some(inside) => {
                for j in inside {
                    used_here[j] = true;
                }
                pending[mi] = false;
            }
            None => pending[mi] = true,
        }
    }
    pending.iter().all(|p| !p).then_some(used_here)
}

/// Match each placed graphic that is still unmatched with new graphics that cover its members.
fn match_covered_members(placed: &[Option<PlacedGraphic>], fresh: &mut [FreshGraphic], matched: &mut [bool]) {
    for (i, p) in placed.iter().enumerate() {
        if matched[i] {
            continue;
        }
        let Some(p) = p else { continue };
        if let Some(used_here) = graphics_covering_members(&p.members, fresh) {
            matched[i] = true;
            for (graphic, used) in fresh.iter_mut().zip(used_here) {
                if used {
                    graphic.used = true;
                }
            }
        }
    }
}

/// Graphical objects pasted from `copied`, checked member by member: each painted path must
/// remain represented on the destination page, so a surviving bounding union cannot hide a
/// member that the destination scanner dropped as page background.
pub fn pasted_graphics_loss_objects(
    before: &[EditableObject],
    after: &[EditableObject],
    copied: &[EditableObject],
    offset: [f64; 2],
    crop: Option<[f64; 4]>,
    source_crop: [f64; 4],
) -> PastedGraphicsLoss {
    let mut fresh = fresh_graphics(before, after, crop);
    let mut loss = PastedGraphicsLoss { placement: 0, selection: 0, member_loss: 0 };
    let (placed, counted) = place_copies(copied, offset, crop, source_crop, &mut loss);
    let mut matched = vec![false; placed.len()];
    match_whole_graphics(&placed, &mut fresh, &mut matched);
    match_covered_members(&placed, &mut fresh, &mut matched);
    for (i, p) in placed.iter().enumerate() {
        if p.is_none() || matched[i] {
            continue;
        }
        if !counted[i] {
            loss.selection += 1;
        }
        loss.member_loss += 1;
    }
    loss
}

/// How many pasted graphics are not selectable on the destination page.
pub fn pasted_graphics_lost(
    before: &[EditableObject],
    after: &[EditableObject],
    graphics: &[[f64; 4]],
    offset: [f64; 2],
    crop: Option<[f64; 4]>,
) -> usize {
    pasted_graphics_loss(before, after, graphics, offset, crop).selection
}

/// [`editable_objects`] with viewer layer visibility overrides for vector graphics.
pub fn editable_objects_with_layers(doc: &Document, page: usize, layers: &[(pdfcraft_cos::ObjRef, bool)]) -> Result<Vec<EditableObject>, EditError> {
    object_inventory_with_layers(doc, page, layers).map(|inventory| inventory.objects)
}

/// What [`object_inventory`] lists on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectInventory {
    pub objects: Vec<EditableObject>,
    /// The page's vector graphics are not listed: reading them failed, or there were more than
    /// the inventory takes. Its text and images are still listed and selectable.
    pub graphics_omitted: bool,
}

/// [`editable_objects`], and whether the page's vector graphics had to be left out.
pub fn object_inventory(doc: &Document, page: usize) -> Result<ObjectInventory, EditError> {
    object_inventory_with_layers(doc, page, &[])
}

/// [`object_inventory`] with viewer layer visibility overrides for the vector graphic listing.
pub fn object_inventory_with_layers(doc: &Document, page: usize, layers: &[(pdfcraft_cos::ObjRef, bool)]) -> Result<ObjectInventory, EditError> {
    checked_streams(doc, page)?;
    let added: Vec<_> = crate::list_added(doc).into_iter().filter(|a| a.page == page).collect();
    if added.len() > MAX_PAGE_OBJECTS {
        return Err(EditError::Invalid("this page has too many objects to select together".into()));
    }
    let geometry = added_geometry(doc, page)?.1;
    let excluded = added.iter().map(|a| a.obj).collect();
    let mut objects = Vec::new();
    for (index, a) in added.into_iter().enumerate() {
        let (content_type, text) = match &a.content {
            Content::Text(t) => ("text", Some(t.text.clone())),
            Content::Image(_) => ("image", None),
        };
        objects.push(EditableObject {
            target: ObjectTarget { kind: ObjectKind::Added, index },
            rect: geometry.get(index).ok_or_else(|| EditError::Invalid("an added item has no placement".into()))?.rect,
            content_type,
            text,
            members: Vec::new(),
            visible_members: Vec::new(),
            resize_rects: Vec::new(),
        });
    }
    for (index, b) in crate::text::selectable_blocks(doc, page, &excluded)? {
        objects.push(EditableObject {
            target: ObjectTarget { kind: ObjectKind::Text, index },
            rect: b.rect,
            content_type: "text",
            text: Some(b.text),
            members: Vec::new(),
            visible_members: Vec::new(),
            resize_rects: Vec::new(),
        });
    }
    for (index, image) in crate::images::selectable_images(doc, page, &excluded)? {
        // `selectable_images` already leaves out the fully clipped ones.
        let Some(rect) = image.visible_rect else { continue };
        objects.push(EditableObject {
            target: ObjectTarget { kind: ObjectKind::Image, index },
            rect,
            content_type: if image.is_form { "form" } else { "image" },
            text: None,
            members: Vec::new(),
            visible_members: Vec::new(),
            resize_rects: Vec::new(),
        });
    }
    if objects.len() > MAX_PAGE_OBJECTS {
        return Err(EditError::Invalid("this page has too many objects to select together".into()));
    }
    // Artwork that can't be read, or that is more than the inventory takes, must not take the
    // page's text and images with it.
    let mut graphics_omitted = false;
    match crate::graphics::page_graphics_with_layers(doc, page, layers) {
        Ok(graphics) if objects.len().saturating_add(graphics.len()) <= MAX_PAGE_OBJECTS => {
            // One unlistable graphic must not take the page's text and images with it: leave the
            // graphics out (and say so) while keeping the rest.
            if graphics.iter().all(|g| valid_rect(g.rect)) {
                for (index, graphic) in graphics.into_iter().enumerate() {
                    objects.push(EditableObject {
                        target: ObjectTarget { kind: ObjectKind::Graphic, index },
                        rect: graphic.rect,
                        content_type: "graphic",
                        text: None,
                        members: graphic.member_rects(),
                        visible_members: graphic.visible_member_rects(),
                        resize_rects: graphic.resize_rects(),
                    });
                }
            } else {
                graphics_omitted = true;
            }
        }
        _ => graphics_omitted = true,
    }
    if objects.iter().any(|o| !valid_rect(o.rect)) {
        return Err(EditError::Invalid("an object has invalid geometry".into()));
    }
    Ok(ObjectInventory { objects, graphics_omitted })
}

/// Move selected mixed objects by a user-space vector as one atomic operation. All targets
/// refer to the original inventories. A refusal leaves the graph, including overlay, untouched.
/// Returns each moved graphic index with its verified new index (None when it is no longer listed).
pub fn move_objects(doc: &mut Document, page: usize, targets: &[ObjectTarget], offset: [f64; 2]) -> Result<Vec<(usize, Option<usize>)>, EditError> {
    move_objects_with_layers(doc, page, targets, offset, &[])
}

/// [`move_objects`] resolving targets and graphics with the same layer visibility as the listing.
pub fn move_objects_with_layers(
    doc: &mut Document,
    page: usize,
    targets: &[ObjectTarget],
    offset: [f64; 2],
    layers: &[(pdfcraft_cos::ObjRef, bool)],
) -> Result<Vec<(usize, Option<usize>)>, EditError> {
    if targets.is_empty() || targets.len() > MAX_MOVE_OBJECTS {
        return Err(EditError::Invalid("select between 1 and 10000 objects to move".into()));
    }
    if !offset.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) || offset == [0.0, 0.0] {
        return Err(EditError::Invalid("the move must be finite and non-zero".into()));
    }
    let before = object_inventory_with_layers(doc, page, layers)?;
    let graphics_listed = !before.graphics_omitted;
    let inventory: BTreeMap<_, _> = before.objects.into_iter().map(|o| (o.target, o)).collect();
    let mut unique = BTreeSet::new();
    for target in targets {
        if !unique.insert(*target) {
            return Err(EditError::Invalid("an object was selected more than once".into()));
        }
        let object =
            inventory.get(target).ok_or_else(|| EditError::Invalid("a selected object no longer exists; select the objects again".into()))?;
        let r = object.rect;
        if !valid_rect([r[0] + offset[0], r[1] + offset[1], r[2] + offset[0], r[3] + offset[1]]) {
            return Err(EditError::Invalid("the object move is too large".into()));
        }
    }
    let indexes = |kind| targets.iter().filter(|t| t.kind == kind).map(|t| t.index).collect::<Vec<_>>();
    let graphic_indexes = indexes(ObjectKind::Graphic);
    let old_graphics =
        if graphics_listed && !graphic_indexes.is_empty() { Some(crate::graphics::page_graphics_with_layers(doc, page, layers)?) } else { None };
    let mut work = doc.clone();
    crate::text::translate_blocks(&mut work, page, &indexes(ObjectKind::Text), offset)?;
    crate::images::translate_images(&mut work, page, &indexes(ObjectKind::Image), offset)?;
    translate_added(&mut work, page, &indexes(ObjectKind::Added), offset)?;
    crate::graphics::translate_graphics_with_layers(&mut work, page, &graphic_indexes, offset, layers)?;
    // Placement operators add to size/depth/work budgets, and moving paragraphs can change
    // their grouping. Keep the resulting inventory usable; refuse before swapping otherwise.
    let after = object_inventory_with_layers(&work, page, layers)?;
    // The graphics were listed and the move would leave them out: they could no longer be selected.
    if graphics_listed && after.graphics_omitted {
        return Err(EditError::Invalid("after this move the page's graphics could no longer be listed as objects".into()));
    }
    let moved_graphics = if let Some(old) = old_graphics {
        let new = crate::graphics::page_graphics_with_layers(&work, page, layers)?;
        map_moved_graphics(&old, &new, &graphic_indexes, offset)
    } else {
        graphic_indexes.iter().map(|index| (*index, None)).collect()
    };
    *doc = work;
    Ok(moved_graphics)
}

/// Verify each moved graphic against the new inventory, preserving drawing order. A graphic that
/// no longer matches any listed drawing (hidden, split or merged) maps to None.
fn map_moved_graphics(
    old: &[crate::graphics::PageGraphic],
    new: &[crate::graphics::PageGraphic],
    moved: &[usize],
    offset: [f64; 2],
) -> Vec<(usize, Option<usize>)> {
    let moved: BTreeSet<usize> = moved.iter().copied().collect();
    let (n, m) = (old.len(), new.len());
    // Moving repaints nothing, so when the inventory keeps the same drawings in the same order
    // positional identity verifies every match in linear time even on very large pages.
    if n == m
        && (0..n).all(|i| {
            let shift = if moved.contains(&i) { offset } else { [0.0, 0.0] };
            new[i].matches_move_of(&old[i], shift)
        })
    {
        return moved.into_iter().map(|index| (index, (index < n).then_some(index))).collect();
    }
    // Bound the alignment table: on very large inventories an unverifiable selection is cleared
    // rather than allocating a quadratic table; the post-move inventory is still checked above.
    const MAX_ALIGNMENT_CELLS: usize = 1_000_000;
    if n.saturating_add(1).saturating_mul(m.saturating_add(1)) > MAX_ALIGNMENT_CELLS {
        return moved.into_iter().map(|index| (index, None)).collect();
    }
    let mut best = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let shift = if moved.contains(&i) { offset } else { [0.0, 0.0] };
            let mut value = best[i + 1][j].max(best[i][j + 1]);
            if new[j].matches_move_of(&old[i], shift) {
                value = value.max(1 + best[i + 1][j + 1]);
            }
            best[i][j] = value;
        }
    }
    let mut mapped = vec![None; n];
    // A survivor that tied once cannot be told apart from its twin: it stays unclaimable, so a
    // later candidate does not take it over and select an unrelated graphic.
    let mut ambiguous = vec![false; m];
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        let shift = if moved.contains(&i) { offset } else { [0.0, 0.0] };
        let matched = 1 + best[i + 1][j + 1];
        let fits = new[j].matches_move_of(&old[i], shift);
        // A match that ties with skipping either side is ambiguous: a similar unmoved graphic
        // must not be selected in place of a moved one that left the page.
        if fits && !ambiguous[j] && best[i][j] == matched && matched > best[i + 1][j] && matched > best[i][j + 1] {
            mapped[i] = Some(j);
            i += 1;
            j += 1;
        } else {
            if fits && best[i][j] == matched {
                ambiguous[j] = true;
            }
            if best[i + 1][j] >= best[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    moved.into_iter().map(|index| (index, mapped.get(index).copied().flatten())).collect()
}

struct AddedGeometry {
    rect: [f64; 4],
    local_rect: [f64; 4],
    origin: Matrix,
    outside: Matrix,
    current: Matrix,
    stream: usize,
    op: usize,
    params: Dict,
}

/// An added item's metadata is in the coordinate space it was written in, which can differ
/// from today's page rotation/crop/UserUnit. Read its original placement, including graphics
/// state from preceding streams. MoveOrigin retains that basis after a byte-preserving move.
fn added_geometry(doc: &Document, page: usize) -> Result<(Pieces, Vec<AddedGeometry>), EditError> {
    let added: Vec<_> = crate::list_added(doc).into_iter().filter(|a| a.page == page).collect();
    if added.is_empty() {
        return Ok((Pieces::default(), Vec::new()));
    }
    let streams = checked_streams(doc, page)?;
    let pieces = crate::text::joined(&streams);
    let ops = pieces.parse().ops;
    let owned: BTreeSet<_> = added.iter().map(|a| a.obj).collect();
    let mut geometry = BTreeMap::new();
    let mut first = BTreeMap::new();
    let mut matrix = Matrix::IDENTITY;
    let mut stack = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let (stream, end) = pieces.pieces_of(op);
        let object = streams.get(stream).and_then(|s| s.entry.as_ref());
        if object.is_some_and(|r| owned.contains(&r)) {
            if let std::collections::btree_map::Entry::Vacant(entry) = first.entry(stream) {
                if stream != end || !op.is("q") {
                    return Err(EditError::Invalid("an added item has an unsupported placement".into()));
                }
                entry.insert((index, matrix));
            } else if first.get(&stream).is_some_and(|(i, _)| i.checked_add(1) == Some(index)) {
                if stream != end || !op.is("cm") {
                    return Err(EditError::Invalid("an added item has an unsupported placement".into()));
                }
                let current = op.nums::<6>().map(Matrix).ok_or_else(|| EditError::Invalid("an added item has invalid geometry".into()))?;
                let outside = first.get(&stream).map_or(Matrix::IDENTITY, |(_, m)| *m);
                let params = object
                    .and_then(|r| doc.get(r).as_dict().and_then(|d| d.get(b"PCAdded")).map(|p| doc.resolve(p)))
                    .and_then(|p| p.as_dict().cloned())
                    .ok_or_else(|| EditError::Invalid("an added item has no parameters".into()))?;
                let origin = match params.get(b"MoveOrigin") {
                    None => current,
                    Some(o) => doc
                        .resolve(o)
                        .as_array()
                        .and_then(|a| Matrix::from_operands(a))
                        .ok_or_else(|| EditError::Invalid("an added item has invalid geometry".into()))?,
                };
                let raw = params
                    .get(b"Rect")
                    .map(|r| doc.resolve(r))
                    .and_then(|r| r.as_array().cloned())
                    .ok_or_else(|| EditError::Invalid("an added item has no rectangle".into()))?;
                let local_rect = raw
                    .iter()
                    .map(Object::as_f64)
                    .collect::<Option<Vec<_>>>()
                    .and_then(|r| <[f64; 4]>::try_from(r).ok())
                    .ok_or_else(|| EditError::Invalid("an added item has invalid geometry".into()))?;
                if !current.0.iter().chain(origin.0.iter()).chain(outside.0.iter()).all(|v| v.is_finite() && v.abs() <= 1e12)
                    || !valid_rect(local_rect)
                {
                    return Err(EditError::Invalid("an added item has invalid geometry".into()));
                }
                geometry.insert(
                    stream,
                    AddedGeometry { rect: origin.then(&outside).bbox(local_rect), local_rect, origin, outside, current, stream, op: index, params },
                );
            }
        }
        match op.op.as_slice() {
            b"q" => {
                if stack.len() >= 1024 {
                    return Err(EditError::Invalid("the page graphics state is nested too deeply".into()));
                }
                stack.push(matrix);
            }
            b"Q" => matrix = stack.pop().unwrap_or(matrix),
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    matrix = Matrix(m).then(&matrix);
                }
            }
            _ => {}
        }
    }
    let geometry: Vec<_> = geometry.into_values().collect();
    if geometry.len() != added.len() {
        return Err(EditError::Invalid("an added item has no placement".into()));
    }
    Ok((pieces, geometry))
}

fn translate_added(doc: &mut Document, page: usize, indexes: &[usize], offset: [f64; 2]) -> Result<(), EditError> {
    if indexes.is_empty() {
        return Ok(());
    }
    let p = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?;
    let streams = checked_streams(doc, page)?;
    let (pieces, geometry) = added_geometry(doc, page)?;
    let ops = pieces.parse().ops;
    let mut replacements = BTreeMap::new();
    let mut parameters = Vec::new();
    let linear = |inverse: Matrix| {
        let [a, b, c, d, _, _] = inverse.0;
        [a * offset[0] + c * offset[1], b * offset[0] + d * offset[1]]
    };
    for index in indexes {
        let g = geometry.get(*index).ok_or_else(|| EditError::Invalid("a selected added item no longer exists".into()))?;
        let delta = linear(g.origin.then(&g.outside).invert().ok_or_else(|| EditError::Invalid("an added item has no area".into()))?);
        let outer_delta = linear(g.outside.invert().ok_or_else(|| EditError::Invalid("an added item has no area".into()))?);
        let current = g.current.then(&Matrix([1.0, 0.0, 0.0, 1.0, outer_delta[0], outer_delta[1]]));
        let r = g.local_rect;
        let rect = [r[0] + delta[0], r[1] + delta[1], r[2] + delta[0], r[3] + delta[1]];
        if !valid_rect(rect) || !current.0.iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
            return Err(EditError::Invalid("the added item move is too large".into()));
        }
        let mut params = g.params.clone();
        params.set(b"MoveOrigin".to_vec(), Object::Array(g.origin.0.map(Object::Real).to_vec()));
        params.set(b"Rect".to_vec(), Object::Array(rect.map(Object::Real).to_vec()));
        parameters.push((g.stream, params));
        replacements.insert(g.op, Op::new("cm", current.0.map(Object::Real).to_vec()));
    }
    // A placement replaces exactly one operator. Keep its existing following separator,
    // rather than adding a blank line every time the item is moved.
    let edits = replacements
        .into_iter()
        .map(|(i, op)| {
            let original = ops.get(i).ok_or_else(|| EditError::Invalid("an added item placement is missing".into()))?;
            let mut bytes = pdfcraft_content::serialize_ops(&[op]);
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
            }
            Ok((original.span.clone(), bytes))
        })
        .collect::<Result<Vec<_>, EditError>>()?;
    let data = pieces.splice(edits);
    let contents = crate::text::rewritten_contents(doc, &streams, data)?;
    let mut refs = match contents {
        Object::Array(a) => a,
        one => vec![one],
    };
    // A moved item's stream is replaced with a new reference by the rewrite. Any replay pair
    // around its old reference must follow it, or later restacking and deletion no longer see the
    // wrappers as owned by the item and leave them behind.
    let old_refs: Vec<Option<pdfcraft_cos::ObjRef>> = streams.iter().map(|s| s.entry.as_ref()).collect();
    let mut wrapper_meta = None;
    for (stream, _) in &parameters {
        let Some(old) = old_refs.get(*stream).copied().flatten() else { continue };
        let Some(new) = refs.get(*stream).and_then(Object::as_ref) else { continue };
        if old == new {
            continue;
        }
        let Some(open) = stream.checked_sub(1) else { continue };
        let Some(close) = stream.checked_add(1).filter(|&j| j < refs.len()) else { continue };
        let has_wrapper = [open, close].into_iter().any(|j| streams.get(j).is_some_and(|s| crate::added::wrapper_owned_by(doc, &s.entry, old)));
        if !has_wrapper {
            continue;
        }
        let meta = wrapper_meta.get_or_insert_with(|| {
            let entry_path_open = crate::restack::entry_path_open(&ops, &pieces, streams.len());
            let meta: Vec<crate::restack::ReplayWrapper> = streams
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    crate::added::replay_wrapper(doc, &s.entry, entry_path_open.get(i).copied().unwrap_or(false))
                        .map(|(owner, occurrence, closing)| (owner, Some(occurrence), !closing, closing))
                })
                .collect();
            meta
        });
        if crate::restack::replay_owner_at(&old_refs, meta, open) != Some(*stream)
            || crate::restack::replay_owner_at(&old_refs, meta, close) != Some(*stream)
        {
            continue;
        }
        for j in [open, close] {
            match refs.get(j).cloned() {
                Some(Object::Ref(id)) => {
                    let copy = doc.add((*doc.get(id)).clone());
                    doc.update_dict(copy, |d| d.set(b"PCOwner".to_vec(), Object::Ref(new)))?;
                    refs[j] = Object::Ref(copy);
                }
                Some(Object::Dict(mut d)) => {
                    d.set(b"PCOwner".to_vec(), Object::Ref(new));
                    refs[j] = Object::Dict(d);
                }
                _ => {}
            }
        }
    }
    let contents = match <[Object; 1]>::try_from(refs) {
        Ok([one]) => one,
        Err(many) => Object::Array(many),
    };
    let refs = match &contents {
        Object::Array(a) => a.clone(),
        one => vec![one.clone()],
    };
    for (stream, params) in parameters {
        let r = refs.get(stream).and_then(Object::as_ref).ok_or_else(|| EditError::Invalid("the added item stream is missing".into()))?;
        doc.update_dict(r, |d| d.set(b"PCAdded".to_vec(), Object::Dict(params)))?;
    }
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// A missing, undecodable or damaged preceding stream can hide graphics state that affects every
/// later item. Refuse group editing rather than inventing an inventory from partial data.
fn checked_streams(doc: &Document, page: usize) -> Result<Vec<ContentStream>, EditError> {
    let p = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?;
    let contents = match p.dict.get(b"Contents") {
        None => Vec::new(),
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => {
                if a.len() > MAX_PAGE_OBJECTS {
                    return Err(EditError::Invalid("this page has too many content streams to select objects together".into()));
                }
                a.clone()
            }
            _ => vec![c.clone()],
        },
    };
    let mut remaining = MAX_CONTENT_BYTES;
    let mut decode = DecodeBudget::new(usize::MAX, 0);
    let mut depth = 0usize;
    let mut operations = 0usize;
    let mut streams = Vec::with_capacity(contents.len());
    for object in contents {
        let resolved = doc.resolve(&object);
        let Object::Stream(stream) = &*resolved else {
            return Err(EditError::Invalid("a page content stream is missing".into()));
        };
        let (bytes, damaged) = decode
            .decode_with_damage(doc, stream, remaining.min(64 * 1024 * 1024))
            .map_err(|_| EditError::Invalid("the page content cannot be decoded within its size limit".into()))?;
        if damaged {
            return Err(EditError::Invalid("a page content stream is damaged partway".into()));
        }
        remaining =
            remaining.checked_sub(bytes.len()).ok_or_else(|| EditError::Invalid("the page content is too large for group selection".into()))?;
        let parsed = pdfcraft_content::parse(&bytes);
        operations = operations.saturating_add(parsed.ops.len());
        if operations > 100_000 {
            return Err(EditError::Invalid("this page has too many content operations for group selection".into()));
        }
        for op in parsed.ops {
            if op.is("q") {
                depth = depth.saturating_add(1);
            } else if op.is("Q") {
                depth = depth.saturating_sub(1);
            }
            if depth > 1024 {
                return Err(EditError::Invalid("the page graphics state is nested too deeply".into()));
            }
        }
        streams.push(ContentStream { entry: object, data: bytes, read: crate::text::Read::Whole });
    }
    Ok(streams)
}
