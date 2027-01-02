/**
 * PC-024: Sync Security Guards — URL/SSRF validation, canonical path confinement,
 * forbidden AI-model/secret blocklist, SHA-256 integrity, XXE guard, and log redaction.
 */

const FORBIDDEN_SYNC_EXTENSIONS = new Set([
  // AI model weights & OCR packages must NEVER be uploaded silently or via document sync
  '.gguf',
  '.ggml',
  '.onnx',
  '.rten',
  '.safetensors',
  '.bin',
  '.pt',
  '.pth',
  '.ckpt',
  '.traineddata',
  '.pcocr',
  // Cryptographic keys, Digital IDs, and encrypted vaults must NEVER sync automatically
  '.p12',
  '.pfx',
  '.pem',
  '.key',
  '.jks',
  '.keystore',
  '.pcvault',
  // Ephemeral / partial / internal files
  '.tmp',
  '.part',
  '.crdownload',
  '.lock',
]);

const FORBIDDEN_BASENAMES = new Set([
  '.sync-journal',
  '.sync-journal.json',
  '.ds_store',
  'thumbs.db',
  'desktop.ini',
  'ids.json',
]);

const WINDOWS_RESERVED = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i;

/** Returns true if a file MUST unconditionally be excluded from document synchronization. */
export function isForbiddenForSync(relativePath: string): { forbidden: boolean; reason?: string } {
  const lower = relativePath.toLowerCase();
  const base = lower.split('/').pop() ?? lower;
  if (FORBIDDEN_BASENAMES.has(base) || base.startsWith('.sync-journal')) {
    return { forbidden: true, reason: `Internal/system file "${base}" is excluded from sync.` };
  }
  const dotIdx = base.lastIndexOf('.');
  if (dotIdx >= 0) {
    const ext = base.slice(dotIdx);
    if (FORBIDDEN_SYNC_EXTENSIONS.has(ext)) {
      if (['.gguf', '.ggml', '.onnx', '.rten', '.safetensors', '.bin', '.pt', '.pth', '.ckpt', '.traineddata', '.pcocr'].includes(ext)) {
        return { forbidden: true, reason: `AI/OCR model file ("${ext}") is never uploaded via document sync.` };
      }
      if (['.p12', '.pfx', '.pem', '.key', '.jks', '.keystore', '.pcvault'].includes(ext)) {
        return { forbidden: true, reason: `Credential/Digital ID file ("${ext}") is blocked from sync for security.` };
      }
      return { forbidden: true, reason: `Temporary file ("${ext}") is skipped.` };
    }
  }
  return { forbidden: false };
}

/** Validates and normalizes a relative sync path, rejecting traversal & dangerous chars. */
export function sanitizeSyncRelativePath(rawPath: string): string | null {
  if (!rawPath || typeof rawPath !== 'string') return null;
  if (rawPath.includes('\0') || /[\u0000-\u001f\u007f]/.test(rawPath)) return null;
  if (rawPath.includes('\\')) return null;

  const trimmed = rawPath.trim();
  if (!trimmed || trimmed.startsWith('/') || trimmed.endsWith('/')) return null;
  if (/^[A-Za-z]:/.test(trimmed)) return null;

  const parts = trimmed.split('/');
  const clean: string[] = [];
  for (const seg of parts) {
    const s = seg.trim();
    if (!s || s === '.' || s === '..') return null;
    if (s.includes(':') || WINDOWS_RESERVED.test(s)) return null;
    if (s.length > 200) return null;
    clean.push(s);
  }
  const joined = clean.join('/');
  return joined.length > 0 && joined.length <= 512 ? joined : null;
}

/** Validates a user-chosen sync folder name/path (empty not allowed; no traversal). */
export function sanitizeSyncFolderPath(rawFolder: string): string | null {
  const cleaned = rawFolder.trim().replace(/^\/+|\/+$/g, '');
  if (!cleaned) return null;
  return sanitizeSyncRelativePath(cleaned);
}

