//! Measurement groups: named sets of measurements that a document remembers.
//!
//! Each measurement annotation keeps its own standard `/Measure` dictionary for other readers.
//! What has no place in the standard (the groups and which measurement is in which) is a private
//! record in the catalog's `/PieceInfo` under [`PIECE`] (ISO 32000-2 §14.5; the key follows the
//! second-class name form of Annex E). Readers need not keep private data, so losing the record
//! loses the grouping, never a value.
//!
//! The `/Private` layout is a shared dimension-record layout, so another tool writing it can read
//! these groups and the reverse: `/Version`, `/Groups [<< /Id /Name /Unit /Scale /Frac … >>]` and
//! `/Dimensions [<< /Id /Group /Annot /Kind <geometry> … >>]`. Keys this module doesn't use are
//! kept as they were, and so are entries for annotations it doesn't treat as measurements.
//! Geometry is written when an entry is created and not refreshed after a move or reshape; the
//! annotation stays the source of truth.
//!
//! A group's scale and number format ([`group_scale`]) are set on its entry; setting them, or
//! moving a measurement into the group, measures its members again with them.
//!
//! Group [`DEFAULT_GROUP`] always exists. A measurement the record does not name is in it. An
//! entry whose annotation is no longer on any page is dropped at the next write. A measurement
//! written inside its page's `/Annots` array, not as its own object, has no reference for the
//! record to name: it is listed in the default group and can't be moved. `/NextGroup` is the next
//! group id to give out, written only when it is past the highest live id plus one (a deleted
//! group's id must not be given again), as the shared layout writes it. Measurements are found by
//! their `/IT`, or an angle's marker, so one [`crate::list`] can't read is still listed in a group.
//!
//! A stored record this build can't read whole (a `/Version` or `/NextGroup` that is not a
//! number, a `/Groups` or `/Dimensions` that is not a list, an item in them it can't read, a
//! `/Group` that is not a group number, or a group id or annotation listed twice) is damaged: it
//! is listed as far as it reads and never rewritten, as a newer one is, so an edit can't drop what
//! it holds. No record yet, or a `/Private` that is not a dictionary, starts a new
//! one at the first edit.
//!
//! One edit adds at most [`MAX_NEW_COORDINATES`] of new geometry. Measurements the edit moves are
//! counted first and refuse the edit past it; measurements the record doesn't list yet are added
//! while they fit and the rest stay unlisted, which is the default group, until a later edit.
use super::group_scale::{self, GroupScale, Member, Remeasured, ScaleEntry, ScaleState};
use super::{MAX_ANNOTATIONS, MAX_LISTED_WORK, MAX_POINTS, MeasureError, Result, claimed_kind, invalid};
use pdfcraft_annot::Meta;
use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// The application key of the record in the catalog's `/PieceInfo`.
pub const PIECE: &[u8] = b"PCft_Measure";
/// The newest record layout this build can rewrite without losing anything. A record with a
/// higher `/Version` is read but never rewritten, so a newer build's settings survive.
pub const MAX_VERSION: i64 = 11;
/// The layout version a record of lines and open paths is written at; a closed area needs
/// [`AREA_VERSION`]. A higher stored version is kept.
const BASE_VERSION: i64 = 3;
const AREA_VERSION: i64 = 5;
/// The group every measurement is in until it is moved.
pub const DEFAULT_GROUP: u32 = 0;
const DEFAULT_NAME: &str = "Default";
pub const MAX_GROUPS: usize = 1024;
pub const MAX_NAME_BYTES: usize = 256;
/// The `/Private` keys this module writes; the others are kept as stored.
const OWN_KEYS: [&[u8]; 4] = [b"Version", b"NextGroup", b"Groups", b"Dimensions"];
/// The coordinates one edit may add to the record for measurements new to it.
pub const MAX_NEW_COORDINATES: usize = 1 << 20;

/// A group as stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Group {
    pub id: u32,
    pub name: String,
}

/// One `/Dimensions` entry: the stored dictionary, kept whole, and the parts this module reads.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    dict: Dict,
    annot: Option<ObjRef>,
    group: u32,
}

/// The record as read.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub groups: Vec<Group>,
    group_dicts: HashMap<u32, Dict>,
    entries: Vec<Entry>,
    /// Index into `entries` by annotation.
    by_annot: HashMap<ObjRef, usize>,
    version: i64,
    /// The stored `/Private` keys this module doesn't use, written back as they were.
    extra: Dict,
    /// The stored `/NextGroup`: no group id below it is given out again.
    next_group: u32,
    /// The stored `/Version` is newer than [`MAX_VERSION`]: edits are refused.
    pub newer: bool,
    /// The stored record has more groups or entries than this build reads: edits are refused,
    /// so a rewrite can't drop the rest.
    pub capped: bool,
    /// The stored record holds a key or item this build can't read: edits are refused, so a
    /// rewrite can't drop it.
    pub damaged: bool,
}

