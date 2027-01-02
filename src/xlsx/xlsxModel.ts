/**
 * Sparse, memory-efficient XLSX Workbook AST & operations (PC-014).
 *
 * Uses sparse `Map<string, XlsxCell>` keyed by `"R,C"` (0-based) per sheet so
 * large workbooks (10,000+ rows) only allocate populated cells while supporting
 * O(1) cell lookup, fast scrolling virtualization, and bounded undo/redo.
 *
 * Invariant: Formulas are ALWAYS preserved verbatim in `cell.formula` (never
 * silently overwritten with calculated values).
 */

export type XlsxHorizontalAlign = 'left' | 'center' | 'right' | 'general';
export type XlsxVerticalAlign = 'top' | 'middle' | 'bottom';
export type XlsxBorderStyle = 'none' | 'thin' | 'medium' | 'dashed';
export type XlsxNumberFormatKind =
  | 'general'
  | 'number'
  | 'integer'
  | 'currency'
  | 'percent'
  | 'date'
  | 'text'
  | 'custom';

export interface XlsxCellStyle {
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  fontSizePt?: number;
  fontFamily?: string;
  fontColorHex?: string; // 6-char uppercase RGB e.g. '181A1F'
  fillColorHex?: string; // 6-char uppercase RGB e.g. 'E8F0FE'
  horizontalAlign?: XlsxHorizontalAlign;
  verticalAlign?: XlsxVerticalAlign;
  wrapText?: boolean;
  numberFormat?: XlsxNumberFormatKind;
  customNumberFormat?: string; // raw Excel formatCode preserved when custom/parsed
  borderTop?: XlsxBorderStyle;
  borderRight?: XlsxBorderStyle;
  borderBottom?: XlsxBorderStyle;
  borderLeft?: XlsxBorderStyle;
  borderColorHex?: string;
}

export type XlsxErrorValue =
  | '#DIV/0!'
  | '#VALUE!'
  | '#REF!'
  | '#NAME?'
  | '#N/A'
  | '#NUM!'
  | '#CYCLE!'
  | '#UNSUPPORTED!';

export type XlsxScalarValue = string | number | boolean | null;

export interface XlsxCell {
  /** Raw typed value (when non-formula) OR cached result from Excel/recalc. */
  value: XlsxScalarValue;
  /** Formula string WITHOUT leading '=' (e.g. "SUM(B2:B10)"). Always preserved! */
  formula?: string;
  /** Computed value produced by formulaEngine (null if blank/uncomputed). */
  calculatedValue?: XlsxScalarValue;
  /** Explicitly flagged error when formula evaluation fails or uses unsupported fn. */
  error?: XlsxErrorValue;
  /** Optional explicit type hint from OOXML (`b`, `s`, `n`, `e`, `str`, `inlineStr`). */
  rawType?: 'n' | 's' | 'b' | 'e' | 'str';
  /** Formula warning (e.g., unsupported function names). */
  unsupportedFunctions?: string[];
  style?: XlsxCellStyle;
}

export interface XlsxRange {
  startRow: number; // 0-based inclusive
  startCol: number;
  endRow: number;
  endCol: number;
}

export interface XlsxTableDef {
  id: string;
  name: string;
  range: XlsxRange;
  hasHeaderRow: boolean;
  accentHex?: string;
  rawPartPath?: string;
}

export interface XlsxAutoFilter {
  range: XlsxRange;
  /** Map from 0-based absolute column index -> allowed lowercase values (empty/undefined = no filter). */
  columnFilters: Record<number, string[]>;
}

export type XlsxChartType = 'bar' | 'column' | 'line' | 'pie';

export interface XlsxChartDef {
  id: string;
  title: string;
  type: XlsxChartType;
  /** Source sheet name (defaults to owning sheet name). */
  sheetName: string;
  /** Category label range (e.g. A2:A6). */
  categoriesRange: XlsxRange;
  /** One or more numeric value series ranges. */
  series: Array<{
    name: string;
    valuesRange: XlsxRange;
    colorHex?: string;
  }>;
  /** Original OOXML chart part path if imported. */
  rawPartPath?: string;
}

export interface XlsxSheet {
  id: string;
  name: string;
  /** Sparse cell storage keyed by `"${row},${col}"`. */
  cells: Map<string, XlsxCell>;
  colWidths: Record<number, number>; // pixels (approx 7px per char width)
  rowHeights: Record<number, number>; // pixels
  mergedCells: XlsxRange[];
  freezeRows: number; // 0 = none
  freezeCols: number; // 0 = none
  autoFilter?: XlsxAutoFilter;
  tables: XlsxTableDef[];
  charts: XlsxChartDef[];
  tabColorHex?: string;
  /** Track max populated row/col lazily for virtualization bounds. */
  maxRow: number;
  maxCol: number;
}

export interface XlsxCompatibilityWarning {
  code:
    | 'UNSUPPORTED_FUNCTION'
    | 'MACRO_STRIPPED'
    | 'EXTERNAL_LINK'
    | 'PIVOT_TABLE'
    | 'SPARKLINE'
    | 'SLICER'
    | 'CONDITIONAL_FORMATTING'
    | 'DATA_VALIDATION'
    | 'COMMENT_NOTES'
    | 'DRAWING_PRESERVED'
    | 'CHART_SIMPLIFIED'
    | 'ARRAY_FORMULA'
    | 'COMPLEX_THEME';
  severity: 'info' | 'warning';
  feature: string;
  message: string;
  count?: number;
}

export interface XlsxMetadata {
  title: string;
  author: string;
  subject: string;
  createdAt?: string;
  modifiedAt?: string;
}

export interface XlsxWorkbook {
  sheets: XlsxSheet[];
  activeSheetIndex: number;
  metadata: XlsxMetadata;
  warnings: XlsxCompatibilityWarning[];
  /** Auxiliary OOXML parts (themes, pivot tables, comments, customXml, drawings) kept byte-for-byte on save. */
  preservedParts: Map<string, Uint8Array>;
  /** Security report captured on open. */
  hadMacros?: boolean;
  macroEntries?: string[];
  hadExternalRelationships?: boolean;
  externalTargets?: string[];
}

export const XLSX_DEFAULT_COL_WIDTH = 104;
export const XLSX_DEFAULT_ROW_HEIGHT = 28;
export const XLSX_MAX_GRID_ROWS = 100_000;
export const XLSX_MAX_GRID_COLS = 16_384; // Excel XFD
export const XLSX_FONT_FAMILIES = [
  'Inter',
  'Calibri',
  'Arial',
  'Georgia',
  'Times New Roman',
  'JetBrains Mono',
  'Courier New',
] as const;

