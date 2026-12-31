export type ReaderViewMode = 'continuous' | 'single' | 'two-page';
export type ReaderPanelTab = 'thumbnails' | 'outline' | 'bookmarks' | 'attachments';

export interface ReaderBookmark {
  id: string;
  pageIndex: number; // 0-indexed
  label: string;
  createdAt: number;
}

export interface ReaderOutlineNode {
  id: string;
  title: string;
  pageIndex: number | null; // null if destination cannot be resolved
  depth: number;
  url?: string;
}

export interface ReaderAttachmentItem {
  name: string;
  size: number;
  mimeType: string;
  content: Uint8Array;
}

export interface ReaderPersistedState {
  docId: string;
  lastPage: number;
  zoom: number;
  viewMode: ReaderViewMode;
  rotation: 0 | 90 | 180 | 270;
  bookmarks: ReaderBookmark[];
  updatedAt: number;
}

export interface LinkSafetyResult {
  allowed: boolean;
  scheme: string;
  normalizedUrl: string;
  reason?: string;
}

const ALLOWED_EXTERNAL_SCHEMES = new Set(['http:', 'https:', 'mailto:', 'tel:']);
const READER_STATE_KEY = 'pdfcraft_reader_state_v1';

export const READER_LIMITS = {
  minZoom: 0.5,
  maxZoom: 3.0,
  defaultZoom: 1.0,
  zoomStep: 0.2,
  renderWindowRadius: 2, // render pages within ±2 of active page in continuous mode
  lowMemoryWindowRadius: 1,
  maxOutlineNodes: 500,
  maxBookmarksPerDoc: 200,
  maxThumbnailsCached: 48,
} as const;

export function clampZoom(zoom: number): number {
  if (!Number.isFinite(zoom)) return READER_LIMITS.defaultZoom;
  return Math.max(READER_LIMITS.minZoom, Math.min(READER_LIMITS.maxZoom, Number(zoom.toFixed(2))));
}

export function normalizeRotation(deg: number): 0 | 90 | 180 | 270 {
  const n = Number.isFinite(deg) ? ((Math.round(deg / 90) * 90) % 360 + 360) % 360 : 0;
  if (n === 90 || n === 180 || n === 270) return n;
  return 0;
}

export function clampPageIndex(pageIndex: number, pageCount: number): number {
  if (pageCount <= 0 || !Number.isFinite(pageIndex)) return 0;
  return Math.max(0, Math.min(Math.trunc(pageIndex), pageCount - 1));
}

export function computeReadingProgress(pageIndex: number, pageCount: number): number {
  if (pageCount <= 0) return 0;
  if (pageCount === 1) return 1;
  return Math.max(0, Math.min(1, (clampPageIndex(pageIndex, pageCount) + 1) / pageCount));
}

/**
 * Returns the page indices that should currently display on screen for the chosen view mode.
 */
export function getVisiblePageIndices(
  viewMode: ReaderViewMode,
  currentPage: number,
  pageCount: number
): number[] {
  if (pageCount <= 0) return [];
  const safe = clampPageIndex(currentPage, pageCount);
  if (viewMode === 'continuous') {
    return Array.from({ length: pageCount }, (_, i) => i);
  }
  if (viewMode === 'single') {
    return [safe];
  }
  // Two-page spread: pair (0,1), (2,3), ...
  const spreadStart = safe % 2 === 0 ? safe : safe - 1;
  const pages = [spreadStart];
  if (spreadStart + 1 < pageCount) {
    pages.push(spreadStart + 1);
  }
  return pages;
}

export function getPageStep(viewMode: ReaderViewMode): number {
  return viewMode === 'two-page' ? 2 : 1;
}

/**
 * Windowed render check for large documents: only mount active canvas pixels inside ±radius
 * of the focal page index (keeps memory flat on 200+ page documents).
 */
export function shouldRenderPageCanvas(
  pageIndex: number,
  focalPage: number,
  viewMode: ReaderViewMode,
  lowMemory = false
): boolean {
  if (viewMode !== 'continuous') {
    return true;
  }
  const radius = lowMemory ? READER_LIMITS.lowMemoryWindowRadius : READER_LIMITS.renderWindowRadius;
  return Math.abs(pageIndex - focalPage) <= radius;
}

/**
 * Explicit external link scheme allowlist (mirrors Android SEC-02 fix).
 * Blocks `javascript:`, `file:`, `intent:`, `data:`, `content:`, and unknown custom schemes.
 */
export function validateExternalLink(rawUrl: string): LinkSafetyResult {
  const trimmed = (rawUrl || '').trim();
  if (!trimmed) {
    return { allowed: false, scheme: '', normalizedUrl: '', reason: 'Empty URL.' };
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { allowed: false, scheme: '', normalizedUrl: trimmed, reason: 'Malformed URL.' };
  }
  const scheme = parsed.protocol.toLowerCase();
  if (!ALLOWED_EXTERNAL_SCHEMES.has(scheme)) {
    return {
      allowed: false,
      scheme,
      normalizedUrl: trimmed,
      reason: `Blocked unsupported link scheme "${scheme}". Only http, https, mailto, and tel links are allowed.`,
    };
  }
  if ((scheme === 'http:' || scheme === 'https:') && !parsed.hostname) {
    return { allowed: false, scheme, normalizedUrl: trimmed, reason: 'Missing hostname in URL.' };
  }
  return { allowed: true, scheme, normalizedUrl: parsed.href };
}

