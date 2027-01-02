/**
 * PC-022: Safe Binary GGUF v2/v3 Parser, Validator & Integrity Hasher.
 *
 * Strictly treats all model files as UNTRUSTED DATA:
 * - Never executes code, never loads pickle/ELF/MZ/DEX/ZIP payloads.
 * - Enforces hard bounds on magic, version, tensor_count, metadata_kv_count,
 *   string lengths, array lengths, and tensor data offsets (zero overflow/OOM).
 * - Used identically by BOTH manual local file import and in-app downloads.
 */

import type { AIParsedGgufMetadata } from './aiModelTypes.ts';

const GGUF_MAGIC = 0x46554747; // "GGUF" little-endian
const MAX_TENSOR_COUNT = 100_000;
const MAX_KV_COUNT = 10_000;
const MAX_STRING_BYTES = 1 * 1024 * 1024; // 1 MiB safety cap per metadata string
const MAX_ARRAY_ITEMS = 500_000;

// GGUF value type IDs (spec v2/v3)
const GGUF_TYPE_UINT8 = 0;
const GGUF_TYPE_INT8 = 1;
const GGUF_TYPE_UINT16 = 2;
const GGUF_TYPE_INT16 = 3;
const GGUF_TYPE_UINT32 = 4;
const GGUF_TYPE_INT32 = 5;
const GGUF_TYPE_FLOAT32 = 6;
const GGUF_TYPE_BOOL = 7;
const GGUF_TYPE_STRING = 8;
const GGUF_TYPE_ARRAY = 9;
const GGUF_TYPE_UINT64 = 10;
const GGUF_TYPE_INT64 = 11;
const GGUF_TYPE_FLOAT64 = 12;

export const GGUF_FILE_TYPE_MAP: Readonly<Record<number, string>> = {
  0: 'F32',
  1: 'F16',
  2: 'Q4_0',
  3: 'Q4_1',
  7: 'Q8_0',
  8: 'Q8_1',
  10: 'Q2_K',
  11: 'Q3_K_S',
  12: 'Q3_K_M',
  13: 'Q3_K_L',
  14: 'Q4_K_S',
  15: 'Q4_K_M',
  16: 'Q5_K_S',
  17: 'Q5_K_M',
  18: 'Q6_K',
  19: 'IQ2_XXS',
  23: 'IQ4_NL',
  29: 'IQ4_XS',
  30: 'BF16',
};

export interface GgufValidationResult {
  ok: boolean;
  metadata?: AIParsedGgufMetadata;
  error?: string;
}

function detectBlockedMagic(bytes: Uint8Array): string | null {
  if (bytes.length >= 4 && bytes[0] === 0x7f && bytes[1] === 0x45 && bytes[2] === 0x4c && bytes[3] === 0x46) {
    return 'Executable ELF binary detected (.so/native executable). Model imports cannot execute code.';
  }
  if (bytes.length >= 2 && bytes[0] === 0x4d && bytes[1] === 0x5a) {
    return 'Windows executable (MZ/PE) detected and rejected.';
  }
  if (bytes.length >= 4 && bytes[0] === 0x64 && bytes[1] === 0x65 && bytes[2] === 0x78 && bytes[3] === 0x0a) {
    return 'Android DEX bytecode detected and rejected.';
  }
  if (bytes.length >= 4 && bytes[0] === 0x50 && bytes[1] === 0x4b && bytes[2] === 0x03 && bytes[3] === 0x04) {
    return 'ZIP/PyTorch archive detected. Only standalone GGUF model files are supported (pickle/PT rejected).';
  }
  if (bytes.length >= 2 && bytes[0] === 0x80 && bytes[1] >= 0x02 && bytes[1] <= 0x05) {
    return 'Python pickle payload detected and blocked for security.';
  }
  if (bytes.length >= 2 && bytes[0] === 0x23 && bytes[1] === 0x21) {
    return 'Executable script (#!) detected and blocked.';
  }
  if (bytes.length >= 5 && bytes[0] === 0x25 && bytes[1] === 0x50 && bytes[2] === 0x44 && bytes[3] === 0x46) {
    return 'PDF document selected instead of a GGUF AI model file.';
  }
  return null;
}

function readU64Safe(view: DataView, offset: number): number | null {
  if (offset < 0 || offset + 8 > view.byteLength) return null;
  const lo = view.getUint32(offset, true);
  const hi = view.getUint32(offset + 4, true);
  // Reject values exceeding JS Number.MAX_SAFE_INTEGER (~9 PB)
  if (hi > 0x001fffff) return null;
  return hi * 0x100000000 + lo;
}