impl Default for Record {
    fn default() -> Self {
        Self {
            groups: vec![Group { id: DEFAULT_GROUP, name: DEFAULT_NAME.into() }],
            group_dicts: HashMap::new(),
            entries: Vec::new(),
            by_annot: HashMap::new(),
            version: 0,
            extra: Dict::new(),
            next_group: 0,
            newer: false,
            capped: false,
            damaged: false,
        }
    }
}

/// A measurement's place on the pages, as [`crate::list`] numbers it (0-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct At {
    pub page: usize,
    pub index: usize,
}

/// A group and the measurements in it, in page order.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GroupListing {
    pub id: u32,
    pub name: String,
    pub members: Vec<At>,
    /// `None` when the stored scale can't be read; members keep their own scales then.
    pub scale: Option<GroupScale>,
    /// Members that keep their own scale and value whatever the group's: measurements another
    /// application drew, or whose geometry can't be read. A lower bound when
    /// [`Groups::kept_incomplete`].
    pub kept: usize,
}

/// Every group, plus whether the record was written by a newer build (read-only then).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Groups {
    pub groups: Vec<GroupListing>,
    pub read_only: bool,
    /// The listing's work bound stopped checking members' geometry: members after it are listed
    /// but not counted in `kept`.
    pub kept_incomplete: bool,
}

/// A change to the groups. Ids are those [`groups`] reports.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupEdit {
    /// A new, empty group.
    Add {
        name: String,
    },
    Rename {
        group: u32,
        name: String,
    },
    /// Delete a group other than [`DEFAULT_GROUP`]. With members it is refused unless
    /// `move_to` names the group they go to.
    Delete {
        group: u32,
        move_to: Option<u32>,
    },
    /// Move measurements into `group`.
    Assign {
        group: u32,
        members: Vec<At>,
    },
    /// Set a group's scale and number format.
    SetScale {
        group: u32,
        scale: GroupScale,
    },
    /// Set a group's scale from a known length or a ratio, keeping its number format unless the
    /// unit changes.
    Calibrate {
        group: u32,
        entry: ScaleEntry,
    },
}

impl Record {
    pub fn group(&self, id: u32) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }
    /// The group `annot` is in: [`DEFAULT_GROUP`] when the record doesn't name it or names a
    /// group that no longer exists.
    pub fn group_of(&self, annot: ObjRef) -> u32 {
        self.by_annot.get(&annot).and_then(|i| self.entries.get(*i)).map(|e| e.group).filter(|g| self.group(*g).is_some()).unwrap_or(DEFAULT_GROUP)
    }
    /// Edits are refused: the record is newer than this build, larger than it reads, or damaged.
    pub fn read_only(&self) -> bool {
        self.newer || self.capped || self.damaged
    }
    fn push(&mut self, entry: Entry) {
        if let Some(a) = entry.annot {
            self.by_annot.insert(a, self.entries.len());
        }
        self.entries.push(entry);
    }
}

