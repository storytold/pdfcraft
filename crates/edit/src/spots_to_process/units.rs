//! A page and its annotations' appearances are converted whole or not at all: their streams share
//! colour state, so converting part of them would leave operators in a space that is gone.
//!
//! A unit with any doubt (a stream that can't be read or followed, or a Type 3 glyph that may set
//! colours in a converted space) is refused when it would change anything. A stream drawn by more
//! than one unit is converted only when every unit drawing it gives it the same rewrite and none
//! of them is refused; otherwise all of them are refused, until no more are.

use std::collections::BTreeMap;
use std::sync::Arc;

use pdfcraft_cos::ObjRef;

use super::SpotsConverted;

/// A stream's new decoded bytes, shared by every unit that gives the same ones, and how many
/// colour operators they rewrite.
pub(super) type Rewrite = (Arc<Vec<u8>>, usize);

/// One page and its annotations' appearances, as walked.
#[derive(Default)]
pub(super) struct Unit {
    pub(super) page: Option<ObjRef>,
    /// Each stream walked and its rewrite (`None`: unchanged).
    pub(super) streams: BTreeMap<ObjRef, Option<Rewrite>>,
    /// Why converting this unit would be unsafe, should it change anything.
    pub(super) doubts: Vec<(Option<ObjRef>, String)>,
    /// Streams whose content paints lose their overprint if the unit is converted.
    pub(super) overprinted: Vec<ObjRef>,
}

impl Unit {
    fn changes(&self) -> bool {
        self.streams.values().any(Option::is_some)
    }
}

/// The rewrites of every unit that converts, and the refusals of the rest.
pub(super) fn settle(units: Vec<Unit>, report: &mut SpotsConverted) -> BTreeMap<ObjRef, Rewrite> {
    let mut failed: Vec<bool> = units.iter().map(|u| u.changes() && !u.doubts.is_empty()).collect();
    for u in units.iter().filter(|u| u.changes()) {
        for (at, why) in &u.doubts {
            report.refuse(*at, b"", format!("{why}, so none of its page was converted"));
        }
    }
    let mut users: BTreeMap<ObjRef, Vec<usize>> = BTreeMap::new();
    for (i, u) in units.iter().enumerate() {
        for at in u.streams.keys() {
            users.entry(*at).or_default().push(i);
        }
    }
    // Each pass refuses at least one more unit or ends.
    loop {
        let mut more = false;
        for (at, list) in &users {
            let rewrite = |i: &usize| units.get(*i).and_then(|u| u.streams.get(at));
            if !list.iter().any(|i| rewrite(i).is_some_and(Option::is_some)) {
                continue;
            }
            let first = list.first().and_then(rewrite);
            let agree = list.iter().all(|i| rewrite(i) == first);
            if agree && !list.iter().any(|i| failed.get(*i).copied().unwrap_or(true)) {
                continue;
            }
            let why = if agree {
                "a stream it draws is also drawn by a page that could not be converted, so none of its page was converted"
            } else {
                "a stream it draws is drawn elsewhere under different colour states, so none of its page was converted"
            };
            for i in list {
                if let Some(f) = failed.get_mut(*i)
                    && !*f
                {
                    *f = true;
                    more = true;
                    report.refuse(units.get(*i).and_then(|u| u.page), b"", why.into());
                }
            }
        }
        if !more {
            break;
        }
    }
    let mut out = BTreeMap::new();
    for (u, _) in units.into_iter().zip(failed).filter(|(_, f)| !f) {
        for at in u.overprinted {
            report.overprinted(at);
        }
        out.extend(u.streams.into_iter().filter_map(|(at, r)| r.map(|r| (at, r))));
    }
    out
}