export const XLSX_NUMBER_FORMAT_LABELS: Record<XlsxNumberFormatKind, string> = {
  general: 'General',
  number: 'Number (0.00)',
  integer: 'Integer (0)',
  currency: 'Currency ($0.00)',
  percent: 'Percent (0.0%)',
  date: 'Date (YYYY-MM-DD)',
  text: 'Text',
  custom: 'Custom',
};

let seqCounter = 1;
export function nextXlsxId(prefix = 'x'): string {
  seqCounter += 1;
  return `${prefix}-${Date.now().toString(36)}-${seqCounter.toString(36)}`;
}

export function cellKey(row: number, col: number): string {
  return `${row},${col}`;
}

export function parseCellKey(key: string): { row: number; col: number } {
  const comma = key.indexOf(',');
  return {
    row: Number(key.slice(0, comma)),
    col: Number(key.slice(comma + 1)),
  };
}

/** Convert 0-based column index -> Excel column letters (`0 -> A`, `25 -> Z`, `26 -> AA`). */
export function colIndexToLetter(col: number): string {
  let n = Math.floor(col) + 1;
  if (n <= 0) return 'A';
  let out = '';
  while (n > 0) {
    const rem = (n - 1) % 26;
    out = String.fromCharCode(65 + rem) + out;
    n = Math.floor((n - 1) / 26);
  }
  return out;
}

/** Convert Excel column letters -> 0-based index (`A -> 0`, `AA -> 26`), or -1 if invalid. */
export function colLetterToIndex(letters: string): number {
  const clean = letters.trim().toUpperCase();
  if (!/^[A-Z]+$/.test(clean)) return -1;
  let total = 0;
  for (let i = 0; i < clean.length; i++) {
    total = total * 26 + (clean.charCodeAt(i) - 64);
  }
  return total - 1;
}

export function cellCoordsToRef(row: number, col: number): string {
  return `${colIndexToLetter(col)}${row + 1}`;
}

export function parseCellRef(ref: string): { row: number; col: number; absRow: boolean; absCol: boolean } | null {
  const m = /^(\$?)([A-Za-z]+)(\$?)(\d+)$/.exec(ref.trim());
  if (!m) return null;
  const col = colLetterToIndex(m[2]!);
  const row = Number(m[4]) - 1;
  if (col < 0 || row < 0 || !Number.isFinite(row) || col >= XLSX_MAX_GRID_COLS || row >= XLSX_MAX_GRID_ROWS) {
    return null;
  }
  return { row, col, absCol: m[1] === '$', absRow: m[3] === '$' };
}

export function rangeToRef(r: XlsxRange): string {
  const sr = Math.min(r.startRow, r.endRow);
  const er = Math.max(r.startRow, r.endRow);
  const sc = Math.min(r.startCol, r.endCol);
  const ec = Math.max(r.startCol, r.endCol);
  return `${cellCoordsToRef(sr, sc)}:${cellCoordsToRef(er, ec)}`;
}

export function parseRangeRef(ref: string): XlsxRange | null {
  const trimmed = ref.trim();
  const colon = trimmed.indexOf(':');
  if (colon < 0) {
    const single = parseCellRef(trimmed);
    if (!single) return null;
    return { startRow: single.row, startCol: single.col, endRow: single.row, endCol: single.col };
  }
  const a = parseCellRef(trimmed.slice(0, colon));
  const b = parseCellRef(trimmed.slice(colon + 1));
  if (!a || !b) return null;
  return {
    startRow: Math.min(a.row, b.row),
    startCol: Math.min(a.col, b.col),
    endRow: Math.max(a.row, b.row),
    endCol: Math.max(a.col, b.col),
  };
}

export function normalizeRange(r: XlsxRange): XlsxRange {
  return {
    startRow: Math.max(0, Math.min(r.startRow, r.endRow)),
    startCol: Math.max(0, Math.min(r.startCol, r.endCol)),
    endRow: Math.max(0, Math.max(r.startRow, r.endRow)),
    endCol: Math.max(0, Math.max(r.startCol, r.endCol)),
  };
}

export function isCellInRange(row: number, col: number, range: XlsxRange): boolean {
  const nr = normalizeRange(range);
  return row >= nr.startRow && row <= nr.endRow && col >= nr.startCol && col <= nr.endCol;
}

export function findMergeCoveringCell(sheet: XlsxSheet, row: number, col: number): XlsxRange | null {
  for (const m of sheet.mergedCells) {
    if (isCellInRange(row, col, m)) return m;
  }
  return null;
}

export function getCell(sheet: XlsxSheet, row: number, col: number): XlsxCell | undefined {
  return sheet.cells.get(cellKey(row, col));
}

export function setCellValueDirect(sheet: XlsxSheet, row: number, col: number, cell: XlsxCell | undefined): void {
  const key = cellKey(row, col);
  if (
    !cell ||
    (cell.value === null &&
      cell.formula === undefined &&
      cell.error === undefined &&
      (!cell.style || Object.keys(cell.style).length === 0))
  ) {
    sheet.cells.delete(key);
    return;
  }
  sheet.cells.set(key, cell);
  if (row > sheet.maxRow) sheet.maxRow = row;
  if (col > sheet.maxCol) sheet.maxCol = col;
}

/** Return the effective display scalar (formula result if formula, else raw value). */
export function getCellDisplayScalar(cell: XlsxCell | undefined): XlsxScalarValue {
  if (!cell) return null;
  if (cell.formula !== undefined) {
    return cell.calculatedValue !== undefined ? cell.calculatedValue : cell.value;
  }
  return cell.value;
}

/** Excel serial date (1900 epoch with Lotus 1-2-3 leap bug) -> ISO YYYY-MM-DD. */
export function excelSerialToDateString(serial: number): string {
  if (!Number.isFinite(serial)) return String(serial);
  const adjusted = serial >= 60 ? serial - 1 : serial;
  const epochMs = Date.UTC(1899, 11, 31) + Math.round(adjusted * 86_400_000);
  const d = new Date(epochMs);
  if (Number.isNaN(d.getTime())) return String(serial);
  const y = d.getUTCFullYear();
  const m = String(d.getUTCMonth() + 1).padStart(2, '0');
  const day = String(d.getUTCDate()).padStart(2, '0');
  return `${y}-${m}-${day}`;
}