/// The record in `doc`, or the default one when there is none or it can't be read.
pub fn read(doc: &Document) -> Record {
    let Some(private) = private_dict(doc) else { return Record::default() };
    let stored_version = private.get(b"Version").map(|v| doc.resolve(v).as_int());
    let stored_next = private.get(b"NextGroup").map(|v| doc.resolve(v).as_int().and_then(|v| u32::try_from(v).ok()));
    let damaged = stored_version.is_some_and(|v| v.is_none()) || stored_next.is_some_and(|v| v.is_none());
    let (version, next_group) = (stored_version.flatten().unwrap_or(0), stored_next.flatten().unwrap_or(0));
    let mut extra = Dict::new();
    for (k, v) in private.iter().filter(|(k, _)| !OWN_KEYS.contains(&k.as_slice())) {
        extra.set(k.to_vec(), v.clone());
    }
    let mut record = Record { version, next_group, newer: version > MAX_VERSION, damaged, extra, ..Record::default() };
    if let Some(list) = private.get(b"Groups").map(|g| doc.resolve(g)) {
        record.damaged |= list.as_array().is_none();
        let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
        record.capped |= list.len() > MAX_GROUPS;
        for g in list.iter().take(MAX_GROUPS) {
            match read_group(doc, g) {
                Some((group, dict)) => add_read_group(&mut record, group, dict),
                None => record.damaged = true,
            }
        }
        // The default group is listed and written even when the stored list lacks it.
        record.capped |= record.groups.len() > MAX_GROUPS;
    }
    if let Some(list) = private.get(b"Dimensions").map(|m| doc.resolve(m)) {
        record.damaged |= list.as_array().is_none();
        let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
        record.capped |= list.len() > MAX_ANNOTATIONS;
        for m in list.iter().take(MAX_ANNOTATIONS) {
            let m = doc.resolve(m);
            let Some(d) = m.as_dict() else {
                record.damaged = true;
                continue;
            };
            // An `/Id` that is not a number would be replaced by a rewrite.
            record.damaged |= d.get(b"Id").is_some_and(|v| doc.resolve(v).as_int().is_none());
            let annot = d.get(b"Annot").and_then(Object::as_ref);
            if annot.is_some_and(|a| record.by_annot.contains_key(&a)) {
                record.damaged = true;
                continue;
            }
            let group = match d.get(b"Group") {
                None => DEFAULT_GROUP,
                Some(v) => doc.resolve(v).as_int().and_then(|v| u32::try_from(v).ok()).unwrap_or_else(|| {
                    record.damaged = true;
                    DEFAULT_GROUP
                }),
            };
            record.push(Entry { dict: d.clone(), annot, group });
        }
    }
    record
}

/// The stored `/PieceInfo` entry under [`PIECE`].
fn piece(doc: &Document) -> Option<Dict> {
    let catalog = doc.get(doc.root()?);
    let pieces = doc.resolve(catalog.as_dict()?.get(b"PieceInfo")?);
    let data = doc.resolve(pieces.as_dict()?.get(PIECE)?);
    data.as_dict().cloned()
}

fn private_dict(doc: &Document) -> Option<Dict> {
    let private = doc.resolve(piece(doc)?.get(b"Private")?);
    private.as_dict().cloned()
}

fn read_group(doc: &Document, o: &Object) -> Option<(Group, Dict)> {
    let o = doc.resolve(o);
    let d = o.as_dict()?;
    let id = u32::try_from(doc.resolve(d.get(b"Id")?).as_int()?).ok()?;
    let name = d.get(b"Name").and_then(|n| doc.resolve(n).as_string().map(PdfString::to_text)).unwrap_or_default();
    Some((Group { id, name }, d.clone()))
}

fn add_read_group(record: &mut Record, mut group: Group, dict: Dict) {
    let id = group.id;
    if group.name.len() > MAX_NAME_BYTES {
        // Cut for listing only: a rewrite would shorten the stored name, so the record is read-only.
        record.damaged = true;
        group.name = clip(&group.name).to_string();
    }
    if record.group_dicts.contains_key(&id) {
        record.damaged = true;
        return;
    }
    if id == DEFAULT_GROUP {
        if let Some(default) = record.groups.first_mut()
            && !group.name.trim().is_empty()
        {
            default.name = group.name;
        }
    } else {
        record.groups.push(group);
    }
    record.group_dicts.insert(id, dict);
}

/// A stored name past [`MAX_NAME_BYTES`] is cut at a character boundary.
fn clip(name: &str) -> &str {
    let mut end = name.len().min(MAX_NAME_BYTES);
    while !name.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    name.get(..end).unwrap_or_default()
}

/// The annotations on the pages: every one, and the measurements in page order. A measurement
/// listed on several pages counts at its first place, as [`crate::list`] does.
struct OnPages {
    all: HashSet<ObjRef>,
    measurements: Vec<(ObjRef, At)>,
    /// Measurements written inside a page's `/Annots` array, in page order: listed, never moved.
    direct: Vec<At>,
    /// The pages hold more annotations than are read; entries can't be proven off the pages.
    truncated: bool,
}

fn on_pages(doc: &Document) -> OnPages {
    let mut out = OnPages { all: HashSet::new(), measurements: Vec::new(), direct: Vec::new(), truncated: false };
    let mut count = 0usize;
    for (page, p) in pdfcraft_model::pages(doc).iter().enumerate() {
        let Some(list) = p.dict.get(b"Annots").map(|a| doc.resolve(a)) else { continue };
        for (index, a) in list.as_array().into_iter().flatten().enumerate() {
            count = count.saturating_add(1);
            if count > MAX_ANNOTATIONS {
                out.truncated = true;
                return out;
            }
            let Some(r) = a.as_ref() else {
                if a.as_dict().is_some_and(|d| claimed_kind(doc, d).is_some()) {
                    out.direct.push(At { page, index });
                }
                continue;
            };
            if out.all.insert(r) && doc.get(r).as_dict().is_some_and(|d| claimed_kind(doc, d).is_some()) {
                out.measurements.push((r, At { page, index }));
            }
        }
    }
    out
}

