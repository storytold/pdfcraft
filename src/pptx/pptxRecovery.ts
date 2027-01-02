/**
 * Isolated autosave recovery & version checkpoint storage for PPTX presentations (PC-015).
 *
 * Serializes presentation slides, objects, notes, transitions, and compact media assets
 * into bounded `localStorage` entries. Never mutates or overwrites source files.
 */

import { base64ToBytes, bytesToBase64 } from '../docx/opcZip.ts';
import {
  computePresentationStats,
  nextPptxId,
  type PptxMediaAsset,
  type PptxPresentation,
} from './pptxModel.ts';

export interface PptxRecoverySnapshot {
  docId: string;
  fileName: string;
  savedAt: number;
  slideCount: number;
  mediaOmitted: boolean;
  presentation: PptxPresentation;
}

export interface PptxVersionCheckpoint {
  id: string;
  label: string;
  savedAt: number;
  slideCount: number;
  presentation: PptxPresentation;
}

interface SerializedMedia {
  id: string;
  partName: string;
  mimeType: string;
  ext: string;
  b64: string;
}

interface SerializedPresentation extends Omit<PptxPresentation, 'media' | 'preservedParts'> {
  media: SerializedMedia[];
}

interface SerializedRecovery {
  docId: string;
  fileName: string;
  savedAt: number;
  slideCount: number;
  mediaOmitted: boolean;
  presentation: SerializedPresentation;
}

interface SerializedCheckpoint {
  id: string;
  label: string;
  savedAt: number;
  slideCount: number;
  presentation: SerializedPresentation;
}

const RECOVERY_PREFIX = 'pdfcraft:pptx:recovery:';
const VERSIONS_PREFIX = 'pdfcraft:pptx:versions:';
const MAX_RECOVERY_AGE_MS = 7 * 24 * 60 * 60 * 1000;
const MAX_SERIALIZED_CHARS = 1_500_000;
const MAX_VERSIONS_PER_DOC = 8;

function getStorage(): Storage | null {
  try {
    if (typeof localStorage !== 'undefined') return localStorage;
  } catch {
    // Ignore restricted environments
  }
  return null;
}

function serializePresentation(pres: PptxPresentation, includeMedia = true): SerializedPresentation {
  const media: SerializedMedia[] = [];
  if (includeMedia) {
    let totalBytes = 0;
    for (const asset of pres.media.values()) {
      if (totalBytes + asset.bytes.byteLength > 600_000) continue;
      totalBytes += asset.bytes.byteLength;
      media.push({
        id: asset.id,
        partName: asset.partName,
        mimeType: asset.mimeType,
        ext: asset.ext,
        b64: bytesToBase64(asset.bytes),
      });
    }
  }
  return {
    metadata: { ...pres.metadata },
    slideWidthEmu: pres.slideWidthEmu,
    slideHeightEmu: pres.slideHeightEmu,
    theme: { ...pres.theme },
    slides: pres.slides,
    warnings: pres.warnings,
    masterCount: pres.masterCount,
    layoutCount: pres.layoutCount,
    media,
  };
}

function deserializePresentation(raw: SerializedPresentation): PptxPresentation {
  const media = new Map<string, PptxMediaAsset>();
  if (Array.isArray(raw.media)) {
    for (const m of raw.media) {
      if (!m || !m.id || !m.b64) continue;
      try {
        media.set(m.id, {
          id: m.id,
          partName: m.partName,
          mimeType: m.mimeType,
          ext: m.ext,
          bytes: base64ToBytes(m.b64),
        });
      } catch {
        // Ignore corrupt media entry
      }
    }
  }
  return {
    metadata: { ...raw.metadata },
    slideWidthEmu: raw.slideWidthEmu,
    slideHeightEmu: raw.slideHeightEmu,
    theme: { ...raw.theme },
    slides: Array.isArray(raw.slides) ? raw.slides : [],
    warnings: Array.isArray(raw.warnings) ? raw.warnings : [],
    masterCount: raw.masterCount ?? 1,
    layoutCount: raw.layoutCount ?? 1,
    media,
    preservedParts: new Map(),
  };
}

