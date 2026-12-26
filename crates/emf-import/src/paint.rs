// Copyright (c) 2026 Ken Mantle (KenM76). MIT; adapted from pdfcer's emf_import/draw.rs and shapes.rs.
//! Filled and stroked paths.

use craft_metafile::{Cap, Join, LineStyle, PlacedItem};

use crate::EmfImportError;
use crate::emit::Emitter;

/// Most dash entries written for one stroke.
const MAX_DASHES: usize = 64;

impl Emitter<'_> {
    /// A path with its fill and stroke, inside its clips. GDI fills first and strokes on top.
    pub(crate) fn path_item(&mut self, item: &PlacedItem) -> Result<(), EmfImportError> {
        let PlacedItem::Path { path, fill, stroke, line, even_odd, region, clips } = item else { return Ok(()) };
        let fill = fill.filter(|c| c[3] > 0);
        let stroke = stroke.filter(|(c, w)| c[3] > 0 && w.is_finite() && *w >= 0.0);
        if fill.is_none() && stroke.is_none() {
            return Ok(());
        }
        self.begin(region.as_ref(), clips);
        match (fill, stroke) {
            (Some(f), Some((s, w))) if f[3] == s[3] => {
                self.alpha(f[3])?;
                self.canvas.colour(f, false);
                self.set_stroke(s, w, line);
                self.canvas.path(path);
                self.canvas.op(if *even_odd { "B*" } else { "B" });
            }
            (f, s) => {
                // Each paint keeps its own alpha: the fill's state must not reach the stroke.
                let isolate = f.is_some() && s.is_some();
                if let Some(f) = f {
                    if isolate {
                        self.canvas.op("q");
                    }
                    self.alpha(f[3])?;
                    self.canvas.colour(f, false);
                    self.canvas.path(path);
                    self.canvas.op(if *even_odd { "f*" } else { "f" });
                    if isolate {
                        self.canvas.op("Q");
                    }
                }
                if let Some((s, w)) = s {
                    self.alpha(s[3])?;
                    self.set_stroke(s, w, line);
                    self.canvas.path(path);
                    self.canvas.op("S");
                }
            }
        }
        self.end();
        Ok(())
    }

    /// Stroke colour, width and line style.
    fn set_stroke(&mut self, colour: [u8; 4], width: f64, line: &LineStyle) {
        self.canvas.colour(colour, true);
        self.canvas.num(width);
        self.canvas.op("w");
        self.line_style(line);
    }

    /// `J`, `j`, `M` and `d` for a stroke.
    fn line_style(&mut self, line: &LineStyle) {
        self.canvas.num(match line.cap {
            Cap::Flat => 0.0,
            Cap::Round => 1.0,
            Cap::Square => 2.0,
        });
        self.canvas.op("J");
        self.canvas.num(match line.join {
            Join::Miter => 0.0,
            Join::Round => 1.0,
            Join::Bevel => 2.0,
        });
        self.canvas.op("j");
        if line.join == Join::Miter && line.miter_limit.is_finite() {
            self.canvas.num(f64::from(line.miter_limit).max(1.0));
            self.canvas.op("M");
        }
        let dash: Vec<f64> = line.dash.iter().take(MAX_DASHES).map(|d| f64::from(*d)).collect();
        if !dash.is_empty() && dash.iter().all(|d| d.is_finite() && *d >= 0.0) && dash.iter().sum::<f64>() > 0.0 {
            self.canvas.out.push(b'[');
            for d in dash {
                self.canvas.num(d);
            }
            self.canvas.out.extend_from_slice(b"] 0 d\n");
        }
    }
}
