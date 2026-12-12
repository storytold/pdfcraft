//! A compact, versioned byte form of [`VisionLayout`] for an on-disk analysis cache. Cached bytes are untrusted:
//! decoding checks every count, index, boundary and value, and anything out of bounds reads as no cache entry.

use super::table::{MAX_TABLE_COLUMNS, MAX_TABLE_ROWS};
use super::{LayoutClass, MAX_REGIONS, MAX_TABLE_CROPS, TableSpan, VisionLayout, VisionRegion, VisionSuccessor, VisionTable};

const MAGIC: &[u8; 4] = b"PCVL";
const VERSION: u8 = 2;

impl VisionLayout {
    /// The layout as cache bytes ([`Self::from_bytes`] reads them back).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.regions.len() * 37 + self.successors.len() * 12);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        let count = |out: &mut Vec<u8>, n: usize| out.extend_from_slice(&(n as u32).to_le_bytes());
        let float = |out: &mut Vec<u8>, v: f32| out.extend_from_slice(&v.to_le_bytes());
        count(&mut out, self.regions.len());
        for region in &self.regions {
            out.push(region.class as u8);
            float(&mut out, region.confidence);
            region.quad.iter().flatten().for_each(|&v| float(&mut out, v));
        }
        count(&mut out, self.successors.len());
        for edge in &self.successors {
            count(&mut out, edge.from);
            count(&mut out, edge.to);
            float(&mut out, edge.probability);
        }
        out.push(u8::from(self.deformation.is_some()));
        self.deformation.unwrap_or_default().iter().for_each(|&v| float(&mut out, v));
        count(&mut out, self.tables.len());
        for table in &self.tables {
            count(&mut out, table.region);
            for lines in [&table.rows, &table.columns] {
                count(&mut out, lines.len());
                lines.iter().for_each(|&v| float(&mut out, v));
            }
            count(&mut out, table.spans.len());
            for span in &table.spans {
                [span.rows.start, span.rows.end, span.columns.start, span.columns.end].into_iter().for_each(|n| count(&mut out, n));
            }
            out.extend(table.header.iter().map(|&h| u8::from(h)));
        }
        out
    }

    /// The layout `bytes` hold, or `None` when they are not a complete, valid entry of this version.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut read = Reader(bytes);
        if read.take(4)? != MAGIC || read.byte()? != VERSION {
            return None;
        }
        let regions_len = read.count(MAX_REGIONS)?;
        let mut regions = Vec::with_capacity(regions_len);
        for _ in 0..regions_len {
            let class = *LayoutClass::ALL.get(usize::from(read.byte()?))?;
            let confidence = read.float().filter(|c| (0.0..=1.0).contains(c))?;
            let mut quad = [[0.0; 2]; 4];
            for v in quad.iter_mut().flatten() {
                *v = read.float()?;
            }
            regions.push(VisionRegion { class, confidence, quad });
        }
        let edges = read.count(MAX_REGIONS * MAX_REGIONS)?;
        let mut successors = Vec::with_capacity(edges.min(MAX_REGIONS));
        for _ in 0..edges {
            let (from, to) = (read.count(regions_len.checked_sub(1)?)?, read.count(regions_len.checked_sub(1)?)?);
            let probability = read.float().filter(|p| (0.0..=1.0).contains(p))?;
            successors.push(VisionSuccessor { from, to, probability });
        }
        let deformed = read.byte()?;
        let mut deformation = [0.0; 5];
        for v in &mut deformation {
            *v = read.float()?;
        }
        let deformation = match deformed {
            0 => None,
            1 => Some(deformation),
            _ => return None,
        };
        let tables_len = read.count(MAX_TABLE_CROPS)?;
        let mut tables = Vec::with_capacity(tables_len);
        for _ in 0..tables_len {
            let region = read.count(regions_len.checked_sub(1)?)?;
            let mut lines = |limit: usize| -> Option<Vec<f32>> {
                let len = read.count(limit + 1)?;
                let values = (0..len).map(|_| read.float()).collect::<Option<Vec<f32>>>()?;
                (len >= 2 && values.windows(2).all(|w| w[0] < w[1])).then_some(values)
            };
            let (rows, columns) = (lines(MAX_TABLE_ROWS)?, lines(MAX_TABLE_COLUMNS)?);
            let spans_len = read.count((rows.len() - 1) * (columns.len() - 1))?;
            let mut spans = Vec::with_capacity(spans_len);
            for _ in 0..spans_len {
                let [r0, r1, c0, c1] =
                    [read.count(rows.len() - 1)?, read.count(rows.len() - 1)?, read.count(columns.len() - 1)?, read.count(columns.len() - 1)?];
                if r0 >= r1 || c0 >= c1 {
                    return None;
                }
                spans.push(TableSpan { rows: r0..r1, columns: c0..c1 });
            }
            let header = read.take(rows.len() - 1)?.iter().map(|&b| (b <= 1).then_some(b == 1)).collect::<Option<Vec<bool>>>()?;
            tables.push(VisionTable { region, rows, columns, spans, header });
        }
        read.0.is_empty().then_some(Self { regions, successors, deformation, tables })
    }
}