/** Format a cell value for grid/PDF/CSV display honoring its number format. */
export function formatCellDisplay(cell: XlsxCell | undefined): string {
  if (!cell) return '';
  if (cell.error) return cell.error;
  const val = getCellDisplayScalar(cell);
  if (val === null || val === undefined) return '';
  if (typeof val === 'boolean') return val ? 'TRUE' : 'FALSE';
  if (typeof val === 'string') return val;
  if (!Number.isFinite(val)) return '#NUM!';

  const fmt = cell.style?.numberFormat ?? 'general';
  if (fmt === 'integer') {
    return Math.round(val).toLocaleString('en-US');
  }
  if (fmt === 'number') {
    return val.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
  }
  if (fmt === 'currency') {
    return val.toLocaleString('en-US', {
      style: 'currency',
      currency: 'USD',
      minimumFractionDigits: 2,
      maximumFractionDigits: 2,
    });
  }
  if (fmt === 'percent') {
    return `${(val * 100).toLocaleString('en-US', { minimumFractionDigits: 1, maximumFractionDigits: 1 })}%`;
  }
  if (fmt === 'date') {
    return excelSerialToDateString(val);
  }
  if (fmt === 'text') {
    return String(val);
  }
  // General: preserve clean numeric precision without floating noise like 0.30000000000000004
  const rounded = Math.abs(val) < 1e12 ? Number(val.toPrecision(12)) : val;
  return String(rounded);
}

/** Parse user-typed input from cell editor / formula bar into a typed XlsxCell preserving style. */
export function parseUserCellInput(raw: string, existingStyle?: XlsxCellStyle): XlsxCell {
  const style = existingStyle ? { ...existingStyle } : undefined;
  const trimmed = raw.trim();

  if (raw === '') {
    return { value: null, ...(style ? { style } : {}) };
  }
  if (raw.startsWith('=') && raw.length > 1) {
    return {
      value: null,
      formula: raw.slice(1).trim(),
      ...(style ? { style } : {}),
    };
  }
  if (style?.numberFormat === 'text') {
    return { value: raw, rawType: 's', ...(style ? { style } : {}) };
  }
  if (trimmed.toUpperCase() === 'TRUE' || trimmed.toUpperCase() === 'FALSE') {
    return { value: trimmed.toUpperCase() === 'TRUE', rawType: 'b', ...(style ? { style } : {}) };
  }
  // Numeric literal with optional currency/comma/percent sugar
  if (/^-?\$?\d{1,3}(,\d{3})*(\.\d+)?$/.test(trimmed) || /^-?\d+(\.\d+)?([eE][+-]?\d+)?$/.test(trimmed)) {
    const cleaned = trimmed.replace(/[$,]/g, '');
    const n = Number(cleaned);
    if (Number.isFinite(n)) {
      const nextStyle = trimmed.startsWith('$')
        ? { ...style, numberFormat: style?.numberFormat && style.numberFormat !== 'general' ? style.numberFormat : ('currency' as const) }
        : style;
      return { value: n, rawType: 'n', ...(nextStyle ? { style: nextStyle } : {}) };
    }
  }
  if (/^-?\d+(\.\d+)?%$/.test(trimmed)) {
    const n = Number(trimmed.slice(0, -1)) / 100;
    if (Number.isFinite(n)) {
      const nextStyle = {
        ...style,
        numberFormat: style?.numberFormat && style.numberFormat !== 'general' ? style.numberFormat : ('percent' as const),
      };
      return { value: n, rawType: 'n', style: nextStyle };
    }
  }
  return { value: raw, rawType: 's', ...(style ? { style } : {}) };
}

export function getRawEditorValue(cell: XlsxCell | undefined): string {
  if (!cell) return '';
  if (cell.formula !== undefined) return `=${cell.formula}`;
  if (cell.value === null || cell.value === undefined) return '';
  if (typeof cell.value === 'boolean') return cell.value ? 'TRUE' : 'FALSE';
  return String(cell.value);
}

export function cloneXlsxSheet(sheet: XlsxSheet): XlsxSheet {
  const cells = new Map<string, XlsxCell>();
  for (const [k, v] of sheet.cells.entries()) {
    cells.set(k, {
      ...v,
      ...(v.style ? { style: { ...v.style } } : {}),
      ...(v.unsupportedFunctions ? { unsupportedFunctions: [...v.unsupportedFunctions] } : {}),
    });
  }
  return {
    ...sheet,
    cells,
    colWidths: { ...sheet.colWidths },
    rowHeights: { ...sheet.rowHeights },
    mergedCells: sheet.mergedCells.map((m) => ({ ...m })),
    autoFilter: sheet.autoFilter
      ? {
          range: { ...sheet.autoFilter.range },
          columnFilters: Object.fromEntries(
            Object.entries(sheet.autoFilter.columnFilters).map(([k, arr]) => [k, [...arr]])
          ),
        }
      : undefined,
    tables: sheet.tables.map((t) => ({ ...t, range: { ...t.range } })),
    charts: sheet.charts.map((c) => ({
      ...c,
      categoriesRange: { ...c.categoriesRange },
      series: c.series.map((s) => ({ ...s, valuesRange: { ...s.valuesRange } })),
    })),
  };
}

export function cloneXlsxWorkbook(wb: XlsxWorkbook): XlsxWorkbook {
  return {
    sheets: wb.sheets.map(cloneXlsxSheet),
    activeSheetIndex: Math.max(0, Math.min(wb.sheets.length - 1, wb.activeSheetIndex)),
    metadata: { ...wb.metadata },
    warnings: wb.warnings.map((w) => ({ ...w })),
    preservedParts: new Map(wb.preservedParts),
    hadMacros: wb.hadMacros,
    macroEntries: wb.macroEntries ? [...wb.macroEntries] : undefined,
    hadExternalRelationships: wb.hadExternalRelationships,
    externalTargets: wb.externalTargets ? [...wb.externalTargets] : undefined,
  };
}

export function createEmptySheet(name: string): XlsxSheet {
  return {
    id: nextXlsxId('sh'),
    name,
    cells: new Map(),
    colWidths: {},
    rowHeights: {},
    mergedCells: [],
    freezeRows: 0,
    freezeCols: 0,
    tables: [],
    charts: [],
    maxRow: 0,
    maxCol: 0,
  };
}

export function sanitizeSheetName(raw: string, existingNames: string[]): string {
  const cleaned = raw.replace(/[\\/?*[\]:]/g, ' ').trim().slice(0, 31) || 'Sheet';
  const taken = new Set(existingNames.map((n) => n.toLowerCase()));
  if (!taken.has(cleaned.toLowerCase())) return cleaned;
  for (let i = 2; i < 1000; i++) {
    const suffix = ` ${i}`;
    const candidate = `${cleaned.slice(0, 31 - suffix.length)}${suffix}`;
    if (!taken.has(candidate.toLowerCase())) return candidate;
  }
  return `Sheet_${Date.now().toString(36).slice(-4)}`;
}

// ---------------------------------------------------------------------------
// Sheet / Row / Column / Range / Merge / Sort / Filter Mutations
// ---------------------------------------------------------------------------

