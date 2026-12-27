// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Taking a layer's marked content (`/OC /Name BDC … EMC`, ISO 32000-2 §8.11.3.2) out of a content
//! stream, with or without what it draws. What a path, text or image drew goes by turning the
//! operator into the one that draws nothing, so the graphics state, the clipping paths and the
//! text positions after it stay what they were.

use std::collections::BTreeSet;

use pdfcraft_content::{Op, parse, serialize_ops};
use pdfcraft_cos::Object;

/// The names a content stream uses for the layers' content.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Names {
    /// Names in the resources' `/Properties` that bind a layer.
    pub(crate) props: BTreeSet<Vec<u8>>,
    /// Names in the resources' `/XObject` of objects that sit on a layer.
    pub(crate) xobjects: BTreeSet<Vec<u8>>,
}

impl Names {
    pub(crate) fn is_empty(&self) -> bool {
        self.props.is_empty() && self.xobjects.is_empty()
    }
}

/// What a rewrite took out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scrubbed {
    /// Marked content sections whose markers went.
    pub(crate) sections: usize,
    /// Operators that drew, and no longer do.
    pub(crate) paints: usize,
    /// Calls of objects that sit on a layer, taken out.
    pub(crate) calls: usize,
}

/// Why a stream can't be rewritten.
pub(crate) type Refusal = &'static str;

/// Path painting operators, and what each paints with the painting taken away.
const PAINT: [&[u8]; 6] = [b"f", b"F", b"f*", b"B", b"B*", b"S"];
/// The ones that close the path first.
const CLOSE_PAINT: [&[u8]; 3] = [b"s", b"b", b"b*"];

/// What one content stream leaves for the next stream of the same page, which a reader takes as
/// one stream (ISO 32000-2 §7.8.2).
#[derive(Clone, Debug, Default)]
pub(crate) struct Carry {
    render_modes: Vec<i64>,
    render_mode: i64,
    /// Text was removed since the last operator that sets the text position.
    moved: bool,
}

impl Carry {
    /// The state a form may be called in when some call sits under a clipping text mode.
    pub(crate) fn clipping() -> Self {
        Self { render_mode: 7, ..Self::default() }
    }

    /// How many saved graphics states it holds.
    pub(crate) fn depth(&self) -> usize {
        self.render_modes.len()
    }
}

/// Whether the reader takes `op`, a `BMC` (`from_end` 1) or `BDC` (2), as a begin: its tag is a name.
fn begins_section(op: &Op, from_end: usize) -> bool {
    op.operands.len().checked_sub(from_end).and_then(|i| op.operands.get(i)).is_some_and(|o| matches!(o, Object::Name(_)))
}

/// Most saved graphics states (`q` without its `Q`) read in one page's content.
const MAX_SAVED: usize = 65_536;

struct State<'a> {
    names: &'a Names,
    remove: bool,
    open: Vec<bool>,
    /// How many of `open` are the layers' own, kept so each operator needn't look through them all.
    removing: usize,
    carry: Carry,
    edits: Vec<(std::ops::Range<usize>, Vec<u8>)>,
    done: Scrubbed,
}

impl State<'_> {
    fn inside(&self) -> bool {
        self.removing > 0
    }

    fn cut(&mut self, op: &Op, with: &[u8]) {
        self.edits.push((op.span.clone(), with.to_vec()));
    }

    fn section_start(&mut self, op: &Op) {
        // As a reader takes them: from the end, ignoring any operand before the two.
        let marks = op.name_back(1) == Some(b"OC") && op.name_back(0).is_some_and(|n| self.names.props.contains(n));
        self.open.push(marks);
        if marks {
            self.removing = self.removing.saturating_add(1);
            self.cut(op, b" ");
            self.done.sections = self.done.sections.saturating_add(1);
        }
    }

    fn section_end(&mut self, op: &Op) {
        if self.open.pop() == Some(true) {
            self.removing = self.removing.saturating_sub(1);
            self.cut(op, b" ");
        }
    }

    fn text_state(&mut self, op: &Op) {
        match op.op.as_slice() {
            b"q" => self.carry.render_modes.push(self.carry.render_mode),
            b"Q" => self.carry.render_mode = self.carry.render_modes.pop().unwrap_or(self.carry.render_mode),
            b"Tr" => self.carry.render_mode = op.back(0).and_then(Object::as_int).unwrap_or(0),
            // A shown string that starts a new line sets the text position too.
            b"BT" | b"ET" | b"Td" | b"TD" | b"Tm" | b"T*" | b"'" | b"\"" => self.carry.moved = false,
            _ => {}
        }
    }

    /// An operator inside a removed section, or one that calls a removed object.
    fn remove_drawing(&mut self, op: &Op) -> Result<(), Refusal> {
        let keyword = op.op.as_slice();
        let inside = self.inside();
        if matches!(keyword, b"Do") && op.last_name().is_some_and(|n| self.names.xobjects.contains(n)) {
            self.cut(op, b" ");
            self.done.calls = self.done.calls.saturating_add(1);
            return Ok(());
        }
        if !inside {
            if matches!(keyword, b"Tj" | b"TJ") && self.carry.moved {
                return Err("text that stays follows text that was removed, so it would move");
            }
            return Ok(());
        }
        if PAINT.contains(&keyword) {
            self.cut(op, b" n");
        } else if CLOSE_PAINT.contains(&keyword) {
            self.cut(op, b" h n");
        } else if matches!(keyword, b"Tj" | b"TJ" | b"'" | b"\"") {
            self.remove_text(op)?;
        } else if matches!(keyword, b"Do" | b"sh" | b"BI") {
            self.cut(op, b" ");
        } else {
            return Ok(());
        }
        self.done.paints = self.done.paints.saturating_add(1);
        Ok(())
    }

    fn remove_text(&mut self, op: &Op) -> Result<(), Refusal> {
        if (4..=7).contains(&self.carry.render_mode) {
            return Err("text on the layer adds to the clipping path");
        }
        match op.op.as_slice() {
            b"'" => {
                self.cut(op, b" T*");
                self.carry.moved = true;
            }
            b"\"" => {
                let (Some(aw), Some(ac)) = (op.operands.first(), op.operands.get(1)) else { return Err("a text operator is missing its operands") };
                if op.operands.len() != 3 {
                    return Err("a text operator is missing its operands");
                }
                let set = [Op::new("Tw", vec![aw.clone()]), Op::new("Tc", vec![ac.clone()]), Op::new("T*", Vec::new())];
                let mut with = vec![b' '];
                with.extend(serialize_ops(&set));
                self.cut(op, &with);
                self.carry.moved = true;
            }
            _ => {
                self.cut(op, b" ");
                self.carry.moved = true;
            }
        }
        Ok(())
    }
}

