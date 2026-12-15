//! SLANet-plus predicts structure tokens and one quadrilateral per step. Only the
//! opening cell tokens have geometry. The PDF supplies all cell contents.
use super::paddle::{Session, normalize};
use super::table::{MAX_TABLE_COLUMNS, MAX_TABLE_ROWS, TABLE_EDGE};
use super::{TableProvider, TableSpan, VisionError, VisionImage, VisionTable, raster_pixels};
use rten::Value;
use std::path::Path;

const EDGE: usize = TABLE_EDGE as usize;
const VOCAB: usize = 50;
const MODEL_SHA256: [u8; 32] = [
    0x77, 0x90, 0xc0, 0xc1, 0x3c, 0xe0, 0x64, 0x78, 0x2c, 0x9d, 0x22, 0xeb, 0xeb, 0x16, 0xb4, 0xda, 0x82, 0x16, 0xf8, 0x3d, 0x3b, 0xa5, 0x76, 0xda,
    0x96, 0x2c, 0x10, 0x6e, 0xf5, 0x83, 0x86, 0xda,
];

pub struct SlanetPlus(Session);

impl SlanetPlus {
    pub fn load(path: &Path) -> Result<Self, VisionError> {
        Session::load(path, 7_782_138, MODEL_SHA256, "x").map(Self)
    }
}

impl TableProvider for SlanetPlus {
    fn revision(&self) -> &'static str {
        "slanet-plus-7790c0c1-2"
    }

    fn recognize(&self, image: VisionImage<'_>, region: usize) -> Result<Option<VisionTable>, VisionError> {
        let (w, h) = (image.width as usize, image.height as usize);
        if w.max(h) > EDGE || image.rgb.len() != 3 * raster_pixels(image.width, image.height)? {
            return Err(VisionError::Raster);
        }
        let mut timer = crate::raster::SelectionTimer::start();
        // The renderer scales the long side. Pad on the bottom and right after BGR normalization.
        let mut pixels = vec![0.0; 3 * EDGE * EDGE];
        for (i, p) in image.rgb.as_chunks::<3>().0.iter().enumerate() {
            for c in 0..3 {
                pixels[c * EDGE * EDGE + i / w * EDGE + i % w] = normalize(c, f32::from(p[2 - c]));
            }
        }
        let tensor = Value::from_shape([1, 3, EDGE, EDGE], pixels).map_err(|_| VisionError::Output)?;
        timer.phase("table-preprocess");
        let [boxes, scores] = self.0.run(tensor, None)?;
        timer.phase("table-inference");
        let (shape, boxes) = boxes.into_shape_vec::<f32, 3>().map_err(|_| VisionError::Output)?;
        let ([batch, steps, vocab], scores) = scores.into_shape_vec::<f32, 3>().map_err(|_| VisionError::Output)?;
        if batch != 1 || steps > 502 || vocab != VOCAB || shape != [1, steps, 8] || !scores.iter().all(|v| v.is_finite()) {
            return Err(VisionError::Output);
        }
        let tokens: Vec<_> =
            scores.as_chunks::<VOCAB>().0.iter().map(|row| (0..VOCAB).max_by(|&a, &b| row[a].total_cmp(&row[b])).unwrap_or(0)).collect();
        let grid = decode(region, [w as f32, h as f32], &tokens, boxes.as_chunks::<8>().0);
        timer.phase("table-postprocess");
        Ok(grid)
    }
}

// Indices in inference.yml after merging the no-span <td></td> token.
const ROW: usize = 5;
const CLOSE_ROW: usize = 6;
const OPEN: usize = 7;
const CELL: usize = 48;
const END: usize = 49;

