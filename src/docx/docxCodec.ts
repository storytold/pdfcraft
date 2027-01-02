/**
 * Native DOCX Codec (PC-013):
 * - Parse ECMA-376 `.docx` archives safely with compatibility warning detection
 * - Serialize edited documents back to valid `.docx` while preserving untouched archive parts
 * - Export paginated PDF via `pdf-lib` (preserving margins, headers, footers, styles, tables, images, page breaks)
 * - Measure quantitative import/export fidelity scores across real corpus fixtures
 */

import { PDFDocument, StandardFonts, rgb, type PDFFont } from 'pdf-lib';
import {
  type DocxAlignment,
  type DocxBlock,
  type DocxCompatibilityWarning,
  type DocxDocument,
  type DocxFidelityReport,
  type DocxFontFamily,
  type DocxHeaderFooter,
  type DocxImageBlock,
  type DocxListInfo,
  type DocxMargins,
  type DocxPageSize,
  type DocxParagraph,
  type DocxParagraphStyle,
  type DocxRun,
  type DocxTable,
  type DocxTableCell,
  type DocxTableRow,
  DOCX_MARGIN_PRESETS,
  extractDocxPlainText,
  getStyleDefaults,
  makeParagraph,
  nextDocxId,
  normalizeHex,
} from './docxModel.ts';
import {
  DocxEngineError,
  base64ToBytes,
  bytesToBase64,
  decodeUtf8,
  escapeXml,
  extractBalancedElements,
  getXmlAttr,
  readOpcZip,
  stripMacroParts,
  unescapeXml,
  writeOpcZip,
} from './opcZip.ts';

const TWIPS_PER_PT = 20;
const EMU_PER_PT = 12700;

const HIGHLIGHT_NAME_TO_HEX: Record<string, string> = {
  yellow: 'FFF3A3',
  green: 'C8F7C5',
  cyan: 'B3ECFF',
  magenta: 'F9C6F9',
  blue: 'C7DCFF',
  red: 'FBC7C7',
  lightGray: 'E2E8F0',
  darkYellow: 'EAB308',
};

const HEX_TO_HIGHLIGHT_NAME: Record<string, string> = Object.fromEntries(
  Object.entries(HIGHLIGHT_NAME_TO_HEX).map(([name, hex]) => [hex, name])
);

const KNOWN_REGENERATED_PARTS = new Set([
  '[Content_Types].xml',
  '_rels/.rels',
  'docProps/core.xml',
  'word/document.xml',
  'word/_rels/document.xml.rels',
  'word/header1.xml',
  'word/footer1.xml',
  'word/numbering.xml',
]);

function mapStyleName(raw: string | undefined): DocxParagraphStyle {
  if (!raw) return 'Normal';
  const k = raw.toLowerCase().replace(/\s+/g, '');
  if (k === 'title') return 'Title';
  if (k === 'subtitle') return 'Subtitle';
  if (k === 'heading1' || k === 'h1') return 'Heading1';
  if (k === 'heading2' || k === 'h2') return 'Heading2';
  if (k === 'heading3' || k === 'h3') return 'Heading3';
  if (k === 'quote' || k === 'intensequote') return 'Quote';
  if (k === 'code' || k === 'preformatted') return 'Code';
  return 'Normal';
}

function mapAlignment(raw: string | undefined): DocxAlignment {
  if (raw === 'center') return 'center';
  if (raw === 'right' || raw === 'end') return 'right';
  if (raw === 'both' || raw === 'justify') return 'justify';
  return 'left';
}

function mapAlignmentToXml(align: DocxAlignment): string {
  if (align === 'justify') return 'both';
  return align;
}

function mapFontFamily(raw: string | undefined): DocxFontFamily | undefined {
  if (!raw) return undefined;
  const lower = raw.toLowerCase();
  if (lower.includes('inter')) return 'Inter';
  if (lower.includes('calibri')) return 'Calibri';
  if (lower.includes('arial') || lower.includes('helvetica')) return 'Arial';
  if (lower.includes('georgia')) return 'Georgia';
  if (lower.includes('times')) return 'Times New Roman';
  if (lower.includes('jetbrains')) return 'JetBrains Mono';
  if (lower.includes('courier')) return 'Courier New';
  return undefined;
}

function parseNumberingFormats(numberingXml: string): Map<string, 'bullet' | 'numbered'> {
  const abstractFormats = new Map<string, 'bullet' | 'numbered'>();
  for (const abs of extractBalancedElements(numberingXml, ['w:abstractNum'])) {
    const absId = getXmlAttr(abs.attrs, 'w:abstractNumId');
    if (!absId) continue;
    const fmtM = /<w:numFmt\b[^>]*w:val="([^"]+)"/.exec(abs.inner);
    const kind = fmtM?.[1] === 'bullet' ? 'bullet' : 'numbered';
    abstractFormats.set(absId, kind);
  }
  const numMap = new Map<string, 'bullet' | 'numbered'>();
  for (const num of extractBalancedElements(numberingXml, ['w:num'])) {
    const numId = getXmlAttr(num.attrs, 'w:numId');
    const absM = /<w:abstractNumId\b[^>]*w:val="([^"]+)"/.exec(num.inner);
    if (numId && absM?.[1]) {
      numMap.set(numId, abstractFormats.get(absM[1]) ?? 'bullet');
    }
  }
  return numMap;
}

function parseRunProps(rPr: string): Partial<Omit<DocxRun, 'id' | 'text'>> {
  const out: Partial<Omit<DocxRun, 'id' | 'text'>> = {};
  if (/<w:b(?:\s*\/>|\s+w:val="(?:true|1)")/i.test(rPr) && !/<w:b\s+w:val="(?:false|0)"/i.test(rPr)) {
    out.bold = true;
  }
  if (/<w:i(?:\s*\/>|\s+w:val="(?:true|1)")/i.test(rPr) && !/<w:i\s+w:val="(?:false|0)"/i.test(rPr)) {
    out.italic = true;
  }
  if (/<w:u\b(?![^>]*w:val="none")/i.test(rPr)) {
    out.underline = true;
  }
  if (/<w:strike(?:\s*\/>|\s+w:val="(?:true|1)")/i.test(rPr) && !/<w:strike\s+w:val="(?:false|0)"/i.test(rPr)) {
    out.strikethrough = true;
  }
  const szM = /<w:sz\b[^>]*w:val="(\d+)"/.exec(rPr);
  if (szM) {
    const halfPts = Number(szM[1]);
    if (Number.isFinite(halfPts) && halfPts > 0) out.fontSizePt = halfPts / 2;
  }
  const fontM = /<w:rFonts\b[^>]*w:ascii="([^"]+)"/.exec(rPr);
  if (fontM) {
    const mapped = mapFontFamily(fontM[1]);
    if (mapped) out.fontFamily = mapped;
  }
  const colorM = /<w:color\b[^>]*w:val="([0-9a-fA-F]{6})"/.exec(rPr);
  if (colorM && colorM[1]!.toUpperCase() !== 'AUTO') {
    out.colorHex = colorM[1]!.toUpperCase();
  }
  const hlM = /<w:highlight\b[^>]*w:val="([^"]+)"/.exec(rPr);
  if (hlM && HIGHLIGHT_NAME_TO_HEX[hlM[1]!]) {
    out.highlightHex = HIGHLIGHT_NAME_TO_HEX[hlM[1]!];
  }
  const shdM = /<w:shd\b[^>]*w:fill="([0-9a-fA-F]{6})"/.exec(rPr);
  if (shdM && !out.highlightHex && shdM[1]!.toUpperCase() !== 'AUTO') {
    out.highlightHex = shdM[1]!.toUpperCase();
  }
  return out;
}