export function updateCellInWorkbook(
  wb: XlsxWorkbook,
  sheetIdx: number,
  row: number,
  col: number,
  rawInput: string
): XlsxWorkbook {
  const next = cloneXlsxWorkbook(wb);
  const sheet = next.sheets[sheetIdx];
  if (!sheet) return next;
  const existing = getCell(sheet, row, col);
  const updated = parseUserCellInput(rawInput, existing?.style);
  setCellValueDirect(sheet, row, col, updated);
  return next;
}

export function applyStyleToRange(
  wb: XlsxWorkbook,
  sheetIdx: number,
  range: XlsxRange,
  patch: Partial<XlsxCellStyle>
): XlsxWorkbook {
  const next = cloneXlsxWorkbook(wb);
  const sheet = next.sheets[sheetIdx];
  if (!sheet) return next;
  const nr = normalizeRange(range);
  // Cap bulk styling to avoid hanging browser on huge full-sheet selections
  const cellCount = (nr.endRow - nr.startRow + 1) * (nr.endCol - nr.startCol + 1);
  if (cellCount > 25_000) return next;

  for (let r = nr.startRow; r <= nr.endRow; r++) {
    for (let c = nr.startCol; c <= nr.endCol; c++) {
      const existing = getCell(sheet, r, c);
      const nextStyle: XlsxCellStyle = { ...(existing?.style ?? {}), ...patch };
      // Clean undefined keys so sparse empty cells stay compact
      for (const k of Object.keys(nextStyle) as Array<keyof XlsxCellStyle>) {
        if (nextStyle[k] === undefined) delete nextStyle[k];
      }
      setCellValueDirect(sheet, r, c, {
        value: existing?.value ?? null,
        ...(existing?.formula !== undefined ? { formula: existing.formula } : {}),
        ...(existing?.calculatedValue !== undefined ? { calculatedValue: existing.calculatedValue } : {}),
        ...(existing?.error !== undefined ? { error: existing.error } : {}),
        ...(existing?.rawType !== undefined ? { rawType: existing.rawType } : {}),
        ...(existing?.unsupportedFunctions ? { unsupportedFunctions: [...existing.unsupportedFunctions] } : {}),
        style: nextStyle,
      });
    }
  }
  return next;
}

export function toggleMergeRange(wb: XlsxWorkbook, sheetIdx: number, range: XlsxRange): XlsxWorkbook {
  const nr = normalizeRange(range);
  if (nr.startRow === nr.endRow && nr.startCol === nr.endCol) return wb;
  const next = cloneXlsxWorkbook(wb);
  const sheet = next.sheets[sheetIdx];
  if (!sheet) return next;

  const overlaps = sheet.mergedCells.filter(
    (m) =>
      !(m.endRow < nr.startRow || m.startRow > nr.endRow || m.endCol < nr.startCol || m.startCol > nr.endCol)
  );
  if (overlaps.length > 0) {
    sheet.mergedCells = sheet.mergedCells.filter((m) => !overlaps.includes(m));
  } else {
    sheet.mergedCells.push(nr);
  }
  return next;
}

export function insertRowAt(wb: XlsxWorkbook, sheetIdx: number, atRow: number): XlsxWorkbook {
  const next = cloneXlsxWorkbook(wb);
  const sheet = next.sheets[sheetIdx];
  if (!sheet) return next;

  const moved = new Map<string, XlsxCell>();
  let maxRow = 0;
  for (const [k, cell] of sheet.cells.entries()) {
    const { row, col } = parseCellKey(k);
    const nr = row >= atRow ? row + 1 : row;
    moved.set(cellKey(nr, col), cell);
    if (nr > maxRow) maxRow = nr;
  }
  sheet.cells = moved;
  sheet.maxRow = maxRow;
  sheet.mergedCells = sheet.mergedCells.map((m) => ({
    startRow: m.startRow >= atRow ? m.startRow + 1 : m.startRow,
    endRow: m.endRow >= atRow ? m.endRow + 1 : m.endRow,
    startCol: m.startCol,
    endCol: m.endCol,
  }));
  const newHeights: Record<number, number> = {};
  for (const [rk, h] of Object.entries(sheet.rowHeights)) {
    const r = Number(rk);
    newHeights[r >= atRow ? r + 1 : r] = h;
  }
  sheet.rowHeights = newHeights;
  return next;
}

export function deleteRowAt(wb: XlsxWorkbook, sheetIdx: number, atRow: number): XlsxWorkbook {
  const next = cloneXlsxWorkbook(wb);
  const sheet = next.sheets[sheetIdx];
  if (!sheet) return next;

  const moved = new Map<string, XlsxCell>();
  let maxRow = 0;
  for (const [k, cell] of sheet.cells.entries()) {
    const { row, col } = parseCellKey(k);
    if (row === atRow) continue;
    const nr = row > atRow ? row - 1 : row;
    moved.set(cellKey(nr, col), cell);
    if (nr > maxRow) maxRow = nr;
  }
  sheet.cells = moved;
  sheet.maxRow = maxRow;
  sheet.mergedCells = sheet.mergedCells
    .filter((m) => !(m.startRow === atRow && m.endRow === atRow))
    .map((m) => ({
      startRow: m.startRow > atRow ? m.startRow - 1 : m.startRow,
      endRow: m.endRow >= atRow ? Math.max(m.startRow, m.endRow - 1) : m.endRow,
      startCol: m.startCol,
      endCol: m.endCol,
    }));
  return next;
}

export function insertColAt(wb: XlsxWorkbook, sheetIdx: number, atCol: number): XlsxWorkbook {
  const next = cloneXlsxWorkbook(wb);
  const sheet = next.sheets[sheetIdx];
  if (!sheet) return next;

  const moved = new Map<string, XlsxCell>();
  let maxCol = 0;
  for (const [k, cell] of sheet.cells.entries()) {
    const { row, col } = parseCellKey(k);
    const nc = col >= atCol ? col + 1 : col;
    moved.set(cellKey(row, nc), cell);
    if (nc > maxCol) maxCol = nc;
  }
  sheet.cells = moved;
  sheet.maxCol = maxCol;
  sheet.mergedCells = sheet.mergedCells.map((m) => ({
    startRow: m.startRow,
    endRow: m.endRow,
    startCol: m.startCol >= atCol ? m.startCol + 1 : m.startCol,
    endCol: m.endCol >= atCol ? m.endCol + 1 : m.endCol,
  }));
  const newWidths: Record<number, number> = {};
  for (const [ck, w] of Object.entries(sheet.colWidths)) {
    const c = Number(ck);
    newWidths[c >= atCol ? c + 1 : c] = w;
  }
  sheet.colWidths = newWidths;
  return next;
}

