/**
 * Hardened OOXML XLSX reader, writer, and round-trip fidelity scorer (PC-014).
 *
 * Reuses `src/docx/opcZip.ts` for zero-dependency DEFLATE/INFLATE, CRC-32 checks,
 * streaming byte-budget ZIP-bomb guards, path-traversal blocking, OLE encrypted
 * container rejection, XXE/DTD rejection, and macro stripping.
 *
 * Invariant: Formulas are always serialized inside `<f>...</f>` verbatim and
 * NEVER silently replaced with cached calculated values.
 */

import {
  DEFAULT_OPC_LIMITS,
  DocxEngineError,
  decodeUtf8,
  encodeUtf8,
  escapeXml,
  extractBalancedElements,
  getXmlAttr,
  isMacroPart,
  readOpcZip,
  stripMacroParts,
  unescapeXml,
  writeOpcZip,
} from '../docx/opcZip.ts';
import {
  cellCoordsToRef,
  cellKey,
  colIndexToLetter,
  createEmptySheet,
  nextXlsxId,
  normalizeRange,
  parseCellKey,
  parseCellRef,
  parseRangeRef,
  rangeToRef,
  setCellValueDirect,
  type XlsxBorderStyle,
  type XlsxCell,
  type XlsxCellStyle,
  type XlsxChartDef,
  type XlsxChartType,
  type XlsxCompatibilityWarning,
  type XlsxErrorValue,
  type XlsxHorizontalAlign,
  type XlsxNumberFormatKind,
  type XlsxRange,
  type XlsxSheet,
  type XlsxTableDef,
  type XlsxVerticalAlign,
  type XlsxWorkbook,
} from './xlsxModel.ts';
import { recalculateWorkbook } from './formulaEngine.ts';

const NS_MAIN = 'http://schemas.openxmlformats.org/spreadsheetml/2006/main';
const NS_REL = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships';
const NS_PKG_REL = 'http://schemas.openxmlformats.org/package/2006/relationships';
const NS_CT = 'http://schemas.openxmlformats.org/package/2006/content-types';

const BUILTIN_NUM_FMTS: Record<number, XlsxNumberFormatKind> = {
  0: 'general',
  1: 'integer',
  2: 'number',
  3: 'integer',
  4: 'number',
  5: 'currency',
  6: 'currency',
  7: 'currency',
  8: 'currency',
  9: 'percent',
  10: 'percent',
  14: 'date',
  15: 'date',
  16: 'date',
  17: 'date',
  22: 'date',
  49: 'text',
};

function classifyNumberFormat(fmtCode: string | undefined, numFmtId: number): {
  kind: XlsxNumberFormatKind;
  custom?: string;
} {
  if (numFmtId in BUILTIN_NUM_FMTS && BUILTIN_NUM_FMTS[numFmtId]) {
    return { kind: BUILTIN_NUM_FMTS[numFmtId]! };
  }
  if (!fmtCode) return { kind: 'general' };
  const lower = fmtCode.toLowerCase();
  if (lower === '@' || lower === 'text') return { kind: 'text', custom: fmtCode };
  if (lower.includes('%')) return { kind: 'percent', custom: fmtCode };
  if (lower.includes('$') || lower.includes('€') || lower.includes('£') || lower.includes('¥')) {
    return { kind: 'currency', custom: fmtCode };
  }
  if (/[ymd]/.test(lower) && !lower.includes('#') && !lower.includes('0')) {
    return { kind: 'date', custom: fmtCode };
  }
  if (lower === '0' || lower === '#,##0') return { kind: 'integer', custom: fmtCode };
  if (lower.includes('0.0')) return { kind: 'number', custom: fmtCode };
  return { kind: 'custom', custom: fmtCode };
}