function scalarByteWidth(typeId: number): number | null {
  switch (typeId) {
    case GGUF_TYPE_UINT8:
    case GGUF_TYPE_INT8:
    case GGUF_TYPE_BOOL:
      return 1;
    case GGUF_TYPE_UINT16:
    case GGUF_TYPE_INT16:
      return 2;
    case GGUF_TYPE_UINT32:
    case GGUF_TYPE_INT32:
    case GGUF_TYPE_FLOAT32:
      return 4;
    case GGUF_TYPE_UINT64:
    case GGUF_TYPE_INT64:
    case GGUF_TYPE_FLOAT64:
      return 8;
    default:
      return null;
  }
}

/**
 * Validates a GGUF v2/v3 file byte buffer (or header slice when `totalFileSize` is passed).
 */
export function parseAndValidateGguf(
  bytes: Uint8Array,
  options?: { totalFileSize?: number; fileName?: string }
): GgufValidationResult {
  if (options?.fileName) {
    const fn = options.fileName;
    if (fn.includes('..') || fn.includes('/') || fn.includes('\\') || /[\u0000-\u001f\u007f]/.test(fn)) {
      return { ok: false, error: 'Invalid model filename (path traversal or control characters blocked).' };
    }
    const lower = fn.toLowerCase();
    if (!lower.endsWith('.gguf')) {
      const ext = fn.includes('.') ? fn.split('.').pop() : 'none';
      return {
        ok: false,
        error: `Unsupported or unsafe model file extension "${ext}". Only .gguf files are accepted.`,
      };
    }
  }

  if (!bytes || bytes.length === 0) {
    return { ok: false, error: 'Model file is empty.' };
  }

  const blocked = detectBlockedMagic(bytes);
  if (blocked) return { ok: false, error: blocked };

  if (bytes.length < 24) {
    return { ok: false, error: 'File is too small or truncated to be a valid GGUF header (< 24 bytes).' };
  }

  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const magic = view.getUint32(0, true);
  if (magic !== GGUF_MAGIC) {
    return { ok: false, error: 'Invalid magic header — file is not a GGUF v2/v3 model.' };
  }

  const version = view.getUint32(4, true);
  if (version !== 2 && version !== 3) {
    return { ok: false, error: `Unsupported GGUF version ${version} (expected 2 or 3).` };
  }

  const tensorCount = readU64Safe(view, 8);
  const kvCount = readU64Safe(view, 16);
  if (tensorCount === null || tensorCount < 1 || tensorCount > MAX_TENSOR_COUNT) {
    return { ok: false, error: `Invalid or unsafe GGUF tensor count (${tensorCount ?? 'overflow'}).` };
  }
  if (kvCount === null || kvCount > MAX_KV_COUNT) {
    return { ok: false, error: `Invalid or unsafe GGUF metadata KV count (${kvCount ?? 'overflow'}).` };
  }

  const decoder = new TextDecoder('utf-8', { fatal: false });
  let pos = 24;

  const readString = (): { value: string; nextPos: number } | { error: string } => {
    const len = readU64Safe(view, pos);
    if (len === null || len > MAX_STRING_BYTES) {
      return { error: 'Malformed or oversized GGUF metadata string.' };
    }
    const start = pos + 8;
    const end = start + len;
    if (end > bytes.length) {
      return { error: 'Truncated GGUF metadata string (unexpected EOF).' };
    }
    return { value: decoder.decode(bytes.subarray(start, end)), nextPos: end };
  };

  const skipValue = (typeId: number, depth = 0): { nextPos: number } | { error: string } => {
    if (depth > 4) return { error: 'Excessive GGUF metadata nesting depth.' };
    const scalar = scalarByteWidth(typeId);
    if (scalar !== null) {
      if (pos + scalar > bytes.length) return { error: 'Truncated GGUF scalar metadata value.' };
      return { nextPos: pos + scalar };
    }
    if (typeId === GGUF_TYPE_STRING) {
      const s = readString();
      if ('error' in s) return s;
      return { nextPos: s.nextPos };
    }
    if (typeId === GGUF_TYPE_ARRAY) {
      if (pos + 12 > bytes.length) return { error: 'Truncated GGUF array header.' };
      const elemType = view.getUint32(pos, true);
      const count = readU64Safe(view, pos + 4);
      if (count === null || count > MAX_ARRAY_ITEMS) {
        return { error: 'Invalid or oversized GGUF metadata array.' };
      }
      pos += 12;
      const elemScalar = scalarByteWidth(elemType);
      if (elemScalar !== null) {
        const total = count * elemScalar;
        if (pos + total > bytes.length) return { error: 'Truncated GGUF scalar array data.' };
        return { nextPos: pos + total };
      }
      for (let i = 0; i < count; i++) {
        const step = skipValue(elemType, depth + 1);
        if ('error' in step) return step;
        pos = step.nextPos;
      }
      return { nextPos: pos };
    }
    return { error: `Unknown GGUF metadata value type ${typeId}.` };
  };

  const kvMap = new Map<string, string | number>();

  for (let i = 0; i < kvCount; i++) {
    const keyRes = readString();
    if ('error' in keyRes) return { ok: false, error: keyRes.error };
    const key = keyRes.value;
    pos = keyRes.nextPos;

    if (pos + 4 > bytes.length) {
      return { ok: false, error: 'Truncated GGUF metadata value type.' };
    }
    const vType = view.getUint32(pos, true);
    pos += 4;

    if (vType === GGUF_TYPE_STRING) {
      const valRes = readString();
      if ('error' in valRes) return { ok: false, error: valRes.error };
      kvMap.set(key, valRes.value);
      pos = valRes.nextPos;
    } else if (vType === GGUF_TYPE_UINT32) {
      if (pos + 4 > bytes.length) return { ok: false, error: 'Truncated GGUF uint32 value.' };
      kvMap.set(key, view.getUint32(pos, true));
      pos += 4;
    } else if (vType === GGUF_TYPE_INT32) {
      if (pos + 4 > bytes.length) return { ok: false, error: 'Truncated GGUF int32 value.' };
      kvMap.set(key, view.getInt32(pos, true));
      pos += 4;
    } else if (vType === GGUF_TYPE_UINT64) {
      const n = readU64Safe(view, pos);
      if (n === null) return { ok: false, error: 'Truncated or overflowing GGUF uint64 value.' };
      kvMap.set(key, n);
      pos += 8;
    } else {
      const skip = skipValue(vType);
      if ('error' in skip) return { ok: false, error: skip.error };
      pos = skip.nextPos;
    }
  }

  const totalSize = options?.totalFileSize ?? bytes.length;
  // Validate tensor directory offsets when bytes contain the tensor table
  let maxTensorEnd = 0;
  for (let t = 0; t < tensorCount; t++) {
    if (pos >= bytes.length) break; // Header-only peek slice permitted when totalFileSize > bytes.length
    const nameRes = readString();
    if ('error' in nameRes) {
      if (bytes.length < totalSize) break;
      return { ok: false, error: 'Malformed GGUF tensor name entry.' };
    }
    pos = nameRes.nextPos;
    if (pos + 4 > bytes.length) {
      if (bytes.length < totalSize) break;
      return { ok: false, error: 'Truncated GGUF tensor n_dims.' };
    }
    const nDims = view.getUint32(pos, true);
    pos += 4;
    if (nDims > 8) return { ok: false, error: `Invalid tensor dimension count (${nDims}).` };
    if (pos + nDims * 8 + 4 + 8 > bytes.length) {
      if (bytes.length < totalSize) break;
      return { ok: false, error: 'Truncated GGUF tensor descriptor.' };
    }
    pos += nDims * 8;
    pos += 4; // ggml_type
    const relOffset = readU64Safe(view, pos);
    if (relOffset === null) return { ok: false, error: 'Overflowing GGUF tensor offset.' };
    if (relOffset > totalSize) {
      return { ok: false, error: `Corrupt GGUF: tensor offset (${relOffset}) exceeds file length (${totalSize}).` };
    }
    if (relOffset > maxTensorEnd) maxTensorEnd = relOffset;
    pos += 8;
  }

  const architecture = String(kvMap.get('general.architecture') ?? '').trim().toLowerCase();
  if (!architecture) {
    return { ok: false, error: 'GGUF metadata is missing required "general.architecture" field.' };
  }

  const fileTypeCode =
    typeof kvMap.get('general.file_type') === 'number'
      ? (kvMap.get('general.file_type') as number)
      : undefined;
  const quantization =
    (fileTypeCode !== undefined ? GGUF_FILE_TYPE_MAP[fileTypeCode] : undefined) ??
    inferQuantFromFileName(options?.fileName ?? '') ??
    'UNKNOWN';

  const contextLength = kvNum(kvMap, `${architecture}.context_length`);
  const embeddingLength = kvNum(kvMap, `${architecture}.embedding_length`);
  const blockCount = kvNum(kvMap, `${architecture}.block_count`);
  const headCountKv = kvNum(kvMap, `${architecture}.attention.head_count_kv`);

  return {
    ok: true,
    metadata: {
      version: version as 2 | 3,
      tensorCount,
      metadataKvCount: kvCount,
      architecture,
      name: typeof kvMap.get('general.name') === 'string' ? (kvMap.get('general.name') as string) : undefined,
      quantization,
      fileTypeCode,
      contextLength,
      embeddingLength,
      blockCount,
      headCountKv,
    },
  };
}