export function deleteColAt(wb: XlsxWorkbook, sheetIdx: number, atCol: number): XlsxWorkbook {
  const next = cloneXlsxWorkbook(wb);
  const sheet = next.sheets[sheetIdx];
  if (!sheet) return next;

  const moved = new Map<string, XlsxCell>();
  let maxCol = 0;
  for (const [k, cell] of sheet.cells.entries()) {
    const { row, col } = parseCellKey(k);
    if (col === atCol) continue;
    const nc = col > atCol ? col - 1 : col;
    moved.set(cellKey(row, nc), cell);
    if (nc > maxCol) maxCol = nc;
  }
  sheet.cells = moved;
  sheet.maxCol = maxCol;
  sheet.mergedCells = sheet.mergedCells
    .filter((m) => !(m.startCol === atCol && m.endCol === atCol))
    .map((m) => ({
      startRow: m.startRow,
      endRow: m.endRow,
      startCol: m.startCol > atCol ? m.startCol - 1 : m.startCol,
      endCol: m.endCol >= atCol ? Math.max(m.startCol, m.endCol - 1) : m.endCol,
    }));
  return next;
}

export function sortSheetRange(
  wb: XlsxWorkbook,
  sheetIdx: number,
  range: XlsxRange,
  sortCol: number,
  direction: 'asc' | 'desc',
  hasHeader: boolean
): XlsxWorkbook {
  const next = cloneXlsxWorkbook(wb);
  const sheet = next.sheets[sheetIdx];
  if (!sheet) return next;
  const nr = normalizeRange(range);
  const dataStart = hasHeader ? nr.startRow + 1 : nr.startRow;
  if (dataStart >= nr.endRow) return next;

  const rows: Array<{ origRow: number; keyVal: XlsxScalarValue; cells: Map<number, XlsxCell> }> = [];
  for (let r = dataStart; r <= nr.endRow; r++) {
    const rowCells = new Map<number, XlsxCell>();
    for (let c = nr.startCol; c <= nr.endCol; c++) {
      const cell = getCell(sheet, r, c);
      if (cell) rowCells.set(c, cell);
    }
    rows.push({
      origRow: r,
      keyVal: getCellDisplayScalar(rowCells.get(sortCol)),
      cells: rowCells,
    });
  }

  const mul = direction === 'asc' ? 1 : -1;
  rows.sort((a, b) => {
    const av = a.keyVal;
    const bv = b.keyVal;
    if (av === null && bv === null) return 0;
    if (av === null) return 1;
    if (bv === null) return -1;
    if (typeof av === 'number' && typeof bv === 'number') return (av - bv) * mul;
    return String(av).localeCompare(String(bv), undefined, { numeric: true, sensitivity: 'base' }) * mul;
  });

  // Clear old cells in sorted data slice and write back in sorted order
  for (let r = dataStart; r <= nr.endRow; r++) {
    for (let c = nr.startCol; c <= nr.endCol; c++) {
      sheet.cells.delete(cellKey(r, c));
    }
  }
  rows.forEach((entry, idx) => {
    const destRow = dataStart + idx;
    for (const [c, cell] of entry.cells.entries()) {
      sheet.cells.set(cellKey(destRow, c), cell);
    }
  });
  return next;
}

export function getVisibleRowIndices(sheet: XlsxSheet, totalDisplayRows: number): number[] {
  const af = sheet.autoFilter;
  if (!af || Object.keys(af.columnFilters).length === 0) {
    const arr = new Array<number>(totalDisplayRows);
    for (let i = 0; i < totalDisplayRows; i++) arr[i] = i;
    return arr;
  }
  const activeCols = Object.entries(af.columnFilters)
    .map(([colStr, vals]) => [Number(colStr), new Set(vals.map((v) => v.toLowerCase()))] as const)
    .filter(([, s]) => s.size > 0);
  if (activeCols.length === 0) {
    const arr = new Array<number>(totalDisplayRows);
    for (let i = 0; i < totalDisplayRows; i++) arr[i] = i;
    return arr;
  }

  const nr = normalizeRange(af.range);
  const visible: number[] = [];
  for (let r = 0; r < totalDisplayRows; r++) {
    // Rows outside filter body (including header row) remain visible
    if (r <= nr.startRow || r > nr.endRow) {
      visible.push(r);
      continue;
    }
    let keep = true;
    for (const [col, allowed] of activeCols) {
      const disp = formatCellDisplay(getCell(sheet, r, col)).toLowerCase();
      if (!allowed.has(disp)) {
        keep = false;
        break;
      }
    }
    if (keep) visible.push(r);
  }
  return visible;
}

export function collectColumnUniqueValues(sheet: XlsxSheet, range: XlsxRange, col: number, limit = 100): string[] {
  const nr = normalizeRange(range);
  const vals = new Set<string>();
  for (let r = nr.startRow + 1; r <= nr.endRow; r++) {
    vals.add(formatCellDisplay(getCell(sheet, r, col)));
    if (vals.size >= limit) break;
  }
  return Array.from(vals).sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
}

export function addSheet(wb: XlsxWorkbook, name?: string): XlsxWorkbook {
  const next = cloneXlsxWorkbook(wb);
  const uniqueName = sanitizeSheetName(name ?? `Sheet${next.sheets.length + 1}`, next.sheets.map((s) => s.name));
  next.sheets.push(createEmptySheet(uniqueName));
  next.activeSheetIndex = next.sheets.length - 1;
  return next;
}

export function renameSheet(wb: XlsxWorkbook, sheetIdx: number, newName: string): XlsxWorkbook {
  const next = cloneXlsxWorkbook(wb);
  const sheet = next.sheets[sheetIdx];
  if (!sheet) return next;
  const oldName = sheet.name;
  const others = next.sheets.filter((_, i) => i !== sheetIdx).map((s) => s.name);
  const clean = sanitizeSheetName(newName, others);
  sheet.name = clean;
  // Update simple cross-sheet chart refs cleanly
  for (const s of next.sheets) {
    for (const ch of s.charts) {
      if (ch.sheetName === oldName) ch.sheetName = clean;
    }
  }
  return next;
}

export function deleteSheet(wb: XlsxWorkbook, sheetIdx: number): XlsxWorkbook {
  if (wb.sheets.length <= 1) return wb;
  const next = cloneXlsxWorkbook(wb);
  next.sheets.splice(sheetIdx, 1);
  next.activeSheetIndex = Math.max(0, Math.min(next.sheets.length - 1, next.activeSheetIndex));
  return next;
}