/// The groups of `doc` with their members. Measurements the record does not name, and those it
/// names in a group that no longer exists, are listed in [`DEFAULT_GROUP`].
pub fn groups(doc: &Document) -> Groups {
    let record = read(doc);
    let mut listing: Vec<GroupListing> = record
        .groups
        .iter()
        .map(|g| GroupListing { id: g.id, name: g.name.clone(), members: Vec::new(), scale: scale_of(doc, &record, g.id), kept: 0 })
        .collect();
    let slot: HashMap<u32, usize> = listing.iter().enumerate().map(|(i, g)| (g.id, i)).collect();
    let pages = on_pages(doc);
    // Checking a member's geometry is quadratic for an area: charge it against one bound, as
    // `crate::list` does, rather than run it in full for every member.
    let mut work = 0usize;
    let mut kept_incomplete = false;
    for (r, at) in pages.measurements {
        if let Some(g) = slot.get(&record.group_of(r)).and_then(|i| listing.get_mut(*i)) {
            g.members.push(at);
            if kept_incomplete {
                continue;
            }
            work = work.saturating_add(group_scale::redraw_work(doc, r));
            if work > MAX_LISTED_WORK {
                kept_incomplete = true;
                continue;
            }
            g.kept = g.kept.saturating_add(usize::from(group_scale::redrawable(doc, r) == Member::Kept));
        }
    }
    if let Some(default) = slot.get(&DEFAULT_GROUP).and_then(|i| listing.get_mut(*i))
        && !pages.direct.is_empty()
    {
        default.members.extend(&pages.direct);
        default.members.sort_unstable();
        // No reference to rewrite, so a scale change can't redraw them: they keep their values.
        default.kept = default.kept.saturating_add(pages.direct.len());
    }
    Groups { groups: listing, read_only: record.read_only() || pages.truncated, kept_incomplete }
}

/// Apply `edit` and write the record back. Returns the new group's id for [`GroupEdit::Add`],
/// otherwise the group edited. On an error `doc` may be partly changed: callers apply this to a
/// working copy and discard it, as the engine's edits do.
pub fn apply(doc: &mut Document, edit: &GroupEdit, meta: &Meta) -> Result<u32> {
    let mut record = read(doc);
    if record.newer {
        return Err(invalid("the measurement groups were saved by a newer version of PdfCraft and can't be changed here"));
    }
    if record.capped || on_pages(doc).truncated {
        return Err(invalid("the document has more measurement groups or annotations than PdfCraft can change"));
    }
    if record.damaged {
        return Err(invalid("the measurement groups are damaged, so PdfCraft can't change them without losing what it can't read"));
    }
    let before: HashMap<ObjRef, u32> = on_pages(doc).measurements.iter().map(|(r, _)| (*r, record.group_of(*r))).collect();
    let id = match edit {
        GroupEdit::Add { name } => add_group(&mut record, name)?,
        GroupEdit::Rename { group, name } => rename_group(&mut record, *group, name)?,
        GroupEdit::Delete { group, move_to } => delete_group(doc, &mut record, *group, *move_to)?,
        GroupEdit::Assign { group, members } => assign(doc, &mut record, *group, members)?,
        GroupEdit::SetScale { group, scale } => set_scale(doc, &mut record, *group, *scale)?,
        GroupEdit::Calibrate { group, entry } => calibrate(doc, &mut record, *group, *entry)?,
    };
    // Members whose group, or whose group's scale, changed.
    let rescaled = matches!(edit, GroupEdit::SetScale { .. } | GroupEdit::Calibrate { .. }).then_some(id);
    let changed: Vec<(ObjRef, At, u32)> = on_pages(doc)
        .measurements
        .into_iter()
        .map(|(r, at)| (r, at, record.group_of(r)))
        .filter(|(r, _, g)| Some(*g) == rescaled || before.get(r) != Some(g))
        .collect();
    write(doc, &record, meta)?;
    remeasure(doc, &record, &changed, meta)?;
    Ok(id)
}

/// The scale stored on `group`, as a new group's defaults when it has none.
fn scale_of(doc: &Document, record: &Record, group: u32) -> Option<GroupScale> {
    let g = record.group(group)?;
    GroupScale::read(doc, &group_dict(doc, record, g))
}

