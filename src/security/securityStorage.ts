/**
 * Isolated IndexedDB storage for Digital IDs (supporting non-extractable Web Crypto `CryptoKey`
 * objects) and pinned trusted root certificates. Never writes private keys to `localStorage`.
 */

import type { DigitalIdRecord } from './digitalIdStore';

const SEC_DB_NAME = 'pdfcraft-security-db';
const SEC_DB_VERSION = 1;
const STORE_IDS = 'digital_ids';
const STORE_TRUST = 'trusted_roots';

export interface TrustedRootEntry {
  id: string;
  label: string;
  subject: string;
  fingerprintSha256Hex: string;
  certDerBase64: string;
  addedAt: number;
}

function openSecDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(SEC_DB_NAME, SEC_DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE_IDS)) {
        db.createObjectStore(STORE_IDS, { keyPath: 'id' });
      }
      if (!db.objectStoreNames.contains(STORE_TRUST)) {
        db.createObjectStore(STORE_TRUST, { keyPath: 'id' });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

export async function listDigitalIds(): Promise<DigitalIdRecord[]> {
  const db = await openSecDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_IDS, 'readonly');
    const req = tx.objectStore(STORE_IDS).getAll();
    req.onsuccess = () => resolve(Array.isArray(req.result) ? req.result : []);
    req.onerror = () => reject(req.error);
  });
}

export async function saveDigitalId(record: DigitalIdRecord): Promise<void> {
  const db = await openSecDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_IDS, 'readwrite');
    tx.objectStore(STORE_IDS).put(record);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

export async function deleteDigitalId(id: string): Promise<void> {
  const db = await openSecDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_IDS, 'readwrite');
    tx.objectStore(STORE_IDS).delete(id);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

export async function listTrustedRoots(): Promise<TrustedRootEntry[]> {
  const db = await openSecDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_TRUST, 'readonly');
    const req = tx.objectStore(STORE_TRUST).getAll();
    req.onsuccess = () => resolve(Array.isArray(req.result) ? req.result : []);
    req.onerror = () => reject(req.error);
  });
}

export async function saveTrustedRoot(entry: TrustedRootEntry): Promise<void> {
  const db = await openSecDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_TRUST, 'readwrite');
    tx.objectStore(STORE_TRUST).put(entry);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

export async function deleteTrustedRoot(id: string): Promise<void> {
  const db = await openSecDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_TRUST, 'readwrite');
    tx.objectStore(STORE_TRUST).delete(id);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}
