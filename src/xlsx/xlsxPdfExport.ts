/**
 * Paginated landscape PDF exporter for XLSX workbooks using `pdf-lib` (PC-014).
 * Renders formatted grids (header fill, borders, bold/italic, alignment, merged cells)
 * plus crisp vector bar, column, line, and pie charts.
 */

import { PDFDocument, StandardFonts, rgb, type PDFPage, type PDFFont } from 'pdf-lib';
import {
  formatCellDisplay,
  getCell,
  getCellDisplayScalar,
  normalizeRange,
  type XlsxChartDef,
  type XlsxSheet,
  type XlsxWorkbook,
} from './xlsxModel.ts';

function hexToPdfRgb(hex: string | undefined, fallback: [number, number, number] = [0.09, 0.1, 0.12]) {
  if (!hex) return rgb(fallback[0], fallback[1], fallback[2]);
  const clean = hex.replace(/^#/, '').trim();
  if (!/^[0-9a-fA-F]{6}$/.test(clean)) return rgb(fallback[0], fallback[1], fallback[2]);
  const r = parseInt(clean.slice(0, 2), 16) / 255;
  const g = parseInt(clean.slice(2, 4), 16) / 255;
  const b = parseInt(clean.slice(4, 6), 16) / 255;
  return rgb(r, g, b);
}

/** Sanitize text to WinAnsi so StandardFonts never throws on stray Unicode symbols. */
function pdfSafeText(raw: string): string {
  return raw
    .replace(/[\u2018\u2019]/g, "'")
    .replace(/[\u201C\u201D]/g, '"')
    .replace(/[\u2013\u2014]/g, '-')
    .replace(/\u2026/g, '...')
    .replace(/\u2022/g, '*')
    .replace(/[^\x20-\x7E\xA0-\xFF]/g, '?');
}

function truncateToWidth(text: string, font: PDFFont, size: number, maxWidth: number): string {
  const safe = pdfSafeText(text);
  if (font.widthOfTextAtSize(safe, size) <= maxWidth) return safe;
  let out = safe;
  while (out.length > 0 && font.widthOfTextAtSize(`${out}…`, size) > maxWidth) {
    out = out.slice(0, -1);
  }
  return out.length > 0 ? `${out}...` : '';
}

export function extractChartSeriesData(wb: XlsxWorkbook, chart: XlsxChartDef): {
  labels: string[];
  series: Array<{ name: string; colorHex: string; values: number[] }>;
} {
  const srcSheet =
    wb.sheets.find((s) => s.name.toLowerCase() === chart.sheetName.toLowerCase()) ?? wb.sheets[0];
  if (!srcSheet) return { labels: [], series: [] };

  const cr = normalizeRange(chart.categoriesRange);
  const labels: string[] = [];
  if (cr.startCol === cr.endCol) {
    for (let r = cr.startRow; r <= Math.min(cr.endRow, cr.startRow + 40); r++) {
      labels.push(formatCellDisplay(getCell(srcSheet, r, cr.startCol)) || `${r + 1}`);
    }
  } else {
    for (let c = cr.startCol; c <= Math.min(cr.endCol, cr.startCol + 40); c++) {
      labels.push(formatCellDisplay(getCell(srcSheet, cr.startRow, c)) || `${c + 1}`);
    }
  }

  const palette = ['2563EB', '0F766E', 'D97706', '7C3AED', 'DC2626'];
  const series = chart.series.map((s, idx) => {
    const vr = normalizeRange(s.valuesRange);
    const values: number[] = [];
    if (vr.startCol === vr.endCol) {
      for (let r = vr.startRow; r <= Math.min(vr.endRow, vr.startRow + 40); r++) {
        const sc = getCellDisplayScalar(getCell(srcSheet, r, vr.startCol));
        values.push(typeof sc === 'number' && Number.isFinite(sc) ? sc : 0);
      }
    } else {
      for (let c = vr.startCol; c <= Math.min(vr.endCol, vr.startCol + 40); c++) {
        const sc = getCellDisplayScalar(getCell(srcSheet, vr.startRow, c));
        values.push(typeof sc === 'number' && Number.isFinite(sc) ? sc : 0);
      }
    }
    return { name: s.name, colorHex: s.colorHex || palette[idx % palette.length]!, values };
  });

  return { labels, series };
}

function drawChartOnPdf(
  page: PDFPage,
  wb: XlsxWorkbook,
  chart: XlsxChartDef,
  x: number,
  yTop: number,
  w: number,
  h: number,
  font: PDFFont,
  boldFont: PDFFont
): void {
  const { labels, series } = extractChartSeriesData(wb, chart);
  const yBottom = yTop - h;
  page.drawRectangle({
    x,
    y: yBottom,
    width: w,
    height: h,
    borderColor: rgb(0.82, 0.85, 0.89),
    borderWidth: 0.75,
    color: rgb(1, 1, 1),
  });
  page.drawText(pdfSafeText(chart.title), {
    x: x + 12,
    y: yTop - 18,
    size: 10.5,
    font: boldFont,
    color: rgb(0.06, 0.18, 0.39),
  });

  if (series.length === 0 || labels.length === 0) {
    page.drawText('No numeric series data available.', {
      x: x + 12,
      y: yBottom + h / 2,
      size: 9,
      font,
      color: rgb(0.45, 0.49, 0.56),
    });
    return;
  }

  const maxVal = Math.max(
    1,
    ...series.flatMap((s) => s.values.map((v) => Math.max(0, v)))
  );

  const plotX = x + 36;
  const plotY = yBottom + 28;
  const plotW = w - 52;
  const plotH = h - 62;

  if (chart.type === 'pie') {
    const vals = series[0]!.values.map((v) => Math.max(0, v));
    const total = vals.reduce((a, b) => a + b, 0) || 1;
    const pieColors = ['2563EB', '0F766E', 'D97706', '7C3AED', 'DC2626', '0891B2'];
    // Draw horizontal proportion bar + legend (clean vector fallback inside pdf-lib)
    let curX = plotX;
    vals.forEach((v, i) => {
      const segW = (v / total) * plotW;
      if (segW > 0.5) {
        page.drawRectangle({
          x: curX,
          y: plotY + plotH / 2 - 14,
          width: segW,
          height: 28,
          color: hexToPdfRgb(pieColors[i % pieColors.length]),
        });
      }
      curX += segW;
    });
    labels.slice(0, 6).forEach((lbl, i) => {
      const col = hexToPdfRgb(pieColors[i % pieColors.length]);
      const lx = plotX + (i % 3) * 150;
      const ly = plotY + 14 - Math.floor(i / 3) * 12;
      page.drawRectangle({ x: lx, y: ly, width: 7, height: 7, color: col });
      const pct = (((vals[i] ?? 0) / total) * 100).toFixed(1);
      page.drawText(truncateToWidth(`${lbl} (${pct}%)`, font, 7.5, 134), {
        x: lx + 10,
        y: ly + 0.5,
        size: 7.5,
        font,
        color: rgb(0.2, 0.23, 0.28),
      });
    });
    return;
  }

  // Axes
  page.drawLine({ start: { x: plotX, y: plotY }, end: { x: plotX + plotW, y: plotY }, thickness: 0.75, color: rgb(0.6, 0.65, 0.72) });
  page.drawLine({ start: { x: plotX, y: plotY }, end: { x: plotX, y: plotY + plotH }, thickness: 0.75, color: rgb(0.6, 0.65, 0.72) });

  const count = labels.length;
  if (chart.type === 'column') {
    const groupW = plotW / Math.max(1, count);
    const barW = Math.min(28, (groupW * 0.72) / Math.max(1, series.length));
    labels.forEach((lbl, idx) => {
      const gx = plotX + idx * groupW + groupW * 0.14;
      series.forEach((s, si) => {
        const val = Math.max(0, s.values[idx] ?? 0);
        const bh = (val / maxVal) * (plotH - 6);
        page.drawRectangle({
          x: gx + si * barW,
          y: plotY,
          width: Math.max(2, barW - 1),
          height: bh,
          color: hexToPdfRgb(s.colorHex),
        });
      });
      page.drawText(truncateToWidth(lbl, font, 7, groupW - 2), {
        x: gx,
        y: plotY - 11,
        size: 7,
        font,
        color: rgb(0.25, 0.29, 0.35),
      });
    });
  } else if (chart.type === 'bar') {
    const rowH = plotH / Math.max(1, count);
    const bh = Math.min(18, (rowH * 0.7) / Math.max(1, series.length));
    labels.forEach((lbl, idx) => {
      const gy = plotY + plotH - (idx + 1) * rowH + rowH * 0.18;
      page.drawText(truncateToWidth(lbl, font, 7, 32), {
        x: x + 4,
        y: gy + bh * 0.25,
        size: 7,
        font,
        color: rgb(0.25, 0.29, 0.35),
      });
      series.forEach((s, si) => {
        const val = Math.max(0, s.values[idx] ?? 0);
        const bw = (val / maxVal) * (plotW - 8);
        page.drawRectangle({
          x: plotX + 1,
          y: gy + si * bh,
          width: Math.max(1, bw),
          height: Math.max(2, bh - 1),
          color: hexToPdfRgb(s.colorHex),
        });
      });
    });
  } else if (chart.type === 'line') {
    const stepX = count > 1 ? plotW / (count - 1) : plotW;
    series.forEach((s) => {
      const col = hexToPdfRgb(s.colorHex);
      for (let i = 0; i < count - 1; i++) {
        const x1 = plotX + i * stepX;
        const y1 = plotY + (Math.max(0, s.values[i] ?? 0) / maxVal) * (plotH - 6);
        const x2 = plotX + (i + 1) * stepX;
        const y2 = plotY + (Math.max(0, s.values[i + 1] ?? 0) / maxVal) * (plotH - 6);
        page.drawLine({ start: { x: x1, y: y1 }, end: { x: x2, y: y2 }, thickness: 1.5, color: col });
      }
    });
    labels.forEach((lbl, idx) => {
      if (count > 10 && idx % 2 === 1) return;
      page.drawText(truncateToWidth(lbl, font, 6.5, 42), {
        x: Math.max(plotX, plotX + idx * stepX - 10),
        y: plotY - 11,
        size: 6.5,
        font,
        color: rgb(0.25, 0.29, 0.35),
      });
    });
  }
}

export async function exportXlsxToPdf(wb: XlsxWorkbook): Promise<Uint8Array> {
  const pdf = await PDFDocument.create();
  pdf.setTitle(wb.metadata.title || 'Spreadsheet');
  pdf.setAuthor(wb.metadata.author || 'PdfCraft');
  pdf.setCreator('PdfCraft Offline XLSX Engine');

  const regular = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  // Landscape US Letter for crisp multi-column spreadsheet tables
  const pageW = 792;
  const pageH = 612;
  const margin = 36;
  const usableW = pageW - margin * 2;
  const usableH = pageH - margin * 2 - 26;

  for (const sheet of wb.sheets) {
    renderSheetToPdf(pdf, wb, sheet, { pageW, pageH, margin, usableW, usableH, regular, bold });
  }

  return pdf.save();
}

function renderSheetToPdf(
  pdf: PDFDocument,
  wb: XlsxWorkbook,
  sheet: XlsxSheet,
  opts: {
    pageW: number;
    pageH: number;
    margin: number;
    usableW: number;
    usableH: number;
    regular: PDFFont;
    bold: PDFFont;
  }
): void {
  const { pageW, pageH, margin, usableW, usableH, regular, bold } = opts;
  const maxRow = sheet.cells.size === 0 ? 0 : Math.min(sheet.maxRow, 500);
  const maxCol = sheet.cells.size === 0 ? 0 : Math.min(sheet.maxCol, 15);
  const colCount = maxCol + 1;

  // Scale column widths cleanly to fit printable page width
  const rawWidths = Array.from({ length: colCount }, (_, c) => sheet.colWidths[c] ?? 96);
  const sumRaw = rawWidths.reduce((a, b) => a + b, 0) || 1;
  const colWidths = rawWidths.map((w) => (w / sumRaw) * usableW);
  const rowH = 19;

  let page = pdf.addPage([pageW, pageH]);
  let sheetPageIdx = 1;
  const drawPageChrome = (p: PDFPage, idx: number) => {
    p.drawText(pdfSafeText(`${wb.metadata.title || 'Workbook'}  |  ${sheet.name}`), {
      x: margin,
      y: pageH - margin + 6,
      size: 10,
      font: bold,
      color: rgb(0.06, 0.18, 0.39),
    });
    p.drawText(`Page ${idx}`, {
      x: pageW - margin - 40,
      y: margin - 18,
      size: 8.5,
      font: regular,
      color: rgb(0.45, 0.49, 0.56),
    });
  };
  drawPageChrome(page, sheetPageIdx);

  let yTop = pageH - margin - 16;
  const skipMerged = new Set<string>();
  const mergeStartMap = new Map<string, { colSpan: number; rowSpan: number }>();
  for (const m of sheet.mergedCells) {
    const nr = normalizeRange(m);
    mergeStartMap.set(`${nr.startRow},${nr.startCol}`, {
      colSpan: Math.min(colCount - nr.startCol, nr.endCol - nr.startCol + 1),
      rowSpan: nr.endRow - nr.startRow + 1,
    });
    for (let r = nr.startRow; r <= nr.endRow; r++) {
      for (let c = nr.startCol; c <= nr.endCol; c++) {
        if (r !== nr.startRow || c !== nr.startCol) skipMerged.add(`${r},${c}`);
      }
    }
  }

  for (let r = 0; r <= maxRow; r++) {
    if (yTop - rowH < margin + 12) {
      page = pdf.addPage([pageW, pageH]);
      sheetPageIdx += 1;
      drawPageChrome(page, sheetPageIdx);
      yTop = pageH - margin - 16;
    }

    let x = margin;
    for (let c = 0; c <= maxCol; c++) {
      const cw = colWidths[c]!;
      if (skipMerged.has(`${r},${c}`)) {
        x += cw;
        continue;
      }
      const mInfo = mergeStartMap.get(`${r},${c}`);
      const spanW = mInfo
        ? colWidths.slice(c, c + mInfo.colSpan).reduce((a, b) => a + b, 0)
        : cw;
      const cell = getCell(sheet, r, c);
      const st = cell?.style;

      if (st?.fillColorHex) {
        page.drawRectangle({
          x,
          y: yTop - rowH,
          width: spanW,
          height: rowH,
          color: hexToPdfRgb(st.fillColorHex, [1, 1, 1]),
        });
      }
      page.drawRectangle({
        x,
        y: yTop - rowH,
        width: spanW,
        height: rowH,
        borderColor: hexToPdfRgb(st?.borderColorHex ?? 'CBD5E1'),
        borderWidth: st?.borderTop === 'medium' || st?.borderBottom === 'medium' ? 0.9 : 0.4,
      });

      const txt = formatCellDisplay(cell);
      if (txt) {
        const useFont = st?.bold ? bold : regular;
        const fSize = Math.max(7, Math.min(11, st?.fontSizePt ? st.fontSizePt * 0.78 : 8.5));
        const safe = truncateToWidth(txt, useFont, fSize, Math.max(8, spanW - 6));
        const tw = useFont.widthOfTextAtSize(safe, fSize);
        let tx = x + 3;
        if (st?.horizontalAlign === 'center') tx = x + (spanW - tw) / 2;
        else if (st?.horizontalAlign === 'right') tx = x + spanW - tw - 3;
        page.drawText(safe, {
          x: Math.max(x + 2, tx),
          y: yTop - rowH + 6,
          size: fSize,
          font: useFont,
          color: hexToPdfRgb(st?.fontColorHex, [0.1, 0.12, 0.15]),
        });
      }

      x += cw;
    }
    yTop -= rowH;
  }

  // Vector charts below table (or on a fresh page if tight)
  for (const ch of sheet.charts) {
    const chartH = Math.min(190, usableH * 0.45);
    if (yTop - chartH - 16 < margin + 12) {
      page = pdf.addPage([pageW, pageH]);
      sheetPageIdx += 1;
      drawPageChrome(page, sheetPageIdx);
      yTop = pageH - margin - 16;
    }
    drawChartOnPdf(page, wb, ch, margin, yTop - 12, Math.min(usableW, 560), chartH, regular, bold);
    yTop -= chartH + 22;
  }
}
