// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Choices the XFA specification leaves open, each with the reading the layout takes by default
//! ([`LayoutOptions`]).

/// Choices for readings of XFA 3.3 that the specification leaves open. The defaults are the
/// readings the layout takes when none is given ([`crate::layout`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LayoutOptions {
    /// How many times a leader or trailer with no `<occur>` of its own is used.
    pub leader_without_occur: LeaderWithoutOccur,
    /// Which of the nested subforms an overflow breaks lay their leaders and trailers.
    pub nested_overflow: NestedOverflow,
    /// Where a `breakBefore` or `breakAfter` lays its leader and trailer.
    pub break_leaders: BreakLeaders,
    /// Whether moving a subform on whole, before any of it is placed, splits its container.
    pub moved_whole: MovedWhole,
    /// What a break through a tall draw's text keeps when it can't keep both its orphans and
    /// its widows.
    pub line_conflict: LineConflict,
}

impl LayoutOptions {
    /// Set [`Self::leader_without_occur`].
    #[must_use]
    pub const fn with_leader_without_occur(mut self, v: LeaderWithoutOccur) -> Self {
        self.leader_without_occur = v;
        self
    }

    /// Set [`Self::nested_overflow`].
    #[must_use]
    pub const fn with_nested_overflow(mut self, v: NestedOverflow) -> Self {
        self.nested_overflow = v;
        self
    }

    /// Set [`Self::break_leaders`].
    #[must_use]
    pub const fn with_break_leaders(mut self, v: BreakLeaders) -> Self {
        self.break_leaders = v;
        self
    }

    /// Set [`Self::moved_whole`].
    #[must_use]
    pub const fn with_moved_whole(mut self, v: MovedWhole) -> Self {
        self.moved_whole = v;
        self
    }

    /// Set [`Self::line_conflict`].
    #[must_use]
    pub const fn with_line_conflict(mut self, v: LineConflict) -> Self {
        self.line_conflict = v;
        self
    }
}

/// Overflow leaders and trailers are laid where a subform is split (XFA 3.3 pp. 318-320); the
/// specification does not say whether a container is split when the subform that does not fit
/// moves on whole, before any of it is placed (a row moved to the next area, between two rows).
/// Room is kept for the trailer all the same (p. 320), so the default lays it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum MovedWhole {
    /// Nothing is split: no overflow leader or trailer is laid for that move.
    NotSplit,
    /// The containers holding content in the area being left are split: the innermost of those
    /// lays its leaders and trailers.
    #[default]
    ContainerSplits,
}

/// An overflow leader or trailer is used until its `occur` maximum is spent (XFA 3.3 p. 322),
/// but the specification does not say what a subform with no `<occur>` element allows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum LeaderWithoutOccur {
    /// No limit: the leader or trailer opens or closes every part. A header row or a "continued"
    /// note is usually meant for every page, and Designer writes no `<occur>` for one.
    #[default]
    Unlimited,
    /// Once, the default `occur` maximum of a subform.
    Once,
}

/// When an overflow breaks nested flowed subforms together, each of them may assert leaders and
/// trailers (XFA 3.3 pp. 323-326 cover inheritance, not several asserting at once).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum NestedOverflow {
    /// The innermost subform alone: its own leader and trailer, or once those are spent or when
    /// it has none, the nearest enclosing subform's (p. 325). One leader and one trailer per
    /// overflow.
    #[default]
    Innermost,
    /// The innermost as above, and each enclosing subform that asserts leaders or trailers of its
    /// own lays those too: trailers innermost first, leaders outermost first.
    EachAsserting,
}

/// XFA 3.3 places break leaders and trailers two ways: pp. 314-317 put the leader in the area
/// being left and the trailer in the new one, while pp. 363-365 (with the worked "continued
/// overleaf" examples) put the trailer in the area being left and the leader in the new one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum BreakLeaders {
    /// pp. 363-365: the trailer before the move, the leader after it.
    #[default]
    TrailerThenLeader,
    /// pp. 314-317: the leader before the move, the trailer after it.
    LeaderThenTrailer,
}

/// What a break through a tall draw's text keeps when the draw's lines still to place are fewer
/// than its `orphans` and `widows` together. XFA 3.3 ("para") gives both counts and doesn't say
/// which yields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum LineConflict {
    /// Both: the draw moves on whole; one that starts its content area breaks where the break
    /// falls.
    #[default]
    MoveWhole,
    /// The widows, with the lines left over above the break. Only orphans that fit above the
    /// break yield: a draw whose orphans don't fit moves on whole, as with [`Self::MoveWhole`].
    KeepWidows,
    /// The orphans, with the lines left over below the break.
    KeepOrphans,
}
