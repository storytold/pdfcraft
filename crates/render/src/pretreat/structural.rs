//! The structural rewrite (tier T0 of `docs/research/heavy-vector-pretreatment.md`).
//!
//! CAD exporters often draw every short segment as its own unit `q [cm] <path> <paint> Q`. The
//! rewrite keeps every unit's path and paint operator, byte for byte, but puts consecutive units
//! that share a transform in one `q cm … Q` block instead of one each. Colour and line state
//! operators found between such units stay where they are, inside the block, so every unit sees
//! the state it saw before; after the block's `Q`, the last operator of each kind written inside
//! it is written again, so what follows sees the state it saw before too.
//!
//! Every paint stays a paint of its own, in the same order, with the same numbers under the same
//! matrix, so the renderer computes the same pixels: the rewrite only takes out operators that
//! save and restore state nobody changed. It reads the content as a stream and keeps no more than
//! one unit's operators at a time, and it gives up (returns `None`) on content it cannot read
//! exactly as written (skipped bytes, inline images whose end is uncertain), so it never guesses.
//! It merges nothing while a dash pattern or an `ExtGState` is in force, where the prototype that
//! measured it never did either.

use pdfcraft_content::{Op, ops};
use pdfcraft_cos::Object;

use super::colour::{self, Run, Side};

/// Path construction operators a unit may hold.
pub(super) const PATH: [&[u8]; 7] = [b"m", b"l", b"c", b"v", b"y", b"re", b"h"];
/// Painting operators that end a unit's path.
pub(super) const PAINT: [&[u8]; 9] = [b"S", b"s", b"f", b"F", b"f*", b"B", b"B*", b"b", b"b*"];
/// A unit holds a few operators; a candidate longer than this is written as it stands.
const MAX_UNIT_OPS: usize = 4096;
/// State operators held after a block's last unit at most: past it, the block is closed.
const MAX_HELD: usize = 256;
/// State operators written again after a block at most: a unit that would take it past this
/// starts a block of its own.
const MAX_REPLAY: usize = 256;

/// What the rewrite produced.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Structural {
    /// The rewritten content.
    pub content: Vec<u8>,
    /// Units found (each a `q … Q` the rewrite took apart).
    pub units: u64,
    /// `q … Q` blocks the units were put into.
    pub blocks: u64,
}

/// The state operators other than colour that may sit between the units of a block, by what
/// they set: an operator replaces what earlier operators of its kind set. Colour operators may
/// sit there too, followed by [`colour::Run`]; a pattern selection may not (it captures the
/// transform it is written under).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Width,
    Cap,
    Join,
    Miter,
    Intent,
    Flatness,
}

fn kind(op: &[u8]) -> Option<Kind> {
    Some(match op {
        b"w" => Kind::Width,
        b"J" => Kind::Cap,
        b"j" => Kind::Join,
        b"M" => Kind::Miter,
        b"ri" => Kind::Intent,
        b"i" => Kind::Flatness,
        _ => return None,
    })
}

/// Whether `op` may sit between the units of a block.
fn holdable(op: &Op) -> bool {
    kind(&op.op).is_some() || colour::side(op).is_some()
}

/// The order the state other than colour is written again after a block.
const REPLAY: [Kind; 6] = [Kind::Width, Kind::Cap, Kind::Join, Kind::Miter, Kind::Intent, Kind::Flatness];

/// Whether `ops` (from `q` to `Q`, both included) is a unit: `q [cm] path… paint Q`.
fn is_unit(ops: &[Op]) -> bool {
    let [first, inner @ .., last] = ops else { return false };
    if !first.is("q") || !last.is("Q") {
        return false;
    }
    let inner = match inner.split_first() {
        Some((op, after)) if op.is("cm") => {
            if op.operands.len() != 6 {
                return false;
            }
            after
        }
        _ => inner,
    };
    let Some((paint, path)) = inner.split_last() else { return false };
    PAINT.contains(&paint.op.as_slice()) && !path.is_empty() && path.iter().all(|o| PATH.contains(&o.op.as_slice()))
}

/// Whether `op` may continue a candidate unit before its `Q`.
fn continues_unit(op: &Op) -> bool {
    op.is("cm") || PATH.contains(&op.op.as_slice()) || PAINT.contains(&op.op.as_slice())
}

