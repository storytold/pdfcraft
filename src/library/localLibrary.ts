import type {
  DocHistoryEvent,
  LibraryDateFilter,
  LibraryFormatFilter,
  LibraryPermissionState,
  LibrarySourceKind,
  SearchPrivacySettings,
  StoredDocMeta,
} from '../types';

export type LibrarySection =
  | 'all'
  | 'recent'
  | 'pinned'
  | 'favorites'
  | 'collections'
  | 'tags'
  | 'folders'
  | 'trash';

export type LibrarySortMode = 'recent' | 'updated' | 'name' | 'size' | 'format';

export interface LibraryFilterQuery {
  section: LibrarySection;
  text: string;
  collection: string | null;
  tag: string | null;
  localFolder: string | null;
  format: LibraryFormatFilter;
  dateRange: LibraryDateFilter;
  includeMetadata: boolean;
  includeContent: boolean;
  now?: number;
}

export interface SearchIndexEntry {
  docId: string;
  nameTokens: string[];
  metaTokens: string[];
  contentText: string; // Empty when content indexing disabled or folder excluded
  indexedAt: number;
}

export type LocalSearchIndex = Record<string, SearchIndexEntry>;

export interface LibrarySearchMatch {
  doc: StoredDocMeta;
  score: number;
  matchedIn: Array<'filename' | 'metadata' | 'content'>;
  snippet?: string;
}

export interface ConflictCheckResult {
  hasConflict: boolean;
  conflictingDoc?: StoredDocMeta;
  suggestedName: string;
}

export const DEFAULT_LOCAL_FOLDERS = ['General', 'Inbox', 'Archive'] as const;
export const DEFAULT_TAGS = ['Important', 'Reference', 'Signed', 'Review'] as const;

export const DEFAULT_SEARCH_PRIVACY: SearchPrivacySettings = {
  indexMetadata: true,
  indexContent: false, // Privacy-first: opt-in content indexing
  excludedFolders: [],
  excludedCollections: [],
  maxSnippetLength: 140,
};

/**
 * Reject raw filesystem paths (e.g. /sdcard/..., /storage/..., C:\..., file://...).
 * PdfCraft only accepts SAF content:// URIs or opaque local storage/web handle IDs.
 */
export function validateDocumentSourceUri(
  rawUri: string | undefined,
  sourceKind: LibrarySourceKind = 'indexeddb'
): { valid: true; normalized?: string } | { valid: false; reason: string } {
  if (!rawUri) return { valid: true };
  const trimmed = rawUri.trim();
  if (!trimmed) return { valid: true };

  if (/^file:\/\//i.test(trimmed)) {
    return { valid: false, reason: 'Raw file:// paths are disallowed. Use SAF content:// URIs or local handles.' };
  }
  if (/^\/(sdcard|storage|data|mnt|system|etc|Users|home|var|tmp)\b/i.test(trimmed)) {
    return { valid: false, reason: 'Arbitrary filesystem paths are not allowed. Pick documents through SAF.' };
  }
  if (/^[a-zA-Z]:\\/.test(trimmed) || trimmed.includes('..') || /%2e%2e/i.test(trimmed) || trimmed.includes('\\')) {
    return { valid: false, reason: 'Invalid or traversal path rejected.' };
  }
  if ((sourceKind === 'saf_document' || sourceKind === 'saf_tree') && !/^content:\/\//i.test(trimmed)) {
    return { valid: false, reason: 'SAF sources must use opaque content:// URIs.' };
  }
  return { valid: true, normalized: trimmed };
}

/**
 * Normalize legacy StoredDocMeta records without dropping fields.
 */
export function normalizeDocMeta(raw: StoredDocMeta): StoredDocMeta {
  const format = raw.format || inferFormatFromName(raw.name);
  return {
    ...raw,
    createdAt: raw.createdAt ?? raw.updatedAt ?? Date.now(),
    favorite: Boolean(raw.favorite),
    localFolder: raw.localFolder?.trim() || 'General',
    tags: Array.isArray(raw.tags)
      ? Array.from(new Set(raw.tags.map((t) => t.trim()).filter(Boolean)))
      : [],
    keywords: Array.isArray(raw.keywords) ? raw.keywords : [],
    format,
    deletedAt: raw.deletedAt ?? null,
    sourceKind: raw.sourceKind ?? 'indexeddb',
    permissionState: raw.permissionState ?? 'granted',
    version: raw.version ?? 1,
    contentIndexedAt: raw.contentIndexedAt ?? null,
  };
}

