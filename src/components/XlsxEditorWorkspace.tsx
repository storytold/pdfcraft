import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  AlignCenter,
  AlignLeft,
  AlignRight,
  ArrowDownAZ,
  ArrowLeft,
  ArrowUpZA,
  BarChart3,
  Bold,
  ChevronDown,
  ChevronUp,
  Columns,
  Copy,
  Download,
  FileDown,
  FileSpreadsheet,
  Filter,
  Grid,
  History,
  Italic,
  Merge,
  Plus,
  Redo2,
  Replace,
  Rows,
  Save,
  Search,
  ShieldAlert,
  Snowflake,
  Table2,
  Trash2,
  Underline,
  Undo2,
  Upload,
  WrapText,
  X,
} from 'lucide-react';
import {
  XLSX_DEFAULT_COL_WIDTH,
  XLSX_DEFAULT_ROW_HEIGHT,
  XLSX_NUMBER_FORMAT_LABELS,
  addSheet,
  applyStyleToRange,
  cellCoordsToRef,
  cloneXlsxWorkbook,
  colIndexToLetter,
  collectColumnUniqueValues,
  computeWorkbookStats,
  createStarterWorkbook,
  createXlsxHistory,
  deleteColAt,
  deleteRowAt,
  deleteSheet,
  duplicateSheet,
  exportSheetToCsv,
  findCellsInWorkbook,
  findMergeCoveringCell,
  formatCellDisplay,
  getCell,
  getRawEditorValue,
  getVisibleRowIndices,
  importCsvIntoSheet,
  insertColAt,
  insertRowAt,
  isCellInRange,
  nextXlsxId,
  normalizeRange,
  pushXlsxHistory,
  rangeToRef,
  redoXlsxHistory,
  renameSheet,
  replaceCellsInWorkbook,
  sortSheetRange,
  toggleMergeRange,
  undoXlsxHistory,
  updateCellInWorkbook,
  type XlsxBorderStyle,
  type XlsxCellStyle,
  type XlsxHorizontalAlign,
  type XlsxNumberFormatKind,
  type XlsxRange,
  type XlsxTemplateKind,
  type XlsxWorkbook,
} from '../xlsx/xlsxModel';
import { recalculateWorkbook } from '../xlsx/formulaEngine';
import { parseXlsxBytes, serializeXlsxBytes } from '../xlsx/xlsxCodec';
import { exportXlsxToPdf } from '../xlsx/xlsxPdfExport';
import {
  appendXlsxVersionCheckpoint,
  clearXlsxRecoverySnapshot,
  listXlsxVersionCheckpoints,
  loadXlsxRecoverySnapshot,
  saveXlsxRecoverySnapshot,
  type XlsxRecoverySnapshot,
  type XlsxVersionCheckpoint,
} from '../xlsx/xlsxRecovery';
import { downloadBytes } from '../lib/pdfEngine';
import { loadDocBytes } from '../lib/storage';
import type { StoredDocMeta } from '../types';
import { XlsxChartPanel } from './XlsxChartPanel';

interface CreateXlsxModalProps {
  onClose: () => void;
  onCreate: (name: string, bytes: Uint8Array, wb: XlsxWorkbook) => Promise<void>;
}

export function CreateXlsxModal({ onClose, onCreate }: CreateXlsxModalProps) {
  const [title, setTitle] = useState('Untitled Workbook');
  const [template, setTemplate] = useState<XlsxTemplateKind>('budget');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const templates: Array<{ id: XlsxTemplateKind; label: string; desc: string }> = [
    { id: 'budget', label: 'Monthly budget', desc: 'Formulas, variance, cross-sheet summary, filter, and chart.' },
    { id: 'sales', label: 'Regional sales', desc: 'Merged title, Excel table, totals, and bar chart.' },
    { id: 'inventory', label: 'Inventory tracker', desc: 'Quantity × unit cost, IF reorder alerts, and filter.' },
    { id: 'blank', label: 'Blank spreadsheet', desc: 'Clean worksheet ready for data, formulas, or CSV import.' },
  ];

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const clean = title.trim() || 'Untitled Workbook';
      const safeName = clean.toLowerCase().endsWith('.xlsx') ? clean : `${clean}.xlsx`;
      const wb = createStarterWorkbook(template, clean.replace(/\.xlsx$/i, ''));
      recalculateWorkbook(wb);
      const bytes = await serializeXlsxBytes(wb);
      await onCreate(safeName, bytes, wb);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to create XLSX workbook.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
      role="dialog"
      aria-modal="true"
      aria-label="Create XLSX workbook"
    >
      <form
        onSubmit={handleSubmit}
        className="w-full max-w-lg rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-2xl"
      >
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2.5">
            <FileSpreadsheet size={20} className="text-emerald-600 dark:text-emerald-400" />
            <h2 className="text-[18px] font-semibold text-[var(--pc-label)]">New Spreadsheet (.xlsx)</h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={18} />
          </button>
        </div>

        <label className="mt-5 block text-[13px] font-medium text-[var(--pc-text-secondary)]">
          Workbook title
          <input
            type="text"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder="Budget 2027"
            className="mt-1.5 h-11 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3.5 text-[14px] text-[var(--pc-text)]"
          />
        </label>

        <div className="mt-4">
          <p className="mb-2 text-[13px] font-medium text-[var(--pc-text-secondary)]">Template</p>
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            {templates.map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => setTemplate(t.id)}
                className={`rounded-2xl border p-3.5 text-left transition-colors ${
                  template === t.id
                    ? 'border-emerald-600 bg-emerald-50/70 dark:bg-emerald-950/40'
                    : 'border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] hover:bg-[var(--pc-pressed)]'
                }`}
              >
                <div className="text-[14px] font-semibold text-[var(--pc-label)]">{t.label}</div>
                <div className="mt-0.5 text-[12px] text-[var(--pc-text-secondary)]">{t.desc}</div>
              </button>
            ))}
          </div>
        </div>

        {error && (
          <p className="mt-3 rounded-xl bg-[var(--pc-red-soft)] px-3 py-2 text-[12.5px] text-[var(--pc-red)]">
            {error}
          </p>
        )}

        <div className="mt-6 flex items-center justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="h-10 rounded-full border border-[var(--pc-divider)] px-4 text-[13.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={busy}
            className="h-10 rounded-full bg-emerald-600 px-5 text-[13.5px] font-semibold text-white hover:bg-emerald-700 disabled:opacity-60"
          >
            {busy ? 'Creating…' : 'Create XLSX'}
          </button>
        </div>
      </form>
    </div>
  );
}

interface XlsxEditorWorkspaceProps {
  docMeta: StoredDocMeta;
  onClose: () => void;
  onSaveCopy: (name: string, bytes: Uint8Array, detail: string) => Promise<void>;
  onOverwriteSource: (doc: StoredDocMeta, bytes: Uint8Array, detail: string) => Promise<void>;
  onSaveExportedPdf: (name: string, bytes: Uint8Array) => Promise<void>;
  onShowToast: (msg: string) => void;
}

const FILL_SWATCHES: Array<{ label: string; hex: string | undefined }> = [
  { label: 'None', hex: undefined },
  { label: 'Blue', hex: 'E8F0FE' },
  { label: 'Green', hex: 'DCFCE7' },
  { label: 'Amber', hex: 'FEF3C7' },
  { label: 'Slate', hex: 'EEF2F8' },
  { label: 'Rose', hex: 'FEE2E2' },
];

const TEXT_COLORS = ['181A1F', '0F2F63', '1D4ED8', '0F766E', 'B45309', 'B91C1C', 'FFFFFF'];

const ROW_HEADER_WIDTH = 46;
const HEADER_ROW_HEIGHT = 26;
const OVERSCAN_ROWS = 8;