fn set_scale(doc: &Document, record: &mut Record, group: u32, scale: GroupScale) -> Result<u32> {
    known(record, group)?;
    scale.validate()?;
    let mut d = record.group(group).map(|g| group_dict(doc, record, g)).unwrap_or_default();
    scale.write(&mut d);
    record.group_dicts.insert(group, d);
    Ok(group)
}

fn calibrate(doc: &Document, record: &mut Record, group: u32, entry: ScaleEntry) -> Result<u32> {
    known(record, group)?;
    let user_unit = match entry {
        ScaleEntry::Length { page, .. } => {
            pdfcraft_model::pages(doc).get(page).map(|p| p.user_unit(doc)).ok_or_else(|| invalid("the calibration page does not exist"))?
        }
        ScaleEntry::Ratio { .. } => 1.0,
    };
    let preview = group_scale::preview(entry, user_unit)?;
    let base = scale_of(doc, record, group).unwrap_or_default();
    let base = if base.unit == preview.unit { base } else { base.with_unit(preview.unit) };
    set_scale(doc, record, group, GroupScale { state: ScaleState::Calibrated { per_point: preview.per_point }, ..base })
}

/// Measure each of `members` (annotation, place, group) again with its group's scale. A group
/// whose scale was never set, or can't be read, leaves its members as they are. A member that
/// can't be measured or drawn with the scale refuses the edit, naming it.
fn remeasure(doc: &mut Document, record: &Record, members: &[(ObjRef, At, u32)], meta: &Meta) -> Result<()> {
    let user_units: Vec<f64> = pdfcraft_model::pages(doc).iter().map(|p| p.user_unit(doc)).collect();
    let mut scales: HashMap<u32, Option<GroupScale>> = HashMap::new();
    let mut work = 0usize;
    for (r, at, group) in members {
        let stored = *scales.entry(*group).or_insert_with(|| scale_of(doc, record, *group));
        let (Some(stored), Some(&user_unit)) = (stored, user_units.get(at.page)) else { continue };
        // A group without a scale changes no member, so none of its geometry is checked.
        if stored.per_point().is_none() {
            continue;
        }
        // Checking a member's geometry is quadratic for an area: charged before the check, one bound
        // for the change, whether the member then turns out to be kept as drawn or not.
        work = work.saturating_add(group_scale::redraw_work(doc, *r));
        if work > MAX_LISTED_WORK {
            return Err(invalid("the measurements this change would measure again have more vertices than PdfCraft checks in one change"));
        }
        // A member kept as drawn, or an angle, never takes this scale, so a scale its page can't
        // hold doesn't refuse it.
        let Member::Redraw(kind, points) = group_scale::redrawable(doc, *r) else { continue };
        let done = stored.scale(user_unit).and_then(|scale| scale.map(|s| group_scale::remeasure(doc, *r, (kind, &points), &s, meta)).transpose());
        let (page, index) = (at.page.saturating_add(1), at.index.saturating_add(1));
        match done {
            Ok(Some(Remeasured::Locked)) => {
                return Err(invalid(&format!("measurement {index} on page {page} is locked; unlock it before its group's scale changes it")));
            }
            Ok(_) => {}
            Err(e) => {
                return Err(invalid(&format!(
                    "measurement {index} on page {page} can't be measured with this group's scale ({e}); move it to another group first"
                )));
            }
        }
    }
    Ok(())
}

fn checked_name(record: &Record, name: &str, except: Option<u32>) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("a measurement group needs a name"));
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(invalid("a measurement group name must be at most 256 bytes"));
    }
    // A name the saved text would read back differently (a leading U+FEFF) can't be kept as typed.
    if !PdfString::text(name).text_eq(name) {
        return Err(invalid("a measurement group name can't start with a byte order mark (U+FEFF)"));
    }
    let folded = name.to_lowercase();
    if record.groups.iter().any(|g| Some(g.id) != except && g.name.to_lowercase() == folded) {
        return Err(invalid("there is already a measurement group with that name"));
    }
    Ok(name.to_string())
}

fn known(record: &Record, group: u32) -> Result<()> {
    record.group(group).map(|_| ()).ok_or_else(|| invalid("there is no such measurement group"))
}