export function inferFormatFromName(filename: string): string {
  const dot = filename.lastIndexOf('.');
  if (dot === -1 || dot === filename.length - 1) return 'pdf';
  const ext = filename.slice(dot + 1).toLowerCase();
  if (ext === 'md' || ext === 'markdown') return 'markdown';
  if (ext === 'jpeg') return 'jpg';
  if (ext === 'htm') return 'html';
  if (ext === 'tab') return 'tsv';
  if (ext === 'log') return 'txt';
  return ext;
}

export function matchesFormatFilter(doc: StoredDocMeta, filter: LibraryFormatFilter): boolean {
  if (filter === 'all') return true;
  const fmt = (doc.format || inferFormatFromName(doc.name)).toLowerCase();
  if (filter === 'image') return fmt === 'jpg' || fmt === 'jpeg' || fmt === 'png' || fmt === 'webp';
  return fmt === filter;
}

export function matchesDateFilter(
  timestamp: number,
  range: LibraryDateFilter,
  now: number = Date.now()
): boolean {
  if (range === 'all') return true;
  const ageMs = Math.max(0, now - timestamp);
  const dayMs = 24 * 60 * 60 * 1000;
  if (range === 'today') return ageMs <= dayMs;
  if (range === 'week') return ageMs <= 7 * dayMs;
  if (range === 'month') return ageMs <= 30 * dayMs;
  if (range === 'older') return ageMs > 30 * dayMs;
  return true;
}

/**
 * Sanitize user-entered filenames and prevent path separators or blank names.
 */
