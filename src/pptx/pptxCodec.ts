/**
 * Pure TypeScript OOXML PresentationML (.pptx) parser, serializer & fidelity scorer (PC-015).
 *
 * Reuses the hardened OPC/ZIP + safe XML utility from `../docx/opcZip.ts`.
 *
 * Fidelity & safety guarantees:
 * - Rejects OLE2 encrypted containers, ZIP bombs, path traversal, and XXE/DTD payloads.
 * - Never executes VBA macros; strips `vbaProject.bin` / `vbaData.xml` on save and reports `MACRO_STRIPPED`.
 * - Preserves untouched auxiliary parts byte-for-byte (`ppt/theme/*`, `ppt/slideMasters/*`,
 *   `ppt/slideLayouts/*`, `ppt/charts/*`, `ppt/diagrams/*`, `ppt/embeddings/*`, etc.).
 * - Preserves slide-level layout relationships, extra relationships, raw transition XML, and
 *   raw `<p:timing>` animation XML verbatim so PowerPoint features are never silently discarded.
 * - Emits honest compatibility warnings for unsupported content (SmartArt, charts, OLE objects,
 *   audio/video, complex animations, comments, custom geometry, gradients, grouped shapes).
 */

import {
  DocxEngineError,
  decodeUtf8,
  encodeUtf8,
  escapeXml,
  extractBalancedElements,
  getXmlAttr,
  readOpcZip,
  stripMacroParts,
  unescapeXml,
  writeOpcZip,
} from '../docx/opcZip.ts';
import {
  DEFAULT_PPTX_THEME,
  EMU_PER_PT,
  SLIDE_SIZE_16_9,
  getObjectPlainText,
  nextPptxId,
  normalizeHex,
  type PptxAnimationSummary,
  type PptxCompatibilityWarning,
  type PptxImageObject,
  type PptxLayoutKind,
  type PptxMediaAsset,
  type PptxMetadata,
  type PptxObject,
  type PptxParagraph,
  type PptxPresentation,
  type PptxShapeObject,
  type PptxShapePreset,
  type PptxSlide,
  type PptxSlideRel,
  type PptxTableCell,
  type PptxTableObject,
  type PptxTextAlign,
  type PptxTextObject,
  type PptxTextRun,
  type PptxThemePalette,
  type PptxTransition,
  type PptxTransitionKind,
  type PptxUnsupportedFrameObject,
  type PptxVerticalAlign,
} from './pptxModel.ts';

const PRES_NS = 'http://schemas.openxmlformats.org/presentationml/2006/main';
const DRAW_NS = 'http://schemas.openxmlformats.org/drawingml/2006/main';
const REL_NS = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships';
const PKG_REL_NS = 'http://schemas.openxmlformats.org/package/2006/relationships';
const CT_NS = 'http://schemas.openxmlformats.org/package/2006/content-types';

const REL_TYPE_SLIDE = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide';
const REL_TYPE_SLIDE_MASTER = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster';
const REL_TYPE_SLIDE_LAYOUT = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout';
const REL_TYPE_NOTES_SLIDE = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide';
const REL_TYPE_IMAGE = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/image';
const REL_TYPE_THEME = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme';
const REL_TYPE_PRES_PROPS = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/presProps';
const REL_TYPE_VIEW_PROPS = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/viewProps';
const REL_TYPE_TABLE_STYLES = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/tableStyles';
const REL_TYPE_OFFICE_DOC = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument';
const REL_TYPE_CORE_PROPS = 'http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties';
const REL_TYPE_EXT_PROPS = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties';

const SUPPORTED_PRESETS = new Set<PptxShapePreset>([
  'rect',
  'roundRect',
  'ellipse',
  'triangle',
  'diamond',
  'rightArrow',
  'line',
  'chevron',
]);

function mapPresetGeom(prst: string | undefined): { preset: PptxShapePreset; simplified: boolean } {
  if (!prst) return { preset: 'rect', simplified: false };
  if (SUPPORTED_PRESETS.has(prst as PptxShapePreset)) {
    return { preset: prst as PptxShapePreset, simplified: false };
  }
  const lower = prst.toLowerCase();
  if (lower.includes('arrow') || lower.includes('chevron')) return { preset: 'rightArrow', simplified: true };
  if (lower.includes('round')) return { preset: 'roundRect', simplified: true };
  if (lower.includes('ellipse') || lower.includes('circle') || lower.includes('oval')) return { preset: 'ellipse', simplified: true };
  if (lower.includes('tri')) return { preset: 'triangle', simplified: true };
  if (lower.includes('diamond')) return { preset: 'diamond', simplified: true };
  if (lower.includes('line') || lower.includes('connector')) return { preset: 'line', simplified: true };
  return { preset: 'rect', simplified: true };
}

function guessMimeAndExt(partPath: string): { mimeType: string; ext: string } {
  const lower = partPath.toLowerCase();
  if (lower.endsWith('.png')) return { mimeType: 'image/png', ext: 'png' };
  if (lower.endsWith('.jpg') || lower.endsWith('.jpeg')) return { mimeType: 'image/jpeg', ext: 'jpeg' };
  if (lower.endsWith('.webp')) return { mimeType: 'image/webp', ext: 'webp' };
  if (lower.endsWith('.gif')) return { mimeType: 'image/gif', ext: 'gif' };
  if (lower.endsWith('.svg')) return { mimeType: 'image/svg+xml', ext: 'svg' };
  return { mimeType: 'application/octet-stream', ext: 'bin' };
}

function resolveRelativePart(basePart: string, target: string): string {
  if (target.startsWith('/')) return target.slice(1);
  const baseDir = basePart.includes('/') ? basePart.slice(0, basePart.lastIndexOf('/')) : '';
  const combined = baseDir ? `${baseDir}/${target}` : target;
  const out: string[] = [];
  for (const seg of combined.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') out.pop();
    else out.push(seg);
  }
  return out.join('/');
}

function parseRels(xml: string | undefined): PptxSlideRel[] {
  if (!xml) return [];
  const rels: PptxSlideRel[] = [];
  for (const el of extractBalancedElements(xml, ['Relationship'])) {
    const id = getXmlAttr(el.attrs, 'Id');
    const type = getXmlAttr(el.attrs, 'Type');
    const target = getXmlAttr(el.attrs, 'Target');
    const targetMode = getXmlAttr(el.attrs, 'TargetMode');
    if (id && type && target) {
      rels.push({ id, type, target, ...(targetMode ? { targetMode } : {}) });
    }
  }
  return rels;
}

function extractColorFromXml(xml: string, theme: PptxThemePalette): string | undefined {
  const srgbMatch = /<a:srgbClr\b[^>]*val\s*=\s*"([0-9a-fA-F]{6})"/.exec(xml);
  if (srgbMatch) return srgbMatch[1]!.toUpperCase();
  const schemeMatch = /<a:schemeClr\b[^>]*val\s*=\s*"([^"]+)"/.exec(xml);
  if (schemeMatch) {
    const key = schemeMatch[1]!;
    if (key === 'tx1' || key === 'dk1') return theme.dk1;
    if (key === 'bg1' || key === 'lt1') return theme.lt1;
    if (key === 'tx2' || key === 'dk2') return theme.dk2;
    if (key === 'bg2' || key === 'lt2') return theme.lt2;
    if (key === 'accent1') return theme.accent1;
    if (key === 'accent2') return theme.accent2;
    if (key === 'accent3') return theme.accent3;
    if (key === 'accent4') return theme.accent4;
    if (key === 'accent5') return theme.accent5;
    if (key === 'accent6') return theme.accent6;
  }
  return undefined;
}

function parseThemePalette(themeXml: string | undefined): PptxThemePalette {
  if (!themeXml) return { ...DEFAULT_PPTX_THEME };
  const palette: PptxThemePalette = { ...DEFAULT_PPTX_THEME };
  const nameMatch = /<a:clrScheme\b[^>]*name\s*=\s*"([^"]+)"/.exec(themeXml);
  if (nameMatch) palette.name = unescapeXml(nameMatch[1]!);

  const scheme = extractBalancedElements(themeXml, ['a:clrScheme'])[0]?.inner ?? '';
  const slots: Array<keyof Omit<PptxThemePalette, 'name'>> = [
    'dk1', 'lt1', 'dk2', 'lt2', 'accent1', 'accent2', 'accent3', 'accent4', 'accent5', 'accent6',
  ];
  for (const slot of slots) {
    const el = extractBalancedElements(scheme, [`a:${slot}`])[0];
    if (!el) continue;
    const srgb = /<a:srgbClr\b[^>]*val\s*=\s*"([0-9a-fA-F]{6})"/.exec(el.inner);
    const sys = /<a:sysClr\b[^>]*lastClr\s*=\s*"([0-9a-fA-F]{6})"/.exec(el.inner);
    if (srgb) palette[slot] = srgb[1]!.toUpperCase();
    else if (sys) palette[slot] = sys[1]!.toUpperCase();
  }
  return palette;
}