function parseParagraphElement(
  pXml: string,
  numMap: Map<string, 'bullet' | 'numbered'>,
  mediaMap: Map<string, { relId: string; path: string; mimeType: 'image/png' | 'image/jpeg'; dataBase64: string }>,
  outImages: DocxImageBlock[],
  outWarnings: Set<string>
): { paragraph: DocxParagraph; trailingPageBreak: boolean } {
  const pPrEl = extractBalancedElements(pXml, ['w:pPr'])[0];
  const pPr = pPrEl?.inner ?? '';

  const styleM = /<w:pStyle\b[^>]*w:val="([^"]+)"/.exec(pPr);
  const style = mapStyleName(styleM?.[1]);

  const jcM = /<w:jc\b[^>]*w:val="([^"]+)"/.exec(pPr);
  const alignment = mapAlignment(jcM?.[1]);

  const spEl = /<w:spacing\b([^>]*?)\/?>/.exec(pPr);
  let spaceBeforePt: number | undefined;
  let spaceAfterPt: number | undefined;
  let lineSpacing: number | undefined;
  if (spEl) {
    const before = getXmlAttr(spEl[1]!, 'w:before');
    const after = getXmlAttr(spEl[1]!, 'w:after');
    const line = getXmlAttr(spEl[1]!, 'w:line');
    if (before) spaceBeforePt = Math.round((Number(before) / TWIPS_PER_PT) * 10) / 10;
    if (after) spaceAfterPt = Math.round((Number(after) / TWIPS_PER_PT) * 10) / 10;
    if (line) {
      const ratio = Number(line) / 240;
      if (Number.isFinite(ratio) && ratio > 0.5 && ratio < 4) {
        lineSpacing = Math.round(ratio * 100) / 100;
      }
    }
  }

  const indEl = /<w:ind\b([^>]*?)\/?>/.exec(pPr);
  let indentLeftPt: number | undefined;
  let firstLineIndentPt: number | undefined;
  if (indEl) {
    const left = getXmlAttr(indEl[1]!, 'w:left') ?? getXmlAttr(indEl[1]!, 'w:start');
    const first = getXmlAttr(indEl[1]!, 'w:firstLine');
    if (left) indentLeftPt = Math.round(Number(left) / TWIPS_PER_PT);
    if (first) firstLineIndentPt = Math.round(Number(first) / TWIPS_PER_PT);
  }

  const pageBreakBefore = /<w:pageBreakBefore(?:\s*\/>|\s+w:val="(?:true|1)")/i.test(pPr);

  let list: DocxListInfo | undefined;
  const numPrEl = extractBalancedElements(pPr, ['w:numPr'])[0];
  if (numPrEl) {
    const numIdM = /<w:numId\b[^>]*w:val="([^"]+)"/.exec(numPrEl.inner);
    const ilvlM = /<w:ilvl\b[^>]*w:val="(\d+)"/.exec(numPrEl.inner);
    const rawLevel = Number(ilvlM?.[1] ?? 0);
    const level = (Math.max(0, Math.min(2, rawLevel)) as 0 | 1 | 2);
    list = {
      kind: (numIdM?.[1] ? numMap.get(numIdM[1]) : undefined) ?? 'bullet',
      level,
    };
  }

  const runs: DocxRun[] = [];
  let trailingPageBreak = false;

  for (const rEl of extractBalancedElements(pXml, ['w:r'])) {
    const rPrEl = extractBalancedElements(rEl.inner, ['w:rPr'])[0];
    const fmt = rPrEl ? parseRunProps(rPrEl.inner) : {};

    if (/<w:br\b[^>]*w:type="page"/.test(rEl.inner)) {
      trailingPageBreak = true;
    }

    // Inline drawing image extraction
    if (rEl.inner.includes('<w:drawing')) {
      const blipM = /<a:blip\b[^>]*r:embed="([^"]+)"/.exec(rEl.inner);
      if (blipM?.[1]) {
        const media = mediaMap.get(blipM[1]);
        if (media) {
          const extM = /<wp:extent\b[^>]*cx="(\d+)"[^>]*cy="(\d+)"/.exec(rEl.inner);
          const widthPt = extM ? Math.max(24, Math.min(540, Math.round(Number(extM[1]) / EMU_PER_PT))) : 240;
          const heightPt = extM ? Math.max(18, Math.min(680, Math.round(Number(extM[2]) / EMU_PER_PT))) : 160;
          const docPrM = /<wp:docPr\b[^>]*descr="([^"]*)"/.exec(rEl.inner);
          const nameM = /<wp:docPr\b[^>]*name="([^"]*)"/.exec(rEl.inner);
          outImages.push({
            id: nextDocxId('img'),
            kind: 'image',
            relId: media.relId,
            mediaPath: media.path,
            mimeType: media.mimeType,
            dataBase64: media.dataBase64,
            widthPt,
            heightPt,
            altText: unescapeXml(docPrM?.[1] || nameM?.[1] || 'Embedded image'),
            alignment: alignment === 'justify' ? 'left' : alignment,
          });
        } else {
          outWarnings.add('UNSUPPORTED_IMAGE_FORMAT');
        }
      } else {
        outWarnings.add('DRAWING_SHAPES');
      }
    }

    let text = '';
    for (const part of extractBalancedElements(rEl.inner, ['w:t', 'w:tab', 'w:br'])) {
      if (part.tag === 'w:t') text += unescapeXml(part.inner);
      else if (part.tag === 'w:tab') text += '\t';
      else if (part.tag === 'w:br' && !/w:type="page"/.test(part.attrs)) text += '\n';
    }
    if (text) {
      runs.push({ id: nextDocxId('r'), text, ...fmt });
    }
  }

  return {
    paragraph: {
      id: nextDocxId('p'),
      kind: 'paragraph',
      style,
      alignment,
      ...(spaceBeforePt !== undefined ? { spaceBeforePt } : {}),
      ...(spaceAfterPt !== undefined ? { spaceAfterPt } : {}),
      ...(lineSpacing !== undefined ? { lineSpacing } : {}),
      ...(indentLeftPt !== undefined ? { indentLeftPt } : {}),
      ...(firstLineIndentPt !== undefined ? { firstLineIndentPt } : {}),
      ...(pageBreakBefore ? { pageBreakBefore: true } : {}),
      ...(list ? { list } : {}),
      runs: runs.length > 0 ? runs : [{ id: nextDocxId('r'), text: '' }],
    },
    trailingPageBreak,
  };
}