function kvNum(map: Map<string, string | number>, key: string): number | undefined {
  const v = map.get(key);
  return typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : undefined;
}

export function inferQuantFromFileName(fileName: string): string | undefined {
  const m = /(Q[2-8]_[A-Z0-9_]+|IQ[1-4]_[A-Z]+|F16|F32|BF16)/i.exec(fileName);
  return m ? m[1].toUpperCase() : undefined;
}

export function normalizeSha256Hex(raw: string): string {
  return raw.trim().toLowerCase().replace(/^sha256:/, '').replace(/\s+/g, '');
}

export function isValidSha256Hex(hex: string): boolean {
  return /^[a-f0-9]{64}$/.test(normalizeSha256Hex(hex));
}

export function constantTimeHexEquals(a: string, b: string): boolean {
  const na = normalizeSha256Hex(a);
  const nb = normalizeSha256Hex(b);
  if (na.length !== nb.length) return false;
  let diff = 0;
  for (let i = 0; i < na.length; i++) diff |= na.charCodeAt(i) ^ nb.charCodeAt(i);
  return diff === 0;
}

/** Computes real SHA-256 hex digest using WebCrypto (explicit fallback label only if absent). */
export async function computeModelSha256Hex(bytes: Uint8Array): Promise<string> {
  if (typeof globalThis.crypto?.subtle?.digest === 'function') {
    const copy = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
    const digest = await globalThis.crypto.subtle.digest('SHA-256', copy);
    return Array.from(new Uint8Array(digest))
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('');
  }
  let h = 0x811c9dc5;
  for (let i = 0; i < bytes.length; i++) {
    h ^= bytes[i];
    h = Math.imul(h, 0x01000193);
  }
  return `noncrypto-${(h >>> 0).toString(16).padStart(8, '0')}`;
}