function parseCoreMetadata(xml: string | undefined): PptxMetadata {
  const now = new Date().toISOString();
  const readTag = (tag: string): string => {
    if (!xml) return '';
    const m = new RegExp(`<${tag}\\b[^>]*>([\\s\\S]*?)<\\/${tag}>`).exec(xml);
    return m ? unescapeXml(m[1]!.trim()) : '';
  };
  return {
    title: readTag('dc:title') || 'Presentation',
    author: readTag('dc:creator') || '',
    subject: readTag('dc:subject') || '',
    createdIso: readTag('dcterms:created') || now,
    modifiedIso: readTag('dcterms:modified') || now,
  };
}

function parseXfrm(spPrXml: string): { x: number; y: number; w: number; h: number; rot?: number } {
  const xfrm = extractBalancedElements(spPrXml, ['a:xfrm', 'p:xfrm'])[0];
  if (!xfrm) return { x: 0, y: 0, w: 1_828_800, h: 914_400 };
  const rotRaw = getXmlAttr(xfrm.attrs, 'rot');
  const rot = rotRaw ? Math.round(Number(rotRaw) / 60_000) : undefined;
  const off = /<a:off\b[^>]*x\s*=\s*"(-?\d+)"[^>]*y\s*=\s*"(-?\d+)"/.exec(xfrm.inner);
  const ext = /<a:ext\b[^>]*cx\s*=\s*"(\d+)"[^>]*cy\s*=\s*"(\d+)"/.exec(xfrm.inner);
  return {
    x: off ? Number(off[1]) : 0,
    y: off ? Number(off[2]) : 0,
    w: ext ? Math.max(12_700, Number(ext[1])) : 1_828_800,
    h: ext ? Math.max(12_700, Number(ext[2])) : 914_400,
    ...(rot ? { rot } : {}),
  };
}

function parseTxBody(txBodyXml: string, theme: PptxThemePalette): { paragraphs: PptxParagraph[]; valign?: PptxVerticalAlign } {
  const bodyPr = /<a:bodyPr\b([^>]*?)\/?>/.exec(txBodyXml);
  const anchor = bodyPr ? getXmlAttr(bodyPr[1]!, 'anchor') : undefined;
  const valign: PptxVerticalAlign | undefined =
    anchor === 'ctr' ? 'ctr' : anchor === 'b' ? 'b' : anchor === 't' ? 't' : undefined;

  const paragraphs: PptxParagraph[] = [];
  for (const pEl of extractBalancedElements(txBodyXml, ['a:p'])) {
    const pPr = extractBalancedElements(pEl.inner, ['a:pPr'])[0];
    const algnRaw = pPr ? getXmlAttr(pPr.attrs, 'algn') : undefined;
    const align: PptxTextAlign | undefined =
      algnRaw === 'ctr' || algnRaw === 'r' || algnRaw === 'just' || algnRaw === 'l'
        ? algnRaw
        : undefined;
    const hasBullet = pPr ? /<a:buChar\b|<a:buAutoNum\b/.test(pPr.inner) && !/<a:buNone\b/.test(pPr.inner) : false;
    const spcAftMatch = pPr ? /<a:spcAft>[\s\S]*?<a:spcPts\b[^>]*val\s*=\s*"(\d+)"/.exec(pPr.inner) : null;
    const spaceAfterPt = spcAftMatch ? Math.round(Number(spcAftMatch[1]) / 100) : undefined;

    const runs: PptxTextRun[] = [];
    for (const rEl of extractBalancedElements(pEl.inner, ['a:r'])) {
      const rPr = extractBalancedElements(rEl.inner, ['a:rPr'])[0];
      const tEl = extractBalancedElements(rEl.inner, ['a:t'])[0];
      const text = tEl ? unescapeXml(tEl.inner) : '';
      let bold: boolean | undefined;
      let italic: boolean | undefined;
      let underline: boolean | undefined;
      let fontSizePt: number | undefined;
      let colorHex: string | undefined;
      let fontFamily: string | undefined;

      if (rPr) {
        const bAttr = getXmlAttr(rPr.attrs, 'b');
        if (bAttr === '1' || bAttr === 'true') bold = true;
        const iAttr = getXmlAttr(rPr.attrs, 'i');
        if (iAttr === '1' || iAttr === 'true') italic = true;
        const uAttr = getXmlAttr(rPr.attrs, 'u');
        if (uAttr && uAttr !== 'none') underline = true;
        const szAttr = getXmlAttr(rPr.attrs, 'sz');
        if (szAttr && /^\d+$/.test(szAttr)) fontSizePt = Number(szAttr) / 100;
        const fill = extractBalancedElements(rPr.inner, ['a:solidFill'])[0];
        if (fill) colorHex = extractColorFromXml(fill.inner, theme);
        const latin = /<a:latin\b[^>]*typeface\s*=\s*"([^"]+)"/.exec(rPr.inner);
        if (latin) fontFamily = unescapeXml(latin[1]!);
      }
      runs.push({
        text,
        ...(bold ? { bold } : {}),
        ...(italic ? { italic } : {}),
        ...(underline ? { underline } : {}),
        ...(fontSizePt ? { fontSizePt } : {}),
        ...(colorHex ? { colorHex } : {}),
        ...(fontFamily ? { fontFamily } : {}),
      });
    }
    paragraphs.push({
      align: align ?? 'l',
      ...(hasBullet ? { bullet: true } : {}),
      ...(spaceAfterPt ? { spaceAfterPt } : {}),
      runs: runs.length > 0 ? runs : [{ text: '' }],
    });
  }

  return { paragraphs: paragraphs.length > 0 ? paragraphs : [{ align: 'l', runs: [{ text: '' }] }], valign };
}

function parseShapeSp(
  spXml: string,
  spAttrs: string,
  theme: PptxThemePalette,
  slideNumber: number,
  warnings: PptxCompatibilityWarning[]
): PptxObject | null {
  const cNvPr = /<p:cNvPr\b([^>]*?)\/?>/.exec(spXml);
  const name = (cNvPr && getXmlAttr(cNvPr[1]!, 'name')) || 'Shape';
  const idAttr = cNvPr ? getXmlAttr(cNvPr[1]!, 'id') : undefined;
  const id = idAttr ? `sp-${slideNumber}-${idAttr}` : nextPptxId('sp');

  const phMatch = /<p:ph\b([^>]*?)\/?>/.exec(spXml);
  const placeholderType = phMatch ? getXmlAttr(phMatch[1]!, 'type') || 'body' : undefined;
  const isTxBox = /txBox\s*=\s*"(1|true)"/.test(spXml) || /txBox\s*=\s*"(1|true)"/.test(spAttrs);

  const spPr = extractBalancedElements(spXml, ['p:spPr'])[0]?.inner ?? '';
  const { x, y, w, h, rot } = parseXfrm(spPr);

  // Fill (direct solidFill outside ln)
  const spPrNoLn = spPr.replace(/<a:ln\b[\s\S]*?<\/a:ln>/g, '').replace(/<a:ln\b[^>]*\/>/g, '');
  const hasNoFill = /<a:noFill\b/.test(spPrNoLn);
  const solidFill = extractBalancedElements(spPrNoLn, ['a:solidFill'])[0];
  const fillHex = !hasNoFill && solidFill ? extractColorFromXml(solidFill.inner, theme) : undefined;
  if (/<a:gradFill\b/.test(spPrNoLn)) {
    warnings.push({
      code: 'GRADIENT_BACKGROUND_SIMPLIFIED',
      severity: 'info',
      slideNumber,
      message: `Slide ${slideNumber}: gradient fill on "${name}" simplified to solid color.`,
    });
  }

  // Stroke
  const ln = extractBalancedElements(spPr, ['a:ln'])[0];
  let strokeHex: string | undefined;
  let strokeWidthPt: number | undefined;
  if (ln && !/<a:noFill\b/.test(ln.inner)) {
    const lnFill = extractBalancedElements(ln.inner, ['a:solidFill'])[0];
    if (lnFill) strokeHex = extractColorFromXml(lnFill.inner, theme);
    const wAttr = getXmlAttr(ln.attrs, 'w');
    if (wAttr && /^\d+$/.test(wAttr)) strokeWidthPt = Math.max(0.5, Number((Number(wAttr) / EMU_PER_PT).toFixed(2)));
  }

  // Geometry
  const custGeom = extractBalancedElements(spPr, ['a:custGeom'])[0];
  const prstGeom = /<a:prstGeom\b[^>]*prst\s*=\s*"([^"]+)"/.exec(spPr);
  const prstName = prstGeom?.[1];

  const txBody = extractBalancedElements(spXml, ['p:txBody'])[0];
  const { paragraphs, valign } = txBody
    ? parseTxBody(txBody.inner, theme)
    : { paragraphs: [], valign: 'ctr' as PptxVerticalAlign };

  const hasText = paragraphs.some((p) => p.runs.some((r) => r.text.trim().length > 0));
  if (isTxBox || (!fillHex && !strokeHex && !custGeom && (placeholderType || hasText) && (!prstName || prstName === 'rect'))) {
    const textObj: PptxTextObject = {
      id,
      kind: 'text',
      name,
      xEmu: x,
      yEmu: y,
      wEmu: w,
      hEmu: h,
      ...(rot ? { rotationDeg: rot } : {}),
      ...(placeholderType ? { placeholderType } : {}),
      ...(fillHex ? { fillHex } : {}),
      ...(strokeHex ? { strokeHex, strokeWidthPt } : {}),
      valign: valign ?? 't',
      paragraphs: paragraphs.length > 0 ? paragraphs : [{ align: 'l', runs: [{ text: '' }] }],
    };
    return textObj;
  }

  const mapped = mapPresetGeom(prstName);
  if (custGeom) {
    warnings.push({
      code: 'CUSTOM_GEOMETRY_SIMPLIFIED',
      severity: 'warning',
      slideNumber,
      message: `Slide ${slideNumber}: custom shape geometry on "${name}" simplified in editor preview.`,
    });
  } else if (mapped.simplified && prstName) {
    warnings.push({
      code: 'CUSTOM_GEOMETRY_SIMPLIFIED',
      severity: 'info',
      slideNumber,
      message: `Slide ${slideNumber}: preset shape "${prstName}" mapped to "${mapped.preset}".`,
    });
  }

  const shapeObj: PptxShapeObject = {
    id,
    kind: 'shape',
    name,
    preset: mapped.preset,
    xEmu: x,
    yEmu: y,
    wEmu: w,
    hEmu: h,
    ...(rot ? { rotationDeg: rot } : {}),
    ...(placeholderType ? { placeholderType } : {}),
    ...(fillHex ? { fillHex } : {}),
    ...(strokeHex ? { strokeHex, strokeWidthPt } : {}),
    valign: valign ?? 'ctr',
    paragraphs,
    ...(custGeom ? { rawGeomXml: custGeom.raw } : {}),
  };
  return shapeObj;
}