/// The open block: its `cm` operands, and the state operators written in it that are still in
/// force: the colour operators of each side, and the last operator of each other kind.
struct Block {
    cm: Option<Vec<Object>>,
    stroke: Run<Vec<u8>>,
    fill: Run<Vec<u8>>,
    last: Vec<(Kind, Vec<u8>)>,
}

impl Block {
    fn replay_len(&self) -> usize {
        self.stroke.len() + self.fill.len() + self.last.len()
    }
}

struct Writer<'a> {
    data: &'a [u8],
    out: Vec<u8>,
    block: Option<Block>,
    /// State operators after the open block's last unit: written in it if another unit of the
    /// block follows, after it otherwise.
    held: Vec<Op>,
    /// Per graphics-state level (the last is the current one): whether a dash pattern or an
    /// `ExtGState` may be in force, which stops merging.
    blocking: Vec<bool>,
    units: u64,
    blocks: u64,
}

impl Writer<'_> {
    fn put(&mut self, op: &Op) -> Option<()> {
        let bytes = self.data.get(op.span.clone())?;
        self.out.extend_from_slice(bytes);
        self.out.push(b'\n');
        Some(())
    }

    fn mergeable(&self) -> bool {
        !self.blocking.last().copied().unwrap_or(false)
    }

    /// Writes `op` outside any block (the block must be closed), following the state that stops
    /// merging.
    fn verbatim(&mut self, op: &Op) -> Option<()> {
        self.put(op)?;
        match op.op.as_slice() {
            b"q" => {
                let current = !self.mergeable();
                self.blocking.push(current);
            }
            // An unmatched `Q` leaves the level as it is (the renderer ignores it too).
            b"Q" if self.blocking.len() > 1 => {
                self.blocking.pop();
            }
            b"gs" => self.block_merging(),
            // Only `[] phase d` is solid; anything else may dash.
            b"d" if !matches!(op.operands.first(), Some(Object::Array(a)) if a.is_empty()) => self.block_merging(),
            _ => {}
        }
        Some(())
    }

    /// A `gs` may set a dash or more, and nothing here reads what it set: once blocking, a level
    /// stays so until its `Q`.
    fn block_merging(&mut self) {
        if let Some(level) = self.blocking.last_mut() {
            *level = true;
        }
    }

    /// Writes a state operator ([`holdable`]) inside the open block and records it for the
    /// replay.
    fn in_block(&mut self, op: &Op) -> Option<()> {
        self.put(op)?;
        let bytes = self.data.get(op.span.clone())?.to_vec();
        let block = self.block.as_mut()?;
        match (colour::side(op), kind(&op.op)) {
            (Some(Side::Stroke), _) => {
                block.stroke.push(&op.op, bytes, drop);
            }
            (Some(Side::Fill), _) => {
                block.fill.push(&op.op, bytes, drop);
            }
            (None, Some(k)) => {
                block.last.retain(|(old, _)| *old != k);
                block.last.push((k, bytes));
            }
            (None, None) => return None,
        }
        Some(())
    }

    /// Closes the open block: `Q`, the state its operators left, then the operators held after
    /// its last unit.
    fn close(&mut self) -> Option<()> {
        if let Some(block) = self.block.take() {
            self.out.extend_from_slice(b"Q\n");
            for bytes in block.stroke.items().chain(block.fill.items()) {
                self.out.extend_from_slice(bytes);
                self.out.push(b'\n');
            }
            for want in REPLAY {
                if let Some((_, bytes)) = block.last.iter().find(|(k, _)| *k == want) {
                    self.out.extend_from_slice(bytes);
                    self.out.push(b'\n');
                }
            }
        }
        for op in std::mem::take(&mut self.held) {
            self.verbatim(&op)?;
        }
        Some(())
    }

    /// Adds the unit `ops` (as [`is_unit`] accepts) to the open block, or opens one for it.
    fn add(&mut self, ops: &[Op]) -> Option<()> {
        let cm_op = ops.get(1).filter(|o| o.is("cm"));
        let cm = cm_op.map(|o| o.operands.clone());
        let held = self.held.len();
        if self.block.as_ref().is_some_and(|b| b.cm == cm && b.replay_len() + held <= MAX_REPLAY) {
            for op in std::mem::take(&mut self.held) {
                self.in_block(&op)?;
            }
        } else {
            self.close()?;
            self.out.extend_from_slice(b"q\n");
            if let Some(op) = cm_op {
                self.put(op)?;
            }
            self.block = Some(Block { cm, stroke: Run::default(), fill: Run::default(), last: Vec::new() });
            self.blocks += 1;
        }
        let body = ops.get(1 + usize::from(cm_op.is_some())..ops.len().saturating_sub(1))?;
        for op in body {
            self.put(op)?;
        }
        self.units += 1;
        Some(())
    }

    /// Takes one operator that is not part of a unit.
    fn other(&mut self, op: Op) -> Option<()> {
        if self.block.is_some() && holdable(&op) && self.held.len() < MAX_HELD {
            self.held.push(op);
            return Some(());
        }
        self.close()?;
        self.verbatim(&op)
    }

    /// Writes the operators of a candidate that turned out not to be a unit.
    fn spill(&mut self, candidate: &mut Vec<Op>) -> Option<()> {
        for op in candidate.drain(..) {
            self.other(op)?;
        }
        Some(())
    }
}