function normalizeColorHex(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  const clean = raw.replace(/^#/, '').trim().toUpperCase();
  if (/^[0-9A-F]{8}$/.test(clean)) return clean.slice(2); // strip ARGB alpha
  if (/^[0-9A-F]{6}$/.test(clean)) return clean;
  return undefined;
}

function mapBorderStyleIn(val: string | undefined): XlsxBorderStyle | undefined {
  if (!val || val === 'none') return undefined;
  if (val === 'medium' || val === 'thick' || val === 'double') return 'medium';
  if (val === 'dashed' || val === 'dotted' || val === 'dashDot') return 'dashed';
  return 'thin';
}

function mapBorderStyleOut(val: XlsxBorderStyle | undefined): string | null {
  if (!val || val === 'none') return null;
  if (val === 'medium') return 'medium';
  if (val === 'dashed') return 'dashed';
  return 'thin';
}

function resolveZipTarget(basePath: string, target: string): string {
  const clean = target.replace(/\\/g, '/');
  if (clean.startsWith('/')) return clean.slice(1);
  const parts = basePath.split('/').slice(0, -1);
  for (const seg of clean.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') parts.pop();
    else parts.push(seg);
  }
  return parts.join('/');
}

function parseRelsMap(xml: string | undefined): Map<string, { target: string; type: string; external: boolean }> {
  const map = new Map<string, { target: string; type: string; external: boolean }>();
  if (!xml) return map;
  for (const el of extractBalancedElements(xml, ['Relationship'])) {
    const id = getXmlAttr(el.attrs, 'Id');
    const target = getXmlAttr(el.attrs, 'Target');
    const type = getXmlAttr(el.attrs, 'Type') ?? '';
    const external = (getXmlAttr(el.attrs, 'TargetMode') ?? '').toLowerCase() === 'external';
    if (id && target) map.set(id, { target, type, external });
  }
  return map;
}

function parseSharedStrings(xml: string | undefined): string[] {
  if (!xml) return [];
  const items: string[] = [];
  for (const si of extractBalancedElements(xml, ['si'])) {
    const parts: string[] = [];
    for (const t of extractBalancedElements(si.inner, ['t'])) {
      parts.push(unescapeXml(t.inner));
    }
    items.push(parts.join(''));
  }
  return items;
}

function parseStyles(xml: string | undefined): XlsxCellStyle[] {
  if (!xml) return [];
  const numFmts = new Map<number, string>();
  const numFmtsBlock = extractBalancedElements(xml, ['numFmts'])[0];
  if (numFmtsBlock) {
    for (const nf of extractBalancedElements(numFmtsBlock.inner, ['numFmt'])) {
      const id = Number(getXmlAttr(nf.attrs, 'numFmtId'));
      const code = getXmlAttr(nf.attrs, 'formatCode');
      if (Number.isFinite(id) && code) numFmts.set(id, code);
    }
  }

  const fonts: Array<Partial<XlsxCellStyle>> = [];
  const fontsBlock = extractBalancedElements(xml, ['fonts'])[0];
  if (fontsBlock) {
    for (const f of extractBalancedElements(fontsBlock.inner, ['font'])) {
      const st: Partial<XlsxCellStyle> = {};
      if (/<b(?:\s|\/|>)/.test(f.inner) && !/<b\s+val\s*=\s*"(?:0|false)"/i.test(f.inner)) st.bold = true;
      if (/<i(?:\s|\/|>)/.test(f.inner) && !/<i\s+val\s*=\s*"(?:0|false)"/i.test(f.inner)) st.italic = true;
      if (/<u(?:\s|\/|>)/.test(f.inner) && !/<u\s+val\s*=\s*"none"/i.test(f.inner)) st.underline = true;
      const szEl = extractBalancedElements(f.inner, ['sz'])[0];
      if (szEl) {
        const v = Number(getXmlAttr(szEl.attrs, 'val'));
        if (Number.isFinite(v) && v >= 6 && v <= 72) st.fontSizePt = v;
      }
      const nameEl = extractBalancedElements(f.inner, ['name'])[0];
      if (nameEl) {
        const nm = getXmlAttr(nameEl.attrs, 'val');
        if (nm) st.fontFamily = nm;
      }
      const colEl = extractBalancedElements(f.inner, ['color'])[0];
      if (colEl) {
        const rgb = normalizeColorHex(getXmlAttr(colEl.attrs, 'rgb'));
        if (rgb) st.fontColorHex = rgb;
      }
      fonts.push(st);
    }
  }

  const fills: Array<string | undefined> = [];
  const fillsBlock = extractBalancedElements(xml, ['fills'])[0];
  if (fillsBlock) {
    for (const f of extractBalancedElements(fillsBlock.inner, ['fill'])) {
      const pat = extractBalancedElements(f.inner, ['patternFill'])[0];
      const pType = pat ? getXmlAttr(pat.attrs, 'patternType') : undefined;
      if (pat && pType && pType !== 'none') {
        const fg = extractBalancedElements(pat.inner, ['fgColor'])[0];
        fills.push(fg ? normalizeColorHex(getXmlAttr(fg.attrs, 'rgb')) : undefined);
      } else {
        fills.push(undefined);
      }
    }
  }

  const borders: Array<Partial<XlsxCellStyle>> = [];
  const bordersBlock = extractBalancedElements(xml, ['borders'])[0];
  if (bordersBlock) {
    for (const b of extractBalancedElements(bordersBlock.inner, ['border'])) {
      const st: Partial<XlsxCellStyle> = {};
      for (const side of ['left', 'right', 'top', 'bottom'] as const) {
        const sideEl = extractBalancedElements(b.inner, [side])[0];
        if (!sideEl) continue;
        const kind = mapBorderStyleIn(getXmlAttr(sideEl.attrs, 'style'));
        if (kind) {
          if (side === 'left') st.borderLeft = kind;
          else if (side === 'right') st.borderRight = kind;
          else if (side === 'top') st.borderTop = kind;
          else st.borderBottom = kind;
          const colEl = extractBalancedElements(sideEl.inner, ['color'])[0];
          const rgb = colEl ? normalizeColorHex(getXmlAttr(colEl.attrs, 'rgb')) : undefined;
          if (rgb && !st.borderColorHex) st.borderColorHex = rgb;
        }
      }
      borders.push(st);
    }
  }

  const styles: XlsxCellStyle[] = [];
  const xfsBlock = extractBalancedElements(xml, ['cellXfs'])[0];
  if (xfsBlock) {
    for (const xf of extractBalancedElements(xfsBlock.inner, ['xf'])) {
      const fontId = Number(getXmlAttr(xf.attrs, 'fontId') ?? '0');
      const fillId = Number(getXmlAttr(xf.attrs, 'fillId') ?? '0');
      const borderId = Number(getXmlAttr(xf.attrs, 'borderId') ?? '0');
      const numFmtId = Number(getXmlAttr(xf.attrs, 'numFmtId') ?? '0');
      const merged: XlsxCellStyle = {
        ...(fonts[fontId] ?? {}),
        ...(borders[borderId] ?? {}),
      };
      const fillHex = fills[fillId];
      if (fillHex && fillHex !== 'FFFFFF') merged.fillColorHex = fillHex;
      const fmtInfo = classifyNumberFormat(numFmts.get(numFmtId), numFmtId);
      if (fmtInfo.kind !== 'general') merged.numberFormat = fmtInfo.kind;
      if (fmtInfo.custom) merged.customNumberFormat = fmtInfo.custom;

      const alignEl = extractBalancedElements(xf.inner, ['alignment'])[0];
      if (alignEl) {
        const h = getXmlAttr(alignEl.attrs, 'horizontal');
        if (h === 'left' || h === 'center' || h === 'right' || h === 'general') {
          merged.horizontalAlign = h as XlsxHorizontalAlign;
        }
        const v = getXmlAttr(alignEl.attrs, 'vertical');
        if (v === 'top' || v === 'center' || v === 'bottom') {
          merged.verticalAlign = v === 'center' ? 'middle' : (v as XlsxVerticalAlign);
        }
        if (getXmlAttr(alignEl.attrs, 'wrapText') === '1' || getXmlAttr(alignEl.attrs, 'wrapText') === 'true') {
          merged.wrapText = true;
        }
      }
      styles.push(merged);
    }
  }
  return styles;
}

function parseFormulaRefRange(raw: string | undefined, fallbackSheet: string): {
  sheetName: string;
  range: XlsxRange;
} | null {
  if (!raw) return null;
  const bang = raw.indexOf('!');
  let sheetName = fallbackSheet;
  let addr = raw;
  if (bang >= 0) {
    sheetName = raw.slice(0, bang).replace(/^'|'$/g, '').replace(/''/g, "'");
    addr = raw.slice(bang + 1);
  }
  const cleanAddr = addr.replace(/\$/g, '');
  const range = parseRangeRef(cleanAddr);
  return range ? { sheetName, range } : null;
}

function parseChartXml(xml: string, ownerSheet: string, partPath: string): XlsxChartDef | null {
  let type: XlsxChartType = 'column';
  let plotXml = '';
  if (/<c:barChart\b/.test(xml)) {
    const el = extractBalancedElements(xml, ['c:barChart'])[0];
    plotXml = el?.inner ?? '';
    const dir = extractBalancedElements(plotXml, ['c:barDir'])[0];
    type = dir && getXmlAttr(dir.attrs, 'val') === 'bar' ? 'bar' : 'column';
  } else if (/<c:lineChart\b/.test(xml)) {
    type = 'line';
    plotXml = extractBalancedElements(xml, ['c:lineChart'])[0]?.inner ?? '';
  } else if (/<c:pieChart\b/.test(xml)) {
    type = 'pie';
    plotXml = extractBalancedElements(xml, ['c:pieChart'])[0]?.inner ?? '';
  } else {
    return null;
  }

  let title = 'Chart';
  const titleBlock = extractBalancedElements(xml, ['c:title'])[0];
  if (titleBlock) {
    const texts = extractBalancedElements(titleBlock.inner, ['a:t', 'c:v']).map((t) => unescapeXml(t.inner));
    const joined = texts.join('').trim();
    if (joined) title = joined;
  }

  let categoriesRange: XlsxRange | null = null;
  let srcSheet = ownerSheet;
  const series: XlsxChartDef['series'] = [];
  const palette = ['2563EB', '0F766E', 'D97706', '7C3AED', 'DC2626'];

  extractBalancedElements(plotXml, ['c:ser']).forEach((ser, idx) => {
    const txEl = extractBalancedElements(ser.inner, ['c:tx'])[0];
    let sName = `Series ${idx + 1}`;
    if (txEl) {
      const vEl = extractBalancedElements(txEl.inner, ['c:v'])[0];
      if (vEl && vEl.inner.trim()) sName = unescapeXml(vEl.inner.trim());
    }
    const catEl = extractBalancedElements(ser.inner, ['c:cat'])[0];
    if (catEl && !categoriesRange) {
      const fEl = extractBalancedElements(catEl.inner, ['c:f'])[0];
      const parsed = parseFormulaRefRange(fEl?.inner.trim(), ownerSheet);
      if (parsed) {
        srcSheet = parsed.sheetName;
        categoriesRange = parsed.range;
      }
    }
    const valEl = extractBalancedElements(ser.inner, ['c:val'])[0];
    if (valEl) {
      const fEl = extractBalancedElements(valEl.inner, ['c:f'])[0];
      const parsed = parseFormulaRefRange(fEl?.inner.trim(), srcSheet);
      if (parsed) {
        srcSheet = parsed.sheetName;
        series.push({
          name: sName,
          valuesRange: parsed.range,
          colorHex: palette[idx % palette.length],
        });
      }
    }
  });

  if (series.length === 0) return null;
  return {
    id: nextXlsxId('ch'),
    title,
    type,
    sheetName: srcSheet,
    categoriesRange: categoriesRange ?? {
      startRow: series[0]!.valuesRange.startRow,
      startCol: Math.max(0, series[0]!.valuesRange.startCol - 1),
      endRow: series[0]!.valuesRange.endRow,
      endCol: Math.max(0, series[0]!.valuesRange.startCol - 1),
    },
    series,
    rawPartPath: partPath,
  };
}

function parseTableXml(xml: string, partPath: string): XlsxTableDef | null {
  const root = extractBalancedElements(xml, ['table'])[0];
  if (!root) return null;
  const ref = getXmlAttr(root.attrs, 'ref');
  const range = ref ? parseRangeRef(ref) : null;
  if (!range) return null;
  const name = getXmlAttr(root.attrs, 'displayName') ?? getXmlAttr(root.attrs, 'name') ?? 'Table1';
  const hdrCount = Number(getXmlAttr(root.attrs, 'headerRowCount') ?? '1');
  return {
    id: nextXlsxId('tbl'),
    name,
    range,
    hasHeaderRow: hdrCount !== 0,
    rawPartPath: partPath,
  };
}

function parseWorksheetXml(
  xml: string,
  sheetName: string,
  sharedStrings: string[],
  styles: XlsxCellStyle[],
  warnings: XlsxCompatibilityWarning[]
): XlsxSheet {
  const sheet = createEmptySheet(sheetName);

  // Column widths
  const colsBlock = extractBalancedElements(xml, ['cols'])[0];
  if (colsBlock) {
    for (const colEl of extractBalancedElements(colsBlock.inner, ['col'])) {
      const minC = Number(getXmlAttr(colEl.attrs, 'min') ?? '1') - 1;
      const maxC = Number(getXmlAttr(colEl.attrs, 'max') ?? String(minC + 1)) - 1;
      const widthChars = Number(getXmlAttr(colEl.attrs, 'width') ?? '0');
      if (widthChars > 0 && Number.isFinite(widthChars)) {
        const px = Math.max(48, Math.min(480, Math.round(widthChars * 7.2 + 8)));
        for (let c = Math.max(0, minC); c <= Math.min(maxC, minC + 64); c++) {
          sheet.colWidths[c] = px;
        }
      }
    }
  }

  // Freeze panes
  const paneEl = extractBalancedElements(xml, ['pane'])[0];
  if (paneEl && (getXmlAttr(paneEl.attrs, 'state') ?? '').includes('frozen')) {
    const xSplit = Number(getXmlAttr(paneEl.attrs, 'xSplit') ?? '0');
    const ySplit = Number(getXmlAttr(paneEl.attrs, 'ySplit') ?? '0');
    if (Number.isFinite(xSplit) && xSplit > 0) sheet.freezeCols = Math.min(10, Math.round(xSplit));
    if (Number.isFinite(ySplit) && ySplit > 0) sheet.freezeRows = Math.min(20, Math.round(ySplit));
  }

  // Cells & rows (fast direct scan so 10k-row sheets parse briskly)
  let arrayFormulaCount = 0;
  const rowRe = /<row\b([^>]*)>([\s\S]*?)<\/row>|<row\b([^>]*)\/>/g;
  const cellRe = /<c\b([^>]*?)(?:\/>|>([\s\S]*?)<\/c>)/g;
  let rm: RegExpExecArray | null;
  while ((rm = rowRe.exec(xml)) !== null) {
    const rowAttrs = rm[1] ?? rm[3] ?? '';
    const rowInner = rm[2] ?? '';
    const rAttr = Number(getXmlAttr(rowAttrs, 'r') ?? '0') - 1;
    const htAttr = Number(getXmlAttr(rowAttrs, 'ht') ?? '0');
    if (rAttr >= 0 && htAttr > 0 && Number.isFinite(htAttr)) {
      sheet.rowHeights[rAttr] = Math.max(20, Math.min(200, Math.round(htAttr * 1.33)));
    }
    if (!rowInner) continue;

    cellRe.lastIndex = 0;
    let cm: RegExpExecArray | null;
    while ((cm = cellRe.exec(rowInner)) !== null) {
      const attrs = cm[1] ?? '';
      const inner = cm[2] ?? '';
      const refStr = getXmlAttr(attrs, 'r');
      const coords = refStr ? parseCellRef(refStr) : null;
      if (!coords) continue;

      const t = getXmlAttr(attrs, 't');
      const sIdx = Number(getXmlAttr(attrs, 's') ?? '-1');
      const style = sIdx >= 0 && styles[sIdx] ? { ...styles[sIdx]! } : undefined;

      const fMatch = /<f\b([^>]*)>([\s\S]*?)<\/f>/.exec(inner);
      let formula: string | undefined;
      if (fMatch) {
        const fAttrs = fMatch[1] ?? '';
        const fType = getXmlAttr(fAttrs, 't');
        if (fType === 'array') arrayFormulaCount += 1;
        const fText = unescapeXml(fMatch[2] ?? '').trim();
        if (fText) formula = fText;
      }

      const vMatch = /<v\b[^>]*>([\s\S]*?)<\/v>/.exec(inner);
      const rawV = vMatch ? unescapeXml(vMatch[1] ?? '') : undefined;

      let value: XlsxCell['value'] = null;
      let rawType: XlsxCell['rawType'];
      let error: XlsxErrorValue | undefined;

      if (t === 's' && rawV !== undefined) {
        const idx = Number(rawV);
        value = sharedStrings[idx] ?? '';
        rawType = 's';
      } else if (t === 'inlineStr') {
        const tTexts: string[] = [];
        const itRe = /<t\b[^>]*>([\s\S]*?)<\/t>/g;
        let tm: RegExpExecArray | null;
        while ((tm = itRe.exec(inner)) !== null) tTexts.push(unescapeXml(tm[1] ?? ''));
        value = tTexts.join('');
        rawType = 's';
      } else if (t === 'str' && rawV !== undefined) {
        value = rawV;
        rawType = 'str';
      } else if (t === 'b' && rawV !== undefined) {
        value = rawV === '1' || rawV.toLowerCase() === 'true';
        rawType = 'b';
      } else if (t === 'e' && rawV !== undefined) {
        error = rawV as XlsxErrorValue;
        rawType = 'e';
      } else if (rawV !== undefined && rawV !== '') {
        const n = Number(rawV);
        if (Number.isFinite(n)) {
          value = n;
          rawType = 'n';
        } else {
          value = rawV;
          rawType = 's';
        }
      }

      setCellValueDirect(sheet, coords.row, coords.col, {
        value,
        ...(formula !== undefined ? { formula } : {}),
        ...(rawType !== undefined ? { rawType } : {}),
        ...(error !== undefined ? { error } : {}),
        ...(style && Object.keys(style).length > 0 ? { style } : {}),
      });
    }
  }

  // Merged cells
  const mergeBlock = extractBalancedElements(xml, ['mergeCells'])[0];
  if (mergeBlock) {
    for (const mc of extractBalancedElements(mergeBlock.inner, ['mergeCell'])) {
      const ref = getXmlAttr(mc.attrs, 'ref');
      const r = ref ? parseRangeRef(ref) : null;
      if (r) sheet.mergedCells.push(r);
    }
  }

  // AutoFilter
  const afEl = extractBalancedElements(xml, ['autoFilter'])[0];
  if (afEl) {
    const ref = getXmlAttr(afEl.attrs, 'ref');
    const r = ref ? parseRangeRef(ref) : null;
    if (r) sheet.autoFilter = { range: r, columnFilters: {} };
  }

  if (arrayFormulaCount > 0) {
    warnings.push({
      code: 'ARRAY_FORMULA',
      severity: 'warning',
      feature: 'Array formulas',
      message: `${sheetName} contains ${arrayFormulaCount} array formula(s); expressions are preserved verbatim.`,
      count: arrayFormulaCount,
    });
  }
  if (/<conditionalFormatting\b/.test(xml)) {
    warnings.push({
      code: 'CONDITIONAL_FORMATTING',
      severity: 'info',
      feature: 'Conditional formatting',
      message: `Conditional formatting rules on "${sheetName}" are not rendered in the grid yet.`,
    });
  }
  if (/<dataValidations\b/.test(xml)) {
    warnings.push({
      code: 'DATA_VALIDATION',
      severity: 'info',
      feature: 'Data validation',
      message: `Dropdown/validation rules on "${sheetName}" are not enforced in the editor yet.`,
    });
  }
  if (/<x14:sparklineGroups\b|<sparklineGroups\b/.test(xml)) {
    warnings.push({
      code: 'SPARKLINE',
      severity: 'warning',
      feature: 'Sparklines',
      message: `Sparklines on "${sheetName}" are not rendered in the web editor.`,
    });
  }

  return sheet;
}

export async function parseXlsxBytes(bytes: Uint8Array): Promise<XlsxWorkbook> {
  const { entries, security } = await readOpcZip(bytes, DEFAULT_OPC_LIMITS);
  const workbookBytes = entries.get('xl/workbook.xml');
  if (!workbookBytes) {
    throw new DocxEngineError('MISSING_PART', 'Missing xl/workbook.xml — this is not a valid XLSX workbook.');
  }

  const warnings: XlsxCompatibilityWarning[] = [];
  if (security.hasMacros) {
    warnings.push({
      code: 'MACRO_STRIPPED',
      severity: 'warning',
      feature: 'VBA Macros',
      message: `Detected ${security.macroEntries.length} macro part(s) (${security.macroEntries.join(', ')}). Macros are never executed and are stripped on safe re-save.`,
      count: security.macroEntries.length,
    });
  }
  if (security.hasExternalRelationships) {
    warnings.push({
      code: 'EXTERNAL_LINK',
      severity: 'warning',
      feature: 'External links',
      message: `Detected ${security.externalTargets.length} external link target(s); external resources are never fetched offline.`,
      count: security.externalTargets.length,
    });
  }

  const workbookXml = decodeUtf8(workbookBytes);
  const wbRels = parseRelsMap(
    entries.get('xl/_rels/workbook.xml.rels') ? decodeUtf8(entries.get('xl/_rels/workbook.xml.rels')!) : undefined
  );
  const sharedStrings = parseSharedStrings(
    entries.get('xl/sharedStrings.xml') ? decodeUtf8(entries.get('xl/sharedStrings.xml')!) : undefined
  );
  const styles = parseStyles(
    entries.get('xl/styles.xml') ? decodeUtf8(entries.get('xl/styles.xml')!) : undefined
  );

  // Core metadata
  const metadata: XlsxWorkbook['metadata'] = { title: 'Workbook', author: '', subject: '' };
  const coreBytes = entries.get('docProps/core.xml');
  if (coreBytes) {
    const coreXml = decodeUtf8(coreBytes);
    const t = extractBalancedElements(coreXml, ['dc:title'])[0];
    const c = extractBalancedElements(coreXml, ['dc:creator'])[0];
    const s = extractBalancedElements(coreXml, ['dc:subject'])[0];
    if (t) metadata.title = unescapeXml(t.inner).trim() || metadata.title;
    if (c) metadata.author = unescapeXml(c.inner).trim();
    if (s) metadata.subject = unescapeXml(s.inner).trim();
  }

  const consumedParts = new Set<string>([
    '[Content_Types].xml',
    '_rels/.rels',
    'xl/workbook.xml',
    'xl/_rels/workbook.xml.rels',
    'xl/sharedStrings.xml',
    'xl/styles.xml',
    'docProps/core.xml',
  ]);

  const sheets: XlsxSheet[] = [];
  const sheetsBlock = extractBalancedElements(workbookXml, ['sheets'])[0];
  const sheetEls = sheetsBlock ? extractBalancedElements(sheetsBlock.inner, ['sheet']) : [];

  for (let i = 0; i < sheetEls.length; i++) {
    const el = sheetEls[i]!;
    const sName = getXmlAttr(el.attrs, 'name') ?? `Sheet${i + 1}`;
    const rId = getXmlAttr(el.attrs, 'r:id') ?? '';
    const rel = wbRels.get(rId);
    const targetPath = rel ? resolveZipTarget('xl/workbook.xml', rel.target) : `xl/worksheets/sheet${i + 1}.xml`;
    const sheetBytes = entries.get(targetPath);
    if (!sheetBytes) continue;
    consumedParts.add(targetPath);

    const sheetXml = decodeUtf8(sheetBytes);
    const sheet = parseWorksheetXml(sheetXml, sName, sharedStrings, styles, warnings);

    // Sheet relationships -> tables, drawings/charts, comments
    const relPath = targetPath.replace('xl/worksheets/', 'xl/worksheets/_rels/') + '.rels';
    const relBytes = entries.get(relPath);
    if (relBytes) {
      consumedParts.add(relPath);
      const sRels = parseRelsMap(decodeUtf8(relBytes));
      for (const sRel of sRels.values()) {
        const subPath = resolveZipTarget(targetPath, sRel.target);
        if (sRel.type.includes('/table')) {
          const tb = entries.get(subPath);
          if (tb) {
            const parsedTbl = parseTableXml(decodeUtf8(tb), subPath);
            if (parsedTbl) sheet.tables.push(parsedTbl);
            consumedParts.add(subPath);
          }
        } else if (sRel.type.includes('/drawing')) {
          const dRelPath = subPath.replace('xl/drawings/', 'xl/drawings/_rels/') + '.rels';
          const dRelBytes = entries.get(dRelPath);
          if (dRelBytes) {
            const dRels = parseRelsMap(decodeUtf8(dRelBytes));
            for (const dRel of dRels.values()) {
              if (dRel.type.includes('/chart')) {
                const cPath = resolveZipTarget(subPath, dRel.target);
                const cb = entries.get(cPath);
                if (cb) {
                  const chart = parseChartXml(decodeUtf8(cb), sName, cPath);
                  if (chart) sheet.charts.push(chart);
                  else {
                    warnings.push({
                      code: 'CHART_SIMPLIFIED',
                      severity: 'warning',
                      feature: 'Complex chart',
                      message: `An unsupported chart type in "${sName}" was preserved as an auxiliary archive part.`,
                    });
                  }
                }
              }
            }
          }
        }
      }
    }

    sheets.push(sheet);
  }

  // Flag auxiliary OOXML features & preserve untouched parts byte-for-byte
  const preservedParts = new Map<string, Uint8Array>();
  let pivotCount = 0;
  let slicerCount = 0;
  let commentCount = 0;
  for (const [k, v] of entries.entries()) {
    if (isMacroPart(k) || consumedParts.has(k)) continue;
    if (k.startsWith('xl/worksheets/_rels/')) continue;
    const lower = k.toLowerCase();
    if (lower.includes('pivottable') || lower.includes('pivotcache')) pivotCount += 1;
    if (lower.includes('slicer')) slicerCount += 1;
    if (lower.includes('comments')) commentCount += 1;
    preservedParts.set(k, v);
  }
  if (pivotCount > 0) {
    warnings.push({
      code: 'PIVOT_TABLE',
      severity: 'warning',
      feature: 'PivotTables',
      message: `${pivotCount} PivotTable part(s) detected; preserved untouched on save but not editable yet.`,
      count: pivotCount,
    });
  }
  if (slicerCount > 0) {
    warnings.push({
      code: 'SLICER',
      severity: 'warning',
      feature: 'Slicers',
      message: `${slicerCount} slicer part(s) detected; preserved untouched on save.`,
      count: slicerCount,
    });
  }
  if (commentCount > 0) {
    warnings.push({
      code: 'COMMENT_NOTES',
      severity: 'info',
      feature: 'Cell comments/notes',
      message: `${commentCount} comment part(s) preserved untouched on save.`,
      count: commentCount,
    });
  }

  const wb: XlsxWorkbook = {
    sheets: sheets.length > 0 ? sheets : [createEmptySheet('Sheet1')],
    activeSheetIndex: 0,
    metadata,
    warnings,
    preservedParts,
    hadMacros: security.hasMacros,
    macroEntries: security.macroEntries,
    hadExternalRelationships: security.hasExternalRelationships,
    externalTargets: security.externalTargets,
  };

  // Run formula evaluation to populate calculatedValue and report unsupported functions
  const report = recalculateWorkbook(wb);
  if (report.unsupportedFunctions.length > 0) {
    wb.warnings.push({
      code: 'UNSUPPORTED_FUNCTION',
      severity: 'warning',
      feature: 'Unsupported formula functions',
      message: `Original formulas preserved verbatim; recalculation does not support: ${report.unsupportedFunctions.join(', ')}.`,
      count: report.unsupportedFunctions.length,
    });
  }

  return wb;
}

// ---------------------------------------------------------------------------
// Serializer (preserves formulas verbatim + strips macros + preserves aux parts)
// ---------------------------------------------------------------------------

function buildStylesXml(stylesList: XlsxCellStyle[]): string {
  const numFmts: Array<{ id: number; code: string }> = [];
  const numFmtMap = new Map<string, number>();
  const registerNumFmt = (kind: XlsxNumberFormatKind | undefined, custom?: string): number => {
    if (!kind || kind === 'general') return 0;
    if (kind === 'integer') return 1;
    if (kind === 'number') return 2;
    if (kind === 'percent') return 10;
    if (kind === 'text') return 49;
    if (kind === 'currency') {
      const code = custom || '$#,##0.00';
      if (numFmtMap.has(code)) return numFmtMap.get(code)!;
      const id = 164 + numFmts.length;
      numFmts.push({ id, code });
      numFmtMap.set(code, id);
      return id;
    }
    if (kind === 'date') {
      const code = custom || 'yyyy-mm-dd';
      if (numFmtMap.has(code)) return numFmtMap.get(code)!;
      const id = 164 + numFmts.length;
      numFmts.push({ id, code });
      numFmtMap.set(code, id);
      return id;
    }
    if (custom) {
      if (numFmtMap.has(custom)) return numFmtMap.get(custom)!;
      const id = 164 + numFmts.length;
      numFmts.push({ id, code: custom });
      numFmtMap.set(custom, id);
      return id;
    }
    return 0;
  };

  const fonts: string[] = ['<font><sz val="11"/><name val="Calibri"/></font>'];
  const fontMap = new Map<string, number>();
  const fills: string[] = [
    '<fill><patternFill patternType="none"/></fill>',
    '<fill><patternFill patternType="gray125"/></fill>',
  ];
  const fillMap = new Map<string, number>();
  const borders: string[] = ['<border><left/><right/><top/><bottom/><diagonal/></border>'];
  const borderMap = new Map<string, number>();
  const xfs: string[] = ['<xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>'];

  for (const st of stylesList) {
    const numFmtId = registerNumFmt(st.numberFormat, st.customNumberFormat);

    const fontSig = `${st.bold ? 1 : 0}|${st.italic ? 1 : 0}|${st.underline ? 1 : 0}|${st.fontSizePt ?? 11}|${st.fontFamily ?? 'Calibri'}|${st.fontColorHex ?? ''}`;
    let fontId = fontMap.get(fontSig);
    if (fontId === undefined) {
      fontId = fonts.length;
      fontMap.set(fontSig, fontId);
      fonts.push(
        `<font>${st.bold ? '<b/>' : ''}${st.italic ? '<i/>' : ''}${st.underline ? '<u/>' : ''}` +
          `<sz val="${st.fontSizePt ?? 11}"/>` +
          `${st.fontColorHex ? `<color rgb="FF${st.fontColorHex}"/>` : ''}` +
          `<name val="${escapeXml(st.fontFamily ?? 'Calibri')}"/></font>`
      );
    }

    let fillId = 0;
    if (st.fillColorHex) {
      const existing = fillMap.get(st.fillColorHex);
      if (existing !== undefined) {
        fillId = existing;
      } else {
        fillId = fills.length;
        fillMap.set(st.fillColorHex, fillId);
        fills.push(
          `<fill><patternFill patternType="solid"><fgColor rgb="FF${st.fillColorHex}"/><bgColor indexed="64"/></patternFill></fill>`
        );
      }
    }

    const bSig = `${st.borderLeft ?? ''}|${st.borderRight ?? ''}|${st.borderTop ?? ''}|${st.borderBottom ?? ''}|${st.borderColorHex ?? '94A3B8'}`;
    let borderId = borderMap.get(bSig);
    if (borderId === undefined) {
      if (!st.borderLeft && !st.borderRight && !st.borderTop && !st.borderBottom) {
        borderId = 0;
      } else {
        borderId = borders.length;
        borderMap.set(bSig, borderId);
        const col = st.borderColorHex ?? '94A3B8';
        const sideXml = (tag: string, s: XlsxBorderStyle | undefined) => {
          const out = mapBorderStyleOut(s);
          return out ? `<${tag} style="${out}"><color rgb="FF${col}"/></${tag}>` : `<${tag}/>`;
        };
        borders.push(
          `<border>${sideXml('left', st.borderLeft)}${sideXml('right', st.borderRight)}` +
            `${sideXml('top', st.borderTop)}${sideXml('bottom', st.borderBottom)}<diagonal/></border>`
        );
      }
    }

    const alignAttrs: string[] = [];
    if (st.horizontalAlign) alignAttrs.push(`horizontal="${st.horizontalAlign}"`);
    if (st.verticalAlign) alignAttrs.push(`vertical="${st.verticalAlign === 'middle' ? 'center' : st.verticalAlign}"`);
    if (st.wrapText) alignAttrs.push('wrapText="1"');
    const alignXml = alignAttrs.length > 0 ? `<alignment ${alignAttrs.join(' ')}/>` : '';

    xfs.push(
      `<xf numFmtId="${numFmtId}" fontId="${fontId}" fillId="${fillId}" borderId="${borderId}" ` +
        `applyNumberFormat="${numFmtId > 0 ? 1 : 0}" applyFont="${fontId > 0 ? 1 : 0}" ` +
        `applyFill="${fillId > 0 ? 1 : 0}" applyBorder="${borderId > 0 ? 1 : 0}" ` +
        `applyAlignment="${alignXml ? 1 : 0}">${alignXml}</xf>`
    );
  }

  const numFmtsXml =
    numFmts.length > 0
      ? `<numFmts count="${numFmts.length}">${numFmts
          .map((n) => `<numFmt numFmtId="${n.id}" formatCode="${escapeXml(n.code)}"/>`)
          .join('')}</numFmts>`
      : '';

  return (
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
    `<styleSheet xmlns="${NS_MAIN}">${numFmtsXml}` +
    `<fonts count="${fonts.length}">${fonts.join('')}</fonts>` +
    `<fills count="${fills.length}">${fills.join('')}</fills>` +
    `<borders count="${borders.length}">${borders.join('')}</borders>` +
    `<cellXfs count="${xfs.length}">${xfs.join('')}</cellXfs>` +
    `</styleSheet>`
  );
}

function buildChartXml(chart: XlsxChartDef): string {
  const quoteSheet = (s: string) => `'${s.replace(/'/g, "''")}'`;
  const catFormula = `${quoteSheet(chart.sheetName)}!$${colIndexToLetter(chart.categoriesRange.startCol)}$${chart.categoriesRange.startRow + 1}:$${colIndexToLetter(chart.categoriesRange.endCol)}$${chart.categoriesRange.endRow + 1}`;
  const serXml = chart.series
    .map((ser, idx) => {
      const valFormula = `${quoteSheet(chart.sheetName)}!$${colIndexToLetter(ser.valuesRange.startCol)}$${ser.valuesRange.startRow + 1}:$${colIndexToLetter(ser.valuesRange.endCol)}$${ser.valuesRange.endRow + 1}`;
      return (
        `<c:ser><c:idx val="${idx}"/><c:order val="${idx}"/>` +
        `<c:tx><c:v>${escapeXml(ser.name)}</c:v></c:tx>` +
        `<c:cat><c:strRef><c:f>${escapeXml(catFormula)}</c:f></c:strRef></c:cat>` +
        `<c:val><c:numRef><c:f>${escapeXml(valFormula)}</c:f></c:numRef></c:val></c:ser>`
      );
    })
    .join('');

  let plotXml = '';
  if (chart.type === 'bar' || chart.type === 'column') {
    plotXml = `<c:barChart><c:barDir val="${chart.type === 'bar' ? 'bar' : 'col'}"/><c:grouping val="clustered"/>${serXml}</c:barChart>`;
  } else if (chart.type === 'line') {
    plotXml = `<c:lineChart><c:grouping val="standard"/>${serXml}</c:lineChart>`;
  } else {
    plotXml = `<c:pieChart>${serXml}</c:pieChart>`;
  }

  return (
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
    `<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">` +
    `<c:chart><c:title><c:tx><c:rich><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>${escapeXml(chart.title)}</a:t></a:r></a:p></c:rich></c:tx></c:title>` +
    `<c:plotArea><c:layout/>${plotXml}</c:plotArea></c:chart></c:chartSpace>`
  );
}

export async function serializeXlsxBytes(wb: XlsxWorkbook): Promise<Uint8Array> {
  const entries = new Map<string, Uint8Array | string>();
  const cleanedPreserved = stripMacroParts(wb.preservedParts);

  const sharedStrings: string[] = [];
  const ssMap = new Map<string, number>();
  const internString = (str: string): number => {
    const hit = ssMap.get(str);
    if (hit !== undefined) return hit;
    const idx = sharedStrings.length;
    sharedStrings.push(str);
    ssMap.set(str, idx);
    return idx;
  };

  const stylesList: XlsxCellStyle[] = [];
  const styleMap = new Map<string, number>();
  const internStyle = (st: XlsxCellStyle | undefined): number => {
    if (!st || Object.keys(st).length === 0) return 0;
    const sig = JSON.stringify(st);
    const hit = styleMap.get(sig);
    if (hit !== undefined) return hit;
    const idx = stylesList.length + 1; // 0 is default xf
    stylesList.push(st);
    styleMap.set(sig, idx);
    return idx;
  };

  const contentTypeOverrides: string[] = [
    `<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>`,
    `<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>`,
    `<Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>`,
    `<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>`,
  ];

  const wbRelEntries: string[] = [];
  const sheetEntriesXml: string[] = [];
  let tableSeq = 1;
  let chartSeq = 1;
  let drawingSeq = 1;

  for (let si = 0; si < wb.sheets.length; si++) {
    const sheet = wb.sheets[si]!;
    const rId = `rId${si + 1}`;
    sheetEntriesXml.push(`<sheet name="${escapeXml(sheet.name)}" sheetId="${si + 1}" r:id="${rId}"/>`);
    wbRelEntries.push(
      `<Relationship Id="${rId}" Type="${NS_REL}/worksheet" Target="worksheets/sheet${si + 1}.xml"/>`
    );
    contentTypeOverrides.push(
      `<Override PartName="/xl/worksheets/sheet${si + 1}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>`
    );

    // Group sparse cells by row sorted ascending
    const byRow = new Map<number, Array<{ col: number; cell: XlsxCell }>>();
    for (const [k, cell] of sheet.cells.entries()) {
      const { row, col } = parseCellKey(k);
      let arr = byRow.get(row);
      if (!arr) {
        arr = [];
        byRow.set(row, arr);
      }
      arr.push({ col, cell });
    }
    const sortedRows = Array.from(byRow.keys()).sort((a, b) => a - b);

    const rowsXml = sortedRows
      .map((r) => {
        const items = byRow.get(r)!.sort((a, b) => a.col - b.col);
        const ht = sheet.rowHeights[r];
        const rowAttrs = ht ? `r="${r + 1}" ht="${(ht / 1.33).toFixed(1)}" customHeight="1"` : `r="${r + 1}"`;
        const cellsXml = items
          .map(({ col, cell }) => {
            const ref = cellCoordsToRef(r, col);
            const sIdx = internStyle(cell.style);
            const sAttr = sIdx > 0 ? ` s="${sIdx}"` : '';

            // Always preserve formulas verbatim in <f>, storing calculated value only as cached <v>
            if (cell.formula !== undefined) {
              const cached = cell.error ?? cell.calculatedValue ?? cell.value;
              if (cell.error) {
                return `<c r="${ref}"${sAttr} t="e"><f>${escapeXml(cell.formula)}</f><v>${escapeXml(cell.error)}</v></c>`;
              }
              if (typeof cached === 'number' && Number.isFinite(cached)) {
                return `<c r="${ref}"${sAttr}><f>${escapeXml(cell.formula)}</f><v>${cached}</v></c>`;
              }
              if (typeof cached === 'boolean') {
                return `<c r="${ref}"${sAttr} t="b"><f>${escapeXml(cell.formula)}</f><v>${cached ? 1 : 0}</v></c>`;
              }
              if (typeof cached === 'string') {
                return `<c r="${ref}"${sAttr} t="str"><f>${escapeXml(cell.formula)}</f><v>${escapeXml(cached)}</v></c>`;
              }
              return `<c r="${ref}"${sAttr}><f>${escapeXml(cell.formula)}</f></c>`;
            }

            if (cell.error) {
              return `<c r="${ref}"${sAttr} t="e"><v>${escapeXml(cell.error)}</v></c>`;
            }
            if (typeof cell.value === 'number' && Number.isFinite(cell.value)) {
              return `<c r="${ref}"${sAttr}><v>${cell.value}</v></c>`;
            }
            if (typeof cell.value === 'boolean') {
              return `<c r="${ref}"${sAttr} t="b"><v>${cell.value ? 1 : 0}</v></c>`;
            }
            if (typeof cell.value === 'string') {
              const ssIdx = internString(cell.value);
              return `<c r="${ref}"${sAttr} t="s"><v>${ssIdx}</v></c>`;
            }
            return sIdx > 0 ? `<c r="${ref}"${sAttr}/>` : '';
          })
          .filter(Boolean)
          .join('');
        return `<row ${rowAttrs}>${cellsXml}</row>`;
      })
      .join('');

    const colKeys = Object.keys(sheet.colWidths).map(Number).sort((a, b) => a - b);
    const colsXml =
      colKeys.length > 0
        ? `<cols>${colKeys
            .map((c) => {
              const wChars = Math.max(6, (sheet.colWidths[c]! - 8) / 7.2).toFixed(2);
              return `<col min="${c + 1}" max="${c + 1}" width="${wChars}" customWidth="1"/>`;
            })
            .join('')}</cols>`
        : '';

    let paneXml = '';
    if (sheet.freezeRows > 0 || sheet.freezeCols > 0) {
      const topLeft = cellCoordsToRef(sheet.freezeRows, sheet.freezeCols);
      paneXml = `<pane xSplit="${sheet.freezeCols}" ySplit="${sheet.freezeRows}" topLeftCell="${topLeft}" state="frozen"/>`;
    }

    const sheetViewsXml = `<sheetViews><sheetView workbookViewId="0"${si === wb.activeSheetIndex ? ' tabSelected="1"' : ''}>${paneXml}</sheetView></sheetViews>`;
    const afXml = sheet.autoFilter ? `<autoFilter ref="${rangeToRef(sheet.autoFilter.range)}"/>` : '';
    const mergeXml =
      sheet.mergedCells.length > 0
        ? `<mergeCells count="${sheet.mergedCells.length}">${sheet.mergedCells
            .map((m) => `<mergeCell ref="${rangeToRef(normalizeRange(m))}"/>`)
            .join('')}</mergeCells>`
        : '';

    // Sheet relationships (tables + drawing/charts)
    const sheetRels: string[] = [];
    const tablePartsXml: string[] = [];
    for (const tbl of sheet.tables) {
      const tNum = tableSeq++;
      const tRelId = `rIdTbl${tNum}`;
      const tPath = `xl/tables/table${tNum}.xml`;
      entries.set(
        tPath,
        `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
          `<table xmlns="${NS_MAIN}" id="${tNum}" name="${escapeXml(tbl.name)}" displayName="${escapeXml(tbl.name)}" ref="${rangeToRef(tbl.range)}" headerRowCount="${tbl.hasHeaderRow ? 1 : 0}">` +
          `<autoFilter ref="${rangeToRef(tbl.range)}"/></table>`
      );
      contentTypeOverrides.push(
        `<Override PartName="/${tPath}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml"/>`
      );
      sheetRels.push(
        `<Relationship Id="${tRelId}" Type="${NS_REL}/table" Target="../tables/table${tNum}.xml"/>`
      );
      tablePartsXml.push(`<tablePart r:id="${tRelId}"/>`);
    }

    let drawingTag = '';
    if (sheet.charts.length > 0) {
      const dNum = drawingSeq++;
      const dRelId = `rIdDrw${dNum}`;
      const dPath = `xl/drawings/drawing${dNum}.xml`;
      const dRels: string[] = [];
      const anchors: string[] = [];
      for (const ch of sheet.charts) {
        const cNum = chartSeq++;
        const cRelId = `rIdCh${cNum}`;
        const cPath = `xl/charts/chart${cNum}.xml`;
        entries.set(cPath, buildChartXml(ch));
        contentTypeOverrides.push(
          `<Override PartName="/${cPath}" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+xml"/>`
        );
        dRels.push(
          `<Relationship Id="${cRelId}" Type="${NS_REL}/chart" Target="../charts/chart${cNum}.xml"/>`
        );
        anchors.push(
          `<xdr:twoCellAnchor><xdr:from><xdr:col>0</xdr:col><xdr:colOff>0</xdr:col><xdr:row>0</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from>` +
            `<xdr:to><xdr:col>6</xdr:col><xdr:colOff>0</xdr:col><xdr:row>14</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to>` +
            `<xdr:graphicFrame><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart">` +
            `<c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="${cRelId}"/></a:graphicData></a:graphic></xdr:graphicFrame></xdr:twoCellAnchor>`
        );
      }
      entries.set(
        dPath,
        `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
          `<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="${NS_REL}">${anchors.join('')}</xdr:wsDr>`
      );
      entries.set(
        `xl/drawings/_rels/drawing${dNum}.xml.rels`,
        `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="${NS_PKG_REL}">${dRels.join('')}</Relationships>`
      );
      contentTypeOverrides.push(
        `<Override PartName="/${dPath}" ContentType="application/vnd.openxmlformats-officedocument.drawing+xml"/>`
      );
      sheetRels.push(
        `<Relationship Id="${dRelId}" Type="${NS_REL}/drawing" Target="../drawings/drawing${dNum}.xml"/>`
      );
      drawingTag = `<drawing r:id="${dRelId}"/>`;
    }

    const tblBlock =
      tablePartsXml.length > 0 ? `<tableParts count="${tablePartsXml.length}">${tablePartsXml.join('')}</tableParts>` : '';

    entries.set(
      `xl/worksheets/sheet${si + 1}.xml`,
      `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
        `<worksheet xmlns="${NS_MAIN}" xmlns:r="${NS_REL}">` +
        `${sheetViewsXml}${colsXml}<sheetData>${rowsXml}</sheetData>${afXml}${mergeXml}${drawingTag}${tblBlock}</worksheet>`
    );
    if (sheetRels.length > 0) {
      entries.set(
        `xl/worksheets/_rels/sheet${si + 1}.xml.rels`,
        `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="${NS_PKG_REL}">${sheetRels.join('')}</Relationships>`
      );
    }
  }

  // Styles & shared strings
  const stylesId = `rId${wb.sheets.length + 1}`;
  const ssId = `rId${wb.sheets.length + 2}`;
  wbRelEntries.push(
    `<Relationship Id="${stylesId}" Type="${NS_REL}/styles" Target="styles.xml"/>`,
    `<Relationship Id="${ssId}" Type="${NS_REL}/sharedStrings" Target="sharedStrings.xml"/>`
  );

  entries.set('xl/styles.xml', buildStylesXml(stylesList));
  entries.set(
    'xl/sharedStrings.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
      `<sst xmlns="${NS_MAIN}" count="${sharedStrings.length}" uniqueCount="${sharedStrings.length}">` +
      `${sharedStrings.map((s) => `<si><t xml:space="preserve">${escapeXml(s)}</t></si>`).join('')}</sst>`
  );
  entries.set(
    'xl/workbook.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
      `<workbook xmlns="${NS_MAIN}" xmlns:r="${NS_REL}"><sheets>${sheetEntriesXml.join('')}</sheets></workbook>`
  );
  entries.set(
    'xl/_rels/workbook.xml.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="${NS_PKG_REL}">${wbRelEntries.join('')}</Relationships>`
  );
  entries.set(
    '_rels/.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="${NS_PKG_REL}">` +
      `<Relationship Id="rId1" Type="${NS_REL}/officeDocument" Target="xl/workbook.xml"/>` +
      `<Relationship Id="rId2" Type="${NS_PKG_REL}/metadata/core-properties" Target="docProps/core.xml"/></Relationships>`
  );
  entries.set(
    'docProps/core.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
      `<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">` +
      `<dc:title>${escapeXml(wb.metadata.title || 'Workbook')}</dc:title>` +
      `<dc:creator>${escapeXml(wb.metadata.author || '')}</dc:creator>` +
      `<dc:subject>${escapeXml(wb.metadata.subject || '')}</dc:subject></cp:coreProperties>`
  );

  // Preserve untouched auxiliary parts byte-for-byte (never overwriting rebuilt parts)
  for (const [k, v] of cleanedPreserved.entries()) {
    if (!entries.has(k)) entries.set(k, v);
  }

  entries.set(
    '[Content_Types].xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>` +
      `<Types xmlns="${NS_CT}">` +
      `<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>` +
      `<Default Extension="xml" ContentType="application/xml"/>` +
      `${contentTypeOverrides.join('')}</Types>`
  );

  return writeOpcZip(entries, true);
}

// ---------------------------------------------------------------------------
// Fidelity Measurement
// ---------------------------------------------------------------------------

export interface XlsxFidelityReport {
  overallPct: number;
  valuesPct: number;
  formulasPct: number;
  structurePct: number;
  formattingPct: number;
  chartsPct: number;
  deltas: string[];
}

export function measureXlsxFidelity(orig: XlsxWorkbook, reparsed: XlsxWorkbook): XlsxFidelityReport {
  const deltas: string[] = [];

  // 1. Structure (sheets, merges, freeze panes)
  let structScore = 100;
  if (orig.sheets.length !== reparsed.sheets.length) {
    deltas.push(`Sheets: ${orig.sheets.length} → ${reparsed.sheets.length}`);
    structScore -= 40;
  }

  let totalVals = 0;
  let matchedVals = 0;
  let totalFormulas = 0;
  let matchedFormulas = 0;
  let totalStyled = 0;
  let matchedStyled = 0;
  let totalCharts = 0;
  let matchedCharts = 0;

  const limit = Math.min(orig.sheets.length, reparsed.sheets.length);
  for (let i = 0; i < limit; i++) {
    const a = orig.sheets[i]!;
    const b = reparsed.sheets[i]!;
    if (a.name !== b.name) {
      deltas.push(`Sheet name: "${a.name}" → "${b.name}"`);
      structScore -= 10;
    }
    if (a.mergedCells.length !== b.mergedCells.length) {
      deltas.push(`Merges on ${a.name}: ${a.mergedCells.length} → ${b.mergedCells.length}`);
      structScore -= 10;
    }
    if (a.freezeRows !== b.freezeRows || a.freezeCols !== b.freezeCols) {
      deltas.push(`Freeze panes on ${a.name}: (${a.freezeRows},${a.freezeCols}) → (${b.freezeRows},${b.freezeCols})`);
      structScore -= 10;
    }
    totalCharts += a.charts.length;
    matchedCharts += Math.min(a.charts.length, b.charts.length);
    if (a.charts.length !== b.charts.length) {
      deltas.push(`Charts on ${a.name}: ${a.charts.length} → ${b.charts.length}`);
    }

    for (const [k, ca] of a.cells.entries()) {
      const cb = b.cells.get(k);
      if (ca.formula !== undefined) {
        totalFormulas += 1;
        if (cb?.formula === ca.formula) matchedFormulas += 1;
        else deltas.push(`Formula changed at ${a.name}!${k}: ${ca.formula} → ${cb?.formula ?? '(missing)'}`);
      } else if (ca.value !== null && ca.value !== undefined) {
        totalVals += 1;
        if (cb?.value === ca.value) matchedVals += 1;
        else deltas.push(`Value changed at ${a.name}!${k}: ${String(ca.value)} → ${String(cb?.value)}`);
      }
      if (ca.style && (ca.style.bold || ca.style.italic || ca.style.fillColorHex || ca.style.numberFormat)) {
        totalStyled += 1;
        const ok =
          Boolean(cb?.style?.bold) === Boolean(ca.style.bold) &&
          Boolean(cb?.style?.italic) === Boolean(ca.style.italic) &&
          cb?.style?.fillColorHex === ca.style.fillColorHex &&
          (cb?.style?.numberFormat ?? 'general') === (ca.style.numberFormat ?? 'general');
        if (ok) matchedStyled += 1;
      }
    }
  }

  const pct = (m: number, t: number) => (t === 0 ? 100 : Math.round((m / t) * 1000) / 10);
  const valuesPct = pct(matchedVals, totalVals);
  const formulasPct = pct(matchedFormulas, totalFormulas);
  const structurePct = Math.max(0, structScore);
  const formattingPct = pct(matchedStyled, totalStyled);
  const chartsPct = pct(matchedCharts, totalCharts);
  const overallPct =
    Math.round((valuesPct * 0.25 + formulasPct * 0.3 + structurePct * 0.2 + formattingPct * 0.15 + chartsPct * 0.1) * 10) /
    10;

  return { overallPct, valuesPct, formulasPct, structurePct, formattingPct, chartsPct, deltas };
}

export { encodeUtf8 };
