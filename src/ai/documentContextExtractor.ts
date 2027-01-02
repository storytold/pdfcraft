/**
 * PC-023: Unified Document Section Extractor for Offline AI Context.
 *
 * Extracts page/slide/sheet/section-indexed text cleanly across PDF, DOCX, XLSX, PPTX,
 * CSV, TSV, TXT, MD, HTML, JSON, XML, RTF, ODT, ODS, ODP, and EPUB so AI answers
 * always cite exact document locations (`Page 2`, `Slide 4`, `Sheet: Budget`).
 */

import { parseDocxBytes } from '../docx/docxCodec.ts';
import { extractDocxPlainText } from '../docx/docxModel.ts';
import { parseXlsxBytes } from '../xlsx/xlsxCodec.ts';
import { formatCellDisplay } from '../xlsx/xlsxModel.ts';
import { parsePptxBytes } from '../pptx/pptxCodec.ts';
import { getObjectPlainText } from '../pptx/pptxModel.ts';
import { extractComparableText } from '../document/documentCompare.ts';
import { inferFormatFromName } from '../library/localLibrary.ts';
import {
  extractOdpPlainText,
  extractOdsPlainText,
  extractOdtPlainText,
  parseOdpBytes,
  parseOdsBytes,
  parseOdtBytes,
} from '../formats/odfCodec.ts';
import { extractRtfPlainText, parseRtfBytes } from '../formats/rtfCodec.ts';
import { extractEpubPlainText, parseEpubBytes } from '../formats/epubCodec.ts';
import { extractXmlPlainText } from '../formats/structuredTextCodec.ts';
import type { DocumentSection } from './localRag.ts';

export interface ExtractContextOptions {
  readonly pdfPageExtractor?: (bytes: Uint8Array) => Promise<string[]>;
}

export interface SpreadsheetSummaryData {
  readonly sheetName: string;
  readonly headers: string[];
  readonly rowCount: number;
  readonly colCount: number;
  readonly numericColumns: Array<{
    readonly column: string;
    readonly count: number;
    readonly sum: number;
    readonly avg: number;
    readonly min: number;
    readonly max: number;
    readonly outliers: number;
  }>;
  readonly formulaCount: number;
  readonly sampleFormulas: string[];
}