function parseTableElement(
  tblXml: string,
  numMap: Map<string, 'bullet' | 'numbered'>,
  mediaMap: Map<string, { relId: string; path: string; mimeType: 'image/png' | 'image/jpeg'; dataBase64: string }>,
  outWarnings: Set<string>
): DocxTable {
  const rows: DocxTableRow[] = [];
  const trEls = extractBalancedElements(tblXml, ['w:tr']);
  trEls.forEach((trEl, rIdx) => {
    const isHeader = /<w:tblHeader(?:\s*\/>|\s+w:val="(?:true|1)")/i.test(trEl.inner) || rIdx === 0;
    const cells: DocxTableCell[] = [];
    for (const tcEl of extractBalancedElements(trEl.inner, ['w:tc'])) {
      const tcPrEl = extractBalancedElements(tcEl.inner, ['w:tcPr'])[0];
      const tcPr = tcPrEl?.inner ?? '';
      const shdM = /<w:shd\b[^>]*w:fill="([0-9a-fA-F]{6})"/.exec(tcPr);
      const shadingHex =
        shdM && shdM[1]!.toUpperCase() !== 'AUTO' && shdM[1]!.toUpperCase() !== 'FFFFFF'
          ? shdM[1]!.toUpperCase()
          : undefined;
      const spanM = /<w:gridSpan\b[^>]*w:val="(\d+)"/.exec(tcPr);
      const colSpan = spanM ? Math.max(1, Number(spanM[1])) : undefined;

      const paras: DocxParagraph[] = [];
      for (const pEl of extractBalancedElements(tcEl.inner, ['w:p'])) {
        const parsed = parseParagraphElement(pEl.raw, numMap, mediaMap, [], outWarnings);
        paras.push(parsed.paragraph);
      }
      cells.push({
        id: nextDocxId('tc'),
        paragraphs: paras.length > 0 ? paras : [makeParagraph('', { spaceAfterPt: 0 })],
        ...(shadingHex ? { shadingHex } : {}),
        ...(colSpan && colSpan > 1 ? { colSpan } : {}),
      });
    }
    rows.push({ id: nextDocxId('tr'), isHeader, cells });
  });

  const borderM = /<w:top\b[^>]*w:color="([0-9a-fA-F]{6})"/.exec(tblXml);
  return {
    id: nextDocxId('t'),
    kind: 'table',
    borderColorHex: borderM?.[1]?.toUpperCase() ?? 'C5CBD6',
    rows,
  };
}

function parseHeaderFooterXml(xml: string | null): DocxHeaderFooter {
  if (!xml) return { text: '', alignment: 'left', showPageNumber: false };
  const jcM = /<w:jc\b[^>]*w:val="([^"]+)"/.exec(xml);
  const rawAlign = jcM?.[1];
  const alignment: 'left' | 'center' | 'right' =
    rawAlign === 'center' ? 'center' : rawAlign === 'right' || rawAlign === 'end' ? 'right' : 'left';
  const showPageNumber = /\bPAGE\b/.test(xml) && /<w:instrText|<w:fldSimple/.test(xml);
  // Remove field result XML so page-number placeholder digits never pollute editable text
  const withoutFields = xml
    .replace(/<w:fldSimple\b[^>]*>[\s\S]*?<\/w:fldSimple>/gi, '')
    .replace(/<w:fldChar\b[^>]*w:fldCharType="begin"[\s\S]*?<w:fldChar\b[^>]*w:fldCharType="end"[^>]*\/>/gi, '');
  const texts = Array.from(withoutFields.matchAll(/<w:t(?:\s+[^>]*)?>([\s\S]*?)<\/w:t>/g)).map((m) =>
    unescapeXml(m[1]!)
  );
  let cleaned = texts.join('').replace(/\s+/g, ' ').trim();
  if (showPageNumber) {
    cleaned = cleaned.replace(/(?:^|\s*[·|•-]?\s*)Page\s*$/i, '').trim();
  }
  return {
    text: cleaned,
    alignment,
    showPageNumber,
  };
}

function detectWarnings(
  docXml: string,
  entries: Map<string, Uint8Array>,
  security: { hasMacros: boolean; macroEntries: string[]; hasExternalRelationships: boolean; externalTargets: string[] },
  extraFlags: Set<string>,
  preservedCount: number
): DocxCompatibilityWarning[] {
  const warnings: DocxCompatibilityWarning[] = [];

  if (security.hasMacros) {
    warnings.push({
      code: 'MACROS_STRIPPED',
      severity: 'warning',
      feature: 'VBA Macros',
      message: `Macro payload detected (${security.macroEntries.join(', ')}). Macros are never executed and will be stripped on save for safety.`,
    });
  }
  if (security.hasExternalRelationships) {
    warnings.push({
      code: 'EXTERNAL_RELATIONSHIPS',
      severity: 'warning',
      feature: 'External links/templates',
      message: `${security.externalTargets.length} external relationship(s) detected. PdfCraft stays strictly offline and will never auto-fetch remote content.`,
    });
  }
  if (/<w:(ins|del)\b/.test(docXml)) {
    warnings.push({
      code: 'TRACK_CHANGES',
      severity: 'warning',
      feature: 'Track Changes',
      message: 'Document contains revision markup (<w:ins>/<w:del>). Saving edited content flattens visible text rather than preserving revision history UI.',
    });
  }
  if (entries.has('word/comments.xml')) {
    warnings.push({
      code: 'COMMENTS_PRESERVED',
      severity: 'info',
      feature: 'Comments',
      message: 'Review comments XML is preserved in the saved archive, though inline comment editing is not yet displayed in the editor.',
    });
  }
  if (entries.has('word/footnotes.xml') || entries.has('word/endnotes.xml')) {
    warnings.push({
      code: 'FOOTNOTES_PRESERVED',
      severity: 'info',
      feature: 'Footnotes / Endnotes',
      message: 'Footnote/endnote XML parts are preserved untouched inside the saved package.',
    });
  }
  if (/<m:oMath/.test(docXml)) {
    warnings.push({
      code: 'OMML_MATH',
      severity: 'warning',
      feature: 'Equations (OMML)',
      message: 'Mathematical equations (<m:oMath>) cannot be edited visually yet and may be degraded on rewrite.',
    });
  }
  if (extraFlags.has('DRAWING_SHAPES') || /<wps:wsp\b|<v:shape\b|word\/diagrams\//.test(docXml) || Array.from(entries.keys()).some((k) => k.startsWith('word/diagrams/'))) {
    warnings.push({
      code: 'DRAWING_SHAPES',
      severity: 'warning',
      feature: 'Shapes / SmartArt',
      message: 'Vector shapes or SmartArt diagrams are preserved as package assets where possible, but are not editable on the canvas.',
    });
  }
  if (Array.from(entries.keys()).some((k) => k.startsWith('word/charts/'))) {
    warnings.push({
      code: 'CHARTS',
      severity: 'warning',
      feature: 'Charts',
      message: 'Embedded chart parts are preserved inside the archive but are not rendered or editable yet.',
    });
  }
  if (/<w:txbxContent\b/.test(docXml)) {
    warnings.push({
      code: 'TEXT_BOXES',
      severity: 'warning',
      feature: 'Floating Text Boxes',
      message: 'Floating text boxes cannot be repositioned natively in this editor.',
    });
  }
  if (/<w:instrText\b[^>]*>[^<]*(?:TOC|REF|SEQ|MERGEFIELD)/i.test(docXml)) {
    warnings.push({
      code: 'FIELDS_TOC',
      severity: 'info',
      feature: 'Fields / Table of Contents',
      message: 'Dynamic fields (TOC, SEQ, MERGEFIELD) are not automatically recalculated offline.',
    });
  }
  if (Array.from(entries.keys()).some((k) => k.startsWith('word/embeddings/'))) {
    warnings.push({
      code: 'EMBEDDED_OLE',
      severity: 'warning',
      feature: 'Embedded OLE Objects',
      message: 'Embedded OLE objects are preserved as raw archive parts and cannot be opened inside PdfCraft.',
    });
  }
  if (extraFlags.has('UNSUPPORTED_IMAGE_FORMAT')) {
    warnings.push({
      code: 'UNSUPPORTED_IMAGE_FORMAT',
      severity: 'warning',
      feature: 'Unsupported Image Format',
      message: 'One or more embedded images use a format other than PNG/JPEG (e.g., EMF/WMF/SVG) and are not previewed inline.',
    });
  }
  if (preservedCount > 0) {
    warnings.push({
      code: 'PRESERVED_AUX_PARTS',
      severity: 'info',
      feature: 'Preserved Package Parts',
      message: `${preservedCount} auxiliary OOXML part(s) (themes, styles, settings, etc.) are preserved byte-for-byte on save.`,
    });
  }

  return warnings;
}