fn add_group(record: &mut Record, name: &str) -> Result<u32> {
    if record.groups.len() >= MAX_GROUPS {
        return Err(invalid("a document can have at most 1024 measurement groups"));
    }
    let name = checked_name(record, name, None)?;
    // An entry naming a group that doesn't exist is in the default group; the new id must not
    // adopt it.
    let live: HashSet<u32> = record.groups.iter().map(|g| g.id).collect();
    for e in record.entries.iter_mut().filter(|e| !live.contains(&e.group)) {
        e.group = DEFAULT_GROUP;
    }
    let highest = record.groups.iter().map(|g| g.id).max().unwrap_or(DEFAULT_GROUP);
    let id = highest.checked_add(1).map(|id| id.max(record.next_group)).ok_or_else(|| invalid("no measurement group ids are left"))?;
    record.next_group = id.checked_add(1).ok_or_else(|| invalid("no measurement group ids are left"))?;
    record.groups.push(Group { id, name });
    Ok(id)
}

fn rename_group(record: &mut Record, group: u32, name: &str) -> Result<u32> {
    known(record, group)?;
    let name = checked_name(record, name, Some(group))?;
    if let Some(g) = record.groups.iter_mut().find(|g| g.id == group) {
        g.name = name;
    }
    Ok(group)
}

/// Delete `group`. Its entries, measurements or not, go to `move_to`; with none given, a group
/// still holding an entry for an annotation on a page (or one with no annotation) is refused.
fn delete_group(doc: &Document, record: &mut Record, group: u32, move_to: Option<u32>) -> Result<u32> {
    if group == DEFAULT_GROUP {
        return Err(invalid("the default measurement group can't be deleted"));
    }
    known(record, group)?;
    let pages = on_pages(doc);
    let held = record.entries.iter().filter(|e| e.group == group && e.annot.is_none_or(|a| pages.all.contains(&a))).count();
    match move_to {
        Some(to) if to == group => return Err(invalid("move the measurements to a different group")),
        Some(to) => known(record, to)?,
        None if held > 0 => return Err(not_empty(held)),
        None => {}
    }
    let to = move_to.unwrap_or(DEFAULT_GROUP);
    for e in record.entries.iter_mut().filter(|e| e.group == group) {
        e.group = to;
    }
    record.next_group = record.next_group.max(group.saturating_add(1));
    record.groups.retain(|g| g.id != group);
    record.group_dicts.remove(&group);
    Ok(group)
}

fn not_empty(n: usize) -> MeasureError {
    let s = if n == 1 { "" } else { "s" };
    MeasureError::Invalid(format!("the group still has {n} measurement{s}: choose a group to move them to"))
}

fn assign(doc: &Document, record: &mut Record, group: u32, members: &[At]) -> Result<u32> {
    known(record, group)?;
    if members.is_empty() {
        return Err(invalid("choose the measurements to move"));
    }
    if members.len() > MAX_ANNOTATIONS {
        return Err(invalid("too many measurements in one move"));
    }
    let pages = on_pages(doc);
    let at_pages: HashMap<At, ObjRef> = pages.measurements.into_iter().map(|(r, at)| (at, r)).collect();
    let mut fitting = Fitting::new();
    let refs = members.iter().map(|at| member_ref(doc, record, (&at_pages, &pages.direct), at, &mut fitting)).collect::<Result<Vec<_>>>()?;
    for r in refs {
        match record.by_annot.get(&r).copied().and_then(|i| record.entries.get_mut(i)) {
            Some(e) => e.group = group,
            None => record.push(Entry { dict: Dict::new(), annot: Some(r), group }),
        }
    }
    Ok(group)
}

/// The annotation to move. One the record already lists keeps its stored entry, so only a
/// measurement new to the record needs a readable shape.
fn member_ref(doc: &Document, record: &Record, (at_pages, direct): (&HashMap<At, ObjRef>, &[At]), at: &At, fitting: &mut Fitting) -> Result<ObjRef> {
    let (page, index) = (at.page.saturating_add(1), at.index.saturating_add(1));
    if direct.binary_search(at).is_ok() {
        return Err(invalid(&format!(
            "measurement {index} on page {page} is stored inside the page's annotation list, so it can't be moved to a group"
        )));
    }
    let r = at_pages.get(at).copied().ok_or_else(|| invalid("there is no measurement at that place"))?;
    if !record.by_annot.contains_key(&r) && geometry(doc, r, fitting).is_none() {
        if fitting.spent() {
            return Err(invalid("the measurements are too large to add to the measurement groups"));
        }
        return Err(invalid(&format!("measurement {index} on page {page} has no shape that can be read, so it can't be moved to a group")));
    }
    Ok(r)
}

