//! Region content: a page's content with the paths that cannot paint inside a box taken out.
//!
//! When the renderer draws a tile, it skips every path whose painted area misses the tile
//! (`may_paint_canvas` in the vendored hayro), but it still reads and transforms all of them. A
//! region page holds only the paths that can reach its box, so a tile inside the box costs what
//! its neighbourhood costs, not what the whole page costs.
//!
//! The test here is the renderer's own, made larger: the box of a path's points and control
//! points, grown by its stroke's reach and the renderer's slack in the path's space, mapped to
//! page space, then grown by the renderer's antialiasing margin and one pixel more at the smallest
//! scale the region is used at. The renderer widens strokes thinner than a pixel to a pixel: the
//! reach here is that of the widest stroke it can draw at that scale. So for any tile inside the
//! box at that scale or larger, a path left out is one the renderer would skip anyway, and the
//! region page paints the same pixels as the page.
//!
//! Only path paints are ever left out. Clips, text, images, shadings, forms, marked content and
//! every operator this module doesn't know are kept. State operators made dead by a later one of
//! their kind (with no paint between them) are dropped, and `q … Q` blocks left with no paint are
//! dropped whole: neither changes what is painted.

use std::ops::Range;

use pdfcraft_content::{Matrix, Op, ops};

use super::colour::{self, Run, Side};
use super::structural::{PAINT, PATH};

/// How far beyond a path the renderer's stroke and fill tolerance can reach, in its user space
/// (hayro `DRAW_SLACK`).
const DRAW_SLACK: f64 = 0.5;
/// The renderer's antialiasing margin, in device pixels, plus one pixel of safety.
const DEVICE_MARGIN: f64 = 3.0;
/// The thinnest line width the renderer draws (hayro clamps smaller widths up to it).
const MIN_LINE_WIDTH: f64 = 0.01;
/// The stroke operators (the rest of [`PAINT`] only fill).
const STROKES: [&[u8]; 6] = [b"S", b"s", b"B", b"B*", b"b", b"b*"];

/// What the cull produced.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Culled {
    pub content: Vec<u8>,
    /// Paths kept and left out.
    pub kept: u64,
    pub dropped: u64,
}

/// The colour operators a side's run follows at most; older ones are kept as if in use.
const MAX_RUN: usize = 64;

/// State operators other than colour that a later one of their kind makes dead (`Slot` indexes
/// [`Pending::slots`]).
#[derive(Clone, Copy)]
enum Slot {
    Width,
    Cap,
    Join,
    Miter,
    Dash,
    Intent,
    Flatness,
}

const SLOTS: usize = 7;

/// The slot `op` writes.
fn slot(op: &[u8]) -> Option<Slot> {
    Some(match op {
        b"w" => Slot::Width,
        b"J" => Slot::Cap,
        b"j" => Slot::Join,
        b"M" => Slot::Miter,
        b"d" => Slot::Dash,
        b"ri" => Slot::Intent,
        b"i" => Slot::Flatness,
        _ => return None,
    })
}

/// State operators written since the state was last used by something that may paint.
#[derive(Default)]
struct Pending {
    slots: [Option<Range<usize>>; SLOTS],
    stroke: Run<Range<usize>>,
    fill: Run<Range<usize>>,
}

/// A `q` level of the output.
struct Frame {
    /// Where its `q` was written, and how many dead ranges there were then.
    start: usize,
    dead: usize,
    /// Something inside it (at any depth) may paint.
    painted: bool,
    /// The enclosing level's state operators not yet used, while nothing inside paints.
    pending: Pending,
}

/// The graphics state the cull follows.
#[derive(Clone, Copy)]
struct Gs {
    ctm: Matrix,
    width: f64,
    miter: f64,
    /// A `gs` may have set the line width or miter limit: strokes are kept.
    unknown_stroke: bool,
}

/// The path being built: its source spans and the box of its points.
#[derive(Default)]
struct Path {
    spans: Vec<Range<usize>>,
    bbox: Option<[f64; 4]>,
    /// Points that couldn't be read, or a clip: the path is kept.
    keep: bool,
}

impl Path {
    fn add(&mut self, x: f64, y: f64) {
        let b = self.bbox.get_or_insert([x, y, x, y]);
        *b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }

    fn take(&mut self, op: &Op) {
        let pts: Option<Vec<f64>> = match op.op.as_slice() {
            b"m" | b"l" => op.nums::<2>().map(|v| v.to_vec()),
            b"c" => op.nums::<6>().map(|v| v.to_vec()),
            b"v" | b"y" => op.nums::<4>().map(|v| v.to_vec()),
            b"re" => op.nums::<4>().map(|[x, y, w, h]| vec![x, y, x + w, y + h]),
            _ => Some(Vec::new()),
        };
        match pts {
            Some(pts) => {
                for p in pts.chunks_exact(2) {
                    self.add(p[0], p[1]);
                }
            }
            None => self.keep = true,
        }
        self.spans.push(op.span.clone());
    }
}

struct Culler<'a> {
    data: &'a [u8],
    region: [f64; 4],
    min_scale: f64,
    out: Vec<u8>,
    /// Ranges of `out` to leave out at the end (dead state operators).
    dead: Vec<Range<usize>>,
    frames: Vec<Frame>,
    pending: Pending,
    gs: Gs,
    saved: Vec<Gs>,
    path: Path,
    in_text: bool,
    kept: u64,
    dropped: u64,
}

impl Culler<'_> {
    fn write(&mut self, span: Range<usize>) -> Option<Range<usize>> {
        let at = self.out.len();
        self.out.extend_from_slice(self.data.get(span)?);
        self.out.push(b'\n');
        Some(at..self.out.len())
    }

    /// Something that may paint was written: every state set before it is in use. The enclosing
    /// levels' pending state is in use too: their frames are marked painted (here, and by `pop`
    /// as each closes), and a painted frame's pending state is never restored.
    fn painted(&mut self) {
        self.pending = Pending::default();
        if let Some(f) = self.frames.last_mut() {
            f.painted = true;
        }
    }

    /// Writes `op` as something that may paint.
    fn keep(&mut self, op: &Op) -> Option<()> {
        self.flush_path()?;
        self.write(op.span.clone())?;
        self.painted();
        Some(())
    }

    /// Writes a path interrupted by another operator as it stands. The renderer may still go on
    /// with the same path after the interruption, so the rest of it, and its paint, are kept.
    fn flush_path(&mut self) -> Option<()> {
        if self.path.spans.is_empty() {
            return Some(());
        }
        let path = std::mem::replace(&mut self.path, Path { keep: true, ..Path::default() });
        for span in path.spans {
            self.write(span)?;
        }
        self.painted();
        Some(())
    }

    /// Whether the path painted by `op` (`n`, or one of [`PAINT`]) can paint inside the region.
    fn reaches(&self, op: &[u8]) -> bool {
        let Some(b) = self.path.bbox.filter(|_| !self.path.keep && op != b"n") else { return true };
        let mut reach = 0.0;
        if STROKES.contains(&op) {
            if self.gs.unknown_stroke || !self.gs.miter.is_finite() || !self.gs.width.is_finite() {
                return true;
            }
            // The widest the renderer may draw the stroke: its width, or a pixel at the smallest
            // scale, whichever is wider.
            let [a, b, c, d, _, _] = self.gs.ctm.0;
            let s1 = a * a + b * b + c * c + d * d;
            let det = (a * d - b * c).abs();
            let max_sv = ((s1 + (s1 * s1 - 4.0 * det * det).max(0.0).sqrt()) / 2.0).sqrt();
            let min_sv = if max_sv > 0.0 { det / max_sv } else { 0.0 };
            if min_sv.is_nan() || min_sv <= 0.0 {
                return true;
            }
            let width = self.gs.width.max(MIN_LINE_WIDTH).max(1.0 / (min_sv * self.min_scale));
            reach = width / 2.0 * self.gs.miter.abs().max(std::f64::consts::SQRT_2);
        }
        let grow = reach + DRAW_SLACK;
        let user = [b[0] - grow, b[1] - grow, b[2] + grow, b[3] + grow];
        let page = self.gs.ctm.bbox(user);
        let m = DEVICE_MARGIN / self.min_scale;
        let page = [page[0] - m, page[1] - m, page[2] + m, page[3] + m];
        let r = self.region;
        !page.iter().all(|v| v.is_finite()) || (page[0] < r[2] && page[2] > r[0] && page[1] < r[3] && page[3] > r[1])
    }

    fn paint(&mut self, op: &Op) -> Option<()> {
        if self.reaches(&op.op) {
            let path = std::mem::take(&mut self.path);
            for span in path.spans {
                self.write(span)?;
            }
            self.write(op.span.clone())?;
            self.painted();
            self.kept += 1;
        } else {
            self.path = Path::default();
            self.dropped += 1;
        }
        Some(())
    }

    fn state(&mut self, op: &Op, own: Slot) -> Option<()> {
        self.flush_path()?;
        if let Some(r) = self.pending.slots[own as usize].take() {
            self.dead.push(r);
        }
        let r = self.write(op.span.clone())?;
        self.pending.slots[own as usize] = Some(r);
        match op.op.as_slice() {
            b"w" => self.gs.width = op.num_back(0).unwrap_or(f64::NAN),
            b"M" => self.gs.miter = op.num_back(0).unwrap_or(f64::NAN),
            _ => {}
        }
        Some(())
    }

    fn colour(&mut self, op: &Op, side: Side) -> Option<()> {
        self.flush_path()?;
        let r = self.write(op.span.clone())?;
        let run = match side {
            Side::Stroke => &mut self.pending.stroke,
            Side::Fill => &mut self.pending.fill,
        };
        let dead = &mut self.dead;
        run.push(&op.op, r, |r| dead.push(r));
        if run.len() > MAX_RUN {
            run.forget_oldest();
        }
        Some(())
    }

    fn push(&mut self, op: &Op) -> Option<()> {
        self.flush_path()?;
        let start = self.out.len();
        self.write(op.span.clone())?;
        let pending = std::mem::take(&mut self.pending);
        self.frames.push(Frame { start, dead: self.dead.len(), painted: false, pending });
        self.saved.push(self.gs);
        Some(())
    }

    fn pop(&mut self, op: &Op) -> Option<()> {
        self.flush_path()?;
        if let Some(gs) = self.saved.pop() {
            self.gs = gs;
        }
        match self.frames.pop() {
            Some(f) if !f.painted => {
                // Nothing in the block paints: it has no effect.
                self.out.truncate(f.start);
                self.dead.truncate(f.dead);
                self.pending = f.pending;
            }
            Some(_) => {
                self.write(op.span.clone())?;
                self.pending = Pending::default();
                if let Some(parent) = self.frames.last_mut() {
                    parent.painted = true;
                }
            }
            // An unmatched `Q`: kept as the renderer reads it.
            None => self.keep(op)?,
        }
        Some(())
    }

    fn take(&mut self, op: &Op) -> Option<()> {
        let name = op.op.as_slice();
        match name {
            b"q" => self.push(op),
            b"Q" => self.pop(op),
            b"cm" => {
                self.flush_path()?;
                if let Some(m) = Matrix::from_operands(op.operands.get(op.operands.len().saturating_sub(6)..)?) {
                    self.gs.ctm = m.then(&self.gs.ctm);
                } else {
                    // A matrix the renderer may read differently: nothing after it is left out.
                    self.gs.ctm = Matrix([f64::NAN; 6]);
                }
                self.write(op.span.clone())?;
                Some(())
            }
            _ if self.in_text => {
                self.in_text = name != b"ET";
                self.keep(op)
            }
            b"BT" => {
                self.in_text = true;
                self.keep(op)
            }
            _ if PATH.contains(&name) => {
                self.path.take(op);
                Some(())
            }
            b"W" | b"W*" => {
                self.path.keep = true;
                self.path.spans.push(op.span.clone());
                Some(())
            }
            _ if PAINT.contains(&name) || name == b"n" => self.paint(op),
            b"gs" => {
                self.gs.unknown_stroke = true;
                self.keep(op)
            }
            _ => match (slot(name), colour::side(op)) {
                (Some(s), _) => self.state(op, s),
                (None, Some(side)) => self.colour(op, side),
                // Everything else, a pattern selection included, is kept as it stands.
                (None, None) => self.keep(op),
            },
        }
    }
}