export async function extractDocumentSections(params: {
  documentKey: string;
  documentName: string;
  bytes: Uint8Array;
  options?: ExtractContextOptions;
}): Promise<DocumentSection[]> {
  const format = inferFormatFromName(params.documentName);

  if (format === 'pdf') {
    if (params.options?.pdfPageExtractor) {
      try {
        const pages = await params.options.pdfPageExtractor(params.bytes);
        const extracted = pages
          .map((text, idx) => ({
            documentKey: params.documentKey,
            documentName: params.documentName,
            format,
            location: `Page ${idx + 1}`,
            text: text.trim(),
          }))
          .filter((s) => s.text.length > 0);
        if (extracted.length > 0) return extracted;
      } catch {
        // Fall back to pure-JS PDF content-stream extraction when pdf.js worker is unavailable offline.
      }
    }
    const raw = await extractComparableText({
      name: params.documentName,
      format: 'pdf',
      bytes: params.bytes,
    });
    return raw.trim()
      ? [
          {
            documentKey: params.documentKey,
            documentName: params.documentName,
            format,
            location: 'Extracted PDF text',
            text: raw.trim(),
          },
        ]
      : [];
  }

  if (format === 'docx') {
    const parsed = await parseDocxBytes(params.bytes);
    const full = extractDocxPlainText(parsed);
    const paras = full.split(/\n{2,}/).map((p) => p.trim()).filter(Boolean);
    if (paras.length === 0) return [];
    const sections: DocumentSection[] = [];
    for (let i = 0; i < paras.length; i += 3) {
      sections.push({
        documentKey: params.documentKey,
        documentName: params.documentName,
        format,
        location: `Section ${Math.floor(i / 3) + 1}`,
        text: paras.slice(i, i + 3).join('\n\n'),
      });
    }
    return sections;
  }

  if (format === 'xlsx') {
    const parsed = await parseXlsxBytes(params.bytes);
    return parsed.sheets.map((sheet) => {
      const rows = new Map<number, string[]>();
      for (const [key, cell] of sheet.cells.entries()) {
        const [rStr, cStr] = key.split(',');
        const r = Number.parseInt(rStr, 10);
        const c = Number.parseInt(cStr, 10);
        if (!Number.isFinite(r) || !Number.isFinite(c)) continue;
        const arr = rows.get(r) ?? [];
        const disp = formatCellDisplay(cell);
        arr[c] = cell.formula ? `${disp} [=${cell.formula}]` : disp;
        rows.set(r, arr);
      }
      const lines = Array.from(rows.entries())
        .sort((a, b) => a[0] - b[0])
        .slice(0, 200)
        .map(([r, cols]) => `Row ${r + 1}: ${cols.map((v) => v ?? '').join(' | ')}`);
      return {
        documentKey: params.documentKey,
        documentName: params.documentName,
        format,
        location: `Sheet: ${sheet.name}`,
        text: lines.join('\n'),
      };
    });
  }

  if (format === 'pptx') {
    const parsed = await parsePptxBytes(params.bytes);
    return parsed.slides
      .map((slide) => {
        const lines: string[] = [];
        for (const obj of slide.objects) {
          if (obj.kind === 'table') {
            for (const row of obj.rows) {
              lines.push(row.map((c) => c.text).join(' | '));
            }
          } else {
            const t = getObjectPlainText(obj).trim();
            if (t) lines.push(t);
          }
        }
        if (slide.notes.trim()) lines.push(`Speaker notes: ${slide.notes.trim()}`);
        return {
          documentKey: params.documentKey,
          documentName: params.documentName,
          format,
          location: `Slide ${slide.slideNumber}`,
          text: lines.join('\n'),
        };
      })
      .filter((s) => s.text.length > 0);
  }

  if (format === 'odt') {
    const parsed = await parseOdtBytes(params.bytes, params.documentName);
    const text = extractOdtPlainText(parsed).trim();
    return text ? [{ documentKey: params.documentKey, documentName: params.documentName, format, location: 'ODT Document', text }] : [];
  }
  if (format === 'ods') {
    const parsed = await parseOdsBytes(params.bytes, params.documentName);
    const text = extractOdsPlainText(parsed).trim();
    return text ? [{ documentKey: params.documentKey, documentName: params.documentName, format, location: 'ODS Workbook', text }] : [];
  }
  if (format === 'odp') {
    const parsed = await parseOdpBytes(params.bytes, params.documentName);
    const text = extractOdpPlainText(parsed).trim();
    return text ? [{ documentKey: params.documentKey, documentName: params.documentName, format, location: 'ODP Presentation', text }] : [];
  }
  if (format === 'epub') {
    const parsed = await parseEpubBytes(params.bytes, params.documentName);
    const text = extractEpubPlainText(parsed).trim();
    return text ? [{ documentKey: params.documentKey, documentName: params.documentName, format, location: 'EPUB Book', text }] : [];
  }
  if (format === 'rtf') {
    const parsed = parseRtfBytes(params.bytes, params.documentName);
    const text = extractRtfPlainText(parsed).trim();
    return text ? [{ documentKey: params.documentKey, documentName: params.documentName, format, location: 'RTF Document', text }] : [];
  }

  // Fallback for TXT / MD / CSV / TSV / HTML / JSON / XML
  const raw = new TextDecoder('utf-8', { fatal: false }).decode(params.bytes);
  const cleaned =
    format === 'xml'
      ? extractXmlPlainText(raw).trim()
      : format === 'html'
        ? raw
            .replace(/<script[\s\S]*?<\/script>/gi, ' ')
            .replace(/<style[\s\S]*?<\/style>/gi, ' ')
            .replace(/<[^>]+>/g, ' ')
            .replace(/\s+/g, ' ')
            .trim()
        : raw.trim();

  if (!cleaned) return [];
  const blocks = cleaned.split(/\n{2,}/).map((b) => b.trim()).filter(Boolean);
  if (blocks.length <= 1) {
    return [
      {
        documentKey: params.documentKey,
        documentName: params.documentName,
        format,
        location: `${format.toUpperCase()} content`,
        text: cleaned,
      },
    ];
  }
  const out: DocumentSection[] = [];
  for (let i = 0; i < blocks.length; i += 4) {
    out.push({
      documentKey: params.documentKey,
      documentName: params.documentName,
      format,
      location: `Section ${Math.floor(i / 4) + 1}`,
      text: blocks.slice(i, i + 4).join('\n\n'),
    });
  }
  return out;
}

