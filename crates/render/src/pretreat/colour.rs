//! Which colour operators still matter: the renderer's colour state, followed exactly.
//!
//! Each side (stroking, non-stroking) has a colour space, a colour and a pattern, and the
//! renderer's operators set them as follows (vendored hayro, `interpret`):
//!
//! - `G` `RG` `K` (`g` `rg` `k`) set the space and the colour, and clear the pattern;
//! - `SC` (`sc`), and `SCN` (`scn`) without a pattern name, set the colour and clear the pattern;
//! - `CS` (`cs`) sets the space and resets the colour to the space's initial colour; it clears
//!   the pattern only when the new space is not a pattern space, which can't be told without the
//!   page's resources, so the pattern selected before it may still be in force after it.
//!
//! `SCN` (`scn`) with a pattern name captures the whole graphics state where it is (transform,
//! clip, the other side's colour), so it isn't one of these: callers keep it in place as they
//! keep a paint ([`selects_pattern`]).
//!
//! A [`Run`] holds a side's operators since the state was last used, in order, and drops those
//! whose every effect a later one replaced: playing the run's operators in order leaves the same
//! state as playing all of them.

use pdfcraft_content::Op;
use pdfcraft_cos::Object;

/// The side a colour operator sets, and what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Stroke,
    Fill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    /// `G`, `RG`, `K`: space, colour and pattern.
    Device,
    /// `SC`, `SCN` without a name: colour and pattern.
    Colour,
    /// `CS`: space and colour; the pattern only maybe.
    Space,
}

fn effect(op: &[u8]) -> Option<(Side, Effect)> {
    Some(match op {
        b"G" | b"RG" | b"K" => (Side::Stroke, Effect::Device),
        b"SC" | b"SCN" => (Side::Stroke, Effect::Colour),
        b"CS" => (Side::Stroke, Effect::Space),
        b"g" | b"rg" | b"k" => (Side::Fill, Effect::Device),
        b"sc" | b"scn" => (Side::Fill, Effect::Colour),
        b"cs" => (Side::Fill, Effect::Space),
        _ => return None,
    })
}

/// Whether `op` is `SCN` or `scn` naming a pattern (or with any operand that isn't a number,
/// which the renderer may read as one).
pub(super) fn selects_pattern(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"SCN" | b"scn") && op.operands.iter().any(|o| !matches!(o, Object::Int(_) | Object::Real(_)))
}

/// The side `op` sets, when it is a colour operator a [`Run`] follows.
pub(super) fn side(op: &Op) -> Option<Side> {
    effect(&op.op).filter(|_| !selects_pattern(op)).map(|(side, _)| side)
}

struct Entry<T> {
    item: T,
    /// Sets the space (`CS`, or a device operator).
    space: bool,
    /// A later operator set the pattern, so the pattern this one cleared no longer matters.
    pattern_replaced: bool,
}

/// One side's colour operators since the state was last used (see the module documentation).
pub(super) struct Run<T> {
    entries: Vec<Entry<T>>,
}

impl<T> Default for Run<T> {
    fn default() -> Self {
        Self { entries: Vec::new() }
    }
}

impl<T> Run<T> {
    /// Adds `op` (one [`side`] accepts), with `item` standing for it, and hands `dead` the item
    /// of every operator it made dead. `false` (and nothing changed) for any other operator.
    pub(super) fn push(&mut self, op: &[u8], item: T, mut dead: impl FnMut(T)) -> bool {
        let Some((_, effect)) = effect(op) else { return false };
        let gone: fn(&Entry<T>) -> bool = match effect {
            Effect::Device => |_| true,
            Effect::Colour => |e| !e.space,
            Effect::Space => |e| e.space && e.pattern_replaced,
        };
        let mut kept = Vec::with_capacity(self.entries.len() + 1);
        for e in self.entries.drain(..) {
            if gone(&e) {
                dead(e.item);
            } else {
                kept.push(e);
            }
        }
        if effect == Effect::Colour {
            for e in &mut kept {
                e.pattern_replaced = true;
            }
        }
        kept.push(Entry { item, space: effect != Effect::Colour, pattern_replaced: false });
        self.entries = kept;
        true
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Stops following the oldest operator: it stays where it is, as if still in use.
    pub(super) fn forget_oldest(&mut self) {
        if !self.entries.is_empty() {
            self.entries.remove(0);
        }
    }

    /// The operators still in force, in order.
    pub(super) fn items(&self) -> impl Iterator<Item = &T> {
        self.entries.iter().map(|e| &e.item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_content::ops;

    /// The operators of `src` a run keeps.
    fn kept(src: &str) -> Vec<String> {
        let mut run = Run::default();
        for op in ops(src.as_bytes()) {
            assert!(side(&op).is_some(), "{op:?}");
            run.push(&op.op, String::from_utf8_lossy(&src.as_bytes()[op.span.clone()]).into_owned(), |_| {});
        }
        run.items().cloned().collect()
    }

    #[test]
    fn a_later_operator_drops_only_what_it_replaces() {
        assert_eq!(kept("1 0 0 RG /Cs1 CS 0.5 SC 0 1 0 RG"), ["0 1 0 RG"]);
        assert_eq!(kept("/Cs1 CS 0.1 SC /Cs1 CS 0.2 SC"), ["/Cs1 CS", "0.2 SC"]);
        assert_eq!(kept("/Cs1 CS 0.1 SC 0.2 SC"), ["/Cs1 CS", "0.2 SC"]);
    }

    #[test]
    fn a_space_keeps_what_may_still_set_the_pattern() {
        // The colour before a space only matters for the pattern it cleared, which the space may
        // keep; a space before another space cleared the pattern the second one may keep.
        assert_eq!(kept("0.1 SC /Pattern CS"), ["0.1 SC", "/Pattern CS"]);
        assert_eq!(kept("/Cs1 CS /Pattern CS"), ["/Cs1 CS", "/Pattern CS"]);
    }

    #[test]
    fn a_pattern_selection_is_not_followed() {
        let op = ops(b"/P1 SCN").next();
        assert!(op.is_some_and(|op| selects_pattern(&op) && side(&op).is_none()));
    }
}