function parseTableElement(
  tblXml: string,
  gfXml: string,
  theme: PptxThemePalette,
  slideNumber: number
): PptxTableObject {
  const cNvPr = /<p:cNvPr\b([^>]*?)\/?>/.exec(gfXml);
  const name = (cNvPr && getXmlAttr(cNvPr[1]!, 'name')) || 'Table';
  const idAttr = cNvPr ? getXmlAttr(cNvPr[1]!, 'id') : undefined;
  const id = idAttr ? `tbl-${slideNumber}-${idAttr}` : nextPptxId('tbl');

  const xfrmEl = extractBalancedElements(gfXml, ['p:xfrm', 'a:xfrm'])[0];
  const { x, y, w, h } = xfrmEl ? parseXfrm(xfrmEl.raw) : { x: 457_200, y: 1_500_000, w: 9_000_000, h: 3_000_000 };

  const gridCols = extractBalancedElements(tblXml, ['a:gridCol'])
    .map((gc) => Number(getXmlAttr(gc.attrs, 'w') ?? '1'))
    .filter((n) => Number.isFinite(n) && n > 0);
  const gridSum = gridCols.reduce((a, b) => a + b, 0);
  const colWidthsRatio = gridSum > 0 ? gridCols.map((n) => n / gridSum) : undefined;

  const tblPr = extractBalancedElements(tblXml, ['a:tblPr'])[0];
  const headerRow = tblPr ? getXmlAttr(tblPr.attrs, 'firstRow') === '1' : true;

  const rows: PptxTableCell[][] = [];
  for (const tr of extractBalancedElements(tblXml, ['a:tr'])) {
    const rowCells: PptxTableCell[] = [];
    for (const tc of extractBalancedElements(tr.inner, ['a:tc'])) {
      const txBody = extractBalancedElements(tc.inner, ['a:txBody'])[0];
      const tcPr = extractBalancedElements(tc.inner, ['a:tcPr'])[0];
      const tcPrNoBorders = tcPr
        ? tcPr.inner
            .replace(/<a:ln[LRTB]\b[\s\S]*?<\/a:ln[LRTB]>/g, '')
            .replace(/<a:ln[LRTB]\b[^>]*\/>/g, '')
        : '';
      const solidFill = tcPrNoBorders
        ? extractBalancedElements(tcPrNoBorders, ['a:solidFill'])[0]
        : undefined;
      const fillHex = solidFill ? extractColorFromXml(solidFill.inner, theme) : undefined;

      const parsed = txBody ? parseTxBody(txBody.inner, theme) : { paragraphs: [] };
      const text = parsed.paragraphs.map((p) => p.runs.map((r) => r.text).join('')).join('\n');
      const firstP = parsed.paragraphs[0];
      const firstR = firstP?.runs[0];
      rowCells.push({
        text,
        ...(firstR?.bold ? { bold: true } : {}),
        ...(firstR?.italic ? { italic: true } : {}),
        ...(firstR?.colorHex ? { colorHex: firstR.colorHex } : {}),
        ...(firstR?.fontSizePt ? { fontSizePt: firstR.fontSizePt } : {}),
        ...(fillHex ? { fillHex } : {}),
        ...(firstP?.align && firstP.align !== 'l' ? { align: firstP.align } : {}),
      });
    }
    if (rowCells.length > 0) rows.push(rowCells);
  }

  return {
    id,
    kind: 'table',
    name,
    xEmu: x,
    yEmu: y,
    wEmu: w,
    hEmu: h,
    rows: rows.length > 0 ? rows : [[{ text: '' }]],
    headerRow,
    borderHex: 'CBD5E1',
    ...(colWidthsRatio && colWidthsRatio.length > 0 ? { colWidthsRatio } : {}),
  };
}

function parseTransition(slideXml: string): PptxTransition {
  const trEl = extractBalancedElements(slideXml, ['p:transition'])[0];
  if (!trEl) return { kind: 'none', durationMs: 350 };
  const inner = trEl.inner;
  let kind: PptxTransitionKind = 'fade';
  if (/<p:push\b/.test(inner)) kind = 'push';
  else if (/<p:wipe\b/.test(inner)) kind = 'wipe';
  else if (/<p:cut\b/.test(inner)) kind = 'cut';
  else if (/<p:fade\b/.test(inner)) kind = 'fade';

  const durAttr = getXmlAttr(trEl.attrs, 'dur');
  const spdAttr = getXmlAttr(trEl.attrs, 'spd');
  let durationMs = 350;
  if (durAttr && /^\d+$/.test(durAttr)) durationMs = Math.max(100, Math.min(3000, Number(durAttr)));
  else if (spdAttr === 'slow') durationMs = 700;
  else if (spdAttr === 'fast') durationMs = 200;

  return { kind, durationMs, rawXml: trEl.raw };
}

function parseTimingAnimations(
  slideXml: string,
  slideNumber: number,
  warnings: PptxCompatibilityWarning[]
): PptxAnimationSummary | undefined {
  const timingEl = extractBalancedElements(slideXml, ['p:timing'])[0];
  if (!timingEl) return undefined;

  const labels: string[] = [];
  let supportedCount = 0;
  let unsupportedCount = 0;

  const cTnMatches = extractBalancedElements(timingEl.inner, ['p:cTn']);
  for (const node of cTnMatches) {
    const presetClass = getXmlAttr(node.attrs, 'presetClass');
    const presetID = getXmlAttr(node.attrs, 'presetID');
    if (!presetClass && !presetID) continue;
    const isBasic = presetClass === 'entr' && (presetID === '1' || presetID === '10' || presetID === '2');
    const label = presetClass ? `${presetClass}${presetID ? `#${presetID}` : ''}` : `effect#${presetID}`;
    labels.push(label);
    if (isBasic) supportedCount += 1;
    else unsupportedCount += 1;
  }

  const effectCount = labels.length;
  if (effectCount === 0 && !timingEl.inner.includes('par')) return undefined;

  if (unsupportedCount > 0 || (effectCount > 0 && supportedCount === 0)) {
    warnings.push({
      code: 'COMPLEX_ANIMATION_PRESERVED',
      severity: 'info',
      slideNumber,
      message: `Slide ${slideNumber}: ${effectCount || 1} PowerPoint animation(s) preserved in XML (not executed in editor).`,
    });
  }

  return {
    effectCount: Math.max(effectCount, 1),
    supportedCount,
    unsupportedCount,
    labels,
    rawTimingXml: timingEl.raw,
  };
}

function inferLayoutFromTarget(target: string | undefined): PptxLayoutKind {
  if (!target) return 'titleContent';
  const lower = target.toLowerCase();
  if (lower.includes('layout1.')) return 'title';
  if (lower.includes('layout3.')) return 'sectionHeader';
  if (lower.includes('layout4.')) return 'twoColumn';
  if (lower.includes('layout5.')) return 'blank';
  return 'titleContent';
}

function parseNotesText(notesXml: string | undefined): string {
  if (!notesXml) return '';
  const txBodies = extractBalancedElements(notesXml, ['p:txBody']);
  const lines: string[] = [];
  for (const body of txBodies) {
    for (const pEl of extractBalancedElements(body.inner, ['a:p'])) {
      const txt = extractBalancedElements(pEl.inner, ['a:t'])
        .map((t) => unescapeXml(t.inner))
        .join('');
      if (txt.trim()) lines.push(txt);
    }
  }
  return lines.join('\n');
}