/// `data` with the layers' marked content taken out, or `None` when it has none to take out.
/// With `remove`, what the sections draw goes too, and so do the calls of objects on a layer.
/// Refused when a section isn't closed in the same stream, when (with `remove`) text that
/// stays would move without the text before it, when removed text adds to the clipping path, or
/// when the end of an inline image is unclear. `carry` is what the page's earlier streams left,
/// and what this one leaves for the next.
pub(crate) fn scrub(data: &[u8], names: &Names, remove: bool, carry: &mut Carry) -> Result<Option<(Vec<u8>, Scrubbed)>, Refusal> {
    let parsed = parse(data);
    if remove && parsed.ambiguous_images > 0 {
        return Err("the end of an inline image is unclear");
    }
    if remove && (parsed.skipped > 0 || ends_with_operands(data, &parsed)) {
        return Err("part of it can't be read, or an operator waits in the next stream for operands it ends with");
    }
    let mut st = State { names, remove, open: Vec::new(), removing: 0, carry: std::mem::take(carry), edits: Vec::new(), done: Scrubbed::default() };
    for op in &parsed.ops {
        match op.op.as_slice() {
            // A begin the reader ignores (no tag name where it takes one) has no end to pair with.
            b"BDC" if begins_section(op, 2) => st.section_start(op),
            b"BMC" if begins_section(op, 1) => st.open.push(false),
            b"BDC" | b"BMC" => {}
            b"EMC" => st.section_end(op),
            _ => {
                st.text_state(op);
                if st.carry.depth() > MAX_SAVED {
                    return Err("its graphics states are saved too deeply to follow");
                }
                if st.remove {
                    st.remove_drawing(op)?;
                }
            }
        }
    }
    *carry = std::mem::take(&mut st.carry);
    if st.inside() {
        return Err("a layer's marked content isn't closed in the same stream");
    }
    if st.edits.is_empty() {
        return Ok(None);
    }
    let out = splice(data, &st.edits)?;
    Ok(Some((out, st.done)))
}

/// Whether `data` has anything after its last operator but blanks and comments: operands whose
/// operator is not in this stream.
fn ends_with_operands(data: &[u8], parsed: &pdfcraft_content::Parsed) -> bool {
    let end = parsed.ops.last().map_or(0, |o| o.span.end);
    let mut rest = data.get(end..).unwrap_or_default().iter();
    while let Some(b) = rest.next() {
        match b {
            b'\0' | b'\t' | b'\n' | b'\x0C' | b'\r' | b' ' => {}
            b'%' => rest = rest.as_slice().splitn(2, |c| matches!(c, b'\n' | b'\r')).nth(1).unwrap_or_default().iter(),
            _ => return true,
        }
    }
    false
}

/// The text rendering mode and saved modes a page's content streams hand to each other.
#[derive(Default)]
pub(crate) struct ClipScan {
    mode: i64,
    saved: Vec<i64>,
}

/// Whether `data` calls an object (`Do`) while the text rendering mode adds text to the clipping
/// path (modes 4 to 7), which the object then inherits. `state` carries on from the stream before
/// and is left for the next.
pub(crate) fn calls_under_clip(data: &[u8], state: &mut ClipScan) -> bool {
    for op in &parse(data).ops {
        match op.op.as_slice() {
            b"q" if state.saved.len() < MAX_SAVED => state.saved.push(state.mode),
            b"q" => return true,
            b"Q" => state.mode = state.saved.pop().unwrap_or(state.mode),
            b"Tr" => state.mode = op.back(0).and_then(Object::as_int).unwrap_or(0),
            b"Do" if (4..=7).contains(&state.mode) => return true,
            _ => {}
        }
    }
    false
}

/// `data` with each range replaced; the ranges are in order and apart.
fn splice(data: &[u8], edits: &[(std::ops::Range<usize>, Vec<u8>)]) -> Result<Vec<u8>, Refusal> {
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0usize;
    for (range, with) in edits {
        let (Some(before), Some(_)) = (data.get(at..range.start), data.get(range.start..range.end)) else {
            return Err("the stream's operators overlap");
        };
        out.extend_from_slice(before);
        out.extend_from_slice(with);
        at = range.end;
    }
    out.extend_from_slice(data.get(at..).unwrap_or_default());
    Ok(out)
}
