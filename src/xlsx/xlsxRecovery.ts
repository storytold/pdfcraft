import {
  computeWorkbookStats,
  nextXlsxId,
  type XlsxCell,
  type XlsxSheet,
  type XlsxWorkbook,
} from './xlsxModel.ts';

/**
 * Isolated autosave recovery & version checkpoint storage for XLSX workbooks (PC-014).
 *
 * Serializes sparse `Map<string, XlsxCell>` collections into compact tuple arrays
 * so large workbooks stay bounded in `localStorage`. Never mutates or overwrites
 * the original workbook bytes.
 */

export interface XlsxRecoverySnapshot {
  docId: string;
  fileName: string;
  savedAt: number;
  cellCount: number;
  workbook: XlsxWorkbook;
}

export interface XlsxVersionCheckpoint {
  id: string;
  label: string;
  savedAt: number;
  cellCount: number;
  workbook: XlsxWorkbook;
}

interface SerializedSheet extends Omit<XlsxSheet, 'cells'> {
  cells: Array<[string, XlsxCell]>;
}

interface SerializedWorkbook extends Omit<XlsxWorkbook, 'sheets' | 'preservedParts'> {
  sheets: SerializedSheet[];
}

interface SerializedRecoverySnapshot {
  docId: string;
  fileName: string;
  savedAt: number;
  cellCount: number;
  workbook: SerializedWorkbook;
}

interface SerializedVersionCheckpoint {
  id: string;
  label: string;
  savedAt: number;
  cellCount: number;
  workbook: SerializedWorkbook;
}

const RECOVERY_PREFIX = 'pdfcraft:xlsx:recovery:';
const VERSIONS_PREFIX = 'pdfcraft:xlsx:versions:';
const MAX_RECOVERY_AGE_MS = 7 * 24 * 60 * 60 * 1000;
const MAX_RECOVERY_CELLS = 15_000;
const MAX_SERIALIZED_CHARS = 1_500_000;
const MAX_VERSIONS_PER_DOC = 8;

function getStorage(): Storage | null {
  try {
    if (typeof localStorage !== 'undefined') return localStorage;
  } catch {
    // Ignore storage access errors in restricted environments
  }
  return null;
}

function serializeWorkbook(wb: XlsxWorkbook): SerializedWorkbook {
  return {
    metadata: { ...wb.metadata },
    activeSheetIndex: wb.activeSheetIndex,
    warnings: wb.warnings.map((w) => ({ ...w })),
    sheets: wb.sheets.map((s) => ({
      ...s,
      colWidths: { ...s.colWidths },
      rowHeights: { ...s.rowHeights },
      mergedCells: s.mergedCells.map((m) => ({ ...m })),
      tables: s.tables.map((t) => ({ ...t, range: { ...t.range } })),
      autoFilter: s.autoFilter
        ? {
            range: { ...s.autoFilter.range },
            columnFilters: Object.fromEntries(
              Object.entries(s.autoFilter.columnFilters).map(([k, v]) => [Number(k), [...v]])
            ),
          }
        : undefined,
      charts: s.charts.map((c) => ({
        ...c,
        categoriesRange: { ...c.categoriesRange },
        series: c.series.map((sr) => ({ ...sr, valuesRange: { ...sr.valuesRange } })),
      })),
      cells: Array.from(s.cells.entries()),
    })),
  };
}

function deserializeWorkbook(raw: SerializedWorkbook): XlsxWorkbook {
  return {
    metadata: { ...raw.metadata },
    activeSheetIndex: Math.max(0, Math.min(raw.activeSheetIndex, Math.max(0, raw.sheets.length - 1))),
    warnings: Array.isArray(raw.warnings) ? raw.warnings.map((w) => ({ ...w })) : [],
    preservedParts: new Map(),
    sheets: raw.sheets.map((s) => ({
      ...s,
      colWidths: { ...(s.colWidths || {}) },
      rowHeights: { ...(s.rowHeights || {}) },
      mergedCells: Array.isArray(s.mergedCells) ? s.mergedCells.map((m) => ({ ...m })) : [],
      tables: Array.isArray(s.tables) ? s.tables.map((t) => ({ ...t, range: { ...t.range } })) : [],
      autoFilter: s.autoFilter
        ? {
            range: { ...s.autoFilter.range },
            columnFilters: s.autoFilter.columnFilters
              ? Object.fromEntries(
                  Object.entries(s.autoFilter.columnFilters).map(([k, v]) => [Number(k), [...v]])
                )
              : {},
          }
        : undefined,
      charts: Array.isArray(s.charts)
        ? s.charts.map((c) => ({
            ...c,
            categoriesRange: { ...c.categoriesRange },
            series: Array.isArray(c.series)
              ? c.series.map((sr) => ({ ...sr, valuesRange: { ...sr.valuesRange } }))
              : [],
          }))
        : [],
      cells: new Map(Array.isArray(s.cells) ? s.cells : []),
    })),
  };
}

