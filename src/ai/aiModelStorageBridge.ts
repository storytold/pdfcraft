/**
 * PC-022: IndexedDB Storage Bridge for AI Model Registry, History & Small Model Blobs.
 *
 * Strictly privacy-first:
 * - `networkDiscoveryEnabled` defaults to `false` (explicit opt-in required).
 * - Gracefully degrades to in-memory storage if IndexedDB is unavailable (e.g. private browsing/tests).
 * - Content-addressed model binary keys match `models/<category>/<sha256>/model.gguf`.
 * - Caps Web IndexedDB blob writes at 256 MB so browser tabs never OOM; larger multi-GB
 *   GGUF files are validated/tracked via metadata and executed natively on Android app-private storage.
 */

import type {
  AIDownloadTask,
  AIHistoryEvent,
  AIInstalledModelRecord,
} from './aiModelTypes.ts';

const DB_NAME = 'pdfcraft_ai_models_v1';
const DB_VERSION = 1;
const STORE_META = 'meta';
const STORE_BLOBS = 'blobs';

export const MAX_INDEXEDDB_BLOB_BYTES = 256 * 1024 * 1024; // 256 MB Web safety cap

export interface AIModelPersistedState {
  models: AIInstalledModelRecord[];
  history: AIHistoryEvent[];
  downloads: AIDownloadTask[];
  networkDiscoveryEnabled: boolean; // ALWAYS defaults to false (offline-first privacy)
}

export const DEFAULT_AI_MODEL_STATE: AIModelPersistedState = {
  models: [],
  history: [],
  downloads: [],
  networkDiscoveryEnabled: false,
};

const memMeta = new Map<string, unknown>();
const memBlobs = new Map<string, Uint8Array>();

function openDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') return Promise.resolve(null);
  return new Promise((resolve) => {
    try {
      const req = indexedDB.open(DB_NAME, DB_VERSION);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(STORE_META)) db.createObjectStore(STORE_META);
        if (!db.objectStoreNames.contains(STORE_BLOBS)) db.createObjectStore(STORE_BLOBS);
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
}

async function idbGet<T>(storeName: string, key: string): Promise<T | undefined> {
  const db = await openDb();
  if (!db) return (storeName === STORE_META ? memMeta.get(key) : memBlobs.get(key)) as T | undefined;
  return new Promise((resolve) => {
    try {
      const tx = db.transaction(storeName, 'readonly');
      const req = tx.objectStore(storeName).get(key);
      req.onsuccess = () => resolve(req.result as T | undefined);
      req.onerror = () => resolve(undefined);
    } catch {
      resolve(undefined);
    }
  });
}

async function idbPut(storeName: string, key: string, value: unknown): Promise<void> {
  const db = await openDb();
  if (!db) {
    if (storeName === STORE_META) memMeta.set(key, value);
    else if (value instanceof Uint8Array) memBlobs.set(key, value);
    return;
  }
  return new Promise((resolve) => {
    try {
      const tx = db.transaction(storeName, 'readwrite');
      tx.objectStore(storeName).put(value, key);
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
    } catch {
      resolve();
    }
  });
}

async function idbDelete(storeName: string, key: string): Promise<void> {
  const db = await openDb();
  if (!db) {
    if (storeName === STORE_META) memMeta.delete(key);
    else memBlobs.delete(key);
    return;
  }
  return new Promise((resolve) => {
    try {
      const tx = db.transaction(storeName, 'readwrite');
      tx.objectStore(storeName).delete(key);
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
    } catch {
      resolve();
    }
  });
}

export async function loadAiModelState(): Promise<AIModelPersistedState> {
  const saved = await idbGet<Partial<AIModelPersistedState>>(STORE_META, 'registry_state');
  if (!saved) return { ...DEFAULT_AI_MODEL_STATE };
  return {
    models: Array.isArray(saved.models) ? saved.models : [],
    history: Array.isArray(saved.history) ? saved.history.slice(0, 200) : [],
    downloads: Array.isArray(saved.downloads) ? saved.downloads : [],
    // Strict offline-first: only true if explicitly persisted as boolean true
    networkDiscoveryEnabled: saved.networkDiscoveryEnabled === true,
  };
}

export async function saveAiModelState(state: AIModelPersistedState): Promise<void> {
  await idbPut(STORE_META, 'registry_state', {
    ...state,
    history: state.history.slice(0, 200),
  });
}

export async function saveModelBlob(storageKey: string, bytes: Uint8Array): Promise<{ stored: boolean; reason?: string }> {
  if (bytes.byteLength > MAX_INDEXEDDB_BLOB_BYTES) {
    return {
      stored: false,
      reason: `Model exceeds ${Math.round(MAX_INDEXEDDB_BLOB_BYTES / (1024 * 1024))} MB browser storage cap; metadata registered only. Full multi-GB storage runs on Android app-private disk.`,
    };
  }
  await idbPut(STORE_BLOBS, storageKey, bytes);
  return { stored: true };
}

export async function loadModelBlob(storageKey: string): Promise<Uint8Array | null> {
  const result = await idbGet<Uint8Array>(STORE_BLOBS, storageKey);
  return result instanceof Uint8Array ? result : null;
}

export async function deleteModelBlob(storageKey: string): Promise<void> {
  await idbDelete(STORE_BLOBS, storageKey);
}

/**
 * Estimates browser device profile safely without tracking/fingerprinting.
 */
export function detectWebDeviceProfile(): {
  totalRamGb: number;
  availableRamGb: number;
  cpuCores: number;
  availableStorageMb: number;
} {
  const nav = typeof navigator !== 'undefined' ? (navigator as Navigator & { deviceMemory?: number }) : undefined;
  const totalRamGb = typeof nav?.deviceMemory === 'number' && nav.deviceMemory > 0 ? nav.deviceMemory : 6;
  const cpuCores = typeof nav?.hardwareConcurrency === 'number' && nav.hardwareConcurrency > 0 ? nav.hardwareConcurrency : 4;
  return {
    totalRamGb,
    availableRamGb: Number((totalRamGb * 0.58).toFixed(1)),
    cpuCores,
    availableStorageMb: 8192,
  };
}
