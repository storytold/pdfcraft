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
    /// Which page areas get the pages short of their `occur min` once the body is laid out.
    pub page_minimums: PageMinimums,
    /// How many instances of the first member a `choice` set keeps when the form has no data.
    pub choice_initial: ChoiceInitial,
    /// How many instances of the member a `choice` set keeps when the data picks it.
    pub choice_instances: ChoiceInstances,
    /// What `occur max` a page area or page set has when its `<occur>` gives none.
    pub page_occur_max: PageOccurMax,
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

    /// Set [`Self::page_minimums`].
    #[must_use]
    pub const fn with_page_minimums(mut self, v: PageMinimums) -> Self {
        self.page_minimums = v;
        self
    }

    /// Set [`Self::choice_initial`].
    #[must_use]
    pub const fn with_choice_initial(mut self, v: ChoiceInitial) -> Self {
        self.choice_initial = v;
        self
    }

    /// Set [`Self::choice_instances`].
    #[must_use]
    pub const fn with_choice_instances(mut self, v: ChoiceInstances) -> Self {
        self.choice_instances = v;
        self
    }

    /// Set [`Self::page_occur_max`].
    #[must_use]
    pub const fn with_page_occur_max(mut self, v: PageOccurMax) -> Self {
        self.page_occur_max = v;
        self
    }
}

/// Overflow leaders and trailers are laid where a subform is split (XFA 3.3 pp. 318-320); the
/// specification does not say whether a container is split when the subform that does not fit
/// moves on whole, before any of it is placed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum MovedWhole {
    /// Nothing is split: no overflow leader or trailer is laid for that move.
    #[default]
    NotSplit,
    /// The containers holding content in the area being left are split: the innermost of those
    /// lays its leaders and trailers.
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

/// Which page areas get the pages short of their `occur min` once the body is laid out.
/// XFA 3.3 p. 300 adds those pages as layout descends into a page area. It does not say what a
/// page area owes when the body never descends into it: one a break passes over, or one behind
/// the walk when the body ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PageMinimums {
    /// The page area the body ends on, less the pages it made in this run, then each page area
    /// left in that run, innermost page set first: the ones layout would descend into next.
    #[default]
    RestOfRun,
    /// Every page area short of its minimum over the whole layout, in template order.
    EveryArea,
}

/// With no data, a `choice` set keeps its first member (XFA 3.3 p. 349). The worked example and
/// its figure (pp. 350-351) make that member as many times as its own `initial` asks, while
/// p. 340 says `initial` is ignored for the children of a `choice` set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChoiceInitial {
    /// pp. 349-351: the first member's own `initial`. The worked example is the one place the
    /// specification shows the result, and p. 349 sets aside only the other members' counts.
    #[default]
    MemberInitial,
    /// p. 340: one instance, whatever the member's `initial`.
    One,
}

/// When the data picks a `choice` set's member (XFA 3.3 p. 349), the specification does not say
/// how many instances of it are made: p. 852 limits a `choice` set to one member, which counts
/// members rather than instances, while p. 349 speaks of one being copied. Its `min` and
/// `initial` don't count either way (pp. 340, 344).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChoiceInstances {
    /// p. 852: as many as the data holds, up to the member's maximum, as for any repeating
    /// subform; the choice picks which member, not how many of it.
    #[default]
    AsData,
    /// p. 349: one instance, whatever the data holds.
    One,
}

/// A page area's or page set's `<occur>` without a `max`: the `occur` element's own default is
/// its `min`, at least one (XFA 3.3 p. 786), while the page-set chapter gives page areas and page
/// sets a default `max` of -1, unbounded (pp. 298-302). The specification does not say which wins
/// when the element is there but its `max` is not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PageOccurMax {
    /// p. 786: its `min`, at least one.
    #[default]
    MinOrOne,
    /// pp. 298-302: unbounded, as with no `<occur>` at all.
    Unbounded,
}