function pushUniqueWarning(warnings: PptxCompatibilityWarning[], w: PptxCompatibilityWarning): void {
  if (!warnings.some((x) => x.code === w.code && x.slideNumber === w.slideNumber && x.message === w.message)) {
    warnings.push(w);
  }
}

export async function parsePptxBytes(bytes: Uint8Array): Promise<PptxPresentation> {
  const { entries, security } = await readOpcZip(bytes);
  const warnings: PptxCompatibilityWarning[] = [];

  if (security.hasMacros) {
    pushUniqueWarning(warnings, {
      code: 'MACRO_STRIPPED',
      severity: 'warning',
      message: `Macro payload detected (${security.macroEntries.join(', ')}). Macros are never executed and will be stripped on save.`,
    });
  }
  if (security.hasExternalRelationships) {
    pushUniqueWarning(warnings, {
      code: 'EXTERNAL_LINK_DETECTED',
      severity: 'info',
      message: `Presentation contains ${security.externalTargets.length} external link(s); remote targets are never fetched offline.`,
    });
  }

  const presBytes = entries.get('ppt/presentation.xml');
  if (!presBytes) {
    throw new DocxEngineError('MISSING_PART', 'Missing required ppt/presentation.xml inside PPTX archive.');
  }
  const presXml = decodeUtf8(presBytes);
  const presRelsBytes = entries.get('ppt/_rels/presentation.xml.rels');
  const presRels = parseRels(presRelsBytes ? decodeUtf8(presRelsBytes) : undefined);
  const presRelById = new Map(presRels.map((r) => [r.id, r]));

  // Slide size
  const sldSzMatch = /<p:sldSz\b([^>]*?)\/?>/.exec(presXml);
  const slideWidthEmu = sldSzMatch
    ? Math.max(2_743_200, Number(getXmlAttr(sldSzMatch[1]!, 'cx') ?? SLIDE_SIZE_16_9.widthEmu))
    : SLIDE_SIZE_16_9.widthEmu;
  const slideHeightEmu = sldSzMatch
    ? Math.max(1_828_800, Number(getXmlAttr(sldSzMatch[1]!, 'cy') ?? SLIDE_SIZE_16_9.heightEmu))
    : SLIDE_SIZE_16_9.heightEmu;

  // Theme
  const themeRel = presRels.find((r) => r.type === REL_TYPE_THEME);
  const themePath = themeRel ? resolveRelativePart('ppt/presentation.xml', themeRel.target) : 'ppt/theme/theme1.xml';
  const themeBytes = entries.get(themePath);
  if (!themeBytes) {
    pushUniqueWarning(warnings, {
      code: 'THEME_FALLBACK',
      severity: 'info',
      message: 'No embedded theme XML found; using default PdfCraft slate palette.',
    });
  }
  const theme = parseThemePalette(themeBytes ? decodeUtf8(themeBytes) : undefined);

  // Core metadata
  const coreBytes = entries.get('docProps/core.xml');
  const metadata = parseCoreMetadata(coreBytes ? decodeUtf8(coreBytes) : undefined);

  // Count masters & layouts
  const masterCount = Array.from(entries.keys()).filter((k) => /^ppt\/slideMasters\/slideMaster\d+\.xml$/i.test(k)).length;
  const layoutCount = Array.from(entries.keys()).filter((k) => /^ppt\/slideLayouts\/slideLayout\d+\.xml$/i.test(k)).length;

  // Detect auxiliary unsupported features in package
  const hasComments = Array.from(entries.keys()).some((k) => /^ppt\/comments\//i.test(k));
  if (hasComments) {
    pushUniqueWarning(warnings, {
      code: 'COMMENT_NOTES_PRESERVED',
      severity: 'info',
      message: 'PowerPoint review comments are preserved byte-for-byte on save.',
    });
  }

  // Media assets map keyed by partName (reused across slides if shared)
  const media = new Map<string, PptxMediaAsset>();
  const mediaIdByPart = new Map<string, string>();
  const registerMedia = (partName: string): string | null => {
    const existingId = mediaIdByPart.get(partName);
    if (existingId) return existingId;
    const raw = entries.get(partName);
    if (!raw) return null;
    const { mimeType, ext } = guessMimeAndExt(partName);
    const id = nextPptxId('img');
    media.set(id, { id, partName, mimeType, ext, bytes: raw.slice() });
    mediaIdByPart.set(partName, id);
    return id;
  };

  // Determine ordered slide parts from <p:sldIdLst>
  const sldIdLst = extractBalancedElements(presXml, ['p:sldIdLst'])[0]?.inner ?? '';
  const orderedSlideParts: string[] = [];
  for (const sldId of extractBalancedElements(sldIdLst, ['p:sldId'])) {
    const rId = getXmlAttr(sldId.attrs, 'r:id');
    const rel = rId ? presRelById.get(rId) : undefined;
    if (rel && rel.target) {
      orderedSlideParts.push(resolveRelativePart('ppt/presentation.xml', rel.target));
    }
  }
  if (orderedSlideParts.length === 0) {
    for (const k of Array.from(entries.keys()).sort()) {
      if (/^ppt\/slides\/slide\d+\.xml$/i.test(k)) orderedSlideParts.push(k);
    }
  }

  const parsedSlidePaths = new Set<string>(orderedSlideParts);
  const parsedNotesPaths = new Set<string>();
  const slides: PptxSlide[] = [];

  for (let i = 0; i < orderedSlideParts.length; i++) {
    const slidePart = orderedSlideParts[i]!;
    const slideNumber = i + 1;
    const slideBytes = entries.get(slidePart);
    if (!slideBytes) continue;
    const slideXml = decodeUtf8(slideBytes);

    const slideFile = slidePart.slice(slidePart.lastIndexOf('/') + 1);
    const relsPart = `${slidePart.slice(0, slidePart.lastIndexOf('/'))}/_rels/${slideFile}.rels`;
    const slideRels = parseRels(entries.get(relsPart) ? decodeUtf8(entries.get(relsPart)!) : undefined);
    const relById = new Map(slideRels.map((r) => [r.id, r]));

    const layoutRel = slideRels.find((r) => r.type === REL_TYPE_SLIDE_LAYOUT);
    const notesRel = slideRels.find((r) => r.type === REL_TYPE_NOTES_SLIDE);

    // Extra relationships to preserve verbatim (charts, diagrams, comments, media, etc.)
    const extraRels = slideRels.filter(
      (r) =>
        r.type !== REL_TYPE_SLIDE_LAYOUT &&
        r.type !== REL_TYPE_NOTES_SLIDE &&
        r.type !== REL_TYPE_IMAGE
    );

    // Notes
    let notes = '';
    if (notesRel) {
      const notesPath = resolveRelativePart(slidePart, notesRel.target);
      parsedNotesPaths.add(notesPath);
      const notesFile = notesPath.slice(notesPath.lastIndexOf('/') + 1);
      parsedNotesPaths.add(`${notesPath.slice(0, notesPath.lastIndexOf('/'))}/_rels/${notesFile}.rels`);
      notes = parseNotesText(entries.get(notesPath) ? decodeUtf8(entries.get(notesPath)!) : undefined);
    }

    // Background
    let backgroundHex = 'FFFFFF';
    let backgroundRawXml: string | undefined;
    const bgEl = extractBalancedElements(slideXml, ['p:bg'])[0];
    if (bgEl) {
      const solidBg = extractBalancedElements(bgEl.inner, ['a:solidFill'])[0];
      if (solidBg) {
        backgroundHex = extractColorFromXml(solidBg.inner, theme) ?? 'FFFFFF';
      } else if (/<a:gradFill\b|<a:blipFill\b|<a:pattFill\b/.test(bgEl.inner)) {
        backgroundRawXml = bgEl.raw;
        const fallbackColor = extractColorFromXml(bgEl.inner, theme);
        backgroundHex = fallbackColor ?? 'F8FAFC';
        pushUniqueWarning(warnings, {
          code: 'GRADIENT_BACKGROUND_SIMPLIFIED',
          severity: 'info',
          slideNumber,
          message: `Slide ${slideNumber}: complex background preserved in XML; editor preview uses a solid fallback.`,
        });
      }
    }

    // Shapes, text boxes, pictures, tables, graphic frames, groups inside <p:spTree>
    const spTree = extractBalancedElements(slideXml, ['p:spTree'])[0]?.inner ?? slideXml;
    const objects: PptxObject[] = [];

    for (const node of extractBalancedElements(spTree, ['p:sp', 'p:pic', 'p:graphicFrame', 'p:grpSp'])) {
      if (node.tag === 'p:sp') {
        const obj = parseShapeSp(node.inner, node.attrs, theme, slideNumber, warnings);
        if (obj) objects.push(obj);
      } else if (node.tag === 'p:pic') {
        const cNvPr = /<p:cNvPr\b([^>]*?)\/?>/.exec(node.inner);
        const name = (cNvPr && getXmlAttr(cNvPr[1]!, 'name')) || 'Image';
        const descr = cNvPr ? getXmlAttr(cNvPr[1]!, 'descr') : undefined;
        const idAttr = cNvPr ? getXmlAttr(cNvPr[1]!, 'id') : undefined;
        const blipMatch = /<a:blip\b[^>]*r:embed\s*=\s*"([^"]+)"/.exec(node.inner);
        const rId = blipMatch?.[1];
        const imgRel = rId ? relById.get(rId) : undefined;
        const spPr = extractBalancedElements(node.inner, ['p:spPr'])[0]?.inner ?? '';
        const { x, y, w, h, rot } = parseXfrm(spPr);
        if (imgRel) {
          const mediaPart = resolveRelativePart(slidePart, imgRel.target);
          const mediaId = registerMedia(mediaPart);
          if (mediaId) {
            const imgObj: PptxImageObject = {
              id: idAttr ? `pic-${slideNumber}-${idAttr}` : nextPptxId('pic'),
              kind: 'image',
              name,
              mediaId,
              altText: descr,
              xEmu: x,
              yEmu: y,
              wEmu: w,
              hEmu: h,
              ...(rot ? { rotationDeg: rot } : {}),
            };
            objects.push(imgObj);
          }
        }
      } else if (node.tag === 'p:graphicFrame') {
        const tbl = extractBalancedElements(node.inner, ['a:tbl'])[0];
        if (tbl) {
          objects.push(parseTableElement(tbl.inner, node.inner, theme, slideNumber));
        } else {
          const cNvPr = /<p:cNvPr\b([^>]*?)\/?>/.exec(node.inner);
          const name = (cNvPr && getXmlAttr(cNvPr[1]!, 'name')) || 'Embedded Object';
          const xfrmEl = extractBalancedElements(node.inner, ['p:xfrm', 'a:xfrm'])[0];
          const { x, y, w, h } = xfrmEl ? parseXfrm(xfrmEl.raw) : { x: 914_400, y: 1_500_000, w: 6_000_000, h: 3_000_000 };
          let code: PptxCompatibilityWarning['code'] = 'OLE_OBJECT_PRESERVED';
          let reason = 'Embedded object preserved verbatim in XML.';
          if (/c:chart\b|drawingml\/2006\/chart/.test(node.inner)) {
            code = 'CHART_PRESERVED';
            reason = 'PowerPoint chart preserved in XML (previewed as placeholder).';
          } else if (/dgm:relIds\b|drawingml\/2006\/diagram/.test(node.inner)) {
            code = 'SMARTART_PRESERVED';
            reason = 'SmartArt diagram preserved in XML (not natively editable).';
          } else if (/videoFile|audioFile|media/.test(node.inner)) {
            code = 'EMBEDDED_MEDIA_PRESERVED';
            reason = 'Audio/video media frame preserved in XML (playback unsupported).';
          }
          pushUniqueWarning(warnings, {
            code,
            severity: 'warning',
            slideNumber,
            message: `Slide ${slideNumber}: ${reason}`,
          });
          const frameObj: PptxUnsupportedFrameObject = {
            id: nextPptxId('frame'),
            kind: 'unsupported',
            name,
            label: code === 'CHART_PRESERVED' ? 'Chart (preserved)' : code === 'SMARTART_PRESERVED' ? 'SmartArt (preserved)' : 'Embedded object',
            reason,
            xEmu: x,
            yEmu: y,
            wEmu: w,
            hEmu: h,
            rawXml: node.raw,
          };
          objects.push(frameObj);
        }
      } else if (node.tag === 'p:grpSp') {
        // Flatten direct child shapes safely and warn user
        const childShapes = extractBalancedElements(node.inner, ['p:sp']);
        if (childShapes.length > 0) {
          pushUniqueWarning(warnings, {
            code: 'GROUP_SHAPE_FLATTENED',
            severity: 'info',
            slideNumber,
            message: `Slide ${slideNumber}: grouped shape flattened into ${childShapes.length} editable item(s).`,
          });
          for (const cs of childShapes) {
            const obj = parseShapeSp(cs.inner, cs.attrs, theme, slideNumber, warnings);
            if (obj) objects.push(obj);
          }
        }
      }
    }

    if (/<a:videoFile\b|<a:audioFile\b/.test(slideXml)) {
      pushUniqueWarning(warnings, {
        code: 'EMBEDDED_MEDIA_PRESERVED',
        severity: 'warning',
        slideNumber,
        message: `Slide ${slideNumber}: embedded audio/video detected; playback is not executed in offline editor.`,
      });
    }

    const transition = parseTransition(slideXml);
    const animations = parseTimingAnimations(slideXml, slideNumber, warnings);

    slides.push({
      id: nextPptxId('slide'),
      slideNumber,
      layout: inferLayoutFromTarget(layoutRel?.target),
      layoutRelTarget: layoutRel?.target,
      backgroundHex,
      backgroundRawXml,
      objects,
      notes,
      transition,
      ...(animations ? { animations } : {}),
      ...(extraRels.length > 0 ? { extraRels } : {}),
    });
  }

  if (slides.length === 0) {
    throw new DocxEngineError('MALFORMED_XML', 'PPTX archive contains no readable slides.');
  }

  // Preserve all untouched parts byte-for-byte (masters, layouts, theme, charts, diagrams, embeddings, etc.)
  const preservedParts = new Map<string, Uint8Array>();
  for (const [k, v] of entries.entries()) {
    if (k === '[Content_Types].xml' || k === '_rels/.rels' || k === 'docProps/core.xml' || k === 'docProps/app.xml') {
      continue;
    }
    if (k === 'ppt/presentation.xml' || k === 'ppt/_rels/presentation.xml.rels') continue;
    if (parsedSlidePaths.has(k) || parsedNotesPaths.has(k)) continue;
    if (/^ppt\/slides\/_rels\/slide\d+\.xml\.rels$/i.test(k)) continue;
    if (mediaIdByPart.has(k)) continue;
    preservedParts.set(k, v.slice());
  }

  return {
    metadata,
    slideWidthEmu,
    slideHeightEmu,
    theme,
    slides,
    media,
    preservedParts,
    warnings,
    masterCount: Math.max(1, masterCount),
    layoutCount: Math.max(1, layoutCount),
  };
}