/** Deterministic spreadsheet analytics for XLSX & CSV files (never hallucinates sums/averages). */
export async function analyzeSpreadsheetBytes(
  fileName: string,
  bytes: Uint8Array
): Promise<SpreadsheetSummaryData[]> {
  const format = inferFormatFromName(fileName);
  const tables: Array<{ name: string; grid: string[][]; formulas: string[] }> = [];

  if (format === 'xlsx') {
    const parsed = await parseXlsxBytes(bytes);
    for (const sheet of parsed.sheets) {
      let maxR = 0;
      let maxC = 0;
      const formulas: string[] = [];
      for (const [k, cell] of sheet.cells.entries()) {
        const [rs, cs] = k.split(',');
        const r = Number.parseInt(rs, 10);
        const c = Number.parseInt(cs, 10);
        if (r > maxR) maxR = r;
        if (c > maxC) maxC = c;
        if (cell.formula) formulas.push(`=${cell.formula}`);
      }
      const grid: string[][] = [];
      for (let r = 0; r <= Math.min(maxR, 500); r++) {
        const row: string[] = [];
        for (let c = 0; c <= Math.min(maxC, 50); c++) {
          const cell = sheet.cells.get(`${r},${c}`);
          row.push(cell ? formatCellDisplay(cell) : '');
        }
        grid.push(row);
      }
      tables.push({ name: sheet.name, grid, formulas });
    }
  } else if (format === 'csv' || format === 'tsv') {
    const delim = format === 'tsv' ? '\t' : ',';
    const text = new TextDecoder('utf-8', { fatal: false }).decode(bytes);
    const lines = text.replace(/\r\n/g, '\n').split('\n').filter((l) => l.trim().length > 0);
    const grid = lines.slice(0, 501).map((line) => {
      const cells: string[] = [];
      let cur = '';
      let inQ = false;
      for (let i = 0; i < line.length; i++) {
        const ch = line[i];
        if (ch === '"') {
          if (inQ && line[i + 1] === '"') { cur += '"'; i++; }
          else inQ = !inQ;
        } else if (ch === delim && !inQ) {
          cells.push(cur.trim());
          cur = '';
        } else {
          cur += ch;
        }
      }
      cells.push(cur.trim());
      return cells;
    });
    tables.push({ name: fileName, grid, formulas: [] });
  } else {
    return [];
  }

  return tables.map((t) => {
    const headers = t.grid[0] ?? [];
    const dataRows = t.grid.slice(1);
    const colCount = Math.max(headers.length, ...dataRows.map((r) => r.length), 0);
    const numericColumns: SpreadsheetSummaryData['numericColumns'] = [];

    for (let c = 0; c < colCount; c++) {
      const vals: number[] = [];
      for (const row of dataRows) {
        const raw = (row[c] ?? '').replace(/[$,%]/g, '').replace(/,/g, '').trim();
        if (!raw) continue;
        const n = Number(raw);
        if (Number.isFinite(n)) vals.push(n);
      }
      if (vals.length >= Math.max(1, Math.floor(dataRows.length * 0.4))) {
        const sum = vals.reduce((a, b) => a + b, 0);
        const avg = sum / vals.length;
        const variance = vals.reduce((a, b) => a + (b - avg) ** 2, 0) / vals.length;
        const std = Math.sqrt(variance);
        const outliers = std > 0 ? vals.filter((v) => Math.abs(v - avg) > 2 * std).length : 0;
        numericColumns.push({
          column: headers[c] || `Col ${c + 1}`,
          count: vals.length,
          sum: Number(sum.toFixed(2)),
          avg: Number(avg.toFixed(2)),
          min: Math.min(...vals),
          max: Math.max(...vals),
          outliers,
        });
      }
    }

    return {
      sheetName: t.name,
      headers,
      rowCount: dataRows.length,
      colCount,
      numericColumns,
      formulaCount: t.formulas.length,
      sampleFormulas: t.formulas.slice(0, 8),
    };
  });
}