export async function parseDocxBytes(bytes: Uint8Array): Promise<DocxDocument> {
  const { entries, security } = await readOpcZip(bytes);
  const docRaw = entries.get('word/document.xml');
  if (!docRaw) {
    throw new DocxEngineError('MISSING_PART', 'Missing word/document.xml — this archive is not a valid Word (.docx) document.');
  }
  const docXml = decodeUtf8(docRaw);

  const coreRaw = entries.get('docProps/core.xml');
  const coreXml = coreRaw ? decodeUtf8(coreRaw) : '';
  const extractMeta = (tag: string): string => {
    const m = new RegExp(`<${tag}(?:\\s+[^>]*)?>([\\s\\S]*?)</${tag}>`).exec(coreXml);
    return m ? unescapeXml(m[1]!) : '';
  };

  const numRaw = entries.get('word/numbering.xml');
  const numMap = numRaw ? parseNumberingFormats(decodeUtf8(numRaw)) : new Map<string, 'bullet' | 'numbered'>();

  const relsRaw = entries.get('word/_rels/document.xml.rels');
  const relsXml = relsRaw ? decodeUtf8(relsRaw) : '';
  const mediaMap = new Map<
    string,
    { relId: string; path: string; mimeType: 'image/png' | 'image/jpeg'; dataBase64: string }
  >();
  for (const m of relsXml.matchAll(/<Relationship\b([^>]*?)\/?>/g)) {
    const attrs = m[1]!;
    const relType = getXmlAttr(attrs, 'Type') ?? '';
    const relId = getXmlAttr(attrs, 'Id');
    const target = getXmlAttr(attrs, 'Target');
    const mode = getXmlAttr(attrs, 'TargetMode');
    if (!relId || !target || mode === 'External') continue;
    if (relType.endsWith('/image')) {
      const normalizedPath = target.startsWith('word/') ? target : `word/${target.replace(/^\.\//, '')}`;
      const rawImg = entries.get(normalizedPath);
      if (!rawImg) continue;
      const lower = normalizedPath.toLowerCase();
      if (lower.endsWith('.png') || lower.endsWith('.jpg') || lower.endsWith('.jpeg')) {
        mediaMap.set(relId, {
          relId,
          path: normalizedPath,
          mimeType: lower.endsWith('.png') ? 'image/png' : 'image/jpeg',
          dataBase64: bytesToBase64(rawImg),
        });
      }
    }
  }

  const bodyEl = extractBalancedElements(docXml, ['w:body'])[0];
  const bodyXml = bodyEl?.inner ?? docXml;
  const extraFlags = new Set<string>();
  const blocks: DocxBlock[] = [];

  for (const el of extractBalancedElements(bodyXml, ['w:p', 'w:tbl'])) {
    if (el.tag === 'w:tbl') {
      blocks.push(parseTableElement(el.raw, numMap, mediaMap, extraFlags));
    } else {
      const inlineImages: DocxImageBlock[] = [];
      const { paragraph, trailingPageBreak } = parseParagraphElement(
        el.raw,
        numMap,
        mediaMap,
        inlineImages,
        extraFlags
      );
      const hasText = paragraph.runs.some((r) => r.text.length > 0);
      if (hasText || (inlineImages.length === 0 && !trailingPageBreak)) {
        blocks.push(paragraph);
      }
      for (const img of inlineImages) {
        blocks.push(img);
      }
      if (trailingPageBreak) {
        blocks.push({ id: nextDocxId('pb'), kind: 'pageBreak' });
      }
    }
  }

  if (blocks.length === 0) {
    blocks.push(makeParagraph(''));
  }

  // Page setup (<w:sectPr>)
  const sectEl = extractBalancedElements(bodyXml, ['w:sectPr']).pop();
  const sectXml = sectEl?.inner ?? '';
  const pgSzM = /<w:pgSz\b([^>]*?)\/?>/.exec(sectXml);
  const wTwips = Number(pgSzM ? getXmlAttr(pgSzM[1]!, 'w:w') : 12240) || 12240;
  const hTwips = Number(pgSzM ? getXmlAttr(pgSzM[1]!, 'w:h') : 15840) || 15840;
  const orientRaw = pgSzM ? getXmlAttr(pgSzM[1]!, 'w:orient') : undefined;
  const widthPt = Math.round(wTwips / TWIPS_PER_PT);
  const heightPt = Math.round(hTwips / TWIPS_PER_PT);
  const orientation: 'portrait' | 'landscape' = orientRaw === 'landscape' || widthPt > heightPt ? 'landscape' : 'portrait';
  const minDim = Math.min(widthPt, heightPt);
  const maxDim = Math.max(widthPt, heightPt);
  const preset: DocxPageSize['preset'] =
    Math.abs(minDim - 612) <= 4 && Math.abs(maxDim - 792) <= 4
      ? 'letter'
      : Math.abs(minDim - 595) <= 4 && Math.abs(maxDim - 842) <= 4
        ? 'a4'
        : Math.abs(minDim - 612) <= 4 && Math.abs(maxDim - 1008) <= 4
          ? 'legal'
          : 'custom';

  const pgMarM = /<w:pgMar\b([^>]*?)\/?>/.exec(sectXml);
  const readMargin = (attr: string, fallback: number): number => {
    if (!pgMarM) return fallback;
    const raw = Number(getXmlAttr(pgMarM[1]!, attr));
    return Number.isFinite(raw) && raw >= 0 ? Math.round(raw / TWIPS_PER_PT) : fallback;
  };
  const margins: DocxMargins = {
    topPt: readMargin('w:top', DOCX_MARGIN_PRESETS.normal.topPt),
    rightPt: readMargin('w:right', DOCX_MARGIN_PRESETS.normal.rightPt),
    bottomPt: readMargin('w:bottom', DOCX_MARGIN_PRESETS.normal.bottomPt),
    leftPt: readMargin('w:left', DOCX_MARGIN_PRESETS.normal.leftPt),
    headerPt: readMargin('w:header', DOCX_MARGIN_PRESETS.normal.headerPt),
    footerPt: readMargin('w:footer', DOCX_MARGIN_PRESETS.normal.footerPt),
  };

  // Headers / footers (use first header/footer XML if present)
  const headerKey = Array.from(entries.keys()).find((k) => /^word\/header\d*\.xml$/i.test(k));
  const footerKey = Array.from(entries.keys()).find((k) => /^word\/footer\d*\.xml$/i.test(k));
  const header = parseHeaderFooterXml(headerKey ? decodeUtf8(entries.get(headerKey)!) : null);
  const footer = parseHeaderFooterXml(footerKey ? decodeUtf8(entries.get(footerKey)!) : null);

  // Preserve untouched non-regenerated parts (safe, macro-stripped)
  const safeEntries = stripMacroParts(entries);
  const preservedParts: Record<string, string> = {};
  for (const [k, v] of safeEntries.entries()) {
    if (KNOWN_REGENERATED_PARTS.has(k)) continue;
    if (k === headerKey || k === footerKey) continue;
    if (k.startsWith('word/media/')) continue; // managed via DocxImageBlock
    preservedParts[k] = bytesToBase64(v);
  }

  const warnings = detectWarnings(
    docXml,
    entries,
    security,
    extraFlags,
    Object.keys(preservedParts).length
  );

  return {
    metadata: {
      title: extractMeta('dc:title') || 'Untitled Document',
      author: extractMeta('dc:creator'),
      subject: extractMeta('dc:subject'),
      keywords: extractMeta('cp:keywords'),
      modifiedAt: extractMeta('dcterms:modified') || new Date().toISOString(),
    },
    pageSize: { preset, widthPt, heightPt, orientation },
    margins,
    header,
    footer,
    blocks,
    warnings,
    preservedParts,
    hasMacrosOriginally: security.hasMacros,
  };
}