/// The cache key of one page's analysis, as 64 hex digits: SHA-256 over the document's bytes (which every edit changes),
/// the page and `context`, the models' revisions and the settings that change the page's picture.
#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
pub fn cache_key(document_digest: &[u8; 32], page: usize, context: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(document_digest);
    hash.update((page as u64).to_le_bytes());
    hash.update(context.as_bytes());
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Fingerprint the immutable PDF bytes once for all of a revision's page keys.
#[cfg(all(feature = "layout-model", not(target_arch = "wasm32")))]
pub fn document_digest(document: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(document).into()
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    /// A count or index no greater than `limit`.
    fn count(&mut self, limit: usize) -> Option<usize> {
        let n = usize::try_from(u32::from_le_bytes(self.take(4)?.try_into().ok()?)).ok()?;
        (n <= limit).then_some(n)
    }

    fn float(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?)).filter(|v| v.is_finite())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_layouts_read_back_and_damaged_bytes_read_as_none() {
        let layout = VisionLayout {
            regions: vec![
                VisionRegion { class: LayoutClass::Table, confidence: 0.9, quad: [[1.0, 2.0], [3.0, 2.0], [3.0, 4.0], [1.0, 4.0]] },
                VisionRegion { class: LayoutClass::VisionFootnote, confidence: 0.6, quad: [[5.0, 6.0], [7.0, 6.0], [7.0, 8.0], [5.0, 8.0]] },
            ],
            successors: vec![VisionSuccessor { from: 0, to: 1, probability: 0.75 }],
            deformation: Some([0.1, 0.9, 0.0, 0.0, 0.0]),
            tables: vec![VisionTable {
                region: 0,
                rows: vec![0.0, 10.0, 20.0],
                columns: vec![0.0, 5.0, 9.0],
                spans: vec![TableSpan { rows: 0..1, columns: 0..2 }],
                header: vec![true, false],
            }],
        };
        let bytes = layout.to_bytes();
        assert_eq!(VisionLayout::from_bytes(&bytes).as_ref(), Some(&layout));
        assert_eq!(VisionLayout::from_bytes(&VisionLayout::default().to_bytes()), Some(VisionLayout::default()));
        // Every truncation, a trailing byte, and a successor pointing past the regions are all rejected.
        assert!((0..bytes.len()).all(|n| VisionLayout::from_bytes(&bytes[..n]).is_none()));
        assert!(VisionLayout::from_bytes(&[bytes.as_slice(), &[0]].concat()).is_none());
        let mut bad = bytes.clone();
        let edge = 4 + 1 + 4 + 2 * 37 + 4;
        bad[edge] = 9;
        assert!(VisionLayout::from_bytes(&bad).is_none());
    }
}