/// Drop the entries whose annotation is no longer on any page, and return how many went. An
/// entry holds a live reference to its annotation and a copy of its geometry, so one left behind
/// by a deleted or redacted measurement would keep the annotation's text, author and appearance
/// in a full save. Nothing is written when no entry is stale, or when the record can't be
/// rewritten whole (newer, damaged or past what this build reads) or the pages hold more
/// annotations than are read, as entries can't then be proven off the pages. `meta` is asked
/// for only when something is written.
pub fn prune(doc: &mut Document, meta: impl FnOnce() -> Meta) -> Result<usize> {
    let record = read(doc);
    if record.entries.is_empty() || record.read_only() {
        return Ok(0);
    }
    let pages = on_pages(doc);
    if pages.truncated {
        return Ok(0);
    }
    let stale = record.entries.iter().filter(|e| e.annot.is_some_and(|a| !pages.all.contains(&a))).count();
    if stale > 0 {
        // `write` keeps only the entries whose annotation is on a page.
        write(doc, &record, &meta())?;
    }
    Ok(stale)
}

/// Write `record` into the catalog's `/PieceInfo`. Other applications' entries are kept; a
/// `/PieceInfo` held as its own object is replaced by an edited copy so other objects referring
/// to it keep theirs.
fn write(doc: &mut Document, record: &Record, meta: &Meta) -> Result<()> {
    let root = doc.root().ok_or_else(|| invalid("the document has no catalog"))?;
    let private = private_object(doc, record)?;
    // Keys of the stored entry other than these two are kept.
    let mut data = piece(doc).unwrap_or_default();
    // §14.5: the date this data was last changed; equal to the document's /ModDate when the
    // caller stamps both from the same clock. Without a date the stored one is kept.
    // A host without a clock falls back to the document's own dates; with none at all the
    // required key can't be honest, so the edit is refused.
    let date = meta.date.as_ref().map(|d| Object::String(PdfString::text(d))).or_else(|| stored_date(doc)).or_else(|| info_date(doc));
    let date = date.ok_or_else(|| invalid("the measurement groups can't be saved without the date and time"))?;
    data.set(b"LastModified".to_vec(), date);
    data.set(b"Private".to_vec(), private);
    let data = Object::Ref(doc.add(Object::Dict(data)));
    let existing = doc.get(root).as_dict().and_then(|c| c.get(b"PieceInfo").cloned());
    let mut pieces = existing.map(|p| doc.resolve(&p)).and_then(|p| p.as_dict().cloned()).unwrap_or_default();
    pieces.set(PIECE.to_vec(), data);
    doc.update_dict(root, |c| c.set(b"PieceInfo".to_vec(), Object::Dict(pieces))).map_err(|e| invalid(&e.to_string()))
}

fn stored_date(doc: &Document) -> Option<Object> {
    let date = doc.resolve(piece(doc)?.get(b"LastModified")?);
    date.as_string().map(|s| Object::String(s.clone()))
}

/// The document's `/ModDate`, else its `/CreationDate` (§14.3.3).
fn info_date(doc: &Document) -> Option<Object> {
    let info = doc.resolve(doc.trailer().get(b"Info")?);
    let info = info.as_dict()?;
    [&b"ModDate"[..], b"CreationDate"]
        .into_iter()
        .find_map(|k| info.get(k).map(|v| doc.resolve(v)).and_then(|v| v.as_string().cloned()))
        .map(Object::String)
}

/// The `/Private` dictionary: the stored one with `/Version`, `/NextGroup`, `/Groups` and
/// `/Dimensions` replaced. Refused when it would hold more than a later read takes in.
fn private_object(doc: &Document, record: &Record) -> Result<Object> {
    let groups: Vec<Object> = record.groups.iter().map(|g| Object::Dict(group_dict(doc, record, g))).collect();
    let (dimensions, area) = dimension_dicts(doc, record)?;
    if groups.len() > MAX_GROUPS || dimensions.len() > MAX_ANNOTATIONS {
        return Err(invalid("the document would have more measurement groups or measurements than PdfCraft can read back"));
    }
    let floor = if area { AREA_VERSION } else { BASE_VERSION };
    let mut d = record.extra.clone();
    d.set(b"Version".to_vec(), Object::Int(record.version.max(floor)));
    let live = record.groups.iter().map(|g| u64::from(g.id) + 1).max().unwrap_or(0);
    if u64::from(record.next_group) > live {
        d.set(b"NextGroup".to_vec(), Object::Int(i64::from(record.next_group)));
    }
    d.set(b"Groups".to_vec(), Object::Array(groups));
    d.set(b"Dimensions".to_vec(), Object::Array(dimensions));
    Ok(Object::Dict(d))
}