/// The content of `data` (a page's decoded content, in the page's default user space) that can
/// paint inside `region` (in that space) when drawn at `min_scale` device pixels per unit or
/// more. `None` when the content can't be read exactly as the renderer reads it.
pub(crate) fn cull(data: &[u8], region: [f64; 4], min_scale: f64) -> Option<Culled> {
    if min_scale.is_nan() || min_scale <= 0.0 || !min_scale.is_finite() || !region.iter().all(|v| v.is_finite()) {
        return None;
    }
    let mut c = Culler {
        data,
        region,
        min_scale,
        out: Vec::with_capacity(data.len() / 4),
        dead: Vec::new(),
        frames: Vec::new(),
        pending: Pending::default(),
        gs: Gs { ctm: Matrix::IDENTITY, width: 1.0, miter: 10.0, unknown_stroke: false },
        saved: Vec::new(),
        path: Path::default(),
        in_text: false,
        kept: 0,
        dropped: 0,
    };
    let mut reader = ops(data);
    for op in reader.by_ref() {
        c.take(&op)?;
    }
    c.flush_path()?;
    if reader.skipped() > 0 || reader.ambiguous_images() > 0 {
        return None;
    }
    let mut dead = std::mem::take(&mut c.dead);
    dead.sort_unstable_by_key(|r| r.start);
    let mut content = Vec::with_capacity(c.out.len());
    let mut at = 0;
    for r in dead {
        if r.start >= at {
            content.extend_from_slice(c.out.get(at..r.start)?);
            at = r.end;
        }
    }
    content.extend_from_slice(c.out.get(at..)?);
    Some(Culled { content, kept: c.kept, dropped: c.dropped })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(c: &Culled) -> String {
        String::from_utf8_lossy(&c.content).into_owned()
    }

    #[test]
    fn paths_far_from_the_region_are_left_out() {
        let src = b"q 1 0 0 1 0 0 cm 0 0 m 10 10 l S 500 500 m 510 510 l S 0 0 1 1 re f 600 0 1 1 re f Q";
        let c = cull(src, [0.0, 0.0, 100.0, 100.0], 1.0).unwrap_or_default();
        assert_eq!((c.kept, c.dropped), (2, 2));
        let t = text(&c);
        assert!(t.contains("0 0 m") && !t.contains("500 500 m") && !t.contains("600 0 1 1 re"), "{t}");
    }

    #[test]
    fn the_transform_and_the_stroke_reach_count() {
        // Drawn at 100,100 by its matrix, and reaching the region only through its width.
        let src = b"q 1 0 0 1 100 100 cm 0 0 m 1 0 l S Q";
        assert_eq!(cull(src, [50.0, 50.0, 150.0, 150.0], 1.0).map(|c| c.kept), Some(1));
        assert_eq!(cull(src, [0.0, 0.0, 50.0, 50.0], 1.0).map(|c| c.kept), Some(0));
        let wide = b"40 w q 1 0 0 1 100 100 cm 0 0 m 1 0 l S Q";
        assert_eq!(cull(wide, [0.0, 0.0, 85.0, 85.0], 1.0).map(|c| c.kept), Some(1));
        // A hairline at a small scale is drawn a pixel wide: its reach grows as the scale falls.
        let thin = b"0 w q 0.01 0 0 0.01 100 100 cm 0 0 m 1 0 l S Q";
        assert_eq!(cull(thin, [0.0, 0.0, 90.0, 90.0], 1.0).map(|c| c.kept), Some(0));
        assert_eq!(cull(thin, [0.0, 0.0, 90.0, 90.0], 0.1).map(|c| c.kept), Some(1));
    }

    #[test]
    fn what_may_paint_without_a_path_is_kept() {
        let src = b"q 0 0 1 1 re W n Q BT /F1 9 Tf 900 900 Td (a) Tj ET q 1 0 0 1 900 900 cm /Im0 Do Q /Sh0 sh /GS0 gs 900 900 m 901 901 l S";
        let c = cull(src, [0.0, 0.0, 10.0, 10.0], 1.0).unwrap_or_default();
        let t = text(&c);
        for want in ["W\nn", "(a) Tj", "/Im0 Do", "/Sh0 sh", "/GS0 gs", "901 901 l"] {
            assert!(t.contains(want), "{want:?} in {t}");
        }
    }

    #[test]
    fn blocks_and_state_left_unused_go() {
        let src = b"1 0 0 RG 2 w q 1 0 0 1 900 900 cm 0 0 1 RG 0 0 m 1 1 l S Q 0 1 0 RG 3 w 0 0 m 1 1 l S";
        let t = text(&cull(src, [0.0, 0.0, 10.0, 10.0], 1.0).unwrap_or_default());
        // The block painting far away is gone, and so is the state the later state replaced.
        assert!(!t.contains("900 900 cm") && !t.contains("1 0 0 RG") && !t.contains("2 w"), "{t}");
        assert!(t.contains("0 1 0 RG") && t.contains("3 w") && t.contains("1 1 l"), "{t}");
    }

    #[test]
    fn a_colour_used_by_a_paint_stays() {
        let src = b"1 0 0 RG 0 0 m 1 1 l S 0 1 0 RG 900 900 m 901 901 l S 0 0 1 RG 2 2 m 3 3 l S";
        let t = text(&cull(src, [0.0, 0.0, 10.0, 10.0], 1.0).unwrap_or_default());
        assert!(t.contains("1 0 0 RG") && !t.contains("0 1 0 RG") && t.contains("0 0 1 RG"), "{t}");
    }

    #[test]
    fn colour_state_goes_only_when_a_later_operator_replaced_all_of_it() {
        let near = "0 0 m 1 1 l S";
        let culled = |state: &str| text(&cull(format!("{state} {near}").as_bytes(), [0.0, 0.0, 10.0, 10.0], 1.0).unwrap_or_default());
        let t = culled("/Cs1 CS 0.1 SC /Cs1 CS 0.2 SC");
        assert!(!t.contains("0.1 SC") && t.matches("/Cs1 CS").count() == 1 && t.contains("0.2 SC"), "{t}");
        // A space resets the colour but may keep the pattern state the colour before it left,
        // and a pattern selection captures the state where it is: both stay.
        for state in ["0.5 SC /Pattern CS", "0.5 SC /P1 SCN /Pattern CS", "/Cs1 CS /Pattern CS"] {
            let t = culled(state);
            assert!(ops(state.as_bytes()).all(|op| t.contains(&state[op.span])), "{state}: {t}");
        }
    }

    #[test]
    fn a_path_interrupted_by_state_is_kept_to_its_paint() {
        // The renderer may draw the near segment with the far one's paint.
        let src = b"0 0 m 1 1 l 2 w 900 900 m 901 901 l S";
        let t = text(&cull(src, [0.0, 0.0, 10.0, 10.0], 1.0).unwrap_or_default());
        assert!(t.contains("1 1 l") && t.contains("901 901 l") && t.ends_with("S\n"), "{t}");
    }

    #[test]
    fn content_it_cannot_read_exactly_is_refused() {
        assert_eq!(cull(b"0 0 m 1 1 l S )", [0.0, 0.0, 1.0, 1.0], 1.0), None);
        assert_eq!(cull(b"0 0 m 1 1 l S", [0.0, 0.0, 1.0, 1.0], 0.0), None);
        assert_eq!(cull(b"0 0 m 1 1 l S", [0.0, 0.0, f64::NAN, 1.0], 1.0), None);
    }

    /// Content a writer got wrong or made to hurt: unbalanced and deep nesting, operators short
    /// of operands, numbers past any range. The rewrite and the cull end, and the cull keeps what
    /// it can't place.
    #[test]
    fn hostile_content_ends_and_keeps_what_it_cannot_place() {
        let deep = "q ".repeat(100_000) + "0 0 m 1 1 l S " + &"Q ".repeat(100_001);
        let cases: [&[u8]; 8] = [
            b"Q Q Q 0 0 m 1 1 l S",
            deep.as_bytes(),
            b"1e308 1e308 m -1e308 0 l S 0 0 m 1e400 1 l S",
            b"1 0 0 1 0 cm 900 900 m 901 901 l S",
            b"0 0 0 0 0 0 cm 900 900 m 901 901 l S",
            b"0 0 m q 900 900 m 901 901 l S Q",
            b"BT 900 900 m 901 901 l S",
            b"0 0 3 re f 900 900 m S /NaN w M 900 900 m 901 901 l S",
        ];
        for case in cases {
            let _ = super::super::structural::rewrite(case);
            let c = cull(case, [0.0, 0.0, 10.0, 10.0], 1.0);
            assert!(c.is_some(), "{:?}", String::from_utf8_lossy(&case[..case.len().min(40)]));
        }
        // A matrix that can't be read, one that collapses the page, a miter limit or width
        // that isn't a number: what follows is kept, however far it seems to be.
        for case in [&cases[3], &cases[4], &cases[7]] {
            assert!(text(&cull(case, [0.0, 0.0, 10.0, 10.0], 1.0).unwrap_or_default()).contains("901 901 l"));
        }
    }
}
