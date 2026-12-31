/**
 * PC-009 Pure PDF Editing Workspace Domain Model.
 * Runtime-agnostic: zero DOM, React, or Node-only imports.
 * Shared by the web companion, unit/integrity tests, and mirrored in Kotlin (`PdfEditTransaction.kt`).
 */

export const EDIT_LIMITS = {
  maxHistoryDepth: 30,
  maxObjectsPerDoc: 500,
  maxPageRangeParts: 50,
  maxMetadataFieldLen: 512,
  maxWatermarkTextLen: 120,
  maxHeaderFooterLen: 160,
  maxImageBytes: 12 * 1024 * 1024, // 12 MiB per embedded image
  recoveryStorageKey: 'pdfcraft_edit_recovery_v1',
  recoveryMaxAgeMs: 7 * 24 * 60 * 60 * 1000, // 7 days
} as const;

export type EditWorkspaceTab = 'objects' | 'pages' | 'decorate' | 'metadata' | 'split_merge';

export type EditObjectKind = 'text' | 'image' | 'text_patch';

export interface EditObjectBase {
  id: string;
  pageIndex: number; // 0-indexed relative to current workspace page plan
  kind: EditObjectKind;
  /** Normalized top-left coordinates (0..1) relative to displayed CropBox. */
  x: number;
  y: number;
  /** Normalized width and height (0.02..1). */
  w: number;
  h: number;
  opacity: number; // 0.05..1
}

export interface TextEditObject extends EditObjectBase {
  kind: 'text';
  text: string;
  color: string;
  fontSize: number; // 6..96 pt
  bold: boolean;
}

/**
 * Overlay text-patch ("edit text where technically supported"):
 * Draws an opaque background patch over existing rendered content and writes replacement text.
 * We explicitly disclose that true font-subset glyph rewriting is only available when the native
 * engine supports matching embedded font metrics and encodings.
 */
export interface TextPatchObject extends EditObjectBase {
  kind: 'text_patch';
  text: string;
  color: string;
  backgroundColor: string;
  fontSize: number;
  bold: boolean;
}

export interface ImageEditObject extends EditObjectBase {
  kind: 'image';
  /** Data URL (image/png or image/jpeg). */
  dataUrl: string;
  label: string;
}

export type EditObject = TextEditObject | TextPatchObject | ImageEditObject;

export type EditPagePlanItem =
  | { id: string; kind: 'source'; sourceIndex: number; rotateDelta: number }
  | { id: string; kind: 'blank'; rotateDelta: number };

export interface CropMarginsPct {
  top: number;
  right: number;
  bottom: number;
  left: number;
}

export interface WatermarkConfig {
  enabled: boolean;
  text: string;
  color: string;
  opacity: number; // 0.05..0.85
  fontSize: number; // 14..120
  rotationDeg: number; // -90..90
  scope: 'all' | 'current';
}

export interface HeaderFooterConfig {
  enabled: boolean;
  headerLeft: string;
  headerCenter: string;
  headerRight: string;
  footerLeft: string;
  footerCenter: string;
  footerRight: string;
  fontSize: number; // 7..18
  color: string;
  marginPt: number; // 12..60
  /** Skip page 0 (cover page) when true. */
  skipFirstPage: boolean;
}

export type PageNumberPosition =
  | 'bottom-center'
  | 'bottom-right'
  | 'bottom-left'
  | 'top-center'
  | 'top-right';

export interface PageNumberConfig {
  enabled: boolean;
  position: PageNumberPosition;
  startNumber: number;
  format: 'number' | 'page_n' | 'page_n_of_m';
  fontSize: number; // 7..18
  color: string;
  skipFirstPage: boolean;
}

export interface PdfMetadataFields {
  title: string;
  author: string;
  subject: string;
  keywords: string; // comma-separated
  creator: string;
}

export interface EditWorkspaceState {
  plan: EditPagePlanItem[];
  objects: EditObject[];
  cropAll: CropMarginsPct;
  watermark: WatermarkConfig;
  headerFooter: HeaderFooterConfig;
  pageNumbers: PageNumberConfig;
  metadata: PdfMetadataFields;
}