function serializeRun(run: DocxRun): string {
  const rPrParts: string[] = [];
  if (run.fontFamily) {
    const f = escapeXml(run.fontFamily);
    rPrParts.push(`<w:rFonts w:ascii="${f}" w:hAnsi="${f}" w:cs="${f}"/>`);
  }
  if (run.bold) rPrParts.push('<w:b/>');
  if (run.italic) rPrParts.push('<w:i/>');
  if (run.underline) rPrParts.push('<w:u w:val="single"/>');
  if (run.strikethrough) rPrParts.push('<w:strike/>');
  if (run.colorHex) rPrParts.push(`<w:color w:val="${normalizeHex(run.colorHex)}"/>`);
  if (run.highlightHex) {
    const hl = normalizeHex(run.highlightHex);
    const named = HEX_TO_HIGHLIGHT_NAME[hl];
    if (named) rPrParts.push(`<w:highlight w:val="${named}"/>`);
    else rPrParts.push(`<w:shd w:val="clear" w:color="auto" w:fill="${hl}"/>`);
  }
  if (run.fontSizePt && Number.isFinite(run.fontSizePt)) {
    const half = Math.max(2, Math.round(run.fontSizePt * 2));
    rPrParts.push(`<w:sz w:val="${half}"/><w:szCs w:val="${half}"/>`);
  }
  const rPr = rPrParts.length > 0 ? `<w:rPr>${rPrParts.join('')}</w:rPr>` : '';

  const lines = run.text.split('\n');
  const inner = lines
    .map((line, i) => `${i > 0 ? '<w:br/>' : ''}<w:t xml:space="preserve">${escapeXml(line)}</w:t>`)
    .join('');
  return `<w:r>${rPr}${inner}</w:r>`;
}

function serializeParagraph(p: DocxParagraph): string {
  const pPrParts: string[] = [];
  if (p.style && p.style !== 'Normal') {
    pPrParts.push(`<w:pStyle w:val="${p.style}"/>`);
  }
  if (p.list) {
    const numId = p.list.kind === 'bullet' ? 1 : 2;
    pPrParts.push(`<w:numPr><w:ilvl w:val="${p.list.level}"/><w:numId w:val="${numId}"/></w:numPr>`);
  }
  if (p.pageBreakBefore) {
    pPrParts.push('<w:pageBreakBefore/>');
  }
  if (p.spaceBeforePt !== undefined || p.spaceAfterPt !== undefined || p.lineSpacing !== undefined) {
    const attrs: string[] = [];
    if (p.spaceBeforePt !== undefined) attrs.push(`w:before="${Math.round(p.spaceBeforePt * TWIPS_PER_PT)}"`);
    if (p.spaceAfterPt !== undefined) attrs.push(`w:after="${Math.round(p.spaceAfterPt * TWIPS_PER_PT)}"`);
    if (p.lineSpacing !== undefined) attrs.push(`w:line="${Math.round(p.lineSpacing * 240)}" w:lineRule="auto"`);
    pPrParts.push(`<w:spacing ${attrs.join(' ')}/>`);
  }
  if (p.indentLeftPt !== undefined || p.firstLineIndentPt !== undefined) {
    const attrs: string[] = [];
    if (p.indentLeftPt !== undefined) attrs.push(`w:left="${Math.round(p.indentLeftPt * TWIPS_PER_PT)}"`);
    if (p.firstLineIndentPt !== undefined) attrs.push(`w:firstLine="${Math.round(p.firstLineIndentPt * TWIPS_PER_PT)}"`);
    pPrParts.push(`<w:ind ${attrs.join(' ')}/>`);
  }
  if (p.alignment && p.alignment !== 'left') {
    pPrParts.push(`<w:jc w:val="${mapAlignmentToXml(p.alignment)}"/>`);
  }
  const pPr = pPrParts.length > 0 ? `<w:pPr>${pPrParts.join('')}</w:pPr>` : '';
  const runs = p.runs.map(serializeRun).join('');
  return `<w:p>${pPr}${runs}</w:p>`;
}

function serializeImageParagraph(img: DocxImageBlock, relId: string, docPrId: number): string {
  const cx = Math.round(img.widthPt * EMU_PER_PT);
  const cy = Math.round(img.heightPt * EMU_PER_PT);
  const jc = img.alignment !== 'left' ? `<w:pPr><w:jc w:val="${img.alignment}"/></w:pPr>` : '';
  const alt = escapeXml(img.altText || 'Image');
  return `<w:p>${jc}<w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:extent cx="${cx}" cy="${cy}"/><wp:docPr id="${docPrId}" name="Picture ${docPrId}" descr="${alt}"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:nvPicPr><pic:cNvPr id="${docPrId}" name="Picture ${docPrId}" descr="${alt}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="${relId}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="${cx}" cy="${cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>`;
}

function serializeTable(t: DocxTable): string {
  const borderColor = normalizeHex(t.borderColorHex, 'C5CBD6');
  const tblPr = `<w:tblPr><w:tblW w:w="5000" w:type="pct"/><w:tblBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="${borderColor}"/><w:left w:val="single" w:sz="4" w:space="0" w:color="${borderColor}"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="${borderColor}"/><w:right w:val="single" w:sz="4" w:space="0" w:color="${borderColor}"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="${borderColor}"/><w:insideV w:val="single" w:sz="4" w:space="0" w:color="${borderColor}"/></w:tblBorders></w:tblPr>`;
  const rowsXml = t.rows
    .map((row) => {
      const trPr = row.isHeader ? '<w:trPr><w:tblHeader/></w:trPr>' : '';
      const cellsXml = row.cells
        .map((cell) => {
          const tcPrParts: string[] = [];
          if (cell.colSpan && cell.colSpan > 1) {
            tcPrParts.push(`<w:gridSpan w:val="${cell.colSpan}"/>`);
          }
          if (cell.shadingHex) {
            tcPrParts.push(`<w:shd w:val="clear" w:color="auto" w:fill="${normalizeHex(cell.shadingHex, 'EEF2F9')}"/>`);
          }
          const tcPr = tcPrParts.length > 0 ? `<w:tcPr>${tcPrParts.join('')}</w:tcPr>` : '';
          const paras = cell.paragraphs.map(serializeParagraph).join('') || '<w:p/>';
          return `<w:tc>${tcPr}${paras}</w:tc>`;
        })
        .join('');
      return `<w:tr>${trPr}${cellsXml}</w:tr>`;
    })
    .join('');
  return `<w:tbl>${tblPr}${rowsXml}</w:tbl>`;
}

function serializeHeaderFooterXml(kind: 'header' | 'footer', hf: DocxHeaderFooter): string {
  const tag = kind === 'header' ? 'w:hdr' : 'w:ftr';
  const jc = hf.alignment !== 'left' ? `<w:pPr><w:jc w:val="${hf.alignment}"/></w:pPr>` : '';
  const textRun = hf.text
    ? `<w:r><w:rPr><w:color w:val="64748B"/><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">${escapeXml(hf.text)}</w:t></w:r>`
    : '';
  const spacer = hf.text && hf.showPageNumber ? '<w:r><w:t xml:space="preserve">  ·  </w:t></w:r>' : '';
  const pageNumField = hf.showPageNumber
    ? '<w:r><w:rPr><w:color w:val="64748B"/><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">Page </w:t></w:r><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple>'
    : '';
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<${tag} xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p>${jc}${textRun}${spacer}${pageNumField}</w:p>
</${tag}>`;
}

function buildNumberingXml(): string {
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/><w:lvlText w:val="◦"/><w:pPr><w:ind w:left="1440" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="2"><w:numFmt w:val="bullet"/><w:lvlText w:val="▪"/><w:pPr><w:ind w:left="2160" w:hanging="360"/></w:pPr></w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%2."/><w:pPr><w:ind w:left="1440" w:hanging="360"/></w:pPr></w:lvl>
    <w:lvl w:ilvl="2"><w:start w:val="1"/><w:numFmt w:val="lowerRoman"/><w:lvlText w:val="%3."/><w:pPr><w:ind w:left="2160" w:hanging="360"/></w:pPr></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>
</w:numbering>`;
}