fn decode(region: usize, size: [f32; 2], tokens: &[usize], boxes: &[[f32; 8]]) -> Option<VisionTable> {
    let end = tokens.iter().position(|&t| t == END)?;
    let tokens = &tokens[..end];
    let (mut rows, mut cols, mut col, mut headers) = (0usize, 0usize, 0usize, 0usize);
    // Per-column first free row accounts for row spans without constructing a dense grid.
    let mut in_row = false;
    let mut until = [0; MAX_TABLE_COLUMNS];
    let mut spans = Vec::new();
    let mut edges = [vec![Vec::new(); MAX_TABLE_COLUMNS + 1], vec![Vec::new(); MAX_TABLE_ROWS + 1]];
    let mut widths = [0; MAX_TABLE_ROWS];
    for (i, &token) in tokens.iter().enumerate() {
        match token {
            2 => headers = rows,
            ROW if in_row => return None,
            ROW => {
                in_row = true;
                rows += 1;
                if rows > MAX_TABLE_ROWS {
                    return None;
                }
                col = 0;
            }
            CLOSE_ROW if in_row => in_row = false,
            CLOSE_ROW => return None,
            OPEN | CELL if !in_row => return None,
            OPEN | CELL => {
                let row = rows.checked_sub(1)?;
                while until.get(col).is_some_and(|&v| v > row) {
                    col += 1;
                }
                let (mut rs, mut cs) = (1, 1);
                if token == OPEN {
                    // A split opening tag can contain both rowspan and colspan, in either order.
                    let mut attrs = tokens[i + 1..].iter();
                    loop {
                        match *attrs.next()? {
                            8 => break,
                            n @ 10..=28 if cs == 1 => cs = n - 8,
                            n @ 29..=47 if rs == 1 => rs = n - 27,
                            _ => return None,
                        }
                    }
                }
                let occupied = until.get_mut(col..col + cs)?;
                if row + rs > MAX_TABLE_ROWS || occupied.iter().any(|&v| v > row) {
                    return None;
                }
                occupied.fill(row + rs);
                for width in &mut widths[row..row + rs] {
                    *width += cs;
                }
                if rs > 1 || cs > 1 {
                    spans.push(TableSpan { rows: row..row + rs, columns: col..col + cs });
                }
                let quad = boxes.get(i)?;
                if !quad.iter().all(|v| v.is_finite()) {
                    return None;
                }
                for (axis, first, last) in [(0, col, col + cs), (1, row, row + rs)] {
                    let points = quad.iter().skip(axis).step_by(2).map(|&v| v * EDGE as f32);
                    let low = points.clone().fold(f32::INFINITY, f32::min);
                    let high = points.fold(f32::NEG_INFINITY, f32::max);
                    if low < high {
                        edges[axis][first].push(low);
                        edges[axis][last].push(high);
                    }
                }
                col += cs;
                cols = cols.max(col);
            }
            _ => {}
        }
    }
    if in_row || rows < 2 || cols < 2 || until.iter().any(|&v| v > rows) || !complete_rows(&widths[..rows], cols, headers, &mut spans) {
        return None;
    }
    // Robustly pool the two sides of each interior boundary across cells.
    let mut boundaries = |axis: usize, n: usize| -> Option<Vec<f32>> {
        let mut lines = vec![0.];
        for values in &mut edges[axis][1..n] {
            values.sort_by(f32::total_cmp);
            let k = values.len();
            lines.push((*values.get(k / 2)? + values[(k - 1) / 2]) * 0.5);
        }
        lines.push(size[axis]);
        Some(lines)
    };
    let table =
        VisionTable { region, rows: boundaries(1, rows)?, columns: boundaries(0, cols)?, header: (0..rows).map(|i| i < headers).collect(), spans };
    table.valid_grid().then_some(table)
}

// A section label sometimes stops one column short of the body grid. Only extend an
// existing, terminal colspan when a majority of rows agree and no rowspan crosses it.
fn complete_rows(widths: &[usize], cols: usize, headers: usize, spans: &mut [TableSpan]) -> bool {
    if widths.iter().filter(|&&w| w == cols).count() <= widths.len() / 2 {
        return false;
    }
    for (row, &width) in widths.iter().enumerate().filter(|&(_, &w)| w != cols) {
        if width + 1 != cols || spans.iter().any(|s| s.rows.contains(&row) && s.rows.len() > 1) {
            return false;
        }
        let Some(last) = spans.iter_mut().find(|s| s.rows.start == row && s.columns.end == width) else { return false };
        if row >= headers && last.columns.start != 0 {
            return false;
        }
        last.columns.end = cols;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_short_terminal_header_or_section_span_can_extend_to_the_body_width() {
        let span = TableSpan { rows: 0..1, columns: 1..3 };
        let mut spans = [span];
        assert!(!complete_rows(&[3, 4, 4], 4, 0, &mut spans));
        assert!(!complete_rows(&[3, 5, 5], 5, 1, &mut spans));
        assert!(!complete_rows(&[3, 4], 4, 1, &mut spans));
        assert!(complete_rows(&[3, 4, 4], 4, 1, &mut spans));
        assert_eq!(spans[0].columns, 1..4);
    }

    #[test]
    fn header_rowspan_and_colspan_use_only_opening_tokens() {
        let tokens = [1, ROW, OPEN, 29, 8, 9, OPEN, 10, 8, 9, 6, 2, 3, ROW, CELL, CELL, 6, 4, END];
        let mut boxes = [[0.; 8]; 19];
        let rect = |a, b, c, d| [a, b, c, b, c, d, a, d];
        boxes[2] = rect(0., 0., 0.25, 1.);
        boxes[6] = rect(0.25, 0., 1., 0.5);
        boxes[14] = rect(0.25, 0.5, 0.75, 1.);
        boxes[15] = rect(0.75, 0.5, 1., 1.);
        let table = decode(0, [488., 488.], &tokens, &boxes).unwrap();
        assert_eq!(table.columns, [0., 122., 366., 488.]);
        assert_eq!(table.rows, [0., 244., 488.]);
        assert_eq!(table.header, [true, false]);
        assert_eq!(table.spans.len(), 2);
        assert!(decode(0, [488., 488.], &tokens[..18], &boxes).is_none());
        let mut late = tokens;
        late.swap(15, 16);
        let mut late_boxes = boxes;
        late_boxes.swap(15, 16);
        assert!(decode(0, [488., 488.], &late, &late_boxes).is_none());
        let mut unclosed = tokens;
        unclosed[16] = END;
        assert!(decode(0, [488., 488.], &unclosed, &boxes).is_none());
        boxes[14][0] = f32::NAN;
        assert!(decode(0, [488., 488.], &tokens, &boxes).is_none());
    }
}