export function toggleBookmarkList(
  bookmarks: readonly ReaderBookmark[],
  pageIndex: number,
  defaultLabel?: string,
  idFactory: () => string = () => `bm-${Date.now()}-${pageIndex}`
): { bookmarks: ReaderBookmark[]; added: boolean } {
  const existing = bookmarks.find((b) => b.pageIndex === pageIndex);
  if (existing) {
    return {
      bookmarks: bookmarks.filter((b) => b.pageIndex !== pageIndex),
      added: false,
    };
  }
  if (bookmarks.length >= READER_LIMITS.maxBookmarksPerDoc) {
    return { bookmarks: [...bookmarks], added: false };
  }
  const next: ReaderBookmark = {
    id: idFactory(),
    pageIndex,
    label: (defaultLabel || `Page ${pageIndex + 1}`).trim().slice(0, 80),
    createdAt: Date.now(),
  };
  return {
    bookmarks: [...bookmarks, next].sort((a, b) => a.pageIndex - b.pageIndex),
    added: true,
  };
}

export function renameBookmarkInList(
  bookmarks: readonly ReaderBookmark[],
  id: string,
  label: string
): ReaderBookmark[] {
  const trimmed = label.trim().slice(0, 80);
  if (!trimmed) return [...bookmarks];
  return bookmarks.map((b) => (b.id === id ? { ...b, label: trimmed } : b));
}

export function guessAttachmentMime(name: string): string {
  const ext = name.toLowerCase().split('.').pop() || '';
  switch (ext) {
    case 'pdf': return 'application/pdf';
    case 'txt': case 'log': case 'md': return 'text/plain';
    case 'csv': return 'text/csv';
    case 'json': return 'application/json';
    case 'png': return 'image/png';
    case 'jpg': case 'jpeg': return 'image/jpeg';
    case 'webp': return 'image/webp';
    default: return 'application/octet-stream';
  }
}

export function formatBytesCompact(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function createDefaultReaderState(docId: string, fallbackContinuous = true): ReaderPersistedState {
  return {
    docId,
    lastPage: 0,
    zoom: READER_LIMITS.defaultZoom,
    viewMode: fallbackContinuous ? 'continuous' : 'single',
    rotation: 0,
    bookmarks: [],
    updatedAt: Date.now(),
  };
}

function readStateMap(): Record<string, ReaderPersistedState> {
  if (typeof localStorage === 'undefined') return {};
  try {
    const raw = localStorage.getItem(READER_STATE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, ReaderPersistedState>) : {};
  } catch {
    return {};
  }
}

function writeStateMap(map: Record<string, ReaderPersistedState>): void {
  if (typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(READER_STATE_KEY, JSON.stringify(map));
  } catch {
    // Ignore storage quota failures gracefully
  }
}

export function loadReaderState(docId: string, fallbackContinuous = true): ReaderPersistedState {
  const map = readStateMap();
  const saved = map[docId];
  if (!saved) return createDefaultReaderState(docId, fallbackContinuous);
  const viewMode: ReaderViewMode =
    saved.viewMode === 'single' || saved.viewMode === 'two-page' || saved.viewMode === 'continuous'
      ? saved.viewMode
      : fallbackContinuous
      ? 'continuous'
      : 'single';
  return {
    docId,
    lastPage: Math.max(0, Math.trunc(saved.lastPage || 0)),
    zoom: clampZoom(saved.zoom),
    viewMode,
    rotation: normalizeRotation(saved.rotation),
    bookmarks: Array.isArray(saved.bookmarks) ? saved.bookmarks.slice(0, READER_LIMITS.maxBookmarksPerDoc) : [],
    updatedAt: typeof saved.updatedAt === 'number' ? saved.updatedAt : Date.now(),
  };
}

export function saveReaderState(state: ReaderPersistedState): void {
  const map = readStateMap();
  map[state.docId] = {
    ...state,
    lastPage: Math.max(0, Math.trunc(state.lastPage)),
    zoom: clampZoom(state.zoom),
    rotation: normalizeRotation(state.rotation),
    bookmarks: state.bookmarks.slice(0, READER_LIMITS.maxBookmarksPerDoc),
    updatedAt: Date.now(),
  };
  writeStateMap(map);
}

/**
 * Simple bounded LRU cache for thumbnail data URLs to keep large-library/large-PDF memory bounded.
 */
export class ThumbnailLruCache {
  private readonly maxEntries: number;
  private readonly map = new Map<string, string>();

  constructor(maxEntries: number = READER_LIMITS.maxThumbnailsCached) {
    this.maxEntries = Math.max(4, maxEntries);
  }

  public get(key: string): string | undefined {
    const val = this.map.get(key);
    if (val === undefined) return undefined;
    // Refresh recency
    this.map.delete(key);
    this.map.set(key, val);
    return val;
  }

  public set(key: string, dataUrl: string): void {
    if (this.map.has(key)) this.map.delete(key);
    this.map.set(key, dataUrl);
    while (this.map.size > this.maxEntries) {
      const oldest = this.map.keys().next().value;
      if (oldest !== undefined) this.map.delete(oldest);
      else break;
    }
  }

  public trimTo(targetCount: number): void {
    const keep = Math.max(0, targetCount);
    while (this.map.size > keep) {
      const oldest = this.map.keys().next().value;
      if (oldest !== undefined) this.map.delete(oldest);
      else break;
    }
  }

  public clear(): void {
    this.map.clear();
  }

  public get size(): number {
    return this.map.size;
  }
}