export async function serializeDocxBytes(doc: DocxDocument): Promise<Uint8Array> {
  const entries = new Map<string, string | Uint8Array>();

  // Restore untouched original parts first (safe, macro-free)
  for (const [path, b64] of Object.entries(doc.preservedParts)) {
    if (!KNOWN_REGENERATED_PARTS.has(path)) {
      entries.set(path, base64ToBytes(b64));
    }
  }

  const rels: string[] = [
    '<Relationship Id="rIdNum" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>',
  ];
  if (entries.has('word/styles.xml')) {
    rels.push(
      '<Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>'
    );
  }
  if (entries.has('word/settings.xml')) {
    rels.push(
      '<Relationship Id="rIdSettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>'
    );
  }
  if (entries.has('word/comments.xml')) {
    rels.push(
      '<Relationship Id="rIdComments" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>'
    );
  }
  if (entries.has('word/footnotes.xml')) {
    rels.push(
      '<Relationship Id="rIdFootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>'
    );
  }

  const hasHeader = Boolean(doc.header.text.trim() || doc.header.showPageNumber);
  const hasFooter = Boolean(doc.footer.text.trim() || doc.footer.showPageNumber);
  const overrides: string[] = [
    '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>',
    '<Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>',
    '<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>',
  ];
  if (entries.has('word/styles.xml')) {
    overrides.push('<Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>');
  }
  if (hasHeader) {
    entries.set('word/header1.xml', serializeHeaderFooterXml('header', doc.header));
    rels.push(
      '<Relationship Id="rIdHdr1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>'
    );
    overrides.push(
      '<Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>'
    );
  }
  if (hasFooter) {
    entries.set('word/footer1.xml', serializeHeaderFooterXml('footer', doc.footer));
    rels.push(
      '<Relationship Id="rIdFtr1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>'
    );
    overrides.push(
      '<Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>'
    );
  }

  let imgIdx = 1;
  const bodyParts: string[] = [];
  for (const b of doc.blocks) {
    if (b.kind === 'paragraph') {
      bodyParts.push(serializeParagraph(b));
    } else if (b.kind === 'table') {
      bodyParts.push(serializeTable(b));
    } else if (b.kind === 'pageBreak') {
      bodyParts.push('<w:p><w:r><w:br w:type="page"/></w:r></w:p>');
    } else if (b.kind === 'image') {
      const ext = b.mimeType === 'image/png' ? 'png' : 'jpeg';
      const relId = `rIdImg${imgIdx}`;
      const target = `media/image${imgIdx}.${ext}`;
      entries.set(`word/${target}`, base64ToBytes(b.dataBase64));
      rels.push(
        `<Relationship Id="${relId}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="${target}"/>`
      );
      bodyParts.push(serializeImageParagraph(b, relId, imgIdx));
      imgIdx += 1;
    }
  }

  const wTwips = Math.round(doc.pageSize.widthPt * TWIPS_PER_PT);
  const hTwips = Math.round(doc.pageSize.heightPt * TWIPS_PER_PT);
  const orientAttr = doc.pageSize.orientation === 'landscape' ? ' w:orient="landscape"' : '';
  const sectHdr = hasHeader ? '<w:headerReference w:type="default" r:id="rIdHdr1"/>' : '';
  const sectFtr = hasFooter ? '<w:footerReference w:type="default" r:id="rIdFtr1"/>' : '';
  const sectPr = `<w:sectPr>${sectHdr}${sectFtr}<w:pgSz w:w="${wTwips}" w:h="${hTwips}"${orientAttr}/><w:pgMar w:top="${Math.round(doc.margins.topPt * TWIPS_PER_PT)}" w:right="${Math.round(doc.margins.rightPt * TWIPS_PER_PT)}" w:bottom="${Math.round(doc.margins.bottomPt * TWIPS_PER_PT)}" w:left="${Math.round(doc.margins.leftPt * TWIPS_PER_PT)}" w:header="${Math.round(doc.margins.headerPt * TWIPS_PER_PT)}" w:footer="${Math.round(doc.margins.footerPt * TWIPS_PER_PT)}" w:gutter="0"/></w:sectPr>`;

  entries.set(
    'word/document.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>${bodyParts.join('')}${sectPr}</w:body>
</w:document>`
  );

  entries.set('word/numbering.xml', buildNumberingXml());
  entries.set(
    'word/_rels/document.xml.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">${rels.join('')}</Relationships>`
  );
  entries.set(
    '_rels/.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
</Relationships>`
  );
  entries.set(
    'docProps/core.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <dc:title>${escapeXml(doc.metadata.title)}</dc:title>
  <dc:creator>${escapeXml(doc.metadata.author)}</dc:creator>
  <dc:subject>${escapeXml(doc.metadata.subject)}</dc:subject>
  <cp:keywords>${escapeXml(doc.metadata.keywords)}</cp:keywords>
  <dcterms:modified xsi:type="dcterms:W3CDTF">${escapeXml(doc.metadata.modifiedAt || new Date().toISOString())}</dcterms:modified>
</cp:coreProperties>`
  );
  entries.set(
    '[Content_Types].xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="jpeg" ContentType="image/jpeg"/>
  <Default Extension="jpg" ContentType="image/jpeg"/>
  ${overrides.join('')}
</Types>`
  );

  return writeOpcZip(entries, true);
}

function hexToRgbTuple(hex: string | undefined, fallback = '181A1F') {
  const clean = normalizeHex(hex, fallback);
  const r = parseInt(clean.slice(0, 2), 16) / 255;
  const g = parseInt(clean.slice(2, 4), 16) / 255;
  const b = parseInt(clean.slice(4, 6), 16) / 255;
  return rgb(r, g, b);
}

function winAnsiSafe(text: string): string {
  return text
    .replaceAll('\u2022', '*')
    .replaceAll('\u25E6', 'o')
    .replaceAll('\u2014', '--')
    .replaceAll('\u2013', '-')
    .replaceAll('\u2018', "'")
    .replaceAll('\u2019', "'")
    .replaceAll('\u201C', '"')
    .replaceAll('\u201D', '"')
    .replaceAll('\u00A0', ' ')
    .replace(/[^\x20-\x7E\u00A0-\u00FF]/g, '?');
}

function pickPdfFont(
  family: DocxFontFamily | undefined,
  bold: boolean,
  italic: boolean,
  fonts: {
    sans: PDFFont;
    sansBold: PDFFont;
    sansItalic: PDFFont;
    sansBoldItalic: PDFFont;
    serif: PDFFont;
    serifBold: PDFFont;
    serifItalic: PDFFont;
    mono: PDFFont;
    monoBold: PDFFont;
  }
): PDFFont {
  if (family === 'JetBrains Mono' || family === 'Courier New') {
    return bold ? fonts.monoBold : fonts.mono;
  }
  if (family === 'Georgia' || family === 'Times New Roman') {
    if (bold) return fonts.serifBold;
    if (italic) return fonts.serifItalic;
    return fonts.serif;
  }
  if (bold && italic) return fonts.sansBoldItalic;
  if (bold) return fonts.sansBold;
  if (italic) return fonts.sansItalic;
  return fonts.sans;
}

export async function exportDocxToPdf(doc: DocxDocument): Promise<Uint8Array> {
  const pdf = await PDFDocument.create();
  pdf.setTitle(winAnsiSafe(doc.metadata.title || 'Untitled Document'));
  if (doc.metadata.author) pdf.setAuthor(winAnsiSafe(doc.metadata.author));
  if (doc.metadata.subject) pdf.setSubject(winAnsiSafe(doc.metadata.subject));

  const fonts = {
    sans: await pdf.embedFont(StandardFonts.Helvetica),
    sansBold: await pdf.embedFont(StandardFonts.HelveticaBold),
    sansItalic: await pdf.embedFont(StandardFonts.HelveticaOblique),
    sansBoldItalic: await pdf.embedFont(StandardFonts.HelveticaBoldOblique),
    serif: await pdf.embedFont(StandardFonts.TimesRoman),
    serifBold: await pdf.embedFont(StandardFonts.TimesRomanBold),
    serifItalic: await pdf.embedFont(StandardFonts.TimesRomanItalic),
    mono: await pdf.embedFont(StandardFonts.Courier),
    monoBold: await pdf.embedFont(StandardFonts.CourierBold),
  };

  const pageW = Math.max(200, doc.pageSize.widthPt || 612);
  const pageH = Math.max(200, doc.pageSize.heightPt || 792);
  const m = doc.margins;
  const contentW = Math.max(120, pageW - m.leftPt - m.rightPt);

  let pageIndex = 0;
  let page = pdf.addPage([pageW, pageH]);
  let y = pageH - m.topPt;
  let numberedListCounter = 0;

  const drawHeaderFooter = (targetPage: typeof page, num: number) => {
    const drawBand = (hf: DocxHeaderFooter, yPos: number) => {
      const pieces: string[] = [];
      if (hf.text.trim()) pieces.push(hf.text.trim());
      if (hf.showPageNumber) pieces.push(`Page ${num}`);
      const str = winAnsiSafe(pieces.join('  ·  '));
      if (!str) return;
      const w = fonts.sans.widthOfTextAtSize(str, 8.5);
      const x =
        hf.alignment === 'center'
          ? (pageW - w) / 2
          : hf.alignment === 'right'
            ? pageW - m.rightPt - w
            : m.leftPt;
      targetPage.drawText(str, { x: Math.max(16, x), y: yPos, size: 8.5, font: fonts.sans, color: rgb(0.4, 0.45, 0.52) });
    };
    drawBand(doc.header, pageH - Math.max(18, m.headerPt * 0.72));
    drawBand(doc.footer, Math.max(16, m.footerPt * 0.58));
  };

  drawHeaderFooter(page, 1);

  const newPage = () => {
    pageIndex += 1;
    page = pdf.addPage([pageW, pageH]);
    y = pageH - m.topPt;
    drawHeaderFooter(page, pageIndex + 1);
  };

  const ensureSpace = (needed: number) => {
    if (y - needed < m.bottomPt) {
      newPage();
    }
  };

  for (const block of doc.blocks) {
    if (block.kind === 'pageBreak') {
      newPage();
      continue;
    }

    if (block.kind === 'image') {
      try {
        const raw = base64ToBytes(block.dataBase64);
        const embedded = block.mimeType === 'image/png' ? await pdf.embedPng(raw) : await pdf.embedJpg(raw);
        const scale = Math.min(1, contentW / Math.max(1, block.widthPt));
        const dw = block.widthPt * scale;
        const dh = block.heightPt * scale;
        ensureSpace(dh + 10);
        const x =
          block.alignment === 'center'
            ? m.leftPt + (contentW - dw) / 2
            : block.alignment === 'right'
              ? pageW - m.rightPt - dw
              : m.leftPt;
        page.drawImage(embedded, { x, y: y - dh, width: dw, height: dh });
        y -= dh + 10;
      } catch {
        ensureSpace(18);
        page.drawText(winAnsiSafe(`[Image unavailable: ${block.altText}]`), {
          x: m.leftPt,
          y: y - 12,
          size: 9,
          font: fonts.sansItalic,
          color: rgb(0.5, 0.52, 0.56),
        });
        y -= 18;
      }
      continue;
    }

    if (block.kind === 'table') {
      numberedListCounter = 0;
      const cols = Math.max(1, ...block.rows.map((r) => r.cells.length));
      const colW = contentW / cols;
      const borderColor = hexToRgbTuple(block.borderColorHex, 'C5CBD6');

      for (const row of block.rows) {
        const rowHeight = 22;
        ensureSpace(rowHeight + 2);
        for (let cIdx = 0; cIdx < cols; cIdx++) {
          const cell = row.cells[cIdx];
          const x = m.leftPt + cIdx * colW;
          page.drawRectangle({
            x,
            y: y - rowHeight,
            width: colW,
            height: rowHeight,
            borderColor,
            borderWidth: 0.65,
            color: cell?.shadingHex ? hexToRgbTuple(cell.shadingHex, 'EEF2F9') : rgb(1, 1, 1),
          });
          const cellText = winAnsiSafe(
            (cell?.paragraphs ?? []).map((p) => p.runs.map((r) => r.text).join('')).join(' ')
          );
          const font = row.isHeader ? fonts.sansBold : fonts.sans;
          const clipped = cellText.length > Math.max(8, Math.floor(colW / 5))
            ? cellText.slice(0, Math.max(6, Math.floor(colW / 5) - 1)) + '…'
            : cellText;
          page.drawText(clipped, {
            x: x + 5,
            y: y - rowHeight + 7,
            size: 9.2,
            font,
            color: rgb(0.1, 0.12, 0.16),
          });
        }
        y -= rowHeight;
      }
      y -= 10;
      continue;
    }

    // Paragraph block
    if (block.pageBreakBefore && y < pageH - m.topPt) {
      newPage();
    }

    const styleDef = getStyleDefaults(block.style);
    const firstRun = block.runs[0];
    const fontSize = firstRun?.fontSizePt ?? styleDef.fontSizePt;
    const lineHeight = fontSize * (block.lineSpacing ?? 1.25);
    const bold = firstRun?.bold ?? styleDef.bold;
    const italic = firstRun?.italic ?? styleDef.italic;
    const family = firstRun?.fontFamily ?? styleDef.fontFamily;
    const font = pickPdfFont(family, bold, italic, fonts);
    const color = hexToRgbTuple(firstRun?.colorHex ?? styleDef.colorHex, '181A1F');

    let prefix = '';
    let extraIndent = block.indentLeftPt ?? 0;
    if (block.list) {
      extraIndent += (block.list.level + 1) * 18;
      if (block.list.kind === 'numbered') {
        numberedListCounter += 1;
        prefix = `${numberedListCounter}. `;
      } else {
        numberedListCounter = 0;
        prefix = '* ';
      }
    } else {
      numberedListCounter = 0;
    }

    if (block.style === 'Quote') {
      extraIndent += 14;
    }

    const fullText = winAnsiSafe(prefix + block.runs.map((r) => r.text).join(''));
    const maxLineW = Math.max(60, contentW - extraIndent);
    y -= block.spaceBeforePt ?? styleDef.spaceBeforePt;

    const lines: string[] = [];
    for (const rawLine of fullText.split('\n')) {
      const words = rawLine.split(/\s+/).filter(Boolean);
      let current = '';
      for (const word of words) {
        const cand = current ? `${current} ${word}` : word;
        if (font.widthOfTextAtSize(cand, fontSize) > maxLineW && current) {
          lines.push(current);
          current = word;
        } else {
          current = cand;
        }
      }
      lines.push(current);
    }

    for (const line of lines) {
      ensureSpace(lineHeight);
      const lineW = font.widthOfTextAtSize(line, fontSize);
      const x =
        block.alignment === 'center'
          ? m.leftPt + extraIndent + Math.max(0, (maxLineW - lineW) / 2)
          : block.alignment === 'right'
            ? m.leftPt + extraIndent + Math.max(0, maxLineW - lineW)
            : m.leftPt + extraIndent;

      if (firstRun?.highlightHex && line) {
        page.drawRectangle({
          x: x - 1,
          y: y - fontSize * 0.95,
          width: lineW + 2,
          height: fontSize * 1.15,
          color: hexToRgbTuple(firstRun.highlightHex, 'FFF3A3'),
        });
      }
      if (block.style === 'Quote') {
        page.drawRectangle({
          x: m.leftPt + extraIndent - 9,
          y: y - lineHeight + 2,
          width: 2.5,
          height: lineHeight,
          color: rgb(0.55, 0.62, 0.72),
        });
      }
      if (line) {
        page.drawText(line, { x, y: y - fontSize * 0.85, size: fontSize, font, color });
        if (firstRun?.underline) {
          page.drawLine({
            start: { x, y: y - fontSize * 0.98 },
            end: { x: x + lineW, y: y - fontSize * 0.98 },
            thickness: 0.7,
            color,
          });
        }
        if (firstRun?.strikethrough) {
          page.drawLine({
            start: { x, y: y - fontSize * 0.52 },
            end: { x: x + lineW, y: y - fontSize * 0.52 },
            thickness: 0.7,
            color,
          });
        }
      }
      y -= lineHeight;
    }

    y -= block.spaceAfterPt ?? styleDef.spaceAfterPt;
  }

  return pdf.save();
}

function diceSimilarity(a: string, b: string): number {
  const norm = (s: string) => s.replace(/\s+/g, ' ').trim();
  const x = norm(a);
  const y = norm(b);
  if (x === y) return 100;
  if (!x || !y) return 0;
  const bigrams = (s: string): Map<string, number> => {
    const map = new Map<string, number>();
    for (let i = 0; i < s.length - 1; i++) {
      const bg = s.slice(i, i + 2);
      map.set(bg, (map.get(bg) ?? 0) + 1);
    }
    return map;
  };
  const mx = bigrams(x);
  const my = bigrams(y);
  let overlap = 0;
  for (const [k, vx] of mx.entries()) {
    const vy = my.get(k);
    if (vy) overlap += Math.min(vx, vy);
  }
  const total = Math.max(1, x.length - 1 + (y.length - 1));
  return Math.round((2 * overlap * 1000) / total) / 10;
}

function ratioScore(orig: number, out: number): number {
  if (orig === 0 && out === 0) return 100;
  if (orig === 0 || out === 0) return 0;
  return Math.round((Math.min(orig, out) / Math.max(orig, out)) * 1000) / 10;
}

export function measureDocxFidelity(orig: DocxDocument, out: DocxDocument): DocxFidelityReport {
  const count = (d: DocxDocument) => {
    let paragraphs = 0;
    let tables = 0;
    let tableCells = 0;
    let images = 0;
    let lists = 0;
    let pageBreaks = 0;
    let styledRuns = 0;
    for (const b of d.blocks) {
      if (b.kind === 'paragraph') {
        paragraphs += 1;
        if (b.list) lists += 1;
        for (const r of b.runs) {
          if (r.bold || r.italic || r.underline || r.strikethrough || r.fontFamily || r.fontSizePt || r.colorHex || r.highlightHex) {
            styledRuns += 1;
          }
        }
      } else if (b.kind === 'table') {
        tables += 1;
        for (const row of b.rows) tableCells += row.cells.length;
      } else if (b.kind === 'image') {
        images += 1;
      } else if (b.kind === 'pageBreak') {
        pageBreaks += 1;
      }
    }
    return { paragraphs, tables, tableCells, images, lists, pageBreaks, styledRuns };
  };

  const cO = count(orig);
  const cN = count(out);
  const textSimilarity = diceSimilarity(extractDocxPlainText(orig), extractDocxPlainText(out));
  const headerPreserved = orig.header.text === out.header.text;
  const footerPreserved = orig.footer.text === out.footer.text;
  const marginsPreserved =
    orig.margins.topPt === out.margins.topPt &&
    orig.margins.bottomPt === out.margins.bottomPt &&
    orig.margins.leftPt === out.margins.leftPt &&
    orig.margins.rightPt === out.margins.rightPt;

  const structureScore = Math.round(
    (ratioScore(cO.paragraphs, cN.paragraphs) * 0.25 +
      ratioScore(cO.tables, cN.tables) * 0.25 +
      ratioScore(cO.tableCells, cN.tableCells) * 0.2 +
      ratioScore(cO.lists, cN.lists) * 0.15 +
      ratioScore(cO.pageBreaks, cN.pageBreaks) * 0.15) *
      10
  ) / 10;

  const formattingScore = Math.round(
    (ratioScore(cO.styledRuns, cN.styledRuns) * 0.55 +
      (headerPreserved ? 15 : 0) +
      (footerPreserved ? 15 : 0) +
      (marginsPreserved ? 15 : 0)) *
      10
  ) / 10;

  const origAux = Object.keys(orig.preservedParts).length;
  const outAux = Object.keys(out.preservedParts).length;
  const mediaAndPartsScore = Math.round(
    (ratioScore(cO.images, cN.images) * 0.6 + ratioScore(origAux, outAux) * 0.4) * 10
  ) / 10;

  const overallScore = Math.round(
    (textSimilarity * 0.35 + structureScore * 0.3 + formattingScore * 0.2 + mediaAndPartsScore * 0.15) * 10
  ) / 10;

  const deltas: string[] = [];
  if (cO.paragraphs !== cN.paragraphs) deltas.push(`Paragraphs: ${cO.paragraphs} → ${cN.paragraphs}`);
  if (cO.tables !== cN.tables) deltas.push(`Tables: ${cO.tables} → ${cN.tables}`);
  if (cO.tableCells !== cN.tableCells) deltas.push(`Table cells: ${cO.tableCells} → ${cN.tableCells}`);
  if (cO.images !== cN.images) deltas.push(`Images: ${cO.images} → ${cN.images}`);
  if (cO.styledRuns !== cN.styledRuns) deltas.push(`Styled runs: ${cO.styledRuns} → ${cN.styledRuns}`);
  if (!headerPreserved) deltas.push('Header text changed');
  if (!footerPreserved) deltas.push('Footer text changed');
  if (!marginsPreserved) deltas.push('Margins changed');

  return {
    overallScore,
    textSimilarity,
    structureScore,
    formattingScore,
    mediaAndPartsScore,
    metrics: {
      paragraphsOrig: cO.paragraphs,
      paragraphsOut: cN.paragraphs,
      tablesOrig: cO.tables,
      tablesOut: cN.tables,
      tableCellsOrig: cO.tableCells,
      tableCellsOut: cN.tableCells,
      imagesOrig: cO.images,
      imagesOut: cN.images,
      listsOrig: cO.lists,
      listsOut: cN.lists,
      pageBreaksOrig: cO.pageBreaks,
      pageBreaksOut: cN.pageBreaks,
      headerPreserved,
      footerPreserved,
      marginsPreserved,
      preservedAuxParts: outAux,
      styledRunsOrig: cO.styledRuns,
      styledRunsOut: cN.styledRuns,
    },
    deltas,
  };
}