export interface EditHistoryStack {
  past: EditWorkspaceState[];
  present: EditWorkspaceState;
  future: EditWorkspaceState[];
}

export interface ParsedPageRange {
  label: string;
  /** 0-indexed page numbers inside the range (inclusive). */
  pageIndices: number[];
}

export interface ValidationReport {
  ok: boolean;
  pageCount: number;
  byteLength: number;
  headerValid: boolean;
  errors: string[];
  warnings: string[];
}

export interface SaveTargetRequest {
  mode: 'save_copy' | 'overwrite_source';
  /** Explicit user confirmation flag required when `mode === 'overwrite_source'`. */
  overwriteConfirmed: boolean;
  sourceName: string;
  copyName?: string;
}

export interface EditRecoveryRecord {
  docId: string;
  docName: string;
  sourceVersion: number;
  savedAt: number;
  state: EditWorkspaceState;
  dirtySummary: string;
}

export const TEXT_EDITING_DISCLOSURE =
  'PdfCraft supports adding new text, placing replacement overlay patches over existing regions, and editing PDF metadata. Universal in-place reflow/rewriting of arbitrary embedded or subsetted PDF fonts, vector outlines, or scanned text is not guaranteed; original page layout is preserved.';

export function createInitialEditState(
  sourcePageCount: number,
  initialMeta?: Partial<PdfMetadataFields>
): EditWorkspaceState {
  const safeCount = Math.max(1, Math.min(Math.trunc(sourcePageCount || 1), 10_000));
  return {
    plan: Array.from({ length: safeCount }, (_, i) => ({
      id: `pg-src-${i}`,
      kind: 'source' as const,
      sourceIndex: i,
      rotateDelta: 0,
    })),
    objects: [],
    cropAll: { top: 0, right: 0, bottom: 0, left: 0 },
    watermark: {
      enabled: false,
      text: 'CONFIDENTIAL',
      color: '#6b7280',
      opacity: 0.2,
      fontSize: 52,
      rotationDeg: 45,
      scope: 'all',
    },
    headerFooter: {
      enabled: false,
      headerLeft: '',
      headerCenter: '',
      headerRight: '',
      footerLeft: '',
      footerCenter: '',
      footerRight: '',
      fontSize: 9,
      color: '#4b5563',
      marginPt: 26,
      skipFirstPage: false,
    },
    pageNumbers: {
      enabled: false,
      position: 'bottom-center',
      startNumber: 1,
      format: 'page_n_of_m',
      fontSize: 9,
      color: '#4b5563',
      skipFirstPage: false,
    },
    metadata: {
      title: initialMeta?.title ?? '',
      author: initialMeta?.author ?? '',
      subject: initialMeta?.subject ?? '',
      keywords: initialMeta?.keywords ?? '',
      creator: initialMeta?.creator ?? 'PdfCraft',
    },
  };
}

export function cloneEditState(state: EditWorkspaceState): EditWorkspaceState {
  return {
    plan: state.plan.map((p) => ({ ...p })),
    objects: state.objects.map((o) => ({ ...o })),
    cropAll: { ...state.cropAll },
    watermark: { ...state.watermark },
    headerFooter: { ...state.headerFooter },
    pageNumbers: { ...state.pageNumbers },
    metadata: { ...state.metadata },
  };
}

export function createHistoryStack(initial: EditWorkspaceState): EditHistoryStack {
  return {
    past: [],
    present: cloneEditState(initial),
    future: [],
  };
}

export function pushHistoryState(
  stack: EditHistoryStack,
  next: EditWorkspaceState,
  maxDepth: number = EDIT_LIMITS.maxHistoryDepth
): EditHistoryStack {
  const past = [...stack.past, cloneEditState(stack.present)];
  while (past.length > maxDepth) {
    past.shift();
  }
  return {
    past,
    present: cloneEditState(next),
    future: [],
  };
}

export function undoHistoryState(stack: EditHistoryStack): EditHistoryStack {
  if (stack.past.length === 0) return stack;
  const previous = stack.past[stack.past.length - 1];
  return {
    past: stack.past.slice(0, -1),
    present: cloneEditState(previous),
    future: [cloneEditState(stack.present), ...stack.future].slice(0, EDIT_LIMITS.maxHistoryDepth),
  };
}