/// Rewrites `data` (a page's decoded content). `None` when the content can't be read exactly
/// (bytes the parser skipped, uncertain inline images) or holds no units to merge.
pub(crate) fn rewrite(data: &[u8]) -> Option<Structural> {
    let mut reader = ops(data);
    let mut w = Writer { data, out: Vec::with_capacity(data.len() / 2), block: None, held: Vec::new(), blocking: vec![false], units: 0, blocks: 0 };
    // A candidate unit, from its `q`.
    let mut candidate: Vec<Op> = Vec::new();
    for op in reader.by_ref() {
        if !candidate.is_empty() {
            if !op.is("q") && candidate.len() < MAX_UNIT_OPS {
                let end = op.is("Q");
                let goes_on = end || continues_unit(&op);
                candidate.push(op);
                if end && is_unit(&candidate) {
                    w.add(&candidate)?;
                    candidate.clear();
                } else if end || !goes_on {
                    w.spill(&mut candidate)?;
                }
                continue;
            }
            // A nested `q` (which may start a unit itself) or a candidate too long to be one.
            w.spill(&mut candidate)?;
        }
        if op.is("q") && op.operands.is_empty() && w.mergeable() {
            candidate.push(op);
        } else {
            w.other(op)?;
        }
    }
    w.spill(&mut candidate)?;
    w.close()?;
    if reader.skipped() > 0 || reader.ambiguous_images() > 0 || w.units == 0 {
        return None;
    }
    Some(Structural { content: w.out, units: w.units, blocks: w.blocks })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &Structural) -> String {
        String::from_utf8_lossy(&s.content).into_owned()
    }

    /// The source text of each operator in `b`.
    fn ops_of(b: &[u8]) -> Vec<String> {
        ops(b).map(|o| String::from_utf8_lossy(&b[o.span]).into_owned()).collect()
    }

    #[test]
    fn units_sharing_a_transform_share_one_block() {
        let src = b"q 0.12 0 0 0.12 0 0 cm 1 2 m 3 4 l S Q\n/Cs1 CS 0.1 0.2 0.3 SC\nq 0.12 0 0 0.12 0 0 cm 5 6 m 7 8 l S Q\nq 2 0 0 2 0 0 cm 0 0 10 10 re f Q";
        let s = rewrite(src).unwrap_or_default();
        assert_eq!((s.units, s.blocks), (3, 2));
        assert_eq!(ops_of(&s.content).iter().filter(|o| *o == "q").count(), 2);
    }

    #[test]
    fn every_operator_keeps_its_place_in_the_output() {
        // Taking out the `q`, `cm` and `Q` of the units and the state written again after the
        // block, what remains is the source's operators in the source's order.
        let src = b"0 G q 1 0 0 1 5 5 cm 0 0 m 1 1 l S Q 1 0 0 RG 2 w q 1 0 0 1 5 5 cm 1 1 m 2 2 l 3 3 l S Q 0 1 0 rg q 1 0 0 1 5 5 cm 0 0 4 4 re f Q 0 0 1 RG BT ET";
        let s = rewrite(src).unwrap_or_default();
        let strip = |v: Vec<String>| v.into_iter().filter(|o| !matches!(o.as_str(), "q" | "Q" | "1 0 0 1 5 5 cm")).collect::<Vec<_>>();
        let mut out = strip(ops_of(&s.content));
        // After the block: the last stroke colour, fill colour and width set inside it.
        let replay = ["1 0 0 RG", "0 1 0 rg", "2 w"].map(String::from).to_vec();
        let at = out.iter().position(|o| o == "0 0 4 4 re").unwrap_or(0) + 2;
        assert_eq!(out.get(at..at + 3).map(<[String]>::to_vec), Some(replay));
        out.drain(at..at + 3);
        assert_eq!(out, strip(ops_of(src)));
    }

    /// The operators written again after the last block of `src`.
    fn replay(src: &[u8]) -> Vec<String> {
        let s = rewrite(src).unwrap_or_default();
        let after = s.content.iter().rposition(|&b| b == b'Q').map_or(&[][..], |at| &s.content[at + 1..]);
        ops_of(after).into_iter().filter(|o| o != "BT" && o != "ET").collect()
    }

    #[test]
    fn the_replay_leaves_the_state_the_operators_left() {
        let unit = "q 0 0 m 1 1 l S Q";
        let with = |state: &str| format!("{unit} {state} {unit} BT ET").into_bytes();
        // A device colour replaces all the colour state before it.
        assert_eq!(replay(&with("1 0 0 SC /Cs1 CS 0 G")), ["0 G"]);
        // A space resets the colour but may keep the pattern state the colour before it left.
        assert_eq!(replay(&with("1 0 0 SC /Pattern CS")), ["1 0 0 SC", "/Pattern CS"]);
        assert_eq!(replay(&with("/Cs1 CS 0.1 SC /Cs1 CS 0.2 SC 2 w")), ["/Cs1 CS", "0.2 SC", "2 w"]);
    }

    #[test]
    fn a_pattern_selection_is_never_moved_into_or_out_of_a_block() {
        // It captures the transform it is written under: the block ends before it.
        let src = b"q 2 0 0 2 0 0 cm 0 0 m 1 1 l S Q /P1 SCN q 2 0 0 2 0 0 cm 0 0 m 1 1 l S Q";
        let s = rewrite(src).unwrap_or_default();
        assert_eq!(s.blocks, 2, "{}", text(&s));
        let out = ops_of(&s.content);
        let at = out.iter().position(|o| o == "/P1 SCN");
        assert!(at.is_some_and(|at| out[..at].iter().filter(|o| *o == "q").count() == out[..at].iter().filter(|o| *o == "Q").count()), "{out:?}");
    }

    #[test]
    fn long_runs_of_state_end_the_block() {
        let unit = "q 0 0 m 1 1 l S Q\n";
        let widths: String = (0..MAX_HELD + 10).map(|i| format!("{i} w /Cs{i} CS ")).collect();
        let src = format!("{unit}{widths}{unit}");
        let s = rewrite(src.as_bytes()).unwrap_or_default();
        assert_eq!((s.units, s.blocks), (2, 2));
        // Every operator is written once: nothing held was lost or doubled.
        assert_eq!(ops_of(&s.content).iter().filter(|o| o.ends_with(" CS")).count(), MAX_HELD + 10);
    }

    #[test]
    fn nothing_merges_under_a_dash_or_an_extgstate() {
        for setup in ["[3 2] 0 d", "/GS0 gs"] {
            let src = format!("{setup} q 0 0 m 1 1 l S Q q 0 0 m 2 2 l S Q");
            assert_eq!(rewrite(src.as_bytes()), None, "{setup}");
        }
        // A solid dash, or a dash inside a block that has ended, stops nothing.
        let src = b"[] 0 d q [1 1] 0 d Q q 0 0 m 1 1 l S Q q 0 0 m 2 2 l S Q";
        assert_eq!(rewrite(src).map(|s| (s.units, s.blocks)), Some((2, 1)));
    }

    #[test]
    fn blocks_that_are_not_units_are_written_as_they_are() {
        // A clip, a nested block, text, an image: none is taken apart.
        let src = b"q 0 0 10 10 re W n 0 0 m 1 1 l S Q q q 0 0 m 1 1 l S Q Q q BT /F1 9 Tf (a) Tj ET Q q /Im0 Do Q";
        let s = rewrite(src).unwrap_or_default();
        assert_eq!(s.units, 1, "only the unit nested in `q q … Q Q`");
        let t = text(&s);
        for want in ["W\nn", "(a) Tj", "/Im0 Do"] {
            assert!(t.contains(want), "{want:?} in {t}");
        }
    }

    #[test]
    fn content_it_cannot_read_exactly_is_left_alone() {
        assert_eq!(rewrite(b"q 0 0 m 1 1 l S Q ) q 0 0 m 1 1 l S Q"), None);
        assert_eq!(rewrite(b""), None);
        assert_eq!(rewrite(b"0 0 m 1 1 l S"), None, "no units");
    }
}
