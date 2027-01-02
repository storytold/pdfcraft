/**
 * Pure TypeScript PPTX -> PDF exporter using `pdf-lib` (PC-015).
 *
 * Maps exact OOXML slide dimensions (EMU -> PDF points, 1 pt = 12700 EMU)
 * and renders backgrounds, preset shapes, embedded PNG/JPEG images, wrapped text,
 * tables, and optional speaker notes pages.
 *
 * Unsupported embedded objects (charts, SmartArt, OLE, WebP/SVG images) render
 * as clean labeled fallback frames and report explicit warnings rather than failing silently.
 */

import { PDFDocument, StandardFonts, rgb, type PDFFont, type PDFImage } from 'pdf-lib';
import {
  emuToPt,
  normalizeHex,
  type PptxCompatibilityWarning,
  type PptxPresentation,
  type PptxTextAlign,
} from './pptxModel.ts';

function hexToRgb(hex: string | undefined, fallback = '1E293B') {
  const clean = normalizeHex(hex, fallback);
  const r = parseInt(clean.slice(0, 2), 16) / 255;
  const g = parseInt(clean.slice(2, 4), 16) / 255;
  const b = parseInt(clean.slice(4, 6), 16) / 255;
  return rgb(r, g, b);
}

/**
 * WinAnsi-safe text scrubber for pdf-lib StandardFonts.
 * Prevents encoding crashes on bullets, smart quotes, em-dashes, or emoji.
 */
function sanitizeWinAnsi(raw: string): string {
  return raw
    .replaceAll('\u2022', '-')
    .replaceAll('\u2013', '-')
    .replaceAll('\u2014', '--')
    .replaceAll('\u2018', "'")
    .replaceAll('\u2019', "'")
    .replaceAll('\u201C', '"')
    .replaceAll('\u201D', '"')
    .replaceAll('\u2026', '...')
    .replace(/[^\x09\x0A\x0D\x20-\x7E\xA0-\xFF]/g, '');
}

function wrapTextLines(text: string, maxWidth: number, font: PDFFont, fontSize: number): string[] {
  const safe = sanitizeWinAnsi(text);
  if (!safe.trim()) return [''];
  const words = safe.split(/\s+/);
  const lines: string[] = [];
  let current = '';
  for (const word of words) {
    const candidate = current ? `${current} ${word}` : word;
    if (font.widthOfTextAtSize(candidate, fontSize) <= maxWidth || !current) {
      current = candidate;
    } else {
      lines.push(current);
      current = word;
    }
  }
  if (current) lines.push(current);
  return lines;
}

export interface PptxPdfExportOptions {
  includeNotesPages?: boolean;
}

export interface PptxPdfExportResult {
  bytes: Uint8Array;
  pageCount: number;
  warnings: PptxCompatibilityWarning[];
}