export function redoHistoryState(stack: EditHistoryStack): EditHistoryStack {
  if (stack.future.length === 0) return stack;
  const [next, ...rest] = stack.future;
  return {
    past: [...stack.past, cloneEditState(stack.present)].slice(-EDIT_LIMITS.maxHistoryDepth),
    present: cloneEditState(next),
    future: rest,
  };
}

export function clampObjectRect(
  x: number,
  y: number,
  w: number,
  h: number
): { x: number; y: number; w: number; h: number } {
  const safeW = Number.isFinite(w) ? Math.max(0.03, Math.min(0.98, w)) : 0.2;
  const safeH = Number.isFinite(h) ? Math.max(0.025, Math.min(0.95, h)) : 0.08;
  const safeX = Number.isFinite(x) ? Math.max(0, Math.min(1 - safeW, x)) : 0.1;
  const safeY = Number.isFinite(y) ? Math.max(0, Math.min(1 - safeH, y)) : 0.1;
  return { x: safeX, y: safeY, w: safeW, h: safeH };
}

export function movePagePlanItem(
  plan: readonly EditPagePlanItem[],
  fromIdx: number,
  toIdx: number
): EditPagePlanItem[] {
  if (
    fromIdx < 0 ||
    fromIdx >= plan.length ||
    toIdx < 0 ||
    toIdx >= plan.length ||
    fromIdx === toIdx
  ) {
    return plan.map((p) => ({ ...p }));
  }
  const next = plan.map((p) => ({ ...p }));
  const [moved] = next.splice(fromIdx, 1);
  next.splice(toIdx, 0, moved);
  return next;
}

export function duplicatePagePlanItem(
  plan: readonly EditPagePlanItem[],
  idx: number,
  newId: string
): EditPagePlanItem[] {
  if (idx < 0 || idx >= plan.length) return plan.map((p) => ({ ...p }));
  const copy: EditPagePlanItem = { ...plan[idx], id: newId };
  const next = plan.map((p) => ({ ...p }));
  next.splice(idx + 1, 0, copy);
  return next;
}

export function deletePagePlanItem(
  plan: readonly EditPagePlanItem[],
  idx: number
): EditPagePlanItem[] {
  if (plan.length <= 1 || idx < 0 || idx >= plan.length) return plan.map((p) => ({ ...p }));
  return plan.filter((_, i) => i !== idx).map((p) => ({ ...p }));
}

export function rotatePagePlanItem(
  plan: readonly EditPagePlanItem[],
  idx: number,
  deltaDeg: number
): EditPagePlanItem[] {
  return plan.map((item, i) => {
    if (i !== idx) return { ...item };
    const safeDelta = Number.isFinite(deltaDeg) ? Math.round(deltaDeg) : 0;
    return { ...item, rotateDelta: (((item.rotateDelta + safeDelta) % 360) + 360) % 360 };
  });
}

/**
 * Re-indexes objects when a page is duplicated, moved, or deleted so overlays stay anchored
 * to the right pages instead of drifting silently.
 */
export function remapObjectsForPageDelete(
  objects: readonly EditObject[],
  deletedPageIdx: number
): EditObject[] {
  const out: EditObject[] = [];
  for (const obj of objects) {
    if (obj.pageIndex === deletedPageIdx) continue;
    out.push(
      obj.pageIndex > deletedPageIdx
        ? { ...obj, pageIndex: obj.pageIndex - 1 }
        : { ...obj }
    );
  }
  return out;
}

export function remapObjectsForPageMove(
  objects: readonly EditObject[],
  fromIdx: number,
  toIdx: number
): EditObject[] {
  if (fromIdx === toIdx) return objects.map((o) => ({ ...o }));
  return objects.map((obj) => {
    let nextIdx = obj.pageIndex;
    if (obj.pageIndex === fromIdx) {
      nextIdx = toIdx;
    } else if (fromIdx < toIdx && obj.pageIndex > fromIdx && obj.pageIndex <= toIdx) {
      nextIdx = obj.pageIndex - 1;
    } else if (toIdx < fromIdx && obj.pageIndex >= toIdx && obj.pageIndex < fromIdx) {
      nextIdx = obj.pageIndex + 1;
    }
    return { ...obj, pageIndex: nextIdx };
  });
}