// --- XML Serializers ---

function buildDefaultThemeXml(theme: PptxThemePalette): string {
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="${DRAW_NS}" name="${escapeXml(theme.name)}">
  <a:themeElements>
    <a:clrScheme name="${escapeXml(theme.name)}">
      <a:dk1><a:srgbClr val="${normalizeHex(theme.dk1)}"/></a:dk1>
      <a:lt1><a:srgbClr val="${normalizeHex(theme.lt1)}"/></a:lt1>
      <a:dk2><a:srgbClr val="${normalizeHex(theme.dk2)}"/></a:dk2>
      <a:lt2><a:srgbClr val="${normalizeHex(theme.lt2)}"/></a:lt2>
      <a:accent1><a:srgbClr val="${normalizeHex(theme.accent1)}"/></a:accent1>
      <a:accent2><a:srgbClr val="${normalizeHex(theme.accent2)}"/></a:accent2>
      <a:accent3><a:srgbClr val="${normalizeHex(theme.accent3)}"/></a:accent3>
      <a:accent4><a:srgbClr val="${normalizeHex(theme.accent4)}"/></a:accent4>
      <a:accent5><a:srgbClr val="${normalizeHex(theme.accent5)}"/></a:accent5>
      <a:accent6><a:srgbClr val="${normalizeHex(theme.accent6)}"/></a:accent6>
      <a:hlink><a:srgbClr val="2563EB"/></a:hlink>
      <a:folHlink><a:srgbClr val="1D4ED8"/></a:folHlink>
    </a:clrScheme>
    <a:fontScheme name="PdfCraft Fonts">
      <a:majorFont><a:latin typeface="Plus Jakarta Sans"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont>
      <a:minorFont><a:latin typeface="DM Sans"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont>
    </a:fontScheme>
    <a:fmtScheme name="Office">
      <a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst>
      <a:lnStyleLst><a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="25400"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="38100"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst>
      <a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>
      <a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst>
    </a:fmtScheme>
  </a:themeElements>
</a:theme>`;
}

function buildDefaultSlideLayoutXml(name: string): string {
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout xmlns:a="${DRAW_NS}" xmlns:r="${REL_NS}" xmlns:p="${PRES_NS}" type="blank">
  <p:cSld name="${escapeXml(name)}">
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    </p:spTree>
  </p:cSld>
  <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>
</p:sldLayout>`;
}