export function sanitizeDocumentName(rawName: string, fallbackExt = 'pdf'): string {
  const cleaned = rawName
    .replace(/[\\/:*?"<>|]/g, '-')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^\.+/, '');
  if (!cleaned) return `Untitled.${fallbackExt}`;
  if (!cleaned.includes('.') && fallbackExt) {
    return `${cleaned}.${fallbackExt}`;
  }
  return cleaned;
}

/**
 * Check for filename collisions within the same destination collection + local folder.
 * Protects documents from accidental overwrite.
 */
export function checkNameConflict(
  docs: readonly StoredDocMeta[],
  candidateName: string,
  targetCollection: string,
  targetLocalFolder: string,
  excludeDocId?: string
): ConflictCheckResult {
  const normalizedName = sanitizeDocumentName(candidateName);
  const lower = normalizedName.toLowerCase();

  const conflictingDoc = docs.find(
    (d) =>
      !d.deletedAt &&
      d.id !== excludeDocId &&
      d.folder === targetCollection &&
      (d.localFolder || 'General') === targetLocalFolder &&
      d.name.toLowerCase() === lower
  );

  if (!conflictingDoc) {
    return { hasConflict: false, suggestedName: normalizedName };
  }

  return {
    hasConflict: true,
    conflictingDoc,
    suggestedName: buildUniqueCopyName(docs, normalizedName, targetCollection, targetLocalFolder),
  };
}

export function buildUniqueCopyName(
  docs: readonly StoredDocMeta[],
  filename: string,
  targetCollection: string,
  targetLocalFolder: string
): string {
  const existing = new Set(
    docs
      .filter(
        (d) =>
          !d.deletedAt &&
          d.folder === targetCollection &&
          (d.localFolder || 'General') === targetLocalFolder
      )
      .map((d) => d.name.toLowerCase())
  );

  const dot = filename.lastIndexOf('.');
  const base = dot > 0 ? filename.slice(0, dot) : filename;
  const ext = dot > 0 ? filename.slice(dot) : '';

  const baseCopy = `${base} (copy)${ext}`;
  if (!existing.has(baseCopy.toLowerCase())) return baseCopy;

  for (let i = 2; i < 500; i++) {
    const attempt = `${base} (copy ${i})${ext}`;
    if (!existing.has(attempt.toLowerCase())) return attempt;
  }
  return `${base} (${Date.now()})${ext}`;
}

/**
 * SAF permission revocation / recovery transitions.
 */
export function transitionPermissionState(
  doc: StoredDocMeta,
  nextState: LibraryPermissionState,
  now: number = Date.now()
): StoredDocMeta {
  return {
    ...doc,
    permissionState: nextState,
    lastPermissionCheckAt: now,
  };
}

export function canAccessDocumentBytes(doc: StoredDocMeta): boolean {
  const state = doc.permissionState ?? 'granted';
  return state === 'granted';
}

/**
 * Privacy-controlled tokenization and local search index maintenance.
 */
export function tokenizeText(text: string): string[] {
  return Array.from(
    new Set(
      text
        .toLowerCase()
        .split(/[^a-z0-9]+/i)
        .filter((t) => t.length >= 2)
    )
  ).slice(0, 500);
}

export function isExcludedFromContentIndex(
  doc: StoredDocMeta,
  privacy: SearchPrivacySettings
): boolean {
  if (!privacy.indexContent) return true;
  if (doc.deletedAt) return true;
  const folder = doc.localFolder || 'General';
  if (privacy.excludedFolders.includes(folder)) return true;
  if (privacy.excludedCollections.includes(doc.folder)) return true;
  return false;
}

export function buildSearchIndexEntry(
  doc: StoredDocMeta,
  privacy: SearchPrivacySettings,
  extractedContent?: string,
  now: number = Date.now()
): SearchIndexEntry {
  const nameTokens = tokenizeText(doc.name);
  const metaSource = privacy.indexMetadata
    ? [
        doc.folder,
        doc.localFolder || '',
        doc.author || '',
        doc.subject || '',
        ...(doc.tags || []),
        ...(doc.keywords || []),
      ].join(' ')
    : '';
  const metaTokens = tokenizeText(metaSource);
  const allowContent = !isExcludedFromContentIndex(doc, privacy);
  const contentText = allowContent && extractedContent
    ? extractedContent.replace(/\s+/g, ' ').trim().slice(0, 120_000)
    : '';

  return {
    docId: doc.id,
    nameTokens,
    metaTokens,
    contentText,
    indexedAt: now,
  };
}

export function purgeContentFromIndex(index: LocalSearchIndex): LocalSearchIndex {
  const next: LocalSearchIndex = {};
  for (const [id, entry] of Object.entries(index)) {
    next[id] = { ...entry, contentText: '' };
  }
  return next;
}

function buildSnippet(content: string, query: string, maxLen: number): string {
  const lower = content.toLowerCase();
  const idx = lower.indexOf(query.toLowerCase());
  if (idx === -1) return content.slice(0, maxLen);
  const half = Math.max(20, Math.floor((maxLen - query.length) / 2));
  const start = Math.max(0, idx - half);
  const end = Math.min(content.length, idx + query.length + half);
  const prefix = start > 0 ? '…' : '';
  const suffix = end < content.length ? '…' : '';
  return `${prefix}${content.slice(start, end).trim()}${suffix}`;
}

/**
 * Multi-facet filter + ranked search + sort + pagination built to handle large libraries smoothly.
 */
export function queryLibrary(
  docs: readonly StoredDocMeta[],
  index: LocalSearchIndex,
  query: LibraryFilterQuery,
  sort: LibrarySortMode = 'recent',
  privacy: SearchPrivacySettings = DEFAULT_SEARCH_PRIVACY
): LibrarySearchMatch[] {
  const now = query.now ?? Date.now();
  const q = query.text.trim().toLowerCase();
  const results: LibrarySearchMatch[] = [];

  for (const raw of docs) {
    const doc = raw;
    const isTrashed = Boolean(doc.deletedAt);

    if (query.section === 'trash') {
      if (!isTrashed) continue;
    } else if (isTrashed) {
      continue;
    }

    if (query.section === 'pinned' && !doc.starred) continue;
    if (query.section === 'favorites' && !doc.favorite) continue;
    if (query.section === 'collections' && query.collection && doc.folder !== query.collection) continue;
    if (query.section === 'tags' && query.tag && !(doc.tags || []).includes(query.tag)) continue;
    if (
      query.section === 'folders' &&
      query.localFolder &&
      (doc.localFolder || 'General') !== query.localFolder
    ) {
      continue;
    }

    if (!matchesFormatFilter(doc, query.format)) continue;
    const dateTarget = doc.openedAt || doc.updatedAt;
    if (!matchesDateFilter(dateTarget, query.dateRange, now)) continue;

    if (!q) {
      results.push({ doc, score: 1, matchedIn: [] });
      continue;
    }

    let score = 0;
    const matchedIn: Array<'filename' | 'metadata' | 'content'> = [];
    let snippet: string | undefined;

    if (doc.name.toLowerCase().includes(q)) {
      score += doc.name.toLowerCase().startsWith(q) ? 100 : 70;
      matchedIn.push('filename');
    }

    if (query.includeMetadata && privacy.indexMetadata) {
      const metaHay = [
        doc.folder,
        doc.localFolder || '',
        doc.author || '',
        doc.subject || '',
        ...(doc.tags || []),
        ...(doc.keywords || []),
      ]
        .join(' ')
        .toLowerCase();
      if (metaHay.includes(q)) {
        score += 40;
        matchedIn.push('metadata');
      }
    }

    if (query.includeContent && !isExcludedFromContentIndex(doc, privacy)) {
      const entry = index[doc.id];
      if (entry?.contentText && entry.contentText.toLowerCase().includes(q)) {
        score += 25;
        matchedIn.push('content');
        snippet = buildSnippet(entry.contentText, q, privacy.maxSnippetLength);
      }
    }

    if (score > 0) {
      results.push({ doc, score, matchedIn, snippet });
    }
  }

  results.sort((a, b) => {
    if (q && b.score !== a.score) return b.score - a.score;
    if (sort === 'name') return a.doc.name.toLowerCase().localeCompare(b.doc.name.toLowerCase());
    if (sort === 'size') return (b.doc.size || 0) - (a.doc.size || 0);
    if (sort === 'updated') return (b.doc.updatedAt || 0) - (a.doc.updatedAt || 0);
    if (sort === 'format') {
      const fa = a.doc.format || inferFormatFromName(a.doc.name);
      const fb = b.doc.format || inferFormatFromName(b.doc.name);
      return fa.localeCompare(fb) || a.doc.name.localeCompare(b.doc.name);
    }
    if (query.section === 'trash') {
      return (b.doc.deletedAt || 0) - (a.doc.deletedAt || 0);
    }
    return (b.doc.openedAt || b.doc.updatedAt) - (a.doc.openedAt || a.doc.updatedAt);
  });

  return results;
}

export function paginateResults<T>(
  items: readonly T[],
  pageSize: number,
  pageCount: number
): { visible: T[]; total: number; hasMore: boolean } {
  const safeSize = Math.max(1, pageSize);
  const safePages = Math.max(1, pageCount);
  const limit = safeSize * safePages;
  return {
    visible: items.slice(0, limit),
    total: items.length,
    hasMore: items.length > limit,
  };
}

/**
 * Soft-delete (Recently Deleted) and recovery helpers.
 */
export function moveDocsToTrash(
  docs: readonly StoredDocMeta[],
  ids: readonly string[],
  now: number = Date.now()
): StoredDocMeta[] {
  const set = new Set(ids);
  return docs.map((d) =>
    set.has(d.id) && !d.deletedAt
      ? {
          ...d,
          deletedAt: now,
          originalFolder: d.folder,
          originalLocalFolder: d.localFolder || 'General',
        }
      : d
  );
}

export function restoreDocsFromTrash(
  docs: readonly StoredDocMeta[],
  ids: readonly string[]
): StoredDocMeta[] {
  const set = new Set(ids);
  return docs.map((d) =>
    set.has(d.id) && d.deletedAt
      ? {
          ...d,
          deletedAt: null,
          folder: d.originalFolder || d.folder,
          localFolder: d.originalLocalFolder || d.localFolder || 'General',
          updatedAt: Date.now(),
        }
      : d
  );
}

export function findExpiredTrashIds(
  docs: readonly StoredDocMeta[],
  retentionDays: number,
  now: number = Date.now()
): string[] {
  if (retentionDays <= 0) return [];
  const cutoff = now - retentionDays * 24 * 60 * 60 * 1000;
  return docs
    .filter((d) => typeof d.deletedAt === 'number' && d.deletedAt > 0 && d.deletedAt < cutoff)
    .map((d) => d.id);
}

/**
 * History audit log helper (capped to protect storage quota).
 */
export function appendHistoryEvent(
  events: readonly DocHistoryEvent[],
  next: Omit<DocHistoryEvent, 'id' | 'timestamp'> & { id?: string; timestamp?: number },
  maxEvents = 250
): DocHistoryEvent[] {
  const entry: DocHistoryEvent = {
    id: next.id ?? `evt-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
    docId: next.docId,
    docName: next.docName,
    action: next.action,
    detail: next.detail,
    timestamp: next.timestamp ?? Date.now(),
  };
  return [entry, ...events].slice(0, maxEvents);
}

/**
 * Safe batch tag/folder/collection updates.
 */
export function applyBatchTag(
  docs: readonly StoredDocMeta[],
  ids: readonly string[],
  tag: string
): StoredDocMeta[] {
  const cleanTag = tag.trim();
  if (!cleanTag) return [...docs];
  const set = new Set(ids);
  return docs.map((d) => {
    if (!set.has(d.id)) return d;
    const nextTags = Array.from(new Set([...(d.tags || []), cleanTag]));
    return { ...d, tags: nextTags, updatedAt: Date.now() };
  });
}

export function applyBatchMove(
  docs: readonly StoredDocMeta[],
  ids: readonly string[],
  collection: string,
  localFolder: string
): StoredDocMeta[] {
  const set = new Set(ids);
  return docs.map((d) =>
    set.has(d.id)
      ? {
          ...d,
          folder: collection,
          localFolder,
          updatedAt: Date.now(),
          version: (d.version ?? 1) + 1,
        }
      : d
  );
}