function isIpv4PrivateOrMetadata(host: string): { isMetadata: boolean; isPrivateOrLoopback: boolean } {
  const parts = host.split('.').map((p) => Number.parseInt(p, 10));
  if (parts.length !== 4 || parts.some((n) => !Number.isInteger(n) || n < 0 || n > 255)) {
    return { isMetadata: false, isPrivateOrLoopback: false };
  }
  const [a, b] = parts;
  if (a === 169 && b === 254) return { isMetadata: true, isPrivateOrLoopback: true };
  if (a === 127) return { isMetadata: false, isPrivateOrLoopback: true };
  if (a === 10) return { isMetadata: false, isPrivateOrLoopback: true };
  if (a === 192 && b === 168) return { isMetadata: false, isPrivateOrLoopback: true };
  if (a === 172 && b >= 16 && b <= 31) return { isMetadata: false, isPrivateOrLoopback: true };
  if (a === 0) return { isMetadata: true, isPrivateOrLoopback: true };
  return { isMetadata: false, isPrivateOrLoopback: false };
}

function normalizeHostForSecurityCheck(rawHost: string): string {
  return rawHost.toLowerCase().replace(/\.+$/, '');
}

function parseIpv6MappedIpv4(bareHost: string): string | null {
  // Dotted form: ::ffff:127.0.0.1
  const dotted = bareHost.match(/^::ffff:(\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3})$/i);
  if (dotted) return dotted[1];
  // Hex form normalized by URL parser: ::ffff:7f00:1 or ::ffff:a9fe:a9fe
  const hex = bareHost.match(/^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/i);
  if (!hex) return null;
  const hi = Number.parseInt(hex[1], 16);
  const lo = Number.parseInt(hex[2], 16);
  return `${(hi >> 8) & 0xff}.${hi & 0xff}.${(lo >> 8) & 0xff}.${lo & 0xff}`;
}

function isIpv6PrivateOrMetadata(host: string): { isMetadata: boolean; isPrivateOrLoopback: boolean } {
  const bare = host.replace(/^\[|\]$/g, '').toLowerCase();
  if (!bare.includes(':')) return { isMetadata: false, isPrivateOrLoopback: false };
  if (bare === '::' || bare === '0:0:0:0:0:0:0:0') {
    return { isMetadata: true, isPrivateOrLoopback: true };
  }
  if (bare === '::1' || bare === '0:0:0:0:0:0:0:1') {
    return { isMetadata: false, isPrivateOrLoopback: true };
  }
  const mappedV4 = parseIpv6MappedIpv4(bare);
  if (mappedV4) {
    return isIpv4PrivateOrMetadata(mappedV4);
  }
  // Link-local fe80::/10
  if (/^fe[89ab][0-9a-f]:/i.test(bare)) {
    return { isMetadata: true, isPrivateOrLoopback: true };
  }
  // Unique local fc00::/7 (fc.. or fd..)
  if (/^f[cd][0-9a-f]{2}:/i.test(bare)) {
    return { isMetadata: false, isPrivateOrLoopback: true };
  }
  return { isMetadata: false, isPrivateOrLoopback: false };
}

/**
 * Validates a WebDAV / Nextcloud server URL against SSRF, cleartext HTTP,
 * embedded credentials, and unsafe schemes.
 */
export function validateRemoteEndpointUrl(
  rawUrl: string,
  allowSelfHostedLan = false
): { ok: true; normalizedUrl: string } | { ok: false; error: string } {
  const trimmed = rawUrl.trim();
  if (!trimmed) return { ok: false, error: 'Server URL is required.' };
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { ok: false, error: 'Enter a valid server URL (e.g. https://cloud.example.org/remote.php/dav/files/user/).' };
  }

  if (parsed.username || parsed.password) {
    return { ok: false, error: 'Do not embed usernames or passwords inside the server URL.' };
  }
  if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') {
    return { ok: false, error: `Unsupported scheme "${parsed.protocol}". Use HTTPS.` };
  }

  const host = normalizeHostForSecurityCheck(parsed.hostname);
  if (host === 'metadata.google.internal' || host === 'metadata.goog' || host === 'instance-data') {
    return { ok: false, error: 'Cloud metadata hostnames are blocked for security.' };
  }

  const ip4Check = isIpv4PrivateOrMetadata(host);
  const ip6Check = isIpv6PrivateOrMetadata(host);
  if (ip4Check.isMetadata || ip6Check.isMetadata) {
    return { ok: false, error: 'Link-local/metadata IP addresses are blocked for security.' };
  }

  const isLocalHost =
    host === 'localhost' ||
    host.endsWith('.local') ||
    ip4Check.isPrivateOrLoopback ||
    ip6Check.isPrivateOrLoopback;

  if (parsed.protocol === 'http:' && !(allowSelfHostedLan && isLocalHost)) {
    return {
      ok: false,
      error: allowSelfHostedLan
        ? 'Plain HTTP is only allowed for loopback or private LAN servers.'
        : 'HTTPS is required for remote sync servers (enable Self-hosted LAN HTTP only for trusted home networks).',
    };
  }
  if (isLocalHost && !allowSelfHostedLan) {
    return {
      ok: false,
      error: 'Private/loopback hosts are blocked unless "Allow self-hosted LAN" is explicitly enabled.',
    };
  }

  const normalized = parsed.toString().replace(/\/+$/, '');
  return { ok: true, normalizedUrl: normalized };
}