function buildDefaultSlideMasterXml(): string {
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster xmlns:a="${DRAW_NS}" xmlns:r="${REL_NS}" xmlns:p="${PRES_NS}">
  <p:cSld>
    <p:bg><p:bgRef idx="1001"><a:schemeClr val="bg1"/></p:bgRef></p:bg>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    </p:spTree>
  </p:cSld>
  <p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>
  <p:sldLayoutIdLst>
    <p:sldLayoutId id="2147483649" r:id="rId1"/>
    <p:sldLayoutId id="2147483650" r:id="rId2"/>
    <p:sldLayoutId id="2147483651" r:id="rId3"/>
    <p:sldLayoutId id="2147483652" r:id="rId4"/>
    <p:sldLayoutId id="2147483653" r:id="rId5"/>
  </p:sldLayoutIdLst>
</p:sldMaster>`;
}

function serializeParagraphs(paragraphs: PptxParagraph[], defaultColor = '1E293B'): string {
  return paragraphs
    .map((p) => {
      const algnAttr = p.align && p.align !== 'l' ? ` algn="${p.align}"` : '';
      const bulletXml = p.bullet ? '<a:buChar char="•"/>' : '<a:buNone/>';
      const spcAftXml = p.spaceAfterPt ? `<a:spcAft><a:spcPts val="${Math.round(p.spaceAfterPt * 100)}"/></a:spcAft>` : '';
      const runsXml = p.runs
        .map((r) => {
          const attrs: string[] = ['lang="en-US"'];
          if (r.bold) attrs.push('b="1"');
          if (r.italic) attrs.push('i="1"');
          if (r.underline) attrs.push('u="sng"');
          if (r.fontSizePt) attrs.push(`sz="${Math.round(r.fontSizePt * 100)}"`);
          const color = normalizeHex(r.colorHex, defaultColor);
          const fontXml = r.fontFamily ? `<a:latin typeface="${escapeXml(r.fontFamily)}"/>` : '';
          return `<a:r><a:rPr ${attrs.join(' ')}><a:solidFill><a:srgbClr val="${color}"/></a:solidFill>${fontXml}</a:rPr><a:t>${escapeXml(r.text)}</a:t></a:r>`;
        })
        .join('');
      return `<a:p><a:pPr${algnAttr}>${spcAftXml}${bulletXml}</a:pPr>${runsXml}</a:p>`;
    })
    .join('');
}

function serializeObjectXml(
  obj: PptxObject,
  numericId: number,
  getImageRelId: (mediaId: string) => string | undefined
): string {
  const x = Math.round(obj.xEmu);
  const y = Math.round(obj.yEmu);
  const cx = Math.max(12_700, Math.round(obj.wEmu));
  const cy = Math.max(12_700, Math.round(obj.hEmu));
  const rotAttr = obj.rotationDeg ? ` rot="${Math.round(obj.rotationDeg * 60_000)}"` : '';
  const xfrm = `<a:xfrm${rotAttr}><a:off x="${x}" y="${y}"/><a:ext cx="${cx}" cy="${cy}"/></a:xfrm>`;

  if (obj.kind === 'unsupported') {
    if (obj.rawXml) return obj.rawXml;
    return '';
  }

  if (obj.kind === 'image') {
    const relId = getImageRelId(obj.mediaId);
    if (!relId) return '';
    const descr = obj.altText ? ` descr="${escapeXml(obj.altText)}"` : '';
    return `<p:pic>
  <p:nvPicPr>
    <p:cNvPr id="${numericId}" name="${escapeXml(obj.name || 'Picture')}"${descr}/>
    <p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr>
    <p:nvPr/>
  </p:nvPicPr>
  <p:blipFill>
    <a:blip r:embed="${relId}"/>
    <a:stretch><a:fillRect/></a:stretch>
  </p:blipFill>
  <p:spPr>
    ${xfrm}
    <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
    ${obj.strokeHex ? `<a:ln w="${Math.round((obj.strokeWidthPt ?? 1) * EMU_PER_PT)}"><a:solidFill><a:srgbClr val="${normalizeHex(obj.strokeHex)}"/></a:solidFill></a:ln>` : ''}
  </p:spPr>
</p:pic>`;
  }

  if (obj.kind === 'table') {
    const colCount = Math.max(1, ...obj.rows.map((r) => r.length));
    const ratios =
      obj.colWidthsRatio && obj.colWidthsRatio.length === colCount
        ? obj.colWidthsRatio
        : Array.from({ length: colCount }, () => 1 / colCount);
    const gridCols = ratios.map((r) => `<a:gridCol w="${Math.max(12_700, Math.round(cx * r))}"/>`).join('');
    const rowH = Math.max(200_000, Math.round(cy / Math.max(1, obj.rows.length)));
    const rowsXml = obj.rows
      .map((row) => {
        const cellsXml = Array.from({ length: colCount }, (_, ci) => {
          const cell = row[ci] ?? { text: '' };
          const algn = cell.align && cell.align !== 'l' ? ` algn="${cell.align}"` : '';
          const bAttr = cell.bold ? ' b="1"' : '';
          const iAttr = cell.italic ? ' i="1"' : '';
          const szAttr = cell.fontSizePt ? ` sz="${Math.round(cell.fontSizePt * 100)}"` : ' sz="1300"';
          const textClr = normalizeHex(cell.colorHex, '0F172A');
          const fillXml = cell.fillHex ? `<a:solidFill><a:srgbClr val="${normalizeHex(cell.fillHex)}"/></a:solidFill>` : '';
          const borderClr = normalizeHex(obj.borderHex, 'CBD5E1');
          const borderXml = `<a:lnL w="12700"><a:solidFill><a:srgbClr val="${borderClr}"/></a:solidFill></a:lnL><a:lnR w="12700"><a:solidFill><a:srgbClr val="${borderClr}"/></a:solidFill></a:lnR><a:lnT w="12700"><a:solidFill><a:srgbClr val="${borderClr}"/></a:solidFill></a:lnT><a:lnB w="12700"><a:solidFill><a:srgbClr val="${borderClr}"/></a:solidFill></a:lnB>`;
          return `<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr${algn}/><a:r><a:rPr lang="en-US"${bAttr}${iAttr}${szAttr}><a:solidFill><a:srgbClr val="${textClr}"/></a:solidFill></a:rPr><a:t>${escapeXml(cell.text)}</a:t></a:r></a:p></a:txBody><a:tcPr>${borderXml}${fillXml}</a:tcPr></a:tc>`;
        }).join('');
        return `<a:tr h="${rowH}">${cellsXml}</a:tr>`;
      })
      .join('');
    return `<p:graphicFrame>
  <p:nvGraphicFramePr>
    <p:cNvPr id="${numericId}" name="${escapeXml(obj.name)}"/>
    <p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr>
    <p:nvPr/>
  </p:nvGraphicFramePr>
  <p:xfrm><a:off x="${x}" y="${y}"/><a:ext cx="${cx}" cy="${cy}"/></p:xfrm>
  <a:graphic>
    <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">
      <a:tbl>
        <a:tblPr firstRow="${obj.headerRow ? '1' : '0'}" bandRow="1"/>
        <a:tblGrid>${gridCols}</a:tblGrid>
        ${rowsXml}
      </a:tbl>
    </a:graphicData>
  </a:graphic>
</p:graphicFrame>`;
  }

  // Text or Shape
  const isText = obj.kind === 'text';
  const fillXml = obj.fillHex
    ? `<a:solidFill><a:srgbClr val="${normalizeHex(obj.fillHex)}"/></a:solidFill>`
    : '<a:noFill/>';
  const lnXml = obj.strokeHex
    ? `<a:ln w="${Math.round((obj.strokeWidthPt ?? 1) * EMU_PER_PT)}"><a:solidFill><a:srgbClr val="${normalizeHex(obj.strokeHex)}"/></a:solidFill></a:ln>`
    : '';
  const geomXml = isText
    ? '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>'
    : obj.rawGeomXml || `<a:prstGeom prst="${obj.preset}"><a:avLst/></a:prstGeom>`;
  const phXml = obj.placeholderType ? `<p:ph type="${escapeXml(obj.placeholderType)}"/>` : '';
  const txBoxAttr = isText ? ' txBox="1"' : '';
  const anchorAttr = obj.valign ? ` anchor="${obj.valign}"` : ' anchor="t"';

  return `<p:sp>
  <p:nvSpPr>
    <p:cNvPr id="${numericId}" name="${escapeXml(obj.name)}"/>
    <p:cNvSpPr${txBoxAttr}/>
    <p:nvPr>${phXml}</p:nvPr>
  </p:nvSpPr>
  <p:spPr>
    ${xfrm}
    ${geomXml}
    ${fillXml}
    ${lnXml}
  </p:spPr>
  <p:txBody>
    <a:bodyPr wrap="square"${anchorAttr}/>
    <a:lstStyle/>
    ${serializeParagraphs(obj.paragraphs.length > 0 ? obj.paragraphs : [{ align: 'l', runs: [{ text: '' }] }])}
  </p:txBody>
</p:sp>`;
}

function serializeTransition(transition: PptxTransition): string {
  if (transition.kind === 'none' && !transition.rawXml) return '';
  if (transition.rawXml) return transition.rawXml;
  const dur = Math.max(100, Math.min(3000, Math.round(transition.durationMs || 350)));
  const child =
    transition.kind === 'push'
      ? '<p:push dir="l"/>'
      : transition.kind === 'wipe'
        ? '<p:wipe dir="r"/>'
        : transition.kind === 'cut'
          ? '<p:cut/>'
          : '<p:fade/>';
  return `<p:transition spd="med" dur="${dur}">${child}</p:transition>`;
}

function layoutTargetForKind(layout: PptxLayoutKind): string {
  if (layout === 'title') return '../slideLayouts/slideLayout1.xml';
  if (layout === 'sectionHeader') return '../slideLayouts/slideLayout3.xml';
  if (layout === 'twoColumn') return '../slideLayouts/slideLayout4.xml';
  if (layout === 'blank') return '../slideLayouts/slideLayout5.xml';
  return '../slideLayouts/slideLayout2.xml';
}

export async function serializePptxBytes(presentation: PptxPresentation): Promise<Uint8Array> {
  const entries = new Map<string, Uint8Array | string>();

  // 1. Copy preserved parts first (excluding macros unconditionally)
  for (const [k, v] of presentation.preservedParts.entries()) {
    entries.set(k, v);
  }

  // 2. Ensure core theme, slideMaster, and slideLayouts exist
  const hasMaster = Array.from(entries.keys()).some((k) => /^ppt\/slideMasters\/slideMaster\d+\.xml$/i.test(k));
  const hasTheme = Array.from(entries.keys()).some((k) => /^ppt\/theme\/theme\d+\.xml$/i.test(k));
  if (!hasTheme) {
    entries.set('ppt/theme/theme1.xml', buildDefaultThemeXml(presentation.theme));
  }
  if (!hasMaster) {
    entries.set('ppt/slideMasters/slideMaster1.xml', buildDefaultSlideMasterXml());
    entries.set(
      'ppt/slideMasters/_rels/slideMaster1.xml.rels',
      `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="${PKG_REL_NS}">
  <Relationship Id="rId1" Type="${REL_TYPE_SLIDE_LAYOUT}" Target="../slideLayouts/slideLayout1.xml"/>
  <Relationship Id="rId2" Type="${REL_TYPE_SLIDE_LAYOUT}" Target="../slideLayouts/slideLayout2.xml"/>
  <Relationship Id="rId3" Type="${REL_TYPE_SLIDE_LAYOUT}" Target="../slideLayouts/slideLayout3.xml"/>
  <Relationship Id="rId4" Type="${REL_TYPE_SLIDE_LAYOUT}" Target="../slideLayouts/slideLayout4.xml"/>
  <Relationship Id="rId5" Type="${REL_TYPE_SLIDE_LAYOUT}" Target="../slideLayouts/slideLayout5.xml"/>
  <Relationship Id="rId6" Type="${REL_TYPE_THEME}" Target="../theme/theme1.xml"/>
</Relationships>`
    );
    const layoutNames = ['Title Slide', 'Title and Content', 'Section Header', 'Two Content', 'Blank'];
    layoutNames.forEach((name, i) => {
      const n = i + 1;
      entries.set(`ppt/slideLayouts/slideLayout${n}.xml`, buildDefaultSlideLayoutXml(name));
      entries.set(
        `ppt/slideLayouts/_rels/slideLayout${n}.xml.rels`,
        `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="${PKG_REL_NS}">
  <Relationship Id="rId1" Type="${REL_TYPE_SLIDE_MASTER}" Target="../slideMasters/slideMaster1.xml"/>
</Relationships>`
      );
    });
  }
  if (!entries.has('ppt/presProps.xml')) {
    entries.set(
      'ppt/presProps.xml',
      `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentationPr xmlns:a="${DRAW_NS}" xmlns:r="${REL_NS}" xmlns:p="${PRES_NS}"/>`
    );
  }
  if (!entries.has('ppt/viewProps.xml')) {
    entries.set(
      'ppt/viewProps.xml',
      `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:viewPr xmlns:a="${DRAW_NS}" xmlns:r="${REL_NS}" xmlns:p="${PRES_NS}"/>`
    );
  }
  if (!entries.has('ppt/tableStyles.xml')) {
    entries.set(
      'ppt/tableStyles.xml',
      `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><a:tblStyleLst xmlns:a="${DRAW_NS}" def="{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}"/>`
    );
  }

  // 3. Emit all media assets cleanly with unique paths
  const mediaPartById = new Map<string, string>();
  let mediaSeq = 1;
  const usedMediaPaths = new Set<string>();
  for (const asset of presentation.media.values()) {
    let targetPath = asset.partName && /^ppt\/media\//.test(asset.partName)
      ? asset.partName
      : `ppt/media/image${mediaSeq}.${asset.ext || 'png'}`;
    while (usedMediaPaths.has(targetPath)) {
      mediaSeq += 1;
      targetPath = `ppt/media/image${mediaSeq}.${asset.ext || 'png'}`;
    }
    usedMediaPaths.add(targetPath);
    mediaPartById.set(asset.id, targetPath);
    entries.set(targetPath, asset.bytes);
  }

  // 4. Emit slides + relationships + speaker notes
  const slideOverrides: string[] = [];
  const notesOverrides: string[] = [];
  const presSlideRelLines: string[] = [];
  const presSlideIdLines: string[] = [];
  const firstMasterPart = Array.from(entries.keys())
    .find((k) => /^ppt\/slideMasters\/slideMaster\d+\.xml$/i.test(k)) ?? 'ppt/slideMasters/slideMaster1.xml';
  const firstThemePart = Array.from(entries.keys())
    .find((k) => /^ppt\/theme\/theme\d+\.xml$/i.test(k)) ?? 'ppt/theme/theme1.xml';

  presSlideRelLines.push(
    `<Relationship Id="rId1" Type="${REL_TYPE_SLIDE_MASTER}" Target="${firstMasterPart.replace(/^ppt\//, '')}"/>`,
    `<Relationship Id="rId2" Type="${REL_TYPE_PRES_PROPS}" Target="presProps.xml"/>`,
    `<Relationship Id="rId3" Type="${REL_TYPE_VIEW_PROPS}" Target="viewProps.xml"/>`,
    `<Relationship Id="rId4" Type="${REL_TYPE_THEME}" Target="${firstThemePart.replace(/^ppt\//, '')}"/>`,
    `<Relationship Id="rId5" Type="${REL_TYPE_TABLE_STYLES}" Target="tableStyles.xml"/>`
  );

  let nextPresRelNum = 6;
  let notesSeq = 1;

  for (let i = 0; i < presentation.slides.length; i++) {
    const slide = presentation.slides[i]!;
    const n = i + 1;
    const slideRelId = `rId${nextPresRelNum++}`;
    presSlideRelLines.push(`<Relationship Id="${slideRelId}" Type="${REL_TYPE_SLIDE}" Target="slides/slide${n}.xml"/>`);
    presSlideIdLines.push(`<p:sldId id="${256 + i}" r:id="${slideRelId}"/>`);
    slideOverrides.push(
      `<Override PartName="/ppt/slides/slide${n}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>`
    );

    const relLines: string[] = [];
    const usedRelIds = new Set<string>();
    let localRelNum = 1;
    const allocRelId = (): string => {
      while (usedRelIds.has(`rId${localRelNum}`)) localRelNum += 1;
      const id = `rId${localRelNum++}`;
      usedRelIds.add(id);
      return id;
    };

    // Preserve any non-image/non-layout/non-notes extra relationships verbatim (charts, diagrams, comments, etc.)
    if (slide.extraRels) {
      for (const er of slide.extraRels) {
        usedRelIds.add(er.id);
        const modeAttr = er.targetMode ? ` TargetMode="${escapeXml(er.targetMode)}"` : '';
        relLines.push(
          `<Relationship Id="${escapeXml(er.id)}" Type="${escapeXml(er.type)}" Target="${escapeXml(er.target)}"${modeAttr}/>`
        );
      }
    }

    const layoutTarget =
      slide.layoutRelTarget && entries.has(resolveRelativePart(`ppt/slides/slide${n}.xml`, slide.layoutRelTarget))
        ? slide.layoutRelTarget
        : layoutTargetForKind(slide.layout);
    relLines.push(`<Relationship Id="${allocRelId()}" Type="${REL_TYPE_SLIDE_LAYOUT}" Target="${escapeXml(layoutTarget)}"/>`);

    // Map images referenced by this slide to slide-local rIds
    const imgRelByMediaId = new Map<string, string>();
    const getImageRelId = (mediaId: string): string | undefined => {
      const existing = imgRelByMediaId.get(mediaId);
      if (existing) return existing;
      const mediaPart = mediaPartById.get(mediaId);
      if (!mediaPart) return undefined;
      const rId = allocRelId();
      const relTarget = `../${mediaPart.replace(/^ppt\//, '')}`;
      relLines.push(`<Relationship Id="${rId}" Type="${REL_TYPE_IMAGE}" Target="${escapeXml(relTarget)}"/>`);
      imgRelByMediaId.set(mediaId, rId);
      return rId;
    };

    // Notes slide
    if (slide.notes.trim().length > 0) {
      const nn = notesSeq++;
      const notesRId = allocRelId();
      relLines.push(`<Relationship Id="${notesRId}" Type="${REL_TYPE_NOTES_SLIDE}" Target="../notesSlides/notesSlide${nn}.xml"/>`);
      notesOverrides.push(
        `<Override PartName="/ppt/notesSlides/notesSlide${nn}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml"/>`
      );
      const notesParagraphs = slide.notes
        .split('\n')
        .map((line) => `<a:p><a:r><a:rPr lang="en-US"/><a:t>${escapeXml(line)}</a:t></a:r></a:p>`)
        .join('');
      entries.set(
        `ppt/notesSlides/notesSlide${nn}.xml`,
        `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:notes xmlns:a="${DRAW_NS}" xmlns:r="${REL_NS}" xmlns:p="${PRES_NS}">
  <p:cSld><p:spTree>
    <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
    <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    <p:sp>
      <p:nvSpPr><p:cNvPr id="2" name="Notes Placeholder"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr>
      <p:spPr/>
      <p:txBody><a:bodyPr/><a:lstStyle/>${notesParagraphs}</p:txBody>
    </p:sp>
  </p:spTree></p:cSld>
</p:notes>`
      );
      entries.set(
        `ppt/notesSlides/_rels/notesSlide${nn}.xml.rels`,
        `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="${PKG_REL_NS}">
  <Relationship Id="rId1" Type="${REL_TYPE_SLIDE}" Target="../slides/slide${n}.xml"/>
</Relationships>`
      );
    }

    const shapesXml = slide.objects
      .map((obj, oi) => serializeObjectXml(obj, oi + 2, getImageRelId))
      .join('\n');

    const bgXml = slide.backgroundRawXml
      ? slide.backgroundRawXml
      : `<p:bg><p:bgPr><a:solidFill><a:srgbClr val="${normalizeHex(slide.backgroundHex, 'FFFFFF')}"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>`;
    const transitionXml = serializeTransition(slide.transition);
    const timingXml = slide.animations?.rawTimingXml ?? '';

    entries.set(
      `ppt/slides/slide${n}.xml`,
      `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="${DRAW_NS}" xmlns:r="${REL_NS}" xmlns:p="${PRES_NS}">
  <p:cSld>
    ${bgXml}
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
      ${shapesXml}
    </p:spTree>
  </p:cSld>
  <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>
  ${transitionXml}
  ${timingXml}
</p:sld>`
    );

    entries.set(
      `ppt/slides/_rels/slide${n}.xml.rels`,
      `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="${PKG_REL_NS}">
  ${relLines.join('\n  ')}
</Relationships>`
    );
  }

  // 5. Presentation XML & rels
  entries.set(
    'ppt/presentation.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:a="${DRAW_NS}" xmlns:r="${REL_NS}" xmlns:p="${PRES_NS}">
  <p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst>
  <p:sldIdLst>${presSlideIdLines.join('')}</p:sldIdLst>
  <p:sldSz cx="${Math.round(presentation.slideWidthEmu)}" cy="${Math.round(presentation.slideHeightEmu)}"/>
  <p:notesSz cx="6858000" cy="9144000"/>
</p:presentation>`
  );
  entries.set(
    'ppt/_rels/presentation.xml.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="${PKG_REL_NS}">
  ${presSlideRelLines.join('\n  ')}
</Relationships>`
  );

  // 6. docProps
  const nowIso = new Date().toISOString();
  entries.set(
    'docProps/core.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <dc:title>${escapeXml(presentation.metadata.title)}</dc:title>
  <dc:creator>${escapeXml(presentation.metadata.author)}</dc:creator>
  <dc:subject>${escapeXml(presentation.metadata.subject)}</dc:subject>
  <dcterms:created xsi:type="dcterms:W3CDTF">${escapeXml(presentation.metadata.createdIso || nowIso)}</dcterms:created>
  <dcterms:modified xsi:type="dcterms:W3CDTF">${escapeXml(presentation.metadata.modifiedIso || nowIso)}</dcterms:modified>
</cp:coreProperties>`
  );
  entries.set(
    'docProps/app.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <Application>PdfCraft</Application>
  <Slides>${presentation.slides.length}</Slides>
</Properties>`
  );

  // 7. Root relationships
  entries.set(
    '_rels/.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="${PKG_REL_NS}">
  <Relationship Id="rId1" Type="${REL_TYPE_OFFICE_DOC}" Target="ppt/presentation.xml"/>
  <Relationship Id="rId2" Type="${REL_TYPE_CORE_PROPS}" Target="docProps/core.xml"/>
  <Relationship Id="rId3" Type="${REL_TYPE_EXT_PROPS}" Target="docProps/app.xml"/>
</Relationships>`
  );

  // 8. Content types (include overrides for every preserved master/layout/theme/notes/slide)
  const extraOverrides: string[] = [];
  for (const k of entries.keys()) {
    if (/^ppt\/slideMasters\/slideMaster\d+\.xml$/i.test(k)) {
      extraOverrides.push(`<Override PartName="/${k}" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>`);
    } else if (/^ppt\/slideLayouts\/slideLayout\d+\.xml$/i.test(k)) {
      extraOverrides.push(`<Override PartName="/${k}" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>`);
    } else if (/^ppt\/theme\/theme\d+\.xml$/i.test(k)) {
      extraOverrides.push(`<Override PartName="/${k}" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>`);
    } else if (/^ppt\/charts\/chart\d+\.xml$/i.test(k)) {
      extraOverrides.push(`<Override PartName="/${k}" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+xml"/>`);
    } else if (/^ppt\/comments\/comment\d+\.xml$/i.test(k)) {
      extraOverrides.push(`<Override PartName="/${k}" ContentType="application/vnd.openxmlformats-officedocument.presentationml.comments+xml"/>`);
    }
  }

  entries.set(
    '[Content_Types].xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="${CT_NS}">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="jpeg" ContentType="image/jpeg"/>
  <Default Extension="jpg" ContentType="image/jpeg"/>
  <Default Extension="webp" ContentType="image/webp"/>
  <Default Extension="gif" ContentType="image/gif"/>
  <Default Extension="svg" ContentType="image/svg+xml"/>
  <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
  <Override PartName="/ppt/presProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presProps+xml"/>
  <Override PartName="/ppt/viewProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.viewProps+xml"/>
  <Override PartName="/ppt/tableStyles.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
  <Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
  ${extraOverrides.join('\n  ')}
  ${slideOverrides.join('\n  ')}
  ${notesOverrides.join('\n  ')}
</Types>`
  );

  // Final defense-in-depth macro strip before writing ZIP
  const byteEntries = new Map<string, Uint8Array>();
  for (const [k, v] of entries.entries()) {
    byteEntries.set(k, typeof v === 'string' ? encodeUtf8(v) : v);
  }
  const safeEntries = stripMacroParts(byteEntries);
  return writeOpcZip(safeEntries, true);
}

// --- Fidelity Measurement ---

export interface PptxFidelityReport {
  overallPct: number;
  slidesPct: number;
  textPct: number;
  objectsPct: number;
  notesPct: number;
  mediaPct: number;
  dimensionsMatch: boolean;
  mastersPreserved: boolean;
}

export function measurePptxFidelity(original: PptxPresentation, reparsed: PptxPresentation): PptxFidelityReport {
  const ratio = (a: number, b: number): number => {
    if (a === 0 && b === 0) return 100;
    if (a === 0 || b === 0) return 0;
    return Math.round((Math.min(a, b) / Math.max(a, b)) * 1000) / 10;
  };

  const slidesPct = ratio(original.slides.length, reparsed.slides.length);

  let origObjs = 0;
  let reObjs = 0;
  let textHits = 0;
  let textTotal = 0;
  let notesHits = 0;
  let notesTotal = 0;

  for (let i = 0; i < Math.min(original.slides.length, reparsed.slides.length); i++) {
    const os = original.slides[i]!;
    const rs = reparsed.slides[i]!;
    origObjs += os.objects.length;
    reObjs += rs.objects.length;

    const origTexts = os.objects.map((o) => getObjectPlainText(o).trim()).filter(Boolean);
    const reTextJoined = rs.objects.map((o) => getObjectPlainText(o).trim()).join('\n');
    for (const t of origTexts) {
      textTotal += 1;
      if (reTextJoined.includes(t)) textHits += 1;
    }

    if (os.notes.trim()) {
      notesTotal += 1;
      if (rs.notes.trim() === os.notes.trim()) notesHits += 1;
    }
  }

  const objectsPct = ratio(origObjs, reObjs);
  const textPct = textTotal === 0 ? 100 : Math.round((textHits / textTotal) * 1000) / 10;
  const notesPct = notesTotal === 0 ? 100 : Math.round((notesHits / notesTotal) * 1000) / 10;
  const mediaPct = ratio(original.media.size, reparsed.media.size);
  const dimensionsMatch =
    original.slideWidthEmu === reparsed.slideWidthEmu &&
    original.slideHeightEmu === reparsed.slideHeightEmu;
  const mastersPreserved = reparsed.masterCount >= original.masterCount && reparsed.layoutCount >= 1;

  const overallPct = Math.round(
    (slidesPct * 0.2 + textPct * 0.3 + objectsPct * 0.2 + notesPct * 0.15 + mediaPct * 0.15) * 10
  ) / 10;

  return {
    overallPct,
    slidesPct,
    textPct,
    objectsPct,
    notesPct,
    mediaPct,
    dimensionsMatch,
    mastersPreserved,
  };
}