export function remapObjectsForPageInsert(
  objects: readonly EditObject[],
  insertedAtIdx: number
): EditObject[] {
  return objects.map((obj) =>
    obj.pageIndex >= insertedAtIdx ? { ...obj, pageIndex: obj.pageIndex + 1 } : { ...obj }
  );
}

/**
 * Expands header/footer/page-number template tokens (`{page}`, `{total}`, `{date}`).
 */
export function expandTemplateTokens(
  template: string,
  pageNumber: number,
  totalPages: number,
  dateLabel?: string
): string {
  if (!template) return '';
  const dateStr = dateLabel ?? new Date().toISOString().slice(0, 10);
  return template
    .replace(/\{page\}/gi, String(pageNumber))
    .replace(/\{total\}/gi, String(totalPages))
    .replace(/\{date\}/gi, dateStr);
}

export function formatPageNumberLabel(
  cfg: PageNumberConfig,
  displayPageNumber: number,
  totalPages: number
): string {
  switch (cfg.format) {
    case 'number':
      return String(displayPageNumber);
    case 'page_n':
      return `Page ${displayPageNumber}`;
    case 'page_n_of_m':
    default:
      return `Page ${displayPageNumber} of ${totalPages}`;
  }
}

/**
 * Parses comma-separated 1-indexed page ranges like `"1-2, 4, 6-7"`.
 * Rejects empty, reversed, non-numeric, or out-of-bounds ranges with an actionable error.
 */
export function parsePageRanges(
  spec: string,
  pageCount: number
): { ok: true; ranges: ParsedPageRange[] } | { ok: false; error: string } {
  if (!Number.isInteger(pageCount) || pageCount <= 0) {
    return { ok: false, error: 'Document has no pages.' };
  }
  const trimmed = (spec || '').trim();
  if (!trimmed) {
    return { ok: false, error: 'Enter at least one page or range (for example: 1-2, 3-4).' };
  }
  const parts = trimmed
    .split(',')
    .map((p) => p.trim())
    .filter(Boolean);
  if (parts.length === 0) {
    return { ok: false, error: 'Enter at least one page or range.' };
  }
  if (parts.length > EDIT_LIMITS.maxPageRangeParts) {
    return { ok: false, error: `Maximum ${EDIT_LIMITS.maxPageRangeParts} ranges per split.` };
  }

  const ranges: ParsedPageRange[] = [];
  for (const part of parts) {
    const match = /^(\d+)(?:\s*-\s*(\d+))?$/.exec(part);
    if (!match) {
      return { ok: false, error: `Invalid range "${part}". Use numbers like "1-3, 4".` };
    }
    const start = parseInt(match[1], 10);
    const end = match[2] ? parseInt(match[2], 10) : start;
    if (start < 1 || end < 1 || start > pageCount || end > pageCount) {
      return {
        ok: false,
        error: `Range "${part}" is outside the document's ${pageCount} pages.`,
      };
    }
    if (end < start) {
      return { ok: false, error: `Range "${part}" starts after it ends.` };
    }
    const pageIndices: number[] = [];
    for (let p = start; p <= end; p++) {
      pageIndices.push(p - 1);
    }
    ranges.push({
      label: start === end ? `p${start}` : `p${start}-${end}`,
      pageIndices,
    });
  }
  return { ok: true, ranges };
}

export function buildSaveCopyName(sourceName: string, suffix = 'edited'): string {
  const clean = (sourceName || 'document.pdf').trim();
  const base = clean.replace(/\.pdf$/i, '');
  return `${base} (${suffix}).pdf`;
}

/**
 * Enforces the PC-009 safety invariant: NEVER silently overwrite the source document.
 */