export function XlsxEditorWorkspace({
  docMeta,
  onClose,
  onSaveCopy,
  onOverwriteSource,
  onSaveExportedPdf,
  onShowToast,
}: XlsxEditorWorkspaceProps) {
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [history, setHistory] = useState(() => createXlsxHistory(createStarterWorkbook('blank', docMeta.name)));
  const [dirty, setDirty] = useState(false);

  // Active cell & rectangular selection
  const [activeCell, setActiveCell] = useState({ row: 0, col: 0 });
  const [selectionEnd, setSelectionEnd] = useState({ row: 0, col: 0 });
  const [editingCell, setEditingCell] = useState<{ row: number; col: number } | null>(null);
  const [draftInput, setDraftInput] = useState('');

  // Virtual scroll state
  const gridContainerRef = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(520);

  // Drawers & modals
  const [warningsExpanded, setWarningsExpanded] = useState(false);
  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState('');
  const [replaceText, setReplaceText] = useState('');
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [includeFormulas, setIncludeFormulas] = useState(false);
  const [allSheetsFind, setAllSheetsFind] = useState(false);

  const [chartsOpen, setChartsOpen] = useState(false);
  const [versionsOpen, setVersionsOpen] = useState(false);
  const [versions, setVersions] = useState<XlsxVersionCheckpoint[]>([]);
  const [filterMenuCol, setFilterMenuCol] = useState<number | null>(null);
  const [renamingSheetIdx, setRenamingSheetIdx] = useState<number | null>(null);
  const [renameValue, setRenameValue] = useState('');

  const [saveDialogOpen, setSaveDialogOpen] = useState(false);
  const [saveMode, setSaveMode] = useState<'copy' | 'overwrite'>('copy');
  const [saveFileName, setSaveFileName] = useState(() =>
    docMeta.name.toLowerCase().endsWith('.xlsx')
      ? docMeta.name.replace(/\.xlsx$/i, ' (edited).xlsx')
      : `${docMeta.name}.xlsx`
  );
  const [overwriteConfirmed, setOverwriteConfirmed] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);

  const [recoveryCandidate, setRecoveryCandidate] = useState<XlsxRecoverySnapshot | null>(null);
  const [lastAutosavedAt, setLastAutosavedAt] = useState<number | null>(null);
  const [formulaReportUnsupported, setFormulaReportUnsupported] = useState<string[]>([]);

  const csvInputRef = useRef<HTMLInputElement>(null);
  const autosaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const formulaInputRef = useRef<HTMLInputElement>(null);

  const wb = history.present;
  const activeSheet = wb.sheets[wb.activeSheetIndex] ?? wb.sheets[0]!;

  // Load original XLSX bytes natively (never converted to PDF to fake editing)
  useEffect(() => {
    let active = true;
    setLoading(true);
    setLoadError(null);
    (async () => {
      try {
        const bytes = await loadDocBytes(docMeta.id);
        if (!bytes) throw new Error('Could not read workbook bytes from local storage.');
        const parsed = await parseXlsxBytes(bytes);
        if (!active) return;
        setHistory(createXlsxHistory(parsed));
        setVersions(listXlsxVersionCheckpoints(docMeta.id));
        const pending = loadXlsxRecoverySnapshot(docMeta.id);
        setRecoveryCandidate(pending && pending.savedAt > docMeta.updatedAt ? pending : null);
        setActiveCell({ row: 0, col: 0 });
        setSelectionEnd({ row: 0, col: 0 });
        setEditingCell(null);
        setDirty(false);
      } catch (err) {
        if (!active) return;
        setLoadError(err instanceof Error ? err.message : 'Unable to parse this XLSX workbook.');
      } finally {
        if (active) setLoading(false);
      }
    })();
    return () => {
      active = false;
    };
  }, [docMeta.id, docMeta.updatedAt]);

  // Keep draft formula bar synced when active cell or workbook changes
  const currentCellObj = getCell(activeSheet, activeCell.row, activeCell.col);
  useEffect(() => {
    if (!editingCell) {
      setDraftInput(getRawEditorValue(currentCellObj));
    }
  }, [activeCell.col, activeCell.row, currentCellObj, editingCell]);

  // Track grid container height for smooth virtualization
  useEffect(() => {
    const el = gridContainerRef.current;
    if (!el) return;
    const update = () => setViewportHeight(Math.max(240, el.clientHeight));
    update();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, [loading, chartsOpen, versionsOpen, findOpen]);

  const commitWb = useCallback((nextRaw: XlsxWorkbook, recalc = true) => {
    const next = cloneXlsxWorkbook(nextRaw);
    if (recalc) {
      const report = recalculateWorkbook(next);
      setFormulaReportUnsupported(report.unsupportedFunctions);
    }
    setHistory((prev) => pushXlsxHistory(prev, next));
    setDirty(true);
  }, []);

  // Safe debounced autosave to isolated recovery journal (never overwrites source)
  useEffect(() => {
    if (!dirty || loading) return;
    if (autosaveTimerRef.current) clearTimeout(autosaveTimerRef.current);
    autosaveTimerRef.current = setTimeout(() => {
      if (saveXlsxRecoverySnapshot(docMeta.id, docMeta.name, wb)) {
        setLastAutosavedAt(Date.now());
      }
    }, 1500);
    return () => {
      if (autosaveTimerRef.current) clearTimeout(autosaveTimerRef.current);
    };
  }, [dirty, docMeta.id, docMeta.name, loading, wb]);

  const handleUndo = useCallback(() => {
    setHistory((prev) => undoXlsxHistory(prev));
    setEditingCell(null);
    setDirty(true);
  }, []);

  const handleRedo = useCallback(() => {
    setHistory((prev) => redoXlsxHistory(prev));
    setEditingCell(null);
    setDirty(true);
  }, []);

  const selectionRange: XlsxRange = useMemo(
    () =>
      normalizeRange({
        startRow: activeCell.row,
        startCol: activeCell.col,
        endRow: selectionEnd.row,
        endCol: selectionEnd.col,
      }),
    [activeCell, selectionEnd]
  );

  const commitDraftCell = useCallback(
    (row: number, col: number, raw: string) => {
      const next = updateCellInWorkbook(wb, wb.activeSheetIndex, row, col, raw);
      commitWb(next, true);
      setEditingCell(null);
    },
    [commitWb, wb]
  );

  // Dimensions & row virtualization (supports 10,000+ rows cleanly)
  const totalGridRows = Math.max(50, activeSheet.maxRow + 25);
  const totalGridCols = Math.max(16, activeSheet.maxCol + 6);
  const visibleRowIndices = useMemo(
    () => getVisibleRowIndices(activeSheet, totalGridRows),
    [activeSheet, totalGridRows]
  );

  const frozenCount = Math.min(activeSheet.freezeRows, visibleRowIndices.length);
  const frozenRows = useMemo(() => visibleRowIndices.slice(0, frozenCount), [frozenCount, visibleRowIndices]);
  const scrollRows = useMemo(() => visibleRowIndices.slice(frozenCount), [frozenCount, visibleRowIndices]);

  const rowHeightFor = useCallback(
    (r: number) => activeSheet.rowHeights[r] ?? XLSX_DEFAULT_ROW_HEIGHT,
    [activeSheet.rowHeights]
  );
  const colWidthFor = useCallback(
    (c: number) => activeSheet.colWidths[c] ?? XLSX_DEFAULT_COL_WIDTH,
    [activeSheet.colWidths]
  );

  // Precompute frozen top offset + virtualized scroll slice (fixed fast height math)
  const frozenHeightPx = frozenRows.reduce((acc, r) => acc + rowHeightFor(r), 0);
  const approxBodyHeight = Math.max(0, viewportHeight - HEADER_ROW_HEIGHT - frozenHeightPx);
  const startScrollIdx = Math.max(0, Math.floor(scrollTop / XLSX_DEFAULT_ROW_HEIGHT) - OVERSCAN_ROWS);
  const visibleCount = Math.ceil(approxBodyHeight / XLSX_DEFAULT_ROW_HEIGHT) + OVERSCAN_ROWS * 2;
  const endScrollIdx = Math.min(scrollRows.length, startScrollIdx + visibleCount);
  const windowRows = scrollRows.slice(startScrollIdx, endScrollIdx);
  const topSpacerPx = startScrollIdx * XLSX_DEFAULT_ROW_HEIGHT;
  const bottomSpacerPx = Math.max(0, (scrollRows.length - endScrollIdx) * XLSX_DEFAULT_ROW_HEIGHT);

  const frozenColCount = Math.min(activeSheet.freezeCols, 4);
  const frozenColLeftOffsets = useMemo(() => {
    const offsets: number[] = [];
    let acc = ROW_HEADER_WIDTH;
    for (let c = 0; c < frozenColCount; c++) {
      offsets.push(acc);
      acc += colWidthFor(c);
    }
    return offsets;
  }, [colWidthFor, frozenColCount]);

  // Fast merged-cell lookup for visible sheet
  const mergeMeta = useMemo(() => {
    const starts = new Map<string, { rowSpan: number; colSpan: number }>();
    const covered = new Set<string>();
    for (const m of activeSheet.mergedCells) {
      const nr = normalizeRange(m);
      starts.set(`${nr.startRow},${nr.startCol}`, {
        rowSpan: nr.endRow - nr.startRow + 1,
        colSpan: nr.endCol - nr.startCol + 1,
      });
      for (let r = nr.startRow; r <= nr.endRow; r++) {
        for (let c = nr.startCol; c <= nr.endCol; c++) {
          if (r !== nr.startRow || c !== nr.startCol) covered.add(`${r},${c}`);
        }
      }
    }
    return { starts, covered };
  }, [activeSheet.mergedCells]);

  // Keyboard shortcuts & grid navigation
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        if (editingCell) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setEditingCell(null);
          setDraftInput(getRawEditorValue(currentCellObj));
        } else if (saveDialogOpen) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setSaveDialogOpen(false);
        } else if (filterMenuCol !== null) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setFilterMenuCol(null);
        } else if (findOpen) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setFindOpen(false);
        } else if (chartsOpen) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setChartsOpen(false);
        } else if (versionsOpen) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setVersionsOpen(false);
        }
        return;
      }

      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
        e.preventDefault();
        setSaveDialogOpen(true);
        return;
      }
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setFindOpen(true);
        return;
      }

      const targetTag = (e.target as HTMLElement)?.tagName;
      if (targetTag === 'INPUT' || targetTag === 'TEXTAREA' || targetTag === 'SELECT') return;

      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'z' && !e.shiftKey) {
        e.preventDefault();
        handleUndo();
        return;
      }
      if ((e.ctrlKey || e.metaKey) && (e.key.toLowerCase() === 'y' || (e.shiftKey && e.key.toLowerCase() === 'z'))) {
        e.preventDefault();
        handleRedo();
        return;
      }

      if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
        e.preventDefault();
        const dr = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
        const dc = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
        const nr = Math.max(0, Math.min(totalGridRows - 1, (e.shiftKey ? selectionEnd.row : activeCell.row) + dr));
        const nc = Math.max(0, Math.min(totalGridCols - 1, (e.shiftKey ? selectionEnd.col : activeCell.col) + dc));
        if (e.shiftKey) {
          setSelectionEnd({ row: nr, col: nc });
        } else {
          setActiveCell({ row: nr, col: nc });
          setSelectionEnd({ row: nr, col: nc });
        }
      } else if (e.key === 'Enter' || e.key === 'F2') {
        e.preventDefault();
        setEditingCell({ ...activeCell });
        setDraftInput(getRawEditorValue(currentCellObj));
      } else if (e.key === 'Delete' || e.key === 'Backspace') {
        e.preventDefault();
        commitDraftCell(activeCell.row, activeCell.col, '');
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [
    activeCell,
    chartsOpen,
    commitDraftCell,
    currentCellObj,
    editingCell,
    filterMenuCol,
    findOpen,
    handleRedo,
    handleUndo,
    saveDialogOpen,
    selectionEnd,
    totalGridCols,
    totalGridRows,
    versionsOpen,
  ]);

  const stats = useMemo(() => computeWorkbookStats(wb), [wb]);
  const findMatches = useMemo(
    () => findCellsInWorkbook(wb, findQuery, { caseSensitive, includeFormulas, allSheets: allSheetsFind }),
    [allSheetsFind, caseSensitive, findQuery, includeFormulas, wb]
  );

  const handleConfirmSave = async () => {
    setBusyAction('save');
    try {
      const bytes = await serializeXlsxBytes(wb);
      // Verify round-trip parse before committing
      await parseXlsxBytes(bytes);
      if (saveMode === 'overwrite') {
        if (!overwriteConfirmed) {
          onShowToast('Confirm overwrite before replacing the original workbook.');
          return;
        }
        await onOverwriteSource(docMeta, bytes, `XLSX saved (${stats.cellCount} cells)`);
      } else {
        const name = saveFileName.trim().toLowerCase().endsWith('.xlsx')
          ? saveFileName.trim()
          : `${saveFileName.trim() || 'Workbook'}.xlsx`;
        await onSaveCopy(name, bytes, `Saved XLSX copy (${stats.cellCount} cells)`);
      }
      setVersions(appendXlsxVersionCheckpoint(docMeta.id, saveMode === 'overwrite' ? 'Saved (overwrite)' : 'Saved copy', wb));
      clearXlsxRecoverySnapshot(docMeta.id);
      setLastAutosavedAt(null);
      setDirty(false);
      setSaveDialogOpen(false);
      setOverwriteConfirmed(false);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Save failed — original workbook untouched.');
    } finally {
      setBusyAction(null);
    }
  };

  const handleDownloadXlsx = async () => {
    setBusyAction('download');
    try {
      const bytes = await serializeXlsxBytes(wb);
      const name = docMeta.name.toLowerCase().endsWith('.xlsx') ? docMeta.name : `${docMeta.name}.xlsx`;
      downloadBytes(bytes, name, 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet');
      onShowToast(`Downloaded ${name}`);
    } catch {
      onShowToast('Could not export XLSX.');
    } finally {
      setBusyAction(null);
    }
  };

  const handleExportPdf = async (mode: 'download' | 'library') => {
    setBusyAction('pdf');
    try {
      const pdfBytes = await exportXlsxToPdf(wb);
      const outName = docMeta.name.replace(/\.xlsx$/i, '') + '.pdf';
      if (mode === 'download') {
        downloadBytes(pdfBytes, outName, 'application/pdf');
        onShowToast(`Exported ${outName}`);
      } else {
        await onSaveExportedPdf(outName, pdfBytes);
        onShowToast(`Saved ${outName} to library`);
      }
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'PDF export failed.');
    } finally {
      setBusyAction(null);
    }
  };

  const handleExportCsv = () => {
    const csv = exportSheetToCsv(activeSheet);
    const bytes = new TextEncoder().encode(csv);
    const name = `${activeSheet.name.replace(/[^a-zA-Z0-9_-]+/g, '_')}.csv`;
    downloadBytes(bytes, name, 'text/csv;charset=utf-8');
    onShowToast(`Exported ${name}`);
  };

  const handleImportCsv = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    try {
      const text = await file.text();
      const sheetName = file.name.replace(/\.csv$/i, '').slice(0, 28) || 'CSV Import';
      const imported = importCsvIntoSheet(text, sheetName);
      const next = cloneXlsxWorkbook(wb);
      next.sheets.push(imported);
      next.activeSheetIndex = next.sheets.length - 1;
      commitWb(next, true);
      setActiveCell({ row: 0, col: 0 });
      setSelectionEnd({ row: 0, col: 0 });
      onShowToast(`Imported ${imported.cells.size} cells from ${file.name}`);
    } catch {
      onShowToast('Failed to import CSV file.');
    }
  };

  const applyRangeStyle = (patch: Partial<XlsxCellStyle>) => {
    commitWb(applyStyleToRange(wb, wb.activeSheetIndex, selectionRange, patch), false);
  };

  const warningCount = wb.warnings.filter((w) => w.severity !== 'info').length;
  const activeStyle = currentCellObj?.style;

  const renderGridRow = (r: number, isFrozen: boolean, stickyTopPx: number) => {
    const rh = rowHeightFor(r);
    return (
      <tr key={r} style={{ height: rh }}>
        <th
          onClick={() => {
            setActiveCell({ row: r, col: 0 });
            setSelectionEnd({ row: r, col: Math.max(0, activeSheet.maxCol) });
          }}
          style={{
            width: ROW_HEADER_WIDTH,
            minWidth: ROW_HEADER_WIDTH,
            position: 'sticky',
            left: 0,
            top: isFrozen ? stickyTopPx : undefined,
            zIndex: isFrozen ? 30 : 10,
          }}
          className={`select-none border-b border-r border-[var(--pc-divider)] text-center text-[11px] font-medium cursor-pointer ${
            activeCell.row === r
              ? 'bg-emerald-50 text-emerald-800 dark:bg-emerald-950/60 dark:text-emerald-300'
              : 'bg-[var(--pc-surface-raised)] text-[var(--pc-text-secondary)]'
          }`}
        >
          {r + 1}
        </th>
        {Array.from({ length: totalGridCols }, (_, c) => {
          const coordKey = `${r},${c}`;
          if (mergeMeta.covered.has(coordKey)) return null;
          const mSpan = mergeMeta.starts.get(coordKey);
          const isEditing = editingCell?.row === r && editingCell?.col === c;
          const isActive = activeCell.row === r && activeCell.col === c;
          const inSelection = isCellInRange(r, c, selectionRange);
          const cell = getCell(activeSheet, r, c);
          const st = cell?.style;
          const cw = colWidthFor(c);
          const isFrozenCol = c < frozenColCount;

          const borderColor = st?.borderColorHex ? `#${st.borderColorHex}` : undefined;
          const borderCss = (b: XlsxBorderStyle | undefined, fallback: string) => {
            if (!b || b === 'none') return fallback;
            if (b === 'medium') return `2px solid ${borderColor ?? '#475569'}`;
            if (b === 'dashed') return `1px dashed ${borderColor ?? '#64748b'}`;
            return `1px solid ${borderColor ?? '#94a3b8'}`;
          };

          const displayText = formatCellDisplay(cell);
          const numericAutoAlign =
            !st?.horizontalAlign && cell && typeof (cell.calculatedValue ?? cell.value) === 'number'
              ? 'right'
              : st?.horizontalAlign === 'general'
                ? 'left'
                : st?.horizontalAlign ?? 'left';

          return (
            <td
              key={c}
              rowSpan={mSpan?.rowSpan}
              colSpan={mSpan?.colSpan}
              onClick={(e) => {
                if (editingCell && (editingCell.row !== r || editingCell.col !== c)) {
                  commitDraftCell(editingCell.row, editingCell.col, draftInput);
                }
                const cover = findMergeCoveringCell(activeSheet, r, c);
                const tr = cover ? cover.startRow : r;
                const tc = cover ? cover.startCol : c;
                if (e.shiftKey) {
                  setSelectionEnd({ row: cover ? cover.endRow : tr, col: cover ? cover.endCol : tc });
                } else {
                  setActiveCell({ row: tr, col: tc });
                  setSelectionEnd({ row: cover ? cover.endRow : tr, col: cover ? cover.endCol : tc });
                }
              }}
              onDoubleClick={() => {
                setActiveCell({ row: r, col: c });
                setEditingCell({ row: r, col: c });
                setDraftInput(getRawEditorValue(cell));
              }}
              style={{
                width: cw,
                minWidth: cw,
                maxWidth: mSpan ? undefined : cw,
                backgroundColor: st?.fillColorHex
                  ? `#${st.fillColorHex}`
                  : isActive
                    ? undefined
                    : inSelection
                      ? 'rgba(16, 185, 129, 0.12)'
                      : undefined,
                color: cell?.error
                  ? '#b91c1c'
                  : st?.fontColorHex
                    ? `#${st.fontColorHex}`
                    : undefined,
                fontWeight: st?.bold ? 700 : 400,
                fontStyle: st?.italic ? 'italic' : 'normal',
                textDecoration: st?.underline ? 'underline' : 'none',
                fontSize: st?.fontSizePt ? `${Math.min(18, Math.max(9, st.fontSizePt))}px` : '12.5px',
                fontFamily: st?.fontFamily ? `"${st.fontFamily}", Inter, sans-serif` : undefined,
                textAlign: numericAutoAlign,
                borderTop: borderCss(st?.borderTop, ''),
                borderRight: borderCss(st?.borderRight, ''),
                borderBottom: borderCss(st?.borderBottom, ''),
                borderLeft: borderCss(st?.borderLeft, ''),
                position: isFrozen || isFrozenCol ? 'sticky' : undefined,
                top: isFrozen ? stickyTopPx : undefined,
                left: isFrozenCol ? frozenColLeftOffsets[c] : undefined,
                zIndex: isFrozen && isFrozenCol ? 28 : isFrozen ? 20 : isFrozenCol ? 12 : undefined,
              }}
              className={`relative border-b border-r border-[var(--pc-divider)] px-1.5 py-0.5 align-middle select-none ${
                !st?.fillColorHex ? 'bg-[var(--pc-surface)]' : ''
              } ${isActive ? 'outline outline-2 -outline-offset-2 outline-emerald-600 z-[15]' : ''} ${
                st?.wrapText ? 'whitespace-normal break-words' : 'whitespace-nowrap overflow-hidden text-ellipsis'
              }`}
              title={cell?.formula ? `=${cell.formula}${cell.error ? ` (${cell.error})` : ''}` : displayText || undefined}
            >
              {isEditing ? (
                <input
                  type="text"
                  autoFocus
                  aria-label={`Edit cell ${cellCoordsToRef(r, c)}`}
                  value={draftInput}
                  onChange={(e) => setDraftInput(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      e.preventDefault();
                      commitDraftCell(r, c, draftInput);
                      setActiveCell({ row: Math.min(totalGridRows - 1, r + 1), col: c });
                      setSelectionEnd({ row: Math.min(totalGridRows - 1, r + 1), col: c });
                    } else if (e.key === 'Tab') {
                      e.preventDefault();
                      commitDraftCell(r, c, draftInput);
                      const nc = Math.min(totalGridCols - 1, c + (e.shiftKey ? -1 : 1));
                      setActiveCell({ row: r, col: Math.max(0, nc) });
                      setSelectionEnd({ row: r, col: Math.max(0, nc) });
                    } else if (e.key === 'Escape') {
                      e.preventDefault();
                      setEditingCell(null);
                      setDraftInput(getRawEditorValue(cell));
                    }
                  }}
                  onBlur={() => commitDraftCell(r, c, draftInput)}
                  className="h-full w-full bg-[var(--pc-surface)] px-0.5 text-[12.5px] text-[var(--pc-text)] outline-none"
                />
              ) : (
                <span className="block truncate">
                  {displayText}
                </span>
              )}
              {cell?.formula !== undefined && !isEditing && (
                <span
                  aria-hidden="true"
                  className={`absolute top-0 right-0 h-1.5 w-1.5 ${cell.error ? 'bg-red-500' : 'bg-emerald-500/70'}`}
                />
              )}
            </td>
          );
        })}
      </tr>
    );
  };

  return (
    <div className="flex h-full w-full flex-col overflow-hidden bg-[var(--pc-desk)] text-[var(--pc-text)]">
      <input ref={csvInputRef} type="file" accept=".csv,text/csv" className="hidden" onChange={handleImportCsv} />

      {/* Top Header */}
      <header className="no-print flex h-14 shrink-0 items-center justify-between gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 sm:px-4">
        <div className="flex min-w-0 items-center gap-2">
          <button
            type="button"
            onClick={onClose}
            aria-label="Back to library"
            className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <ArrowLeft size={19} />
          </button>
          <FileSpreadsheet size={18} className="hidden shrink-0 text-emerald-600 dark:text-emerald-400 sm:block" />
          <div className="min-w-0">
            <h1 className="truncate text-[14.5px] font-semibold text-[var(--pc-label)]">{docMeta.name}</h1>
            <p className="truncate text-[11px] text-[var(--pc-text-secondary)]">
              {stats.sheetCount} {stats.sheetCount === 1 ? 'sheet' : 'sheets'} · {stats.cellCount.toLocaleString('en-US')} cells · {stats.formulaCount} formulas
              {dirty ? (lastAutosavedAt ? ' · Draft saved' : ' · Unsaved') : ' · Native XLSX'}
            </p>
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1 sm:gap-1.5">
          <button
            type="button"
            onClick={handleUndo}
            disabled={history.past.length === 0}
            aria-label="Undo"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)] disabled:opacity-35"
          >
            <Undo2 size={17} />
          </button>
          <button
            type="button"
            onClick={handleRedo}
            disabled={history.future.length === 0}
            aria-label="Redo"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)] disabled:opacity-35"
          >
            <Redo2 size={17} />
          </button>
          <button
            type="button"
            onClick={() => setFindOpen((v) => !v)}
            aria-label="Find and replace"
            className={`hidden h-9 w-9 items-center justify-center rounded-full sm:flex ${
              findOpen ? 'bg-emerald-100 text-emerald-700 dark:bg-emerald-950/60' : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'
            }`}
          >
            <Search size={17} />
          </button>
          <button
            type="button"
            onClick={() => setChartsOpen((v) => !v)}
            aria-label="Charts"
            className={`hidden h-9 items-center gap-1 rounded-full px-2.5 text-[12.5px] font-medium sm:flex ${
              chartsOpen ? 'bg-emerald-100 text-emerald-700 dark:bg-emerald-950/60' : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'
            }`}
          >
            <BarChart3 size={16} />
            <span className="hidden lg:inline">Charts</span>
          </button>
          <button
            type="button"
            onClick={() => setVersionsOpen((v) => !v)}
            aria-label="Version history"
            className="hidden h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)] md:flex"
          >
            <History size={17} />
          </button>
          <button
            type="button"
            onClick={() => void handleExportPdf('download')}
            disabled={busyAction !== null}
            className="hidden h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-semibold text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)] sm:flex"
          >
            <FileDown size={15} />
            <span>PDF</span>
          </button>
          <button
            type="button"
            onClick={() => setSaveDialogOpen(true)}
            disabled={loading || busyAction !== null}
            className="flex h-9 items-center gap-1.5 rounded-full bg-emerald-600 px-3.5 text-[12.5px] font-semibold text-white hover:bg-emerald-700 disabled:opacity-50"
          >
            <Save size={15} />
            <span>Save</span>
          </button>
        </div>
      </header>

      {/* Compatibility & Unsupported Formula Warning Banner */}
      {!loading && !loadError && (wb.warnings.length > 0 || formulaReportUnsupported.length > 0) && (
        <div className="no-print shrink-0 border-b border-amber-200 bg-amber-50 px-3 py-1.5 text-[12px] text-amber-950 dark:border-amber-900/60 dark:bg-amber-950/50 dark:text-amber-200 sm:px-4">
          <div className="flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2">
              <AlertTriangle size={14} className="shrink-0 text-amber-600" />
              <span className="truncate font-medium">
                {formulaReportUnsupported.length > 0
                  ? `Unsupported formula function(s) preserved verbatim: ${formulaReportUnsupported.join(', ')}`
                  : warningCount > 0
                    ? `${warningCount} compatibility warning${warningCount === 1 ? '' : 's'} — formulas & untouched parts preserved on save.`
                    : wb.warnings[0]?.message}
              </span>
            </div>
            <button
              type="button"
              onClick={() => setWarningsExpanded((v) => !v)}
              className="flex shrink-0 items-center gap-0.5 font-semibold hover:underline"
            >
              <span>{warningsExpanded ? 'Hide' : 'Details'}</span>
              {warningsExpanded ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
            </button>
          </div>
          {warningsExpanded && (
            <ul className="mt-1.5 space-y-0.5 border-t border-amber-200/70 pt-1.5">
              {wb.warnings.map((w, i) => (
                <li key={`${w.code}-${i}`}>
                  <span className="font-semibold">{w.feature}:</span> {w.message}
                </li>
              ))}
              {formulaReportUnsupported.length > 0 && (
                <li>
                  <span className="font-semibold">Live recalculation:</span> Unsupported functions ({formulaReportUnsupported.join(', ')}) are never silently stripped or replaced with values.
                </li>
              )}
            </ul>
          )}
        </div>
      )}

      {/* Autosave Recovery Banner */}
      {recoveryCandidate && (
        <div className="no-print flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-blue-200 bg-blue-50 px-4 py-1.5 text-[12.5px] text-blue-950 dark:border-blue-900/60 dark:bg-blue-950/50 dark:text-blue-200">
          <div className="flex items-center gap-2">
            <ShieldAlert size={14} className="text-blue-600" />
            <span>
              Autosaved draft from {new Date(recoveryCandidate.savedAt).toLocaleTimeString()} ({recoveryCandidate.cellCount} cells). Recover it?
            </span>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                setHistory(createXlsxHistory(recoveryCandidate.workbook));
                setDirty(true);
                setRecoveryCandidate(null);
                onShowToast('Recovered workbook draft');
              }}
              className="rounded-full bg-blue-600 px-3 py-0.5 text-[12px] font-semibold text-white"
            >
              Recover
            </button>
            <button
              type="button"
              onClick={() => {
                clearXlsxRecoverySnapshot(docMeta.id);
                setRecoveryCandidate(null);
              }}
              className="rounded-full border border-blue-300 px-3 py-0.5 text-[12px]"
            >
              Discard
            </button>
          </div>
        </div>
      )}

      {/* Formatting & Data Ribbon */}
      {!loading && !loadError && (
        <div className="no-print no-scrollbar flex shrink-0 items-center gap-0.5 overflow-x-auto border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 py-1.5 sm:px-3">
          {/* Number format */}
          <select
            aria-label="Number format"
            value={activeStyle?.numberFormat ?? 'general'}
            onChange={(e) => applyRangeStyle({ numberFormat: e.target.value as XlsxNumberFormatKind })}
            className="h-8 max-w-[126px] rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-1.5 text-[11.5px] text-[var(--pc-text)]"
          >
            {(Object.keys(XLSX_NUMBER_FORMAT_LABELS) as XlsxNumberFormatKind[])
              .filter((k) => k !== 'custom')
              .map((k) => (
                <option key={k} value={k}>
                  {XLSX_NUMBER_FORMAT_LABELS[k]}
                </option>
              ))}
          </select>

          <span className="mx-0.5 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

          {/* Bold/Italic/Underline */}
          <button
            type="button"
            aria-label="Bold"
            onClick={() => applyRangeStyle({ bold: !activeStyle?.bold })}
            className={`flex h-8 w-7 shrink-0 items-center justify-center rounded-lg ${activeStyle?.bold ? 'bg-emerald-100 text-emerald-700' : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'}`}
          >
            <Bold size={15} />
          </button>
          <button
            type="button"
            aria-label="Italic"
            onClick={() => applyRangeStyle({ italic: !activeStyle?.italic })}
            className={`flex h-8 w-7 shrink-0 items-center justify-center rounded-lg ${activeStyle?.italic ? 'bg-emerald-100 text-emerald-700' : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'}`}
          >
            <Italic size={15} />
          </button>
          <button
            type="button"
            aria-label="Underline"
            onClick={() => applyRangeStyle({ underline: !activeStyle?.underline })}
            className={`flex h-8 w-7 shrink-0 items-center justify-center rounded-lg ${activeStyle?.underline ? 'bg-emerald-100 text-emerald-700' : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'}`}
          >
            <Underline size={15} />
          </button>

          {/* Text color & Fill cycle */}
          <label title="Text color" className="flex h-8 shrink-0 cursor-pointer items-center gap-1 rounded-lg px-1.5 text-[11px] hover:bg-[var(--pc-surface-raised)]">
            <span className="font-bold">A</span>
            <span className="h-2.5 w-2.5 rounded-full border border-slate-300" style={{ backgroundColor: `#${activeStyle?.fontColorHex ?? '181A1F'}` }} />
            <select
              aria-label="Text color"
              value={activeStyle?.fontColorHex ?? '181A1F'}
              onChange={(e) => applyRangeStyle({ fontColorHex: e.target.value })}
              className="sr-only"
            >
              {TEXT_COLORS.map((hex) => (
                <option key={hex} value={hex}>#{hex}</option>
              ))}
            </select>
          </label>
          <label title="Cell fill" className="flex h-8 shrink-0 cursor-pointer items-center gap-1 rounded-lg px-1.5 text-[11px] hover:bg-[var(--pc-surface-raised)]">
            <span className="text-[10px] font-semibold">Fill</span>
            <span className="h-3 w-3 rounded border border-slate-300" style={{ backgroundColor: activeStyle?.fillColorHex ? `#${activeStyle.fillColorHex}` : 'transparent' }} />
            <select
              aria-label="Fill color"
              value={activeStyle?.fillColorHex ?? ''}
              onChange={(e) => applyRangeStyle({ fillColorHex: e.target.value || undefined })}
              className="sr-only"
            >
              {FILL_SWATCHES.map((s) => (
                <option key={s.label} value={s.hex ?? ''}>{s.label}</option>
              ))}
            </select>
          </label>

          {/* Borders */}
          <button
            type="button"
            aria-label="Toggle borders"
            title="Toggle cell borders"
            onClick={() => {
              const hasAll = activeStyle?.borderTop && activeStyle?.borderBottom && activeStyle?.borderLeft && activeStyle?.borderRight;
              applyRangeStyle(
                hasAll
                  ? { borderTop: 'none', borderBottom: 'none', borderLeft: 'none', borderRight: 'none' }
                  : { borderTop: 'thin', borderBottom: 'thin', borderLeft: 'thin', borderRight: 'thin', borderColorHex: '94A3B8' }
              );
            }}
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <Grid size={15} />
          </button>

          <span className="mx-0.5 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

          {/* Alignment + wrap */}
          {(['left', 'center', 'right'] as XlsxHorizontalAlign[]).map((align) => {
            const Icon = align === 'left' ? AlignLeft : align === 'center' ? AlignCenter : AlignRight;
            return (
              <button
                key={align}
                type="button"
                aria-label={`Align ${align}`}
                onClick={() => applyRangeStyle({ horizontalAlign: align })}
                className={`flex h-8 w-7 shrink-0 items-center justify-center rounded-lg ${activeStyle?.horizontalAlign === align ? 'bg-emerald-100 text-emerald-700' : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'}`}
              >
                <Icon size={15} />
              </button>
            );
          })}
          <button
            type="button"
            aria-label="Wrap text"
            onClick={() => applyRangeStyle({ wrapText: !activeStyle?.wrapText })}
            className={`flex h-8 w-7 shrink-0 items-center justify-center rounded-lg ${activeStyle?.wrapText ? 'bg-emerald-100 text-emerald-700' : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'}`}
          >
            <WrapText size={15} />
          </button>

          <button
            type="button"
            aria-label="Merge cells"
            title="Merge or unmerge selected cells"
            onClick={() => commitWb(toggleMergeRange(wb, wb.activeSheetIndex, selectionRange), false)}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-1.5 text-[11.5px] font-medium hover:bg-[var(--pc-surface-raised)]"
          >
            <Merge size={14} />
            <span>Merge</span>
          </button>

          <span className="mx-0.5 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

          {/* Rows / Cols */}
          <button
            type="button"
            aria-label="Insert row"
            onClick={() => commitWb(insertRowAt(wb, wb.activeSheetIndex, activeCell.row), true)}
            className="flex h-8 shrink-0 items-center gap-0.5 rounded-lg px-1.5 text-[11.5px] hover:bg-[var(--pc-surface-raised)]"
          >
            <Rows size={13} />
            <span>+Row</span>
          </button>
          <button
            type="button"
            aria-label="Delete row"
            onClick={() => commitWb(deleteRowAt(wb, wb.activeSheetIndex, activeCell.row), true)}
            className="flex h-8 shrink-0 items-center gap-0.5 rounded-lg px-1.5 text-[11.5px] text-red-600 hover:bg-red-50 dark:hover:bg-red-950/30"
          >
            <span>−Row</span>
          </button>
          <button
            type="button"
            aria-label="Insert column"
            onClick={() => commitWb(insertColAt(wb, wb.activeSheetIndex, activeCell.col), true)}
            className="flex h-8 shrink-0 items-center gap-0.5 rounded-lg px-1.5 text-[11.5px] hover:bg-[var(--pc-surface-raised)]"
          >
            <Columns size={13} />
            <span>+Col</span>
          </button>
          <button
            type="button"
            aria-label="Delete column"
            onClick={() => commitWb(deleteColAt(wb, wb.activeSheetIndex, activeCell.col), true)}
            className="flex h-8 shrink-0 items-center gap-0.5 rounded-lg px-1.5 text-[11.5px] text-red-600 hover:bg-red-50 dark:hover:bg-red-950/30"
          >
            <span>−Col</span>
          </button>

          <span className="mx-0.5 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

          {/* Sort, Filter, Freeze, Table */}
          <button
            type="button"
            aria-label="Sort ascending"
            onClick={() => {
              const range =
                selectionRange.endRow > selectionRange.startRow
                  ? selectionRange
                  : { startRow: 0, startCol: 0, endRow: Math.max(0, activeSheet.maxRow), endCol: Math.max(0, activeSheet.maxCol) };
              commitWb(sortSheetRange(wb, wb.activeSheetIndex, range, activeCell.col, 'asc', true), true);
            }}
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg hover:bg-[var(--pc-surface-raised)]"
            title="Sort A–Z"
          >
            <ArrowDownAZ size={15} />
          </button>
          <button
            type="button"
            aria-label="Sort descending"
            onClick={() => {
              const range =
                selectionRange.endRow > selectionRange.startRow
                  ? selectionRange
                  : { startRow: 0, startCol: 0, endRow: Math.max(0, activeSheet.maxRow), endCol: Math.max(0, activeSheet.maxCol) };
              commitWb(sortSheetRange(wb, wb.activeSheetIndex, range, activeCell.col, 'desc', true), true);
            }}
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg hover:bg-[var(--pc-surface-raised)]"
            title="Sort Z–A"
          >
            <ArrowUpZA size={15} />
          </button>
          <button
            type="button"
            aria-label="Toggle filter"
            onClick={() => {
              const next = cloneXlsxWorkbook(wb);
              const sh = next.sheets[next.activeSheetIndex]!;
              if (sh.autoFilter) {
                sh.autoFilter = undefined;
              } else {
                sh.autoFilter = {
                  range: {
                    startRow: 0,
                    startCol: 0,
                    endRow: Math.max(1, sh.maxRow),
                    endCol: Math.max(1, sh.maxCol),
                  },
                  columnFilters: {},
                };
              }
              commitWb(next, false);
            }}
            className={`flex h-8 shrink-0 items-center gap-1 rounded-lg px-1.5 text-[11.5px] ${activeSheet.autoFilter ? 'bg-emerald-100 text-emerald-700' : 'hover:bg-[var(--pc-surface-raised)]'}`}
          >
            <Filter size={13} />
            <span>Filter</span>
          </button>
          <button
            type="button"
            aria-label="Toggle freeze panes"
            onClick={() => {
              const next = cloneXlsxWorkbook(wb);
              const sh = next.sheets[next.activeSheetIndex]!;
              if (sh.freezeRows > 0 || sh.freezeCols > 0) {
                sh.freezeRows = 0;
                sh.freezeCols = 0;
              } else {
                sh.freezeRows = activeCell.row > 0 ? activeCell.row : 1;
                sh.freezeCols = activeCell.col;
              }
              commitWb(next, false);
              onShowToast(
                next.sheets[next.activeSheetIndex]!.freezeRows > 0
                  ? `Frozen ${next.sheets[next.activeSheetIndex]!.freezeRows} row(s)`
                  : 'Unfroze panes'
              );
            }}
            className={`flex h-8 shrink-0 items-center gap-1 rounded-lg px-1.5 text-[11.5px] ${activeSheet.freezeRows > 0 || activeSheet.freezeCols > 0 ? 'bg-blue-100 text-blue-700 dark:bg-blue-950/60 dark:text-blue-300' : 'hover:bg-[var(--pc-surface-raised)]'}`}
          >
            <Snowflake size={13} />
            <span>Freeze</span>
          </button>
          <button
            type="button"
            aria-label="Convert to table"
            onClick={() => {
              const range =
                selectionRange.endRow > selectionRange.startRow
                  ? selectionRange
                  : { startRow: 0, startCol: 0, endRow: Math.max(1, activeSheet.maxRow), endCol: Math.max(1, activeSheet.maxCol) };
              const next = cloneXlsxWorkbook(wb);
              const sh = next.sheets[next.activeSheetIndex]!;
              sh.tables.push({
                id: nextXlsxId('tbl'),
                name: `Table${sh.tables.length + 1}`,
                range,
                hasHeaderRow: true,
              });
              sh.autoFilter = { range, columnFilters: {} };
              commitWb(next, false);
              onShowToast(`Created Table${sh.tables.length} (${rangeToRef(range)})`);
            }}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-1.5 text-[11.5px] hover:bg-[var(--pc-surface-raised)]"
          >
            <Table2 size={13} />
            <span>Table</span>
          </button>

          <span className="mx-0.5 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

          {/* CSV actions */}
          <button
            type="button"
            onClick={() => csvInputRef.current?.click()}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-1.5 text-[11.5px] hover:bg-[var(--pc-surface-raised)]"
          >
            <Upload size={13} />
            <span>CSV In</span>
          </button>
          <button
            type="button"
            onClick={handleExportCsv}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-1.5 text-[11.5px] hover:bg-[var(--pc-surface-raised)]"
          >
            <Download size={13} />
            <span>CSV Out</span>
          </button>

          {/* Mobile quick access for Find/Charts/History/PDF */}
          <button
            type="button"
            onClick={() => setFindOpen((v) => !v)}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] hover:bg-[var(--pc-surface-raised)] sm:hidden"
          >
            <Search size={14} />
            <span>Find</span>
          </button>
          <button
            type="button"
            onClick={() => setChartsOpen((v) => !v)}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] hover:bg-[var(--pc-surface-raised)] sm:hidden"
          >
            <BarChart3 size={14} />
            <span>Charts</span>
          </button>
          <button
            type="button"
            onClick={() => setVersionsOpen((v) => !v)}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] hover:bg-[var(--pc-surface-raised)] md:hidden"
          >
            <History size={14} />
            <span>History</span>
          </button>
          <button
            type="button"
            onClick={() => void handleExportPdf('download')}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] hover:bg-[var(--pc-surface-raised)] sm:hidden"
          >
            <FileDown size={14} />
            <span>PDF</span>
          </button>
        </div>
      )}

      {/* Formula Bar */}
      {!loading && !loadError && (
        <div className="no-print flex h-9 shrink-0 items-center gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 text-[12.5px]">
          <span className="min-w-[68px] rounded border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 py-0.5 text-center font-mono text-[11.5px] font-semibold text-[var(--pc-label)]">
            {selectionRange.startRow === selectionRange.endRow && selectionRange.startCol === selectionRange.endCol
              ? cellCoordsToRef(activeCell.row, activeCell.col)
              : rangeToRef(selectionRange)}
          </span>
          <span className="font-serif text-[14px] italic text-emerald-700 dark:text-emerald-400">fx</span>
          <input
            ref={formulaInputRef}
            type="text"
            aria-label="Formula bar"
            value={draftInput}
            placeholder="Value or =FORMULA (e.g. =SUM(B2:B6))"
            onChange={(e) => setDraftInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                commitDraftCell(activeCell.row, activeCell.col, draftInput);
              } else if (e.key === 'Escape') {
                e.preventDefault();
                setDraftInput(getRawEditorValue(currentCellObj));
                formulaInputRef.current?.blur();
              }
            }}
            className="h-7 flex-1 rounded border border-transparent bg-[var(--pc-surface)] px-2 font-mono text-[12px] text-[var(--pc-text)] outline-none focus:border-emerald-500"
          />
          {currentCellObj?.error && (
            <span className="shrink-0 rounded bg-red-100 px-2 py-0.5 text-[11px] font-semibold text-red-700 dark:bg-red-950/60 dark:text-red-300">
              {currentCellObj.error}
            </span>
          )}
        </div>
      )}

      {/* Find & Replace Bar */}
      {findOpen && (
        <div className="no-print flex flex-wrap items-center gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 py-2 text-[12px]">
          <input
            type="text"
            aria-label="Find text"
            value={findQuery}
            onChange={(e) => setFindQuery(e.target.value)}
            placeholder="Find…"
            className="h-8 w-36 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5"
          />
          <input
            type="text"
            aria-label="Replace text"
            value={replaceText}
            onChange={(e) => setReplaceText(e.target.value)}
            placeholder="Replace with…"
            className="h-8 w-36 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5"
          />
          <label className="flex items-center gap-1">
            <input type="checkbox" checked={caseSensitive} onChange={(e) => setCaseSensitive(e.target.checked)} />
            Case
          </label>
          <label className="flex items-center gap-1">
            <input type="checkbox" checked={includeFormulas} onChange={(e) => setIncludeFormulas(e.target.checked)} />
            Formulas
          </label>
          <label className="flex items-center gap-1">
            <input type="checkbox" checked={allSheetsFind} onChange={(e) => setAllSheetsFind(e.target.checked)} />
            All sheets
          </label>
          <span className="text-[var(--pc-text-secondary)]">{findMatches.length} found</span>
          <button
            type="button"
            disabled={!findQuery || findMatches.length === 0}
            onClick={() => {
              const first = findMatches[0];
              if (!first) return;
              const next = cloneXlsxWorkbook(wb);
              next.activeSheetIndex = first.sheetIndex;
              setHistory((prev) => ({ ...prev, present: next }));
              setActiveCell({ row: first.row, col: first.col });
              setSelectionEnd({ row: first.row, col: first.col });
            }}
            className="h-8 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 font-medium disabled:opacity-40"
          >
            Jump
          </button>
          <button
            type="button"
            disabled={!findQuery || findMatches.length === 0}
            onClick={() => {
              const res = replaceCellsInWorkbook(wb, findQuery, replaceText, {
                caseSensitive,
                includeFormulas,
                allSheets: allSheetsFind,
                replaceAll: true,
              });
              if (res.replacements > 0) {
                commitWb(res.workbook, true);
                onShowToast(`Replaced ${res.replacements} occurrence(s)`);
              }
            }}
            className="flex h-8 items-center gap-1 rounded-full bg-emerald-600 px-3 font-semibold text-white disabled:opacity-40"
          >
            <Replace size={13} />
            Replace all
          </button>
          <button
            type="button"
            aria-label="Close find and replace"
            onClick={() => setFindOpen(false)}
            className="ml-auto rounded-full p-1 hover:bg-[var(--pc-pressed)]"
          >
            <X size={15} />
          </button>
        </div>
      )}

      {/* Main Grid + Side Drawers */}
      <div className="relative flex min-h-0 flex-1 overflow-hidden">
        {loading ? (
          <div className="flex flex-1 items-center justify-center text-[14px] text-[var(--pc-text-secondary)]">
            Opening XLSX workbook natively…
          </div>
        ) : loadError ? (
          <div className="flex flex-1 items-center justify-center p-6">
            <div className="max-w-lg rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-8 text-center shadow-sm">
              <AlertTriangle size={34} className="mx-auto text-[var(--pc-red)]" />
              <h2 className="mt-3 text-[18px] font-semibold text-[var(--pc-label)]">Cannot edit this workbook</h2>
              <p className="mt-1.5 text-[13.5px] text-[var(--pc-text-secondary)]">{loadError}</p>
              <p className="mt-3 text-[12.5px] text-[var(--pc-text-tertiary)]">
                PdfCraft never fakes editing by silently converting an unsupported spreadsheet to PDF.
              </p>
              <button
                type="button"
                onClick={onClose}
                className="mt-5 h-10 rounded-full bg-emerald-600 px-5 text-[13.5px] font-semibold text-white"
              >
                Return to library
              </button>
            </div>
          </div>
        ) : (
          <div
            ref={gridContainerRef}
            onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
            className="min-w-0 flex-1 overflow-auto bg-[var(--pc-surface)]"
          >
            <table className="border-collapse table-fixed text-[12.5px]">
              <thead>
                <tr style={{ height: HEADER_ROW_HEIGHT }}>
                  <th
                    style={{
                      width: ROW_HEADER_WIDTH,
                      minWidth: ROW_HEADER_WIDTH,
                      position: 'sticky',
                      top: 0,
                      left: 0,
                      zIndex: 40,
                    }}
                    className="border-b border-r border-[var(--pc-divider)] bg-[var(--pc-surface-raised)]"
                  />
                  {Array.from({ length: totalGridCols }, (_, c) => {
                    const cw = colWidthFor(c);
                    const isFrozenCol = c < frozenColCount;
                    const hasFilterCol = Boolean(activeSheet.autoFilter?.columnFilters[c]?.length);
                    return (
                      <th
                        key={c}
                        style={{
                          width: cw,
                          minWidth: cw,
                          position: 'sticky',
                          top: 0,
                          left: isFrozenCol ? frozenColLeftOffsets[c] : undefined,
                          zIndex: isFrozenCol ? 35 : 25,
                        }}
                        className={`relative select-none border-b border-r border-[var(--pc-divider)] px-1 text-center text-[11.5px] font-semibold ${
                          activeCell.col === c
                            ? 'bg-emerald-50 text-emerald-800 dark:bg-emerald-950/60 dark:text-emerald-300'
                            : 'bg-[var(--pc-surface-raised)] text-[var(--pc-text-secondary)]'
                        }`}
                      >
                        <div className="flex items-center justify-center gap-1">
                          <span
                            onClick={() => {
                              setActiveCell({ row: 0, col: c });
                              setSelectionEnd({ row: Math.max(0, activeSheet.maxRow), col: c });
                            }}
                            className="cursor-pointer"
                          >
                            {colIndexToLetter(c)}
                          </span>
                          {activeSheet.autoFilter &&
                            c >= activeSheet.autoFilter.range.startCol &&
                            c <= activeSheet.autoFilter.range.endCol && (
                              <button
                                type="button"
                                aria-label={`Filter column ${colIndexToLetter(c)}`}
                                onClick={() => setFilterMenuCol(filterMenuCol === c ? null : c)}
                                className={`rounded p-0.5 ${hasFilterCol ? 'bg-emerald-600 text-white' : 'hover:bg-[var(--pc-pressed)]'}`}
                              >
                                <ChevronDown size={11} />
                              </button>
                            )}
                        </div>
                      </th>
                    );
                  })}
                </tr>
              </thead>
              <tbody>
                {frozenRows.map((r, fi) =>
                  renderGridRow(r, true, HEADER_ROW_HEIGHT + fi * XLSX_DEFAULT_ROW_HEIGHT)
                )}
                {topSpacerPx > 0 && (
                  <tr aria-hidden="true" style={{ height: topSpacerPx }}>
                    <td colSpan={totalGridCols + 1} />
                  </tr>
                )}
                {windowRows.map((r) => renderGridRow(r, false, 0))}
                {bottomSpacerPx > 0 && (
                  <tr aria-hidden="true" style={{ height: bottomSpacerPx }}>
                    <td colSpan={totalGridCols + 1} />
                  </tr>
                )}
              </tbody>
            </table>
          </div>
        )}

        {/* Column Filter Popover */}
        {filterMenuCol !== null && activeSheet.autoFilter && (
          <div className="fixed inset-x-4 top-36 z-40 mx-auto w-72 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4 shadow-2xl">
            <div className="flex items-center justify-between">
              <span className="text-[13.5px] font-semibold">Filter column {colIndexToLetter(filterMenuCol)}</span>
              <button type="button" onClick={() => setFilterMenuCol(null)} className="rounded-full p-1 hover:bg-[var(--pc-surface-raised)]">
                <X size={15} />
              </button>
            </div>
            <div className="mt-2 max-h-56 space-y-1 overflow-y-auto text-[12.5px]">
              {collectColumnUniqueValues(activeSheet, activeSheet.autoFilter.range, filterMenuCol).map((val) => {
                const activeVals = activeSheet.autoFilter?.columnFilters[filterMenuCol] ?? [];
                const checked = activeVals.length === 0 || activeVals.includes(val);
                return (
                  <label key={val} className="flex items-center gap-2 rounded px-1.5 py-1 hover:bg-[var(--pc-surface-raised)]">
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={(e) => {
                        const all = collectColumnUniqueValues(activeSheet, activeSheet.autoFilter!.range, filterMenuCol);
                        const cur = new Set(activeVals.length === 0 ? all : activeVals);
                        if (e.target.checked) cur.add(val);
                        else cur.delete(val);
                        const next = cloneXlsxWorkbook(wb);
                        const sh = next.sheets[next.activeSheetIndex]!;
                        if (sh.autoFilter) {
                          if (cur.size === all.length) delete sh.autoFilter.columnFilters[filterMenuCol];
                          else sh.autoFilter.columnFilters[filterMenuCol] = Array.from(cur);
                        }
                        commitWb(next, false);
                      }}
                    />
                    <span className="truncate">{val || '(blank)'}</span>
                  </label>
                );
              })}
            </div>
            <button
              type="button"
              onClick={() => {
                const next = cloneXlsxWorkbook(wb);
                const sh = next.sheets[next.activeSheetIndex]!;
                if (sh.autoFilter) delete sh.autoFilter.columnFilters[filterMenuCol];
                commitWb(next, false);
                setFilterMenuCol(null);
              }}
              className="mt-3 h-8 w-full rounded-full border border-[var(--pc-divider)] text-[12px] font-medium"
            >
              Clear filter
            </button>
          </div>
        )}

        {/* Charts Side Panel */}
        {chartsOpen && !loading && !loadError && (
          <XlsxChartPanel
            workbook={wb}
            activeSheet={activeSheet}
            selection={selectionRange}
            onAddChart={(chart) => {
              const next = cloneXlsxWorkbook(wb);
              next.sheets[next.activeSheetIndex]!.charts.push(chart);
              commitWb(next, false);
              onShowToast(`Added chart “${chart.title}”`);
            }}
            onDeleteChart={(chartId) => {
              const next = cloneXlsxWorkbook(wb);
              const sh = next.sheets[next.activeSheetIndex]!;
              sh.charts = sh.charts.filter((c) => c.id !== chartId);
              commitWb(next, false);
            }}
            onClose={() => setChartsOpen(false)}
          />
        )}

        {/* Version History Side Drawer */}
        {versionsOpen && !loading && !loadError && (
          <aside className="no-print w-full shrink-0 overflow-y-auto border-l border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4 sm:w-72">
            <div className="flex items-center justify-between">
              <h2 className="text-[14px] font-semibold text-[var(--pc-label)]">Version History</h2>
              <button type="button" aria-label="Close version history" onClick={() => setVersionsOpen(false)} className="rounded-full p-1 hover:bg-[var(--pc-surface-raised)]">
                <X size={16} />
              </button>
            </div>
            <button
              type="button"
              onClick={() => {
                setVersions(appendXlsxVersionCheckpoint(docMeta.id, `Checkpoint ${versions.length + 1}`, wb));
                onShowToast('Saved workbook checkpoint');
              }}
              className="mt-3 flex h-9 w-full items-center justify-center gap-1 rounded-full bg-emerald-50 text-[12.5px] font-semibold text-emerald-700 dark:bg-emerald-950/50 dark:text-emerald-300"
            >
              <Plus size={14} /> Create checkpoint
            </button>
            <div className="mt-3 space-y-2">
              {versions.length === 0 ? (
                <p className="text-[12.5px] text-[var(--pc-text-secondary)]">No checkpoints saved yet.</p>
              ) : (
                versions.map((v) => (
                  <div key={v.id} className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
                    <div className="text-[13px] font-semibold">{v.label}</div>
                    <div className="text-[11px] text-[var(--pc-text-secondary)]">
                      {new Date(v.savedAt).toLocaleString()} · {v.cellCount} cells
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        commitWb(v.workbook, true);
                        onShowToast(`Restored “${v.label}”`);
                      }}
                      className="mt-1.5 text-[12px] font-semibold text-emerald-700 hover:underline dark:text-emerald-400"
                    >
                      Restore version
                    </button>
                  </div>
                ))
              )}
            </div>
          </aside>
        )}
      </div>

      {/* Multi-Sheet Tab Strip */}
      {!loading && !loadError && (
        <footer className="no-print flex h-10 shrink-0 items-center gap-1 overflow-x-auto border-t border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2">
          <button
            type="button"
            aria-label="Add sheet"
            onClick={() => {
              const next = addSheet(wb);
              commitWb(next, false);
              setActiveCell({ row: 0, col: 0 });
              setSelectionEnd({ row: 0, col: 0 });
            }}
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
          >
            <Plus size={15} />
          </button>
          {wb.sheets.map((s, idx) => {
            const active = idx === wb.activeSheetIndex;
            if (renamingSheetIdx === idx) {
              return (
                <input
                  key={s.id}
                  type="text"
                  autoFocus
                  value={renameValue}
                  onChange={(e) => setRenameValue(e.target.value)}
                  onBlur={() => {
                    commitWb(renameSheet(wb, idx, renameValue), true);
                    setRenamingSheetIdx(null);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      commitWb(renameSheet(wb, idx, renameValue), true);
                      setRenamingSheetIdx(null);
                    } else if (e.key === 'Escape') {
                      setRenamingSheetIdx(null);
                    }
                  }}
                  className="h-7 w-28 rounded border border-emerald-500 bg-[var(--pc-surface)] px-2 text-[12px]"
                />
              );
            }
            return (
              <div
                key={s.id}
                className={`flex h-7 shrink-0 items-center gap-1 rounded-t-md border px-2.5 text-[12px] cursor-pointer ${
                  active
                    ? 'border-[var(--pc-divider)] border-b-emerald-600 bg-[var(--pc-surface)] font-semibold text-emerald-700 dark:text-emerald-300'
                    : 'border-transparent text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface)]/70'
                }`}
                onClick={() => {
                  const next = cloneXlsxWorkbook(wb);
                  next.activeSheetIndex = idx;
                  setHistory((prev) => ({ ...prev, present: next }));
                  setActiveCell({ row: 0, col: 0 });
                  setSelectionEnd({ row: 0, col: 0 });
                }}
                onDoubleClick={() => {
                  setRenamingSheetIdx(idx);
                  setRenameValue(s.name);
                }}
              >
                <span className="max-w-[140px] truncate">{s.name}</span>
                {active && (
                  <>
                    <button
                      type="button"
                      aria-label={`Duplicate sheet ${s.name}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        commitWb(duplicateSheet(wb, idx), true);
                      }}
                      className="ml-0.5 rounded p-0.5 opacity-60 hover:opacity-100"
                    >
                      <Copy size={11} />
                    </button>
                    {wb.sheets.length > 1 && (
                      <button
                        type="button"
                        aria-label={`Delete sheet ${s.name}`}
                        onClick={(e) => {
                          e.stopPropagation();
                          commitWb(deleteSheet(wb, idx), true);
                        }}
                        className="rounded p-0.5 text-red-500 opacity-60 hover:opacity-100"
                      >
                        <Trash2 size={11} />
                      </button>
                    )}
                  </>
                )}
              </div>
            );
          })}
          <span className="ml-auto hidden shrink-0 pr-2 text-[11px] text-[var(--pc-text-tertiary)] sm:inline">
            {scrollRows.length} rows · Auto-calc on
          </span>
        </footer>
      )}

      {/* Save XLSX Modal (copy-first default + explicit overwrite confirmation) */}
      {saveDialogOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
          role="dialog"
          aria-modal="true"
          aria-label="Save XLSX"
        >
          <div className="w-full max-w-md rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-2xl">
            <h2 className="text-[18px] font-semibold text-[var(--pc-label)]">Save &amp; Export Workbook</h2>
            <p className="mt-1 text-[13px] text-[var(--pc-text-secondary)]">
              Save a new .xlsx copy by default to keep your original file safe. Formulas are preserved verbatim.
            </p>

            <div className="mt-4 space-y-2">
              <label className="flex cursor-pointer items-start gap-2.5 rounded-xl border border-[var(--pc-divider)] p-3">
                <input
                  type="radio"
                  name="xlsxSaveMode"
                  checked={saveMode === 'copy'}
                  onChange={() => setSaveMode('copy')}
                  className="mt-1"
                />
                <div className="flex-1">
                  <div className="text-[13.5px] font-semibold text-[var(--pc-label)]">Save a copy (recommended)</div>
                  <input
                    type="text"
                    value={saveFileName}
                    onChange={(e) => setSaveFileName(e.target.value)}
                    disabled={saveMode !== 'copy'}
                    className="mt-1.5 h-9 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[13px] disabled:opacity-50"
                  />
                </div>
              </label>

              <label className="flex cursor-pointer items-start gap-2.5 rounded-xl border border-[var(--pc-divider)] p-3">
                <input
                  type="radio"
                  name="xlsxSaveMode"
                  checked={saveMode === 'overwrite'}
                  onChange={() => setSaveMode('overwrite')}
                  className="mt-1"
                />
                <div className="flex-1">
                  <div className="text-[13.5px] font-semibold text-[var(--pc-label)]">Overwrite original</div>
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">
                    Replaces “{docMeta.name}” after validating the rebuilt workbook archive.
                  </p>
                  {saveMode === 'overwrite' && (
                    <label className="mt-2 flex items-center gap-2 text-[12px] text-amber-800 dark:text-amber-300">
                      <input
                        type="checkbox"
                        checked={overwriteConfirmed}
                        onChange={(e) => setOverwriteConfirmed(e.target.checked)}
                      />
                      <span>I confirm replacing the source file</span>
                    </label>
                  )}
                </div>
              </label>
            </div>

            <div className="mt-4 flex flex-wrap gap-2 border-t border-[var(--pc-divider)] pt-4">
              <button
                type="button"
                onClick={() => void handleDownloadXlsx()}
                disabled={busyAction !== null}
                className="flex h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-medium hover:bg-[var(--pc-surface-raised)]"
              >
                <Download size={14} /> Download .xlsx
              </button>
              <button
                type="button"
                onClick={handleExportCsv}
                className="flex h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-medium hover:bg-[var(--pc-surface-raised)]"
              >
                <Download size={14} /> Export CSV
              </button>
              <button
                type="button"
                onClick={() => void handleExportPdf('library')}
                disabled={busyAction !== null}
                className="flex h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-medium hover:bg-[var(--pc-surface-raised)]"
              >
                <FileDown size={14} /> Export PDF to library
              </button>
            </div>

            <div className="mt-5 flex items-center justify-end gap-2">
              <button
                type="button"
                onClick={() => setSaveDialogOpen(false)}
                className="h-10 rounded-full border border-[var(--pc-divider)] px-4 text-[13.5px] font-medium"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void handleConfirmSave()}
                disabled={busyAction !== null || (saveMode === 'overwrite' && !overwriteConfirmed)}
                className="h-10 rounded-full bg-emerald-600 px-5 text-[13.5px] font-semibold text-white disabled:opacity-50"
              >
                {busyAction === 'save' ? 'Saving…' : 'Save XLSX'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
