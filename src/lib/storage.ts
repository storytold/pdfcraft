import { AppPreferences, DocAnnotations, DocHistoryEvent, EMPTY_ANNOTATIONS, StoredDocMeta } from '../types';
import {
  DEFAULT_LOCAL_FOLDERS,
  DEFAULT_SEARCH_PRIVACY,
  DEFAULT_TAGS,
  type LocalSearchIndex,
  normalizeDocMeta,
} from '../library/localLibrary';

const DB_NAME = 'pdfcraft-db';
const DB_VERSION = 1;
const STORE_FILES = 'files';
const STORE_ANNOTS = 'annotations';
const META_KEY = 'pdfcraft_docs_meta_v1';
const PREFS_KEY = 'pdfcraft_prefs_v1';
const HISTORY_KEY = 'pdfcraft_history_v1';
const INDEX_KEY = 'pdfcraft_search_index_v1';

export const DEFAULT_PREFS: AppPreferences = {
  theme: 'system',
  author: '',
  nightModePdf: false,
  continuousScroll: true,
  showHitCount: true,
  gridView: false,
  recentSearches: [],
  savedSignatureDataUrl: null,
  savedInitials: '',
  collections: ['Work', 'Personal', 'Receipts'],
  tags: [...DEFAULT_TAGS],
  localFolders: [...DEFAULT_LOCAL_FOLDERS],
  trashRetentionDays: 30,
  searchPrivacy: { ...DEFAULT_SEARCH_PRIVACY },
};

function openDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(DB_NAME, DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE_FILES)) {
        db.createObjectStore(STORE_FILES);
      }
      if (!db.objectStoreNames.contains(STORE_ANNOTS)) {
        db.createObjectStore(STORE_ANNOTS);
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

export async function saveDocBytes(id: string, bytes: Uint8Array): Promise<void> {
  const db = await openDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_FILES, 'readwrite');
    // Store an independent ArrayBuffer copy so detached views never corrupt IndexedDB
    const copy = bytes.slice().buffer;
    tx.objectStore(STORE_FILES).put(copy, id);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

export async function loadDocBytes(id: string): Promise<Uint8Array | null> {
  const db = await openDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_FILES, 'readonly');
    const req = tx.objectStore(STORE_FILES).get(id);
    req.onsuccess = () => {
      const val = req.result;
      if (!val) return resolve(null);
      if (val instanceof ArrayBuffer) return resolve(new Uint8Array(val));
      if (val instanceof Uint8Array) return resolve(val.slice());
      return resolve(null);
    };
    req.onerror = () => reject(req.error);
  });
}

export async function deleteDocStorage(id: string): Promise<void> {
  const db = await openDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction([STORE_FILES, STORE_ANNOTS], 'readwrite');
    tx.objectStore(STORE_FILES).delete(id);
    tx.objectStore(STORE_ANNOTS).delete(id);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

export async function saveDocAnnotations(id: string, annots: DocAnnotations): Promise<void> {
  const db = await openDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_ANNOTS, 'readwrite');
    tx.objectStore(STORE_ANNOTS).put(annots, id);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

export async function loadDocAnnotations(id: string): Promise<DocAnnotations> {
  const db = await openDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_ANNOTS, 'readonly');
    const req = tx.objectStore(STORE_ANNOTS).get(id);
    req.onsuccess = () => {
      const val = req.result as Partial<DocAnnotations> | undefined;
      resolve({
        inks: Array.isArray(val?.inks) ? val!.inks : [],
        markups: Array.isArray(val?.markups) ? val!.markups : [],
        comments: Array.isArray(val?.comments) ? val!.comments : [],
        texts: Array.isArray(val?.texts) ? val!.texts : [],
        fillSigns: Array.isArray(val?.fillSigns) ? val!.fillSigns : [],
        shapes: Array.isArray(val?.shapes) ? val!.shapes : [],
        attachments: Array.isArray(val?.attachments) ? val!.attachments : [],
        audioNotes: Array.isArray(val?.audioNotes) ? val!.audioNotes : [],
        formValues:
          val?.formValues && typeof val.formValues === 'object' && !Array.isArray(val.formValues)
            ? val.formValues
            : {},
      });
    };
    req.onerror = () => reject(req.error);
  });
}

export function loadDocsMeta(): StoredDocMeta[] {
  try {
    const raw = localStorage.getItem(META_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.map((d) => normalizeDocMeta(d)) : [];
  } catch {
    return [];
  }
}

export function saveDocsMeta(list: StoredDocMeta[]): void {
  try {
    localStorage.setItem(META_KEY, JSON.stringify(list));
  } catch {
    // Quota exceeded: retry without thumbnails
    try {
      const trimmed = list.map((d) => ({ ...d, thumbnailDataUrl: undefined }));
      localStorage.setItem(META_KEY, JSON.stringify(trimmed));
    } catch {
      // Ignore storage errors silently
    }
  }
}

export function loadPrefs(): AppPreferences {
  try {
    const raw = localStorage.getItem(PREFS_KEY);
    if (!raw) return DEFAULT_PREFS;
    const parsed = JSON.parse(raw) as Partial<AppPreferences>;
    return {
      ...DEFAULT_PREFS,
      ...parsed,
      collections: Array.isArray(parsed.collections) ? parsed.collections : DEFAULT_PREFS.collections,
      tags: Array.isArray(parsed.tags) ? parsed.tags : DEFAULT_PREFS.tags,
      localFolders: Array.isArray(parsed.localFolders) ? parsed.localFolders : DEFAULT_PREFS.localFolders,
      searchPrivacy: {
        ...DEFAULT_SEARCH_PRIVACY,
        ...(parsed.searchPrivacy || {}),
        excludedFolders: Array.isArray(parsed.searchPrivacy?.excludedFolders)
          ? parsed.searchPrivacy!.excludedFolders
          : [],
        excludedCollections: Array.isArray(parsed.searchPrivacy?.excludedCollections)
          ? parsed.searchPrivacy!.excludedCollections
          : [],
      },
    };
  } catch {
    return DEFAULT_PREFS;
  }
}

export function savePrefs(prefs: AppPreferences): void {
  try {
    localStorage.setItem(PREFS_KEY, JSON.stringify(prefs));
  } catch {
    // Ignore storage errors
  }
}

export function loadHistoryEvents(): DocHistoryEvent[] {
  try {
    const raw = localStorage.getItem(HISTORY_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

export function saveHistoryEvents(events: DocHistoryEvent[]): void {
  try {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(events.slice(0, 250)));
  } catch {
    // Ignore quota errors
  }
}

export function loadSearchIndex(): LocalSearchIndex {
  try {
    const raw = localStorage.getItem(INDEX_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? (parsed as LocalSearchIndex) : {};
  } catch {
    return {};
  }
}

export function saveSearchIndex(index: LocalSearchIndex): void {
  try {
    localStorage.setItem(INDEX_KEY, JSON.stringify(index));
  } catch {
    // If content exceeds localStorage quota, store metadata/filename tokens only
    try {
      const stripped: LocalSearchIndex = {};
      for (const [k, v] of Object.entries(index)) {
        stripped[k] = { ...v, contentText: '' };
      }
      localStorage.setItem(INDEX_KEY, JSON.stringify(stripped));
    } catch {
      // Ignore storage errors
    }
  }
}

export function createId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

export { EMPTY_ANNOTATIONS };