export function duplicateSheet(wb: XlsxWorkbook, sheetIdx: number): XlsxWorkbook {
  const source = wb.sheets[sheetIdx];
  if (!source) return wb;
  const next = cloneXlsxWorkbook(wb);
  const copy = cloneXlsxSheet(source);
  copy.id = nextXlsxId('sh');
  copy.name = sanitizeSheetName(`${source.name} copy`, next.sheets.map((s) => s.name));
  next.sheets.splice(sheetIdx + 1, 0, copy);
  next.activeSheetIndex = sheetIdx + 1;
  return next;
}

// ---------------------------------------------------------------------------
// Find & Replace
// ---------------------------------------------------------------------------

export interface XlsxFindOptions {
  caseSensitive?: boolean;
  includeFormulas?: boolean;
  allSheets?: boolean;
}

export interface XlsxFindMatch {
  sheetIndex: number;
  row: number;
  col: number;
}

export function findCellsInWorkbook(
  wb: XlsxWorkbook,
  query: string,
  options: XlsxFindOptions = {}
): XlsxFindMatch[] {
  if (!query) return [];
  const needle = options.caseSensitive ? query : query.toLowerCase();
  const matches: XlsxFindMatch[] = [];
  const sheetIndices = options.allSheets ? wb.sheets.map((_, i) => i) : [wb.activeSheetIndex];

  for (const si of sheetIndices) {
    const sheet = wb.sheets[si];
    if (!sheet) continue;
    for (const [k, cell] of sheet.cells.entries()) {
      const target =
        options.includeFormulas && cell.formula !== undefined
          ? `=${cell.formula}`
          : formatCellDisplay(cell);
      const hay = options.caseSensitive ? target : target.toLowerCase();
      if (hay.includes(needle)) {
        const { row, col } = parseCellKey(k);
        matches.push({ sheetIndex: si, row, col });
        if (matches.length >= 2_000) return matches;
      }
    }
  }
  matches.sort((a, b) => a.sheetIndex - b.sheetIndex || a.row - b.row || a.col - b.col);
  return matches;
}

export function replaceCellsInWorkbook(
  wb: XlsxWorkbook,
  query: string,
  replacement: string,
  options: XlsxFindOptions & { replaceAll?: boolean } = {}
): { workbook: XlsxWorkbook; replacements: number } {
  if (!query) return { workbook: wb, replacements: 0 };
  const matches = findCellsInWorkbook(wb, query, options);
  if (matches.length === 0) return { workbook: wb, replacements: 0 };
  const next = cloneXlsxWorkbook(wb);
  const esc = query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(esc, options.caseSensitive ? 'g' : 'gi');
  let replacements = 0;

  for (const m of matches) {
    const sheet = next.sheets[m.sheetIndex];
    const cell = sheet ? getCell(sheet, m.row, m.col) : undefined;
    if (!sheet || !cell) continue;
    if (cell.formula !== undefined && !options.includeFormulas) continue;
    if (cell.formula !== undefined) {
      const raw = `=${cell.formula}`;
      const updated = raw.replace(re, () => {
        replacements += 1;
        return replacement;
      });
      setCellValueDirect(sheet, m.row, m.col, parseUserCellInput(updated, cell.style));
    } else if (typeof cell.value === 'string') {
      const updated = cell.value.replace(re, () => {
        replacements += 1;
        return replacement;
      });
      setCellValueDirect(sheet, m.row, m.col, parseUserCellInput(updated, cell.style));
    } else if (cell.value !== null) {
      const updated = String(cell.value).replace(re, () => {
        replacements += 1;
        return replacement;
      });
      setCellValueDirect(sheet, m.row, m.col, parseUserCellInput(updated, cell.style));
    }
    if (!options.replaceAll && replacements > 0) break;
  }
  return { workbook: next, replacements };
}

// ---------------------------------------------------------------------------
// CSV Import / Export (RFC 4180 compliant)
// ---------------------------------------------------------------------------

export function parseCsvRows(csvText: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = '';
  let inQuotes = false;

  for (let i = 0; i < csvText.length; i++) {
    const ch = csvText[i]!;
    if (inQuotes) {
      if (ch === '"') {
        if (csvText[i + 1] === '"') {
          field += '"';
          i += 1;
        } else {
          inQuotes = false;
        }
      } else {
        field += ch;
      }
    } else {
      if (ch === '"') {
        inQuotes = true;
      } else if (ch === ',') {
        row.push(field);
        field = '';
      } else if (ch === '\r') {
        if (csvText[i + 1] === '\n') i += 1;
        row.push(field);
        rows.push(row);
        row = [];
        field = '';
      } else if (ch === '\n') {
        row.push(field);
        rows.push(row);
        row = [];
        field = '';
      } else {
        field += ch;
      }
    }
  }
  if (field.length > 0 || row.length > 0) {
    row.push(field);
    rows.push(row);
  }
  return rows;
}

export function importCsvIntoSheet(csvText: string, sheetName = 'Imported'): XlsxSheet {
  const sheet = createEmptySheet(sheetName);
  const rows = parseCsvRows(csvText);
  rows.forEach((cols, r) => {
    cols.forEach((val, c) => {
      if (val !== '') {
        setCellValueDirect(sheet, r, c, parseUserCellInput(val));
      }
    });
  });
  return sheet;
}

export function exportSheetToCsv(sheet: XlsxSheet): string {
  const lines: string[] = [];
  const lastRow = sheet.cells.size === 0 ? -1 : sheet.maxRow;
  const lastCol = sheet.cells.size === 0 ? -1 : sheet.maxCol;
  for (let r = 0; r <= lastRow; r++) {
    const cells: string[] = [];
    for (let c = 0; c <= lastCol; c++) {
      const text = formatCellDisplay(getCell(sheet, r, c));
      if (text.includes(',') || text.includes('"') || text.includes('\n') || text.includes('\r')) {
        cells.push(`"${text.replaceAll('"', '""')}"`);
      } else {
        cells.push(text);
      }
    }
    lines.push(cells.join(','));
  }
  return lines.join('\r\n');
}

// ---------------------------------------------------------------------------
// Stats, Search Plain Text, Undo/Redo, Autosave Recovery
// ---------------------------------------------------------------------------

export function computeWorkbookStats(wb: XlsxWorkbook): {
  sheetCount: number;
  cellCount: number;
  formulaCount: number;
  chartCount: number;
  mergeCount: number;
} {
  let cellCount = 0;
  let formulaCount = 0;
  let chartCount = 0;
  let mergeCount = 0;
  for (const s of wb.sheets) {
    cellCount += s.cells.size;
    chartCount += s.charts.length;
    mergeCount += s.mergedCells.length;
    for (const c of s.cells.values()) {
      if (c.formula !== undefined) formulaCount += 1;
    }
  }
  return { sheetCount: wb.sheets.length, cellCount, formulaCount, chartCount, mergeCount };
}