/** Rejects XML payloads containing DTD/entity declarations (XXE & entity-expansion defense). */
export function containsUnsafeXmlDeclarations(xml: string): boolean {
  return /<!\s*(DOCTYPE|ENTITY)\b/i.test(xml) || /\b(SYSTEM|PUBLIC)\s+["']/i.test(xml);
}

/** Redacts auth tokens, basic credentials, API keys, and passwords from logs/error strings. */
export function redactAuthSecrets(text: string): string {
  return text
    .replace(/Authorization\s*:\s*(Basic|Bearer)\s+\S+/gi, 'Authorization: $1 [REDACTED]')
    .replace(/X-API-Key\s*:\s*\S+/gi, 'X-API-Key: [REDACTED]')
    .replace(/\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{6,}/gi, '$1 [REDACTED]')
    .replace(/(password|token|secret|access_token|refresh_token|api_?key)\s*[:=]\s*[^\s&"',;]+/gi, '$1=[REDACTED]');
}

/** Constant-time equality comparison for hex SHA-256 digests. */
export function constantTimeHexEqual(a: string, b: string): boolean {
  const la = a.trim().toLowerCase();
  const lb = b.trim().toLowerCase();
  if (la.length !== lb.length || la.length === 0) return false;
  let diff = 0;
  for (let i = 0; i < la.length; i++) {
    diff |= la.charCodeAt(i) ^ lb.charCodeAt(i);
  }
  return diff === 0;
}

/** Computes lowercase SHA-256 hex digest using Web Crypto (`crypto.subtle`). */
export async function computeSha256Hex(bytes: Uint8Array): Promise<string> {
  if (typeof globalThis.crypto?.subtle?.digest === 'function') {
    const copy = bytes.slice();
    const hashBuf = await globalThis.crypto.subtle.digest('SHA-256', copy.buffer);
    const view = new Uint8Array(hashBuf);
    let hex = '';
    for (let i = 0; i < view.length; i++) {
      hex += view[i].toString(16).padStart(2, '0');
    }
    return hex;
  }
  // Honest non-cryptographic fallback only when crypto.subtle is unavailable (e.g. insecure http:// WebView)
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  for (let i = 0; i < bytes.length; i++) {
    h1 ^= bytes[i];
    h1 = Math.imul(h1, 0x01000193);
    h2 ^= bytes[i] + i;
    h2 = Math.imul(h2, 0x85ebca6b);
  }
  return `noncrypto-${(h1 >>> 0).toString(16).padStart(8, '0')}${(h2 >>> 0).toString(16).padStart(8, '0')}`;
}

/** Builds a collision-safe sibling filename for `keep-both` conflict resolution. */
export function buildConflictSiblingPath(relativePath: string, timestampMs: number): string {
  const dateStr = new Date(timestampMs).toISOString().slice(0, 10);
  const slashIdx = relativePath.lastIndexOf('/');
  const dir = slashIdx >= 0 ? relativePath.slice(0, slashIdx + 1) : '';
  const base = slashIdx >= 0 ? relativePath.slice(slashIdx + 1) : relativePath;
  const dotIdx = base.lastIndexOf('.');
  if (dotIdx > 0) {
    return `${dir}${base.slice(0, dotIdx)} (conflict ${dateStr})${base.slice(dotIdx)}`;
  }
  return `${dir}${base} (conflict ${dateStr})`;
}