export function savePptxRecoverySnapshot(
  docId: string,
  fileName: string,
  presentation: PptxPresentation
): boolean {
  const storage = getStorage();
  if (!storage) return false;
  try {
    const stats = computePresentationStats(presentation);
    let ser = serializePresentation(presentation, true);
    let mediaOmitted = ser.media.length < presentation.media.size;
    let payload: SerializedRecovery = {
      docId,
      fileName,
      savedAt: Date.now(),
      slideCount: stats.slideCount,
      mediaOmitted,
      presentation: ser,
    };
    let json = JSON.stringify(payload);
    if (json.length > MAX_SERIALIZED_CHARS) {
      ser = serializePresentation(presentation, false);
      mediaOmitted = presentation.media.size > 0;
      payload = { ...payload, mediaOmitted, presentation: ser };
      json = JSON.stringify(payload);
    }
    if (json.length > MAX_SERIALIZED_CHARS) return false;
    storage.setItem(RECOVERY_PREFIX + docId, json);
    return true;
  } catch {
    return false;
  }
}

export function loadPptxRecoverySnapshot(docId: string): PptxRecoverySnapshot | null {
  const storage = getStorage();
  if (!storage) return null;
  try {
    const raw = storage.getItem(RECOVERY_PREFIX + docId);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as SerializedRecovery;
    if (!parsed || !parsed.presentation || !Array.isArray(parsed.presentation.slides)) return null;
    if (Date.now() - parsed.savedAt > MAX_RECOVERY_AGE_MS) {
      storage.removeItem(RECOVERY_PREFIX + docId);
      return null;
    }
    return {
      docId: parsed.docId,
      fileName: parsed.fileName,
      savedAt: parsed.savedAt,
      slideCount: parsed.slideCount,
      mediaOmitted: Boolean(parsed.mediaOmitted),
      presentation: deserializePresentation(parsed.presentation),
    };
  } catch {
    return null;
  }
}

export function clearPptxRecoverySnapshot(docId: string): void {
  const storage = getStorage();
  if (!storage) return;
  try {
    storage.removeItem(RECOVERY_PREFIX + docId);
  } catch {
    // Ignore storage removal errors
  }
}

export function listPptxVersionCheckpoints(docId: string): PptxVersionCheckpoint[] {
  const storage = getStorage();
  if (!storage) return [];
  try {
    const raw = storage.getItem(VERSIONS_PREFIX + docId);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as SerializedCheckpoint[];
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((v) => v && v.presentation && Array.isArray(v.presentation.slides))
      .map((v) => ({
        id: v.id,
        label: v.label,
        savedAt: v.savedAt,
        slideCount: v.slideCount,
        presentation: deserializePresentation(v.presentation),
      }));
  } catch {
    return [];
  }
}

export function appendPptxVersionCheckpoint(
  docId: string,
  label: string,
  presentation: PptxPresentation
): PptxVersionCheckpoint[] {
  const storage = getStorage();
  const stats = computePresentationStats(presentation);
  const existing = listPptxVersionCheckpoints(docId);
  const entry: PptxVersionCheckpoint = {
    id: nextPptxId('ver'),
    label: label.trim() || `Checkpoint ${existing.length + 1}`,
    savedAt: Date.now(),
    slideCount: stats.slideCount,
    presentation,
  };
  const updated = [entry, ...existing].slice(0, MAX_VERSIONS_PER_DOC);
  if (storage) {
    try {
      const serialized: SerializedCheckpoint[] = updated.map((v) => ({
        id: v.id,
        label: v.label,
        savedAt: v.savedAt,
        slideCount: v.slideCount,
        presentation: serializePresentation(v.presentation, false),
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
      // Keep in-memory list accurate on quota error
    }
  }
  return updated;
}