export function extractWorkbookPlainText(wb: XlsxWorkbook, maxChars = 100_000): string {
  const parts: string[] = [];
  let len = 0;
  for (const sheet of wb.sheets) {
    parts.push(sheet.name);
    len += sheet.name.length + 1;
    for (const cell of sheet.cells.values()) {
      const t = formatCellDisplay(cell);
      if (!t) continue;
      parts.push(t);
      len += t.length + 1;
      if (len >= maxChars) return parts.join(' ').slice(0, maxChars);
    }
  }
  return parts.join(' ');
}

export interface XlsxHistory {
  past: XlsxWorkbook[];
  present: XlsxWorkbook;
  future: XlsxWorkbook[];
  limit: number;
}

export function createXlsxHistory(initial: XlsxWorkbook, limit = 25): XlsxHistory {
  return { past: [], present: initial, future: [], limit };
}

export function pushXlsxHistory(h: XlsxHistory, next: XlsxWorkbook): XlsxHistory {
  const past = [...h.past, h.present];
  if (past.length > h.limit) past.splice(0, past.length - h.limit);
  return { ...h, past, present: next, future: [] };
}

export function undoXlsxHistory(h: XlsxHistory): XlsxHistory {
  if (h.past.length === 0) return h;
  const previous = h.past[h.past.length - 1]!;
  return {
    ...h,
    past: h.past.slice(0, -1),
    present: previous,
    future: [h.present, ...h.future].slice(0, h.limit),
  };
}

export function redoXlsxHistory(h: XlsxHistory): XlsxHistory {
  if (h.future.length === 0) return h;
  const next = h.future[0]!;
  return {
    ...h,
    past: [...h.past, h.present].slice(-h.limit),
    present: next,
    future: h.future.slice(1),
  };
}

// ---------------------------------------------------------------------------
// Starter Templates
// ---------------------------------------------------------------------------

export type XlsxTemplateKind = 'blank' | 'budget' | 'sales' | 'inventory';