export async function exportPptxToPdf(
  presentation: PptxPresentation,
  options: PptxPdfExportOptions = {}
): Promise<PptxPdfExportResult> {
  const pdf = await PDFDocument.create();
  pdf.setTitle(presentation.metadata.title || 'Presentation');
  if (presentation.metadata.author) pdf.setAuthor(presentation.metadata.author);
  pdf.setCreator('PdfCraft Offline PPTX Engine');

  const fontRegular = await pdf.embedFont(StandardFonts.Helvetica);
  const fontBold = await pdf.embedFont(StandardFonts.HelveticaBold);
  const fontItalic = await pdf.embedFont(StandardFonts.HelveticaOblique);
  const fontBoldItalic = await pdf.embedFont(StandardFonts.HelveticaBoldOblique);

  const pickFont = (bold?: boolean, italic?: boolean): PDFFont => {
    if (bold && italic) return fontBoldItalic;
    if (bold) return fontBold;
    if (italic) return fontItalic;
    return fontRegular;
  };

  const pageW = Math.max(200, emuToPt(presentation.slideWidthEmu));
  const pageH = Math.max(150, emuToPt(presentation.slideHeightEmu));
  const warnings: PptxCompatibilityWarning[] = [];

  // Cache embedded images so reused media is embedded only once.
  const embeddedImages = new Map<string, PDFImage>();
  for (const asset of presentation.media.values()) {
    try {
      if (asset.mimeType === 'image/png' || asset.ext === 'png') {
        embeddedImages.set(asset.id, await pdf.embedPng(asset.bytes));
      } else if (asset.mimeType === 'image/jpeg' || asset.ext === 'jpeg' || asset.ext === 'jpg') {
        embeddedImages.set(asset.id, await pdf.embedJpg(asset.bytes));
      } else {
        warnings.push({
          code: 'IMAGE_UNSUPPORTED_PDF',
          severity: 'warning',
          message: `Image "${asset.partName}" (${asset.mimeType}) cannot be embedded natively into PDF; rendered as placeholder.`,
        });
      }
    } catch {
      warnings.push({
        code: 'IMAGE_UNSUPPORTED_PDF',
        severity: 'warning',
        message: `Image "${asset.partName}" could not be decoded for PDF export.`,
      });
    }
  }

  for (const slide of presentation.slides) {
    const page = pdf.addPage([pageW, pageH]);

    // Slide background
    page.drawRectangle({
      x: 0,
      y: 0,
      width: pageW,
      height: pageH,
      color: hexToRgb(slide.backgroundHex, 'FFFFFF'),
    });

    for (const obj of slide.objects) {
      const x = emuToPt(obj.xEmu);
      const w = Math.max(1, emuToPt(obj.wEmu));
      const h = Math.max(1, emuToPt(obj.hEmu));
      const y = pageH - emuToPt(obj.yEmu) - h; // PDF origin is bottom-left

      if (obj.kind === 'image') {
        const img = embeddedImages.get(obj.mediaId);
        if (img) {
          page.drawImage(img, { x, y, width: w, height: h });
        } else {
          page.drawRectangle({
            x,
            y,
            width: w,
            height: h,
            color: rgb(0.95, 0.96, 0.98),
            borderColor: rgb(0.75, 0.78, 0.84),
            borderWidth: 1,
          });
          page.drawText(sanitizeWinAnsi(obj.altText || obj.name || 'Image'), {
            x: x + 8,
            y: y + h / 2 - 4,
            size: 10,
            font: fontRegular,
            color: rgb(0.38, 0.42, 0.49),
          });
        }
        continue;
      }

      if (obj.kind === 'unsupported') {
        page.drawRectangle({
          x,
          y,
          width: w,
          height: h,
          color: rgb(0.97, 0.97, 0.98),
          borderColor: rgb(0.7, 0.74, 0.8),
          borderWidth: 1,
        });
        page.drawText(sanitizeWinAnsi(obj.label), {
          x: x + 10,
          y: y + h / 2 - 4,
          size: 11,
          font: fontBold,
          color: rgb(0.3, 0.35, 0.43),
        });
        continue;
      }

      if (obj.kind === 'table') {
        const rowCount = Math.max(1, obj.rows.length);
        const colCount = Math.max(1, ...obj.rows.map((r) => r.length));
        const ratios =
          obj.colWidthsRatio && obj.colWidthsRatio.length === colCount
            ? obj.colWidthsRatio
            : Array.from({ length: colCount }, () => 1 / colCount);
        const rowH = h / rowCount;
        const borderClr = hexToRgb(obj.borderHex, 'CBD5E1');

        for (let r = 0; r < rowCount; r++) {
          const row = obj.rows[r] ?? [];
          let cx = x;
          const ry = y + h - (r + 1) * rowH;
          for (let c = 0; c < colCount; c++) {
            const cw = w * (ratios[c] ?? 1 / colCount);
            const cell = row[c] ?? { text: '' };
            page.drawRectangle({
              x: cx,
              y: ry,
              width: cw,
              height: rowH,
              color: cell.fillHex ? hexToRgb(cell.fillHex) : rgb(1, 1, 1),
              borderColor: borderClr,
              borderWidth: 0.75,
            });
            const fSize = Math.min(cell.fontSizePt ?? 12, Math.max(7, rowH * 0.45));
            const font = pickFont(cell.bold, cell.italic);
            const textStr = sanitizeWinAnsi(cell.text);
            const tw = font.widthOfTextAtSize(textStr, fSize);
            let tx = cx + 6;
            if (cell.align === 'ctr') tx = cx + Math.max(4, (cw - tw) / 2);
            else if (cell.align === 'r') tx = cx + Math.max(4, cw - tw - 6);
            page.drawText(textStr, {
              x: tx,
              y: ry + (rowH - fSize) / 2 + 1,
              size: fSize,
              font,
              color: hexToRgb(cell.colorHex, '0F172A'),
              maxWidth: Math.max(4, cw - 10),
            });
            cx += cw;
          }
        }
        continue;
      }

      // Shapes & Text boxes
      if (obj.kind === 'shape') {
        const fillColor = obj.fillHex ? hexToRgb(obj.fillHex) : undefined;
        const strokeColor = obj.strokeHex ? hexToRgb(obj.strokeHex) : undefined;
        const strokeW = obj.strokeWidthPt ?? (strokeColor ? 1 : 0);

        if (obj.preset === 'line') {
          page.drawLine({
            start: { x, y: y + h / 2 },
            end: { x: x + w, y: y + h / 2 },
            thickness: Math.max(0.75, strokeW || 1.25),
            color: strokeColor ?? fillColor ?? rgb(0.58, 0.64, 0.72),
          });
        } else if (obj.preset === 'ellipse') {
          page.drawEllipse({
            x: x + w / 2,
            y: y + h / 2,
            xScale: w / 2,
            yScale: h / 2,
            ...(fillColor ? { color: fillColor } : {}),
            ...(strokeColor ? { borderColor: strokeColor, borderWidth: strokeW } : {}),
          });
        } else if (obj.preset === 'triangle') {
          page.drawSvgPath(`M 0 ${h} L ${w / 2} 0 L ${w} ${h} Z`, {
            x,
            y: y + h,
            ...(fillColor ? { color: fillColor } : {}),
            ...(strokeColor ? { borderColor: strokeColor, borderWidth: strokeW } : {}),
          });
        } else if (obj.preset === 'diamond') {
          page.drawSvgPath(`M ${w / 2} 0 L ${w} ${h / 2} L ${w / 2} ${h} L 0 ${h / 2} Z`, {
            x,
            y: y + h,
            ...(fillColor ? { color: fillColor } : {}),
            ...(strokeColor ? { borderColor: strokeColor, borderWidth: strokeW } : {}),
          });
        } else if (obj.preset === 'chevron') {
          const tip = Math.min(20, w * 0.14);
          page.drawSvgPath(
            `M 0 0 L ${w - tip} 0 L ${w} ${h / 2} L ${w - tip} ${h} L 0 ${h} L ${tip} ${h / 2} Z`,
            {
              x,
              y: y + h,
              ...(fillColor ? { color: fillColor } : {}),
              ...(strokeColor ? { borderColor: strokeColor, borderWidth: strokeW } : {}),
            }
          );
        } else if (obj.preset === 'rightArrow') {
          const shaftTop = h * 0.28;
          const shaftBot = h * 0.72;
          const headX = w * 0.62;
          page.drawSvgPath(
            `M 0 ${shaftTop} L ${headX} ${shaftTop} L ${headX} 0 L ${w} ${h / 2} L ${headX} ${h} L ${headX} ${shaftBot} L 0 ${shaftBot} Z`,
            {
              x,
              y: y + h,
              ...(fillColor ? { color: fillColor } : {}),
              ...(strokeColor ? { borderColor: strokeColor, borderWidth: strokeW } : {}),
            }
          );
        } else {
          page.drawRectangle({
            x,
            y,
            width: w,
            height: h,
            ...(fillColor ? { color: fillColor } : {}),
            ...(strokeColor ? { borderColor: strokeColor, borderWidth: strokeW } : {}),
          });
        }
      } else if (obj.fillHex || obj.strokeHex) {
        page.drawRectangle({
          x,
          y,
          width: w,
          height: h,
          ...(obj.fillHex ? { color: hexToRgb(obj.fillHex) } : {}),
          ...(obj.strokeHex ? { borderColor: hexToRgb(obj.strokeHex), borderWidth: obj.strokeWidthPt ?? 1 } : {}),
        });
      }

      // Render paragraphs inside text box or shape
      const pad = obj.kind === 'text' ? obj.paddingPt ?? 4 : 8;
      const innerW = Math.max(8, w - pad * 2);
      const renderedLines: Array<{
        text: string;
        font: PDFFont;
        size: number;
        color: ReturnType<typeof rgb>;
        align: PptxTextAlign;
        lineH: number;
        spaceAfter: number;
      }> = [];

      for (const p of obj.paragraphs) {
        const firstRun = p.runs[0];
        const size = Math.max(6, Math.min(96, firstRun?.fontSizePt ?? 14));
        const font = pickFont(firstRun?.bold, firstRun?.italic);
        const color = hexToRgb(firstRun?.colorHex, '0F172A');
        const fullLine = (p.bullet ? '- ' : '') + p.runs.map((r) => r.text).join('');
        const wrapped = wrapTextLines(fullLine, innerW, font, size);
        wrapped.forEach((wl, li) => {
          renderedLines.push({
            text: wl,
            font,
            size,
            color,
            align: p.align ?? 'l',
            lineH: size * 1.28,
            spaceAfter: li === wrapped.length - 1 ? p.spaceAfterPt ?? 0 : 0,
          });
        });
      }

      if (renderedLines.length > 0) {
        const totalTextH = renderedLines.reduce((acc, l) => acc + l.lineH + l.spaceAfter, 0);
        let cursorTop = y + h - pad;
        if (obj.valign === 'ctr') cursorTop = y + (h + totalTextH) / 2;
        else if (obj.valign === 'b') cursorTop = y + pad + totalTextH;

        for (const line of renderedLines) {
          const lineY = cursorTop - line.size;
          if (lineY < y - line.size) break;
          const tw = line.font.widthOfTextAtSize(line.text, line.size);
          let tx = x + pad;
          if (line.align === 'ctr') tx = x + pad + (innerW - tw) / 2;
          else if (line.align === 'r') tx = x + w - pad - tw;
          page.drawText(line.text, {
            x: tx,
            y: lineY,
            size: line.size,
            font: line.font,
            color: line.color,
          });
          cursorTop -= line.lineH + line.spaceAfter;
        }
      }
    }

    if (options.includeNotesPages && slide.notes.trim()) {
      const nPage = pdf.addPage([pageW, pageH * 0.45]);
      const nH = pageH * 0.45;
      nPage.drawText(sanitizeWinAnsi(`Speaker Notes - Slide ${slide.slideNumber}`), {
        x: 36,
        y: nH - 36,
        size: 13,
        font: fontBold,
        color: rgb(0.06, 0.09, 0.16),
      });
      const lines = wrapTextLines(slide.notes, pageW - 72, fontRegular, 11);
      let ny = nH - 60;
      for (const ln of lines) {
        if (ny < 28) break;
        nPage.drawText(ln, { x: 36, y: ny, size: 11, font: fontRegular, color: rgb(0.2, 0.25, 0.33) });
        ny -= 16;
      }
    }
  }

  const outBytes = await pdf.save();
  return {
    bytes: outBytes,
    pageCount: pdf.getPageCount(),
    warnings,
  };
}