/**
 * Helper to synthesize a structurally valid minimal GGUF v3 binary for automated tests.
 */
export function buildSyntheticGgufBytes(spec: {
  architecture: string;
  name?: string;
  fileTypeCode?: number;
  contextLength?: number;
  embeddingLength?: number;
  blockCount?: number;
  tensorOffsetOverride?: number;
  payloadBytes?: number;
}): Uint8Array {
  const enc = new TextEncoder();
  const chunks: Uint8Array[] = [];
  const pushU32 = (v: number) => {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setUint32(0, v, true);
    chunks.push(b);
  };
  const pushU64 = (v: number) => {
    const b = new Uint8Array(8);
    const dv = new DataView(b.buffer);
    dv.setUint32(0, v >>> 0, true);
    dv.setUint32(4, Math.floor(v / 0x100000000) >>> 0, true);
    chunks.push(b);
  };
  const pushStr = (s: string) => {
    const sb = enc.encode(s);
    pushU64(sb.length);
    chunks.push(sb);
  };

  const kvs: Array<() => void> = [
    () => {
      pushStr('general.architecture');
      pushU32(GGUF_TYPE_STRING);
      pushStr(spec.architecture);
    },
  ];
  if (spec.name) {
    kvs.push(() => {
      pushStr('general.name');
      pushU32(GGUF_TYPE_STRING);
      pushStr(spec.name!);
    });
  }
  if (spec.fileTypeCode !== undefined) {
    kvs.push(() => {
      pushStr('general.file_type');
      pushU32(GGUF_TYPE_UINT32);
      pushU32(spec.fileTypeCode!);
    });
  }
  if (spec.contextLength !== undefined) {
    kvs.push(() => {
      pushStr(`${spec.architecture}.context_length`);
      pushU32(GGUF_TYPE_UINT32);
      pushU32(spec.contextLength!);
    });
  }
  if (spec.embeddingLength !== undefined) {
    kvs.push(() => {
      pushStr(`${spec.architecture}.embedding_length`);
      pushU32(GGUF_TYPE_UINT32);
      pushU32(spec.embeddingLength!);
    });
  }
  if (spec.blockCount !== undefined) {
    kvs.push(() => {
      pushStr(`${spec.architecture}.block_count`);
      pushU32(GGUF_TYPE_UINT32);
      pushU32(spec.blockCount!);
    });
  }

  pushU32(GGUF_MAGIC);
  pushU32(3); // GGUF v3
  pushU64(1); // 1 tensor
  pushU64(kvs.length);
  for (const emit of kvs) emit();

  // 1 tensor descriptor
  pushStr('token_embd.weight');
  pushU32(1);
  pushU64(16);
  pushU32(0); // F32
  pushU64(spec.tensorOffsetOverride ?? 0);

  const payloadLen = spec.payloadBytes ?? 64;
  chunks.push(new Uint8Array(payloadLen));

  const total = chunks.reduce((s, c) => s + c.length, 0);
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) {
    out.set(c, off);
    off += c.length;
  }
  return out;
}