export function createStarterWorkbook(template: XlsxTemplateKind, title = 'Workbook'): XlsxWorkbook {
  const now = new Date().toISOString();
  const wb: XlsxWorkbook = {
    sheets: [],
    activeSheetIndex: 0,
    metadata: { title, author: 'PdfCraft User', subject: 'Spreadsheet', createdAt: now, modifiedAt: now },
    warnings: [],
    preservedParts: new Map(),
  };

  if (template === 'blank') {
    const s = createEmptySheet('Sheet1');
    s.freezeRows = 0;
    wb.sheets.push(s);
    return wb;
  }

  if (template === 'budget') {
    const s = createEmptySheet('Monthly Budget');
    s.freezeRows = 1;
    s.colWidths = { 0: 180, 1: 115, 2: 115, 3: 120, 4: 110 };
    const hdrStyle: XlsxCellStyle = {
      bold: true,
      fillColorHex: '0F2F63',
      fontColorHex: 'FFFFFF',
      horizontalAlign: 'center',
      borderBottom: 'medium',
      borderColorHex: '0F2F63',
    };
    ['Category', 'Planned', 'Actual', 'Variance', '% Used'].forEach((h, c) =>
      setCellValueDirect(s, 0, c, { value: h, rawType: 's', style: hdrStyle })
    );
    const items: Array<[string, number, number]> = [
      ['Housing', 1800, 1800],
      ['Groceries', 600, 545],
      ['Utilities', 220, 248],
      ['Transport', 180, 152],
      ['Savings', 500, 650],
    ];
    items.forEach(([label, plan, act], idx) => {
      const r = idx + 1;
      setCellValueDirect(s, r, 0, { value: label, rawType: 's', style: { borderBottom: 'thin', borderColorHex: 'DDE2EC' } });
      setCellValueDirect(s, r, 1, { value: plan, rawType: 'n', style: { numberFormat: 'currency', horizontalAlign: 'right', borderBottom: 'thin', borderColorHex: 'DDE2EC' } });
      setCellValueDirect(s, r, 2, { value: act, rawType: 'n', style: { numberFormat: 'currency', horizontalAlign: 'right', borderBottom: 'thin', borderColorHex: 'DDE2EC' } });
      setCellValueDirect(s, r, 3, { value: null, formula: `B${r + 1}-C${r + 1}`, style: { numberFormat: 'currency', horizontalAlign: 'right', borderBottom: 'thin', borderColorHex: 'DDE2EC' } });
      setCellValueDirect(s, r, 4, { value: null, formula: `IF(B${r + 1}=0,0,C${r + 1}/B${r + 1})`, style: { numberFormat: 'percent', horizontalAlign: 'right', borderBottom: 'thin', borderColorHex: 'DDE2EC' } });
    });
    const totStyle: XlsxCellStyle = { bold: true, fillColorHex: 'EEF2F8', borderTop: 'medium', borderBottom: 'medium', borderColorHex: '94A3B8' };
    setCellValueDirect(s, 6, 0, { value: 'Total', rawType: 's', style: totStyle });
    setCellValueDirect(s, 6, 1, { value: null, formula: 'SUM(B2:B6)', style: { ...totStyle, numberFormat: 'currency', horizontalAlign: 'right' } });
    setCellValueDirect(s, 6, 2, { value: null, formula: 'SUM(C2:C6)', style: { ...totStyle, numberFormat: 'currency', horizontalAlign: 'right' } });
    setCellValueDirect(s, 6, 3, { value: null, formula: 'SUM(D2:D6)', style: { ...totStyle, numberFormat: 'currency', horizontalAlign: 'right' } });
    setCellValueDirect(s, 6, 4, { value: null, formula: 'IF(B7=0,0,C7/B7)', style: { ...totStyle, numberFormat: 'percent', horizontalAlign: 'right' } });
    s.autoFilter = { range: { startRow: 0, startCol: 0, endRow: 5, endCol: 4 }, columnFilters: {} };
    s.charts.push({
      id: nextXlsxId('ch'),
      title: 'Planned vs Actual Spend',
      type: 'column',
      sheetName: s.name,
      categoriesRange: { startRow: 1, startCol: 0, endRow: 5, endCol: 0 },
      series: [
        { name: 'Planned', valuesRange: { startRow: 1, startCol: 1, endRow: 5, endCol: 1 }, colorHex: '2563EB' },
        { name: 'Actual', valuesRange: { startRow: 1, startCol: 2, endRow: 5, endCol: 2 }, colorHex: '0F766E' },
      ],
    });
    wb.sheets.push(s);

    const summary = createEmptySheet('Annual Summary');
    summary.colWidths = { 0: 170, 1: 130 };
    setCellValueDirect(summary, 0, 0, { value: 'Metric', rawType: 's', style: hdrStyle });
    setCellValueDirect(summary, 0, 1, { value: 'Projected', rawType: 's', style: hdrStyle });
    setCellValueDirect(summary, 1, 0, { value: 'Annual Planned', rawType: 's' });
    setCellValueDirect(summary, 1, 1, { value: null, formula: "'Monthly Budget'!B7*12", style: { numberFormat: 'currency', horizontalAlign: 'right' } });
    setCellValueDirect(summary, 2, 0, { value: 'Annual Actual', rawType: 's' });
    setCellValueDirect(summary, 2, 1, { value: null, formula: "'Monthly Budget'!C7*12", style: { numberFormat: 'currency', horizontalAlign: 'right' } });
    setCellValueDirect(summary, 3, 0, { value: 'Annual Variance', rawType: 's', style: { bold: true } });
    setCellValueDirect(summary, 3, 1, { value: null, formula: 'B2-B3', style: { bold: true, numberFormat: 'currency', horizontalAlign: 'right' } });
    wb.sheets.push(summary);
    return wb;
  }

  if (template === 'sales') {
    const s = createEmptySheet('Sales Q1-Q4');
    s.freezeRows = 2;
    s.colWidths = { 0: 150, 1: 105, 2: 105, 3: 105, 4: 105, 5: 120 };
    s.mergedCells.push({ startRow: 0, startCol: 0, endRow: 0, endCol: 5 });
    setCellValueDirect(s, 0, 0, {
      value: title || 'Regional Sales Report',
      rawType: 's',
      style: { bold: true, fontSizePt: 13, horizontalAlign: 'center', fillColorHex: 'E8F0FE', fontColorHex: '0F2F63' },
    });
    const hdr: XlsxCellStyle = { bold: true, fillColorHex: '1E3A5F', fontColorHex: 'FFFFFF', horizontalAlign: 'center' };
    ['Region', 'Q1', 'Q2', 'Q3', 'Q4', 'Total'].forEach((h, c) =>
      setCellValueDirect(s, 1, c, { value: h, rawType: 's', style: hdr })
    );
    const regions: Array<[string, number, number, number, number]> = [
      ['North', 42000, 48500, 51200, 61000],
      ['South', 31000, 35400, 39800, 44200],
      ['East', 28000, 30100, 34900, 41500],
      ['West', 52000, 56200, 58900, 67800],
    ];
    regions.forEach(([name, q1, q2, q3, q4], idx) => {
      const r = idx + 2;
      setCellValueDirect(s, r, 0, { value: name, rawType: 's' });
      [q1, q2, q3, q4].forEach((v, q) =>
        setCellValueDirect(s, r, q + 1, { value: v, rawType: 'n', style: { numberFormat: 'currency', horizontalAlign: 'right' } })
      );
      setCellValueDirect(s, r, 5, { value: null, formula: `SUM(B${r + 1}:E${r + 1})`, style: { bold: true, numberFormat: 'currency', horizontalAlign: 'right' } });
    });
    const tot: XlsxCellStyle = { bold: true, fillColorHex: 'F1F5F9', borderTop: 'medium', borderColorHex: '64748B', numberFormat: 'currency', horizontalAlign: 'right' };
    setCellValueDirect(s, 6, 0, { value: 'Total', rawType: 's', style: { bold: true, fillColorHex: 'F1F5F9', borderTop: 'medium', borderColorHex: '64748B' } });
    ['B', 'C', 'D', 'E', 'F'].forEach((colL, idx) =>
      setCellValueDirect(s, 6, idx + 1, { value: null, formula: `SUM(${colL}3:${colL}6)`, style: tot })
    );
    s.tables.push({
      id: nextXlsxId('tbl'),
      name: 'RegionalSales',
      range: { startRow: 1, startCol: 0, endRow: 5, endCol: 5 },
      hasHeaderRow: true,
    });
    s.charts.push({
      id: nextXlsxId('ch'),
      title: 'Total Revenue by Region',
      type: 'bar',
      sheetName: s.name,
      categoriesRange: { startRow: 2, startCol: 0, endRow: 5, endCol: 0 },
      series: [{ name: 'Total', valuesRange: { startRow: 2, startCol: 5, endRow: 5, endCol: 5 }, colorHex: '1D4ED8' }],
    });
    wb.sheets.push(s);
    return wb;
  }

  // inventory template
  const s = createEmptySheet('Inventory');
  s.freezeRows = 1;
  s.colWidths = { 0: 90, 1: 180, 2: 90, 3: 105, 4: 115, 5: 100 };
  const hdr: XlsxCellStyle = { bold: true, fillColorHex: '0F766E', fontColorHex: 'FFFFFF', horizontalAlign: 'center' };
  ['SKU', 'Item', 'Qty', 'Unit Cost', 'Value', 'Status'].forEach((h, c) =>
    setCellValueDirect(s, 0, c, { value: h, rawType: 's', style: hdr })
  );
  const rows: Array<[string, string, number, number]> = [
    ['A-101', 'USB-C Dock', 24, 49.5],
    ['A-102', 'Mechanical Keyboard', 6, 89.0],
    ['A-103', '27" Monitor', 12, 239.0],
    ['A-104', 'Desk Lamp', 3, 28.0],
  ];
  rows.forEach(([sku, item, qty, cost], idx) => {
    const r = idx + 1;
    setCellValueDirect(s, r, 0, { value: sku, rawType: 's' });
    setCellValueDirect(s, r, 1, { value: item, rawType: 's' });
    setCellValueDirect(s, r, 2, { value: qty, rawType: 'n', style: { numberFormat: 'integer', horizontalAlign: 'right' } });
    setCellValueDirect(s, r, 3, { value: cost, rawType: 'n', style: { numberFormat: 'currency', horizontalAlign: 'right' } });
    setCellValueDirect(s, r, 4, { value: null, formula: `C${r + 1}*D${r + 1}`, style: { numberFormat: 'currency', horizontalAlign: 'right' } });
    setCellValueDirect(s, r, 5, { value: null, formula: `IF(C${r + 1}<8,"Reorder","OK")`, style: { horizontalAlign: 'center' } });
  });
  setCellValueDirect(s, 5, 0, { value: 'Total', rawType: 's', style: { bold: true } });
  setCellValueDirect(s, 5, 2, { value: null, formula: 'SUM(C2:C5)', style: { bold: true, numberFormat: 'integer', horizontalAlign: 'right' } });
  setCellValueDirect(s, 5, 4, { value: null, formula: 'SUM(E2:E5)', style: { bold: true, numberFormat: 'currency', horizontalAlign: 'right' } });
  s.autoFilter = { range: { startRow: 0, startCol: 0, endRow: 4, endCol: 5 }, columnFilters: {} };
  wb.sheets.push(s);
  return wb;
}