export function assertSaveTargetAllowed(req: SaveTargetRequest): {
  mode: 'save_copy' | 'overwrite_source';
  targetName: string;
} {
  if (req.mode === 'overwrite_source') {
    if (!req.overwriteConfirmed) {
      throw new Error(
        'Overwrite blocked: explicit confirmation is required before replacing the source document.'
      );
    }
    return { mode: 'overwrite_source', targetName: req.sourceName };
  }
  const desired = req.copyName?.trim();
  const copyName = desired
    ? desired.toLowerCase().endsWith('.pdf')
      ? desired
      : `${desired}.pdf`
    : buildSaveCopyName(req.sourceName);
  return { mode: 'save_copy', targetName: copyName };
}

export function summarizeEditDirtyState(
  state: EditWorkspaceState,
  sourcePageCount: number
): string {
  const parts: string[] = [];
  const planChanged =
    state.plan.length !== sourcePageCount ||
    state.plan.some((p, i) => p.kind !== 'source' || p.sourceIndex !== i || p.rotateDelta !== 0);
  if (planChanged) parts.push(`${state.plan.length}p layout`);
  if (state.objects.length > 0) {
    parts.push(`${state.objects.length} ${state.objects.length === 1 ? 'object' : 'objects'}`);
  }
  const hasCrop =
    state.cropAll.top > 0 ||
    state.cropAll.right > 0 ||
    state.cropAll.bottom > 0 ||
    state.cropAll.left > 0;
  if (hasCrop) parts.push('crop');
  if (state.watermark.enabled && state.watermark.text.trim()) parts.push('watermark');
  if (state.headerFooter.enabled) parts.push('header/footer');
  if (state.pageNumbers.enabled) parts.push('page numbers');
  if (
    state.metadata.title.trim() ||
    state.metadata.author.trim() ||
    state.metadata.subject.trim() ||
    state.metadata.keywords.trim()
  ) {
    parts.push('metadata');
  }
  return parts.join(', ');
}

export function isEditStateDirty(state: EditWorkspaceState, sourcePageCount: number): boolean {
  return summarizeEditDirtyState(state, sourcePageCount).length > 0;
}

// ---------------------------------------------------------------------------
// Interrupted-operation recovery journal (localStorage; skips oversized images)
// ---------------------------------------------------------------------------

function getStorage(): Storage | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null;
  } catch {
    return null;
  }
}

export function saveEditRecovery(record: EditRecoveryRecord): boolean {
  const store = getStorage();
  if (!store) return false;
  try {
    const all = loadAllEditRecoveries();
    // Guard quota: strip oversized embedded data URLs above 256 KiB if needed
    const safeObjects = record.state.objects.map((o) =>
      o.kind === 'image' && o.dataUrl.length > 262_144
        ? { ...o, dataUrl: '' }
        : o
    );
    all[record.docId] = {
      ...record,
      state: { ...record.state, objects: safeObjects },
    };
    store.setItem(EDIT_LIMITS.recoveryStorageKey, JSON.stringify(all));
    return true;
  } catch {
    return false;
  }
}

export function loadAllEditRecoveries(): Record<string, EditRecoveryRecord> {
  const store = getStorage();
  if (!store) return {};
  try {
    const raw = store.getItem(EDIT_LIMITS.recoveryStorageKey);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, EditRecoveryRecord>;
    if (!parsed || typeof parsed !== 'object') return {};
    const now = Date.now();
    const cleaned: Record<string, EditRecoveryRecord> = {};
    for (const [k, v] of Object.entries(parsed)) {
      if (v && v.docId && v.state && now - (v.savedAt || 0) < EDIT_LIMITS.recoveryMaxAgeMs) {
        cleaned[k] = v;
      }
    }
    return cleaned;
  } catch {
    return {};
  }
}

export function loadEditRecovery(docId: string): EditRecoveryRecord | null {
  const all = loadAllEditRecoveries();
  return all[docId] ?? null;
}

export function clearEditRecovery(docId: string): void {
  const store = getStorage();
  if (!store) return;
  try {
    const all = loadAllEditRecoveries();
    if (!(docId in all)) return;
    delete all[docId];
    store.setItem(EDIT_LIMITS.recoveryStorageKey, JSON.stringify(all));
  } catch {
    // ignore storage errors
  }
}