/// A group's stored dictionary with its id and name set. A group new to the record gets the keys
/// the layout requires: no scale set yet, millimetres, two decimal places (not for a fraction
/// group), shown.
fn group_dict(doc: &Document, record: &Record, g: &Group) -> Dict {
    let mut d = record.group_dicts.get(&g.id).cloned().unwrap_or_default();
    d.set(b"Id".to_vec(), Object::Int(i64::from(g.id)));
    d.set(b"Name".to_vec(), Object::String(PdfString::text(&g.name)));
    let defaults: [(&[u8], Object); 5] = [
        (b"Scale", Object::name("never")),
        (b"Unit", Object::String(PdfString::text("mm"))),
        (b"Frac", Object::name("decimal")),
        (b"Places", Object::Int(2)),
        (b"Visible", Object::Bool(true)),
    ];
    let frac = d.get(b"Frac").map(|f| doc.resolve(f));
    let fraction = frac.as_deref().and_then(Object::as_name) == Some(&b"fraction"[..]);
    for (key, value) in defaults {
        if d.get(key).is_none() && !(fraction && key == b"Places") {
            d.set(key.to_vec(), value);
        }
    }
    d
}

/// The `/Dimensions` entries: stored ones whose annotation is still on a page (or that have
/// none), with their group set, then one for each measurement not yet listed while the
/// [`MAX_NEW_COORDINATES`] budget lasts. A stored entry new to the record (a moved measurement)
/// past the budget refuses the edit. Also says whether any entry is a closed area.
fn dimension_dicts(doc: &Document, record: &Record) -> Result<(Vec<Object>, bool)> {
    let pages = on_pages(doc);
    let stored = record.entries.iter().filter(|e| e.annot.is_none_or(|a| pages.all.contains(&a))).map(|e| (e.clone(), false));
    let unlisted = pages
        .measurements
        .iter()
        .filter(|(r, _)| !record.by_annot.contains_key(r))
        .map(|(r, _)| (Entry { dict: Dict::new(), annot: Some(*r), group: DEFAULT_GROUP }, true));
    let entries: Vec<(Entry, bool)> = stored.chain(unlisted).collect();
    // Past every stored id, dropped entries' too, so a stale reference elsewhere can't match a new entry.
    let mut next = record.entries.iter().filter_map(|e| entry_id(doc, &e.dict)).max().unwrap_or(-1);
    let known_ids: HashSet<u32> = record.groups.iter().map(|g| g.id).collect();
    let mut out = Vec::with_capacity(entries.len());
    let (mut area, mut added, mut fitting) = (false, 0usize, Fitting::new());
    for (e, optional) in entries {
        let mut d = e.dict;
        let new = d.is_empty();
        // A stored entry without `/Kind` that holds a shape of its own keeps it.
        if let Some(r) = e.annot
            && d.get(b"Kind").is_none()
            && !has_shape(&d)
        {
            let g = geometry(doc, r, &mut fitting);
            if fitting.spent() && !optional {
                return Err(invalid("the measurements are too large to add to the measurement groups"));
            }
            match g {
                Some(g) => {
                    let total = added.saturating_add(coordinates(&g));
                    if total > MAX_NEW_COORDINATES {
                        if optional {
                            continue;
                        }
                        return Err(invalid("the measurements are too large to add to the measurement groups"));
                    }
                    added = total;
                    for (k, v) in g.iter() {
                        d.set(k.to_vec(), v.clone());
                    }
                }
                // A new entry is written only with its geometry; a stored one is kept as it is.
                None if new => continue,
                None => {}
            }
        }
        if entry_id(doc, &d).is_none() {
            next = next.checked_add(1).ok_or_else(|| invalid("no measurement ids are left"))?;
            d.set(b"Id".to_vec(), Object::Int(next));
        }
        let group = if known_ids.contains(&e.group) { e.group } else { DEFAULT_GROUP };
        d.set(b"Group".to_vec(), Object::Int(i64::from(group)));
        if let Some(r) = e.annot {
            d.set(b"Annot".to_vec(), Object::Ref(r));
        }
        area |= matches!(d.get(b"Area"), Some(Object::Bool(true)));
        out.push(Object::Dict(d));
    }
    Ok((out, area))
}

fn entry_id(doc: &Document, d: &Dict) -> Option<i64> {
    doc.resolve(d.get(b"Id")?).as_int()
}

/// The coordinates a new entry's geometry holds: a path's points, or a line's two ends.
fn coordinates(g: &Dict) -> usize {
    g.get(b"Points").and_then(Object::as_array).map_or(4, Vec::len)
}

#[path = "groups_geometry.rs"]
mod geometry;
use geometry::{Fitting, geometry, has_shape};

#[cfg(test)]
#[path = "groups_tests.rs"]
mod tests;