export function saveXlsxRecoverySnapshot(
  docId: string,
  fileName: string,
  workbook: XlsxWorkbook
): boolean {
  const storage = getStorage();
  if (!storage) return false;
  const stats = computeWorkbookStats(workbook);
  if (stats.cellCount > MAX_RECOVERY_CELLS) return false;
  try {
    const payload: SerializedRecoverySnapshot = {
      docId,
      fileName,
      savedAt: Date.now(),
      cellCount: stats.cellCount,
      workbook: serializeWorkbook(workbook),
    };
    const json = JSON.stringify(payload);
    if (json.length > MAX_SERIALIZED_CHARS) return false;
    storage.setItem(RECOVERY_PREFIX + docId, json);
    return true;
  } catch {
    return false;
  }
}

export function loadXlsxRecoverySnapshot(docId: string): XlsxRecoverySnapshot | null {
  const storage = getStorage();
  if (!storage) return null;
  try {
    const raw = storage.getItem(RECOVERY_PREFIX + docId);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as SerializedRecoverySnapshot;
    if (!parsed || !parsed.workbook || !Array.isArray(parsed.workbook.sheets)) {
      return null;
    }
    if (Date.now() - parsed.savedAt > MAX_RECOVERY_AGE_MS) {
      storage.removeItem(RECOVERY_PREFIX + docId);
      return null;
    }
    return {
      docId: parsed.docId,
      fileName: parsed.fileName,
      savedAt: parsed.savedAt,
      cellCount: parsed.cellCount,
      workbook: deserializeWorkbook(parsed.workbook),
    };
  } catch {
    return null;
  }
}

export function clearXlsxRecoverySnapshot(docId: string): void {
  const storage = getStorage();
  if (!storage) return;
  try {
    storage.removeItem(RECOVERY_PREFIX + docId);
  } catch {
    // Ignore storage removal errors
  }
}

export function listXlsxVersionCheckpoints(docId: string): XlsxVersionCheckpoint[] {
  const storage = getStorage();
  if (!storage) return [];
  try {
    const raw = storage.getItem(VERSIONS_PREFIX + docId);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as SerializedVersionCheckpoint[];
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((v) => v && v.workbook && Array.isArray(v.workbook.sheets))
      .map((v) => ({
        id: v.id,
        label: v.label,
        savedAt: v.savedAt,
        cellCount: v.cellCount,
        workbook: deserializeWorkbook(v.workbook),
      }));
  } catch {
    return [];
  }
}

export function appendXlsxVersionCheckpoint(
  docId: string,
  label: string,
  workbook: XlsxWorkbook
): XlsxVersionCheckpoint[] {
  const storage = getStorage();
  const stats = computeWorkbookStats(workbook);
  const existing = listXlsxVersionCheckpoints(docId);
  const nextEntry: XlsxVersionCheckpoint = {
    id: nextXlsxId('ver'),
    label: label.trim() || `Checkpoint ${existing.length + 1}`,
    savedAt: Date.now(),
    cellCount: stats.cellCount,
    workbook,
  };
  const updated = [nextEntry, ...existing].slice(0, MAX_VERSIONS_PER_DOC);
  if (storage && stats.cellCount <= MAX_RECOVERY_CELLS) {
    try {
      const serialized: SerializedVersionCheckpoint[] = updated.map((v) => ({
        id: v.id,
        label: v.label,
        savedAt: v.savedAt,
        cellCount: v.cellCount,
        workbook: serializeWorkbook(v.workbook),
      }));
      let json = JSON.stringify(serialized);
      while (json.length > MAX_SERIALIZED_CHARS && serialized.length > 1) {
        serialized.pop();
        json = JSON.stringify(serialized);
      }
      if (json.length <= MAX_SERIALIZED_CHARS) {
        storage.setItem(VERSIONS_PREFIX + docId, json);
      }
    } catch {
      // Ignore quota errors while keeping in-memory list accurate
    }
  }
  return updated;
}
