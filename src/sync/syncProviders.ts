/**
 * PC-024: Concrete Storage Provider Adapters & OAuth 2.0 PKCE Flow Builders.
 *
 * Included production adapters:
 * 1. LocalFolderSyncProvider — Zero-cloud OS/vault directory sync (pairs with Syncthing / Nextcloud Android / SAF).
 * 2. WebDavSyncProvider — Standards-based RFC 4918 WebDAV / Nextcloud over HTTPS with XXE guard,
 *    conditional `If-Match` uploads, and bounded retry/backoff.
 * 3. OAuth PKCE helpers — Typed S256 challenge/URL builders for Google Drive, Dropbox, and OneDrive
 *    (zero hardcoded client IDs or PdfCraft cloud backend).
 */

import {
  computeSha256Hex,
  constantTimeHexEqual,
  containsUnsafeXmlDeclarations,
  isForbiddenForSync,
  redactAuthSecrets,
  sanitizeSyncFolderPath,
  sanitizeSyncRelativePath,
  validateRemoteEndpointUrl,
} from './syncSecurity.ts';
import {
  SYNC_PROVIDER_CATALOG,
  type RemoteFileEntry,
  type SyncAuthMode,
  type SyncCredentials,
  type SyncProviderAdapter,
  type SyncProviderId,
} from './syncTypes.ts';

const MAX_REMOTE_XML_BYTES = 2 * 1024 * 1024;
const MAX_REMOTE_FILE_BYTES = 128 * 1024 * 1024;
const MAX_REMOTE_ENTRIES = 2000;
const RETRYABLE_HTTP_STATUS = new Set([408, 429, 500, 502, 503, 504]);

function safeDecodeURIComponent(value: string): string | null {
  try {
    return decodeURIComponent(value);
  } catch {
    return null;
  }
}

async function readResponseBytesBounded(res: Response, maxBytes: number, label: string): Promise<Uint8Array> {
  const lenHeader = res.headers?.get?.('Content-Length');
  if (lenHeader) {
    const declared = Number.parseInt(lenHeader, 10);
    if (Number.isFinite(declared) && declared > maxBytes) {
      throw new Error(`${label} exceeded maximum safe size (${maxBytes} bytes).`);
    }
  }
  if (res.body && typeof res.body.getReader === 'function') {
    const reader = res.body.getReader();
    const chunks: Uint8Array[] = [];
    let total = 0;
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value && value.byteLength > 0) {
        total += value.byteLength;
        if (total > maxBytes) {
          await reader.cancel().catch(() => {});
          throw new Error(`${label} exceeded maximum safe size (${maxBytes} bytes).`);
        }
        chunks.push(value);
      }
    }
    const out = new Uint8Array(total);
    let off = 0;
    for (const c of chunks) {
      out.set(c, off);
      off += c.byteLength;
    }
    return out;
  }
  const buf = new Uint8Array(await res.arrayBuffer());
  if (buf.byteLength > maxBytes) {
    throw new Error(`${label} exceeded maximum safe size (${maxBytes} bytes).`);
  }
  return buf;
}

export interface LocalFolderBackend {
  listEntries(folderPath: string): Promise<RemoteFileEntry[]>;
  readFile(folderPath: string, relativePath: string): Promise<{ bytes: Uint8Array; modifiedAt: number; etag?: string; sha256?: string }>;
  writeFile(folderPath: string, relativePath: string, bytes: Uint8Array, sha256: string): Promise<{ modifiedAt: number; etag: string }>;
  deleteFile(folderPath: string, relativePath: string): Promise<void>;
}

/** Pure in-memory folder backend (used for deterministic tests & sandbox fallback). */
export class InMemoryFolderBackend implements LocalFolderBackend {
  private readonly store = new Map<string, { bytes: Uint8Array; modifiedAt: number; sha256: string; etag: string }>();

  private key(folder: string, rel: string): string {
    return `${folder}::${rel}`;
  }

  async listEntries(folderPath: string): Promise<RemoteFileEntry[]> {
    const prefix = `${folderPath}::`;
    const out: RemoteFileEntry[] = [];
    for (const [k, v] of this.store.entries()) {
      if (!k.startsWith(prefix)) continue;
      const rel = k.slice(prefix.length);
      out.push({
        relativePath: rel,
        name: rel.split('/').pop() ?? rel,
        size: v.bytes.byteLength,
        modifiedAt: v.modifiedAt,
        etag: v.etag,
        sha256: v.sha256,
      });
    }
    return out;
  }

  async readFile(folderPath: string, relativePath: string) {
    const rec = this.store.get(this.key(folderPath, relativePath));
    if (!rec) throw new Error(`Remote file not found: ${relativePath}`);
    return {
      bytes: rec.bytes.slice(),
      modifiedAt: rec.modifiedAt,
      etag: rec.etag,
      sha256: rec.sha256,
    };
  }

  async writeFile(folderPath: string, relativePath: string, bytes: Uint8Array, sha256: string) {
    const modifiedAt = Date.now();
    const etag = `"${sha256.slice(0, 16)}-${modifiedAt.toString(36)}"`;
    this.store.set(this.key(folderPath, relativePath), {
      bytes: bytes.slice(),
      modifiedAt,
      sha256,
      etag,
    });
    return { modifiedAt, etag };
  }

  async deleteFile(folderPath: string, relativePath: string): Promise<void> {
    this.store.delete(this.key(folderPath, relativePath));
  }
}

/**
 * Zero-cloud Local Sync Folder adapter (mirrors Android SAF `DocumentTree` and
 * pairs seamlessly with Syncthing, Nextcloud Android, FolderSync, or local backups).
 */
export class LocalFolderSyncProvider implements SyncProviderAdapter {
  readonly id: SyncProviderId = 'local-folder';
  readonly displayName: string;
  private readonly backend: LocalFolderBackend;

  constructor(backend: LocalFolderBackend, displayName = 'Local Sync Folder') {
    this.backend = backend;
    this.displayName = displayName;
  }

  async testConnection(): Promise<{ ok: boolean; message: string }> {
    return { ok: true, message: 'Local sync folder ready (100% offline — zero cloud servers).' };
  }

  async listFiles(folderPath: string): Promise<RemoteFileEntry[]> {
    const safeFolder = sanitizeSyncFolderPath(folderPath);
    if (!safeFolder) throw new Error('Invalid local sync folder name.');
    const entries = await this.backend.listEntries(safeFolder);
    return entries.filter((e) => {
      const cleanRel = sanitizeSyncRelativePath(e.relativePath);
      if (!cleanRel) return false;
      return !isForbiddenForSync(cleanRel).forbidden;
    });
  }

  async downloadFile(folderPath: string, relativePath: string) {
    const safeFolder = sanitizeSyncFolderPath(folderPath);
    const safeRel = sanitizeSyncRelativePath(relativePath);
    if (!safeFolder || !safeRel) throw new Error('Blocked unsafe sync path.');
    const data = await this.backend.readFile(safeFolder, safeRel);
    const computed = data.sha256 ?? (await computeSha256Hex(data.bytes));
    return {
      bytes: data.bytes,
      etag: data.etag,
      sha256: computed,
      modifiedAt: data.modifiedAt,
    };
  }

  async uploadFile(
    folderPath: string,
    relativePath: string,
    bytes: Uint8Array,
    options: { expectedEtag?: string; sha256: string }
  ): Promise<{ ok: true; etag?: string; sha256: string; modifiedAt: number } | { ok: false; conflict: boolean; reason: string }> {
    const safeFolder = sanitizeSyncFolderPath(folderPath);
    const safeRel = sanitizeSyncRelativePath(relativePath);
    if (!safeFolder || !safeRel) {
      return { ok: false, conflict: false, reason: 'Blocked unsafe sync path.' };
    }
    const block = isForbiddenForSync(safeRel);
    if (block.forbidden) {
      return { ok: false, conflict: false, reason: block.reason ?? 'File excluded from sync.' };
    }
    // Conditional overwrite guard matching WebDAV If-Match semantics
    if (options.expectedEtag) {
      try {
        const existing = await this.backend.readFile(safeFolder, safeRel);
        if (existing.etag && existing.etag !== options.expectedEtag) {
          return { ok: false, conflict: true, reason: 'Target file changed in sync folder before upload.' };
        }
      } catch {
        // File does not exist remotely — safe to upload.
      }
    }
    const written = await this.backend.writeFile(safeFolder, safeRel, bytes, options.sha256);
    return {
      ok: true,
      etag: written.etag,
      sha256: options.sha256,
      modifiedAt: written.modifiedAt,
    };
  }

  async deleteFile(folderPath: string, relativePath: string): Promise<void> {
    const safeFolder = sanitizeSyncFolderPath(folderPath);
    const safeRel = sanitizeSyncRelativePath(relativePath);
    if (!safeFolder || !safeRel) throw new Error('Blocked unsafe sync path.');
    await this.backend.deleteFile(safeFolder, safeRel);
  }
}

export interface WebDavProviderOptions {
  readonly id?: 'webdav' | 'nextcloud';
  readonly displayName?: string;
  readonly serverUrl: string;
  readonly allowSelfHostedLan?: boolean;
  readonly authMode: SyncAuthMode;
  readonly credentials?: SyncCredentials;
  readonly maxRetries?: number;
  readonly retryBaseMs?: number;
  /** Optional custom fetch implementation for provider integration tests. */
  readonly fetchImpl?: typeof fetch;
}

function encodeBase64Utf8(value: string): string {
  const bytes = new TextEncoder().encode(value);
  let bin = '';
  for (let i = 0; i < bytes.length; i++) {
    bin += String.fromCharCode(bytes[i]);
  }
  return btoa(bin);
}

function encodeUrlPath(path: string): string {
  return path
    .split('/')
    .map((seg) => encodeURIComponent(seg))
    .join('/');
}

function decodeXmlEntities(raw: string): string {
  return raw
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'");
}

function extractXmlTagText(block: string, localName: string): string | null {
  const re = new RegExp(`<(?:[A-Za-z0-9_-]+:)?${localName}(?:\\s[^>]*)?>([\\s\\S]*?)<\\/(?:[A-Za-z0-9_-]+:)?${localName}>`, 'i');
  const m = block.match(re);
  return m ? decodeXmlEntities(m[1].trim()) : null;
}

/**
 * Parses a WebDAV RFC 4918 `PROPFIND` multistatus XML response with XXE/DTD blocking
 * and strict relative-path confinement inside `folderPath`.
 */
export function parseWebDavPropfindXml(
  xml: string,
  baseServerUrl: string,
  folderPath: string
): RemoteFileEntry[] {
  if (xml.length > MAX_REMOTE_XML_BYTES) {
    throw new Error('WebDAV PROPFIND response exceeded maximum safe size (2 MB).');
  }
  if (containsUnsafeXmlDeclarations(xml)) {
    throw new Error('Blocked unsafe XML DOCTYPE/ENTITY declaration in WebDAV response.');
  }

  const basePath = new URL(baseServerUrl).pathname.replace(/\/+$/, '');
  const expectedPrefix = `${basePath}/${encodeUrlPath(folderPath)}/`.replace(/\/+/g, '/').toLowerCase();
  const decodedExpectedPrefix = `${basePath}/${folderPath}/`.replace(/\/+/g, '/').toLowerCase();

  const entries: RemoteFileEntry[] = [];
  const respRe = /<(?:[A-Za-z0-9_-]+:)?response(?:\s[^>]*)?>([\s\S]*?)<\/(?:[A-Za-z0-9_-]+:)?response>/gi;
  let match: RegExpExecArray | null;
  while ((match = respRe.exec(xml)) !== null && entries.length < MAX_REMOTE_ENTRIES) {
    const block = match[1];
    const hrefRaw = extractXmlTagText(block, 'href');
    if (!hrefRaw) continue;

    // Skip directories / collections
    if (/<(?:[A-Za-z0-9_-]+:)?collection\s*\/?>/i.test(block)) continue;

    let hrefPath: string;
    try {
      hrefPath = hrefRaw.startsWith('http://') || hrefRaw.startsWith('https://')
        ? new URL(hrefRaw).pathname
        : hrefRaw;
    } catch {
      continue;
    }

    const decodedHref = safeDecodeURIComponent(hrefPath);
    if (decodedHref === null) continue;
    const normalizedHref = decodedHref.replace(/\/+/g, '/');
    const lowerNorm = normalizedHref.toLowerCase();
    const lowerRaw = hrefPath.toLowerCase();

    let relRaw = '';
    if (lowerNorm.startsWith(decodedExpectedPrefix)) {
      relRaw = normalizedHref.slice(decodedExpectedPrefix.length);
    } else if (lowerRaw.startsWith(expectedPrefix)) {
      const decodedTail = safeDecodeURIComponent(hrefPath.slice(expectedPrefix.length));
      if (decodedTail === null) continue;
      relRaw = decodedTail;
    } else {
      // Ignore parent directory entry or anything escaping the user-selected sync folder!
      continue;
    }

    const safeRel = sanitizeSyncRelativePath(relRaw);
    if (!safeRel || isForbiddenForSync(safeRel).forbidden) continue;

    const lenStr = extractXmlTagText(block, 'getcontentlength');
    const modStr = extractXmlTagText(block, 'getlastmodified');
    const etag = extractXmlTagText(block, 'getetag') ?? undefined;
    const checksum = extractXmlTagText(block, 'checksum') ?? undefined;
    const shaMatch = checksum?.match(/\bsha-?256:([a-f0-9]{64})\b/i);

    const parsedSize = lenStr ? Number.parseInt(lenStr, 10) : 0;
    const parsedMod = modStr ? Date.parse(modStr) : Date.now();

    entries.push({
      relativePath: safeRel,
      name: safeRel.split('/').pop() ?? safeRel,
      size: Number.isFinite(parsedSize) && parsedSize >= 0 ? parsedSize : 0,
      modifiedAt: Number.isFinite(parsedMod) ? parsedMod : Date.now(),
      etag,
      sha256: shaMatch ? shaMatch[1].toLowerCase() : undefined,
    });
  }

  return entries;
}

/** Computes exponential backoff with capped jitter for transient sync retries. */
export function computeRetryDelayMs(attempt: number, baseMs = 200): number {
  const capped = Math.min(8000, baseMs * 2 ** Math.max(0, attempt));
  const jitter = Math.floor(Math.random() * Math.max(10, Math.floor(capped * 0.25)));
  return capped + jitter;
}

async function sleepMs(ms: number, signal?: AbortSignal): Promise<void> {
  if (signal?.aborted) throw new Error('Sync cancelled.');
  await new Promise<void>((resolve, reject) => {
    const t = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(t);
      reject(new Error('Sync cancelled.'));
    };
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

/**
 * RFC 4918 WebDAV / Nextcloud provider adapter.
 * Enforces HTTPS-only remote endpoints, SSRF blocking, XXE rejection, `If-Match` concurrency checks,
 * bounded retry/backoff, and auth-header redaction.
 */
export class WebDavSyncProvider implements SyncProviderAdapter {
  readonly id: SyncProviderId;
  readonly displayName: string;
  private readonly baseUrl: string;
  private readonly authMode: SyncAuthMode;
  private readonly credentials?: SyncCredentials;
  private readonly maxRetries: number;
  private readonly retryBaseMs: number;
  private readonly fetchImpl: typeof fetch;

  constructor(opts: WebDavProviderOptions) {
    const check = validateRemoteEndpointUrl(opts.serverUrl, Boolean(opts.allowSelfHostedLan));
    if (!check.ok) throw new Error(check.error);
    this.id = opts.id ?? 'webdav';
    this.displayName = opts.displayName ?? (this.id === 'nextcloud' ? 'Nextcloud (WebDAV)' : 'WebDAV Server');
    this.baseUrl = check.normalizedUrl;
    this.authMode = opts.authMode;
    this.credentials = opts.credentials;
    this.maxRetries = Math.max(0, Math.min(4, opts.maxRetries ?? 2));
    this.retryBaseMs = Math.max(0, opts.retryBaseMs ?? 150);
    this.fetchImpl = opts.fetchImpl ?? globalThis.fetch.bind(globalThis);
  }

  private buildHeaders(extra?: Record<string, string>): Record<string, string> {
    const headers: Record<string, string> = { ...(extra ?? {}) };
    if (this.authMode === 'bearer-token' && this.credentials?.accessToken) {
      headers.Authorization = `Bearer ${this.credentials.accessToken}`;
    } else if (this.authMode === 'basic-app-password' && this.credentials?.username && this.credentials?.password) {
      headers.Authorization = `Basic ${encodeBase64Utf8(`${this.credentials.username}:${this.credentials.password}`)}`;
    }
    return headers;
  }

  private targetUrl(folderPath: string, relativePath?: string): string {
    const safeFolder = sanitizeSyncFolderPath(folderPath);
    if (!safeFolder) throw new Error('Invalid remote sync folder path.');
    if (!relativePath) {
      return `${this.baseUrl}/${encodeUrlPath(safeFolder)}`;
    }
    const safeRel = sanitizeSyncRelativePath(relativePath);
    if (!safeRel) throw new Error('Blocked unsafe remote file path.');
    return `${this.baseUrl}/${encodeUrlPath(safeFolder)}/${encodeUrlPath(safeRel)}`;
  }

  private async requestWithRetry(url: string, init: RequestInit): Promise<Response> {
    let lastError: unknown;
    for (let attempt = 0; attempt <= this.maxRetries; attempt++) {
      if (init.signal?.aborted) throw new Error('Sync cancelled.');
      try {
        const res = await this.fetchImpl(url, { ...init, redirect: 'manual' });
        if (res.type === 'opaqueredirect' || (res.status >= 300 && res.status < 400)) {
          throw new Error('Blocked HTTP redirect on WebDAV endpoint to prevent credential leakage.');
        }
        if (RETRYABLE_HTTP_STATUS.has(res.status) && attempt < this.maxRetries) {
          await sleepMs(computeRetryDelayMs(attempt, this.retryBaseMs), init.signal ?? undefined);
          continue;
        }
        return res;
      } catch (err) {
        lastError = err;
        if (init.signal?.aborted) throw new Error('Sync cancelled.');
        if (attempt < this.maxRetries) {
          await sleepMs(computeRetryDelayMs(attempt, this.retryBaseMs), init.signal ?? undefined);
          continue;
        }
      }
    }
    const raw = lastError instanceof Error ? lastError.message : 'Network request failed.';
    throw new Error(redactAuthSecrets(raw));
  }

  async ensureFolder(folderPath: string, signal?: AbortSignal): Promise<void> {
    const url = `${this.targetUrl(folderPath)}/`;
    const res = await this.requestWithRetry(url, {
      method: 'MKCOL',
      headers: this.buildHeaders(),
      signal,
    });
    // 201 Created, 405 Method Not Allowed (already exists), or 301/200 are benign
    if (!res.ok && res.status !== 405) {
      throw new Error(`Could not create remote folder (HTTP ${res.status}).`);
    }
  }

  async testConnection(signal?: AbortSignal): Promise<{ ok: boolean; message: string }> {
    try {
      const res = await this.requestWithRetry(`${this.baseUrl}/`, {
        method: 'PROPFIND',
        headers: this.buildHeaders({ Depth: '0', 'Content-Type': 'application/xml; charset=utf-8' }),
        body: '<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>',
        signal,
      });
      if (res.status === 401 || res.status === 403) {
        return { ok: false, message: `Authentication failed (HTTP ${res.status}). Check app password or bearer token.` };
      }
      if (res.ok || res.status === 207) {
        return { ok: true, message: `Connected to ${this.displayName} (HTTP ${res.status}).` };
      }
      return { ok: false, message: `Server returned HTTP ${res.status}.` };
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Connection failed (check server URL and CORS settings).';
      return { ok: false, message: redactAuthSecrets(msg) };
    }
  }

  async listFiles(folderPath: string, signal?: AbortSignal): Promise<RemoteFileEntry[]> {
    const safeFolder = sanitizeSyncFolderPath(folderPath);
    if (!safeFolder) throw new Error('Invalid remote sync folder path.');
    const res = await this.requestWithRetry(`${this.targetUrl(safeFolder)}/`, {
      method: 'PROPFIND',
      headers: this.buildHeaders({ Depth: '1', 'Content-Type': 'application/xml; charset=utf-8' }),
      body:
        '<?xml version="1.0" encoding="utf-8"?>' +
        '<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">' +
        '<d:prop><d:getcontentlength/><d:getlastmodified/><d:getetag/><d:resourcetype/><oc:checksum/></d:prop>' +
        '</d:propfind>',
      signal,
    });
    if (res.status === 404) {
      await this.ensureFolder(safeFolder, signal);
      return [];
    }
    if (!res.ok && res.status !== 207) {
      throw new Error(`WebDAV listing failed (HTTP ${res.status}).`);
    }
    const xmlBytes = await readResponseBytesBounded(res, MAX_REMOTE_XML_BYTES, 'WebDAV PROPFIND response');
    const xml = new TextDecoder('utf-8', { fatal: false }).decode(xmlBytes);
    return parseWebDavPropfindXml(xml, this.baseUrl, safeFolder);
  }

  async downloadFile(folderPath: string, relativePath: string, signal?: AbortSignal) {
    const url = this.targetUrl(folderPath, relativePath);
    const res = await this.requestWithRetry(url, {
      method: 'GET',
      headers: this.buildHeaders(),
      signal,
    });
    if (!res.ok) throw new Error(`Download failed for ${relativePath} (HTTP ${res.status}).`);
    const buf = await readResponseBytesBounded(res, MAX_REMOTE_FILE_BYTES, `Download for ${relativePath}`);
    const actualSha256 = await computeSha256Hex(buf);
    const claimedHeader = res.headers.get('X-Checksum-SHA256')?.trim().toLowerCase();
    if (claimedHeader && /^[a-f0-9]{64}$/.test(claimedHeader) && !constantTimeHexEqual(claimedHeader, actualSha256)) {
      throw new Error(`SHA-256 integrity mismatch for ${relativePath}: server checksum header did not match downloaded bytes.`);
    }
    const modHdr = res.headers.get('Last-Modified');
    const modifiedAt = modHdr ? Date.parse(modHdr) : undefined;
    return {
      bytes: buf,
      etag: res.headers.get('ETag') ?? undefined,
      sha256: actualSha256,
      modifiedAt: modifiedAt && Number.isFinite(modifiedAt) ? modifiedAt : undefined,
    };
  }

  async uploadFile(
    folderPath: string,
    relativePath: string,
    bytes: Uint8Array,
    options: { expectedEtag?: string; sha256: string; signal?: AbortSignal }
  ): Promise<{ ok: true; etag?: string; sha256: string; modifiedAt: number } | { ok: false; conflict: boolean; reason: string }> {
    const block = isForbiddenForSync(relativePath);
    if (block.forbidden) {
      return { ok: false, conflict: false, reason: block.reason ?? 'File excluded from sync.' };
    }
    const url = this.targetUrl(folderPath, relativePath);
    const extra: Record<string, string> = {
      'Content-Type': 'application/octet-stream',
      'X-Checksum-SHA256': options.sha256,
    };
    if (options.expectedEtag) {
      extra['If-Match'] = options.expectedEtag;
    }
    const bodyCopy = new Uint8Array(bytes.byteLength);
    bodyCopy.set(bytes);
    const res = await this.requestWithRetry(url, {
      method: 'PUT',
      headers: this.buildHeaders(extra),
      body: bodyCopy.buffer,
      signal: options.signal,
    });
    if (res.status === 412) {
      return {
        ok: false,
        conflict: true,
        reason: 'Remote file changed concurrently (HTTP 412 Precondition Failed).',
      };
    }
    if (!res.ok && res.status !== 201 && res.status !== 204) {
      return { ok: false, conflict: false, reason: `Upload failed (HTTP ${res.status}).` };
    }
    return {
      ok: true,
      etag: res.headers.get('ETag') ?? undefined,
      sha256: options.sha256,
      modifiedAt: Date.now(),
    };
  }

  async deleteFile(folderPath: string, relativePath: string, signal?: AbortSignal): Promise<void> {
    const url = this.targetUrl(folderPath, relativePath);
    const res = await this.requestWithRetry(url, {
      method: 'DELETE',
      headers: this.buildHeaders(),
      signal,
    });
    if (!res.ok && res.status !== 404 && res.status !== 204) {
      throw new Error(`Delete failed for ${relativePath} (HTTP ${res.status}).`);
    }
  }
}

// ---------------------------------------------------------------------------
// OAuth 2.0 PKCE Flow Builders (Google Drive, Dropbox, OneDrive)
// PdfCraft ships ZERO hardcoded client IDs or client secrets.
// ---------------------------------------------------------------------------

function toBase64Url(bytes: Uint8Array): string {
  let bin = '';
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

export async function generatePkcePair(): Promise<{ verifier: string; challenge: string; method: 'S256' }> {
  const randomBytes = new Uint8Array(32);
  if (typeof globalThis.crypto?.getRandomValues === 'function') {
    globalThis.crypto.getRandomValues(randomBytes);
  } else {
    throw new Error('Secure random generator unavailable for OAuth PKCE.');
  }
  const verifier = toBase64Url(randomBytes);
  const enc = new TextEncoder().encode(verifier);
  const digest = await globalThis.crypto.subtle.digest('SHA-256', enc.buffer);
  return {
    verifier,
    challenge: toBase64Url(new Uint8Array(digest)),
    method: 'S256',
  };
}

export function buildOAuthPkceAuthorizationUrl(params: {
  providerId: 'google-drive' | 'dropbox' | 'onedrive';
  clientId: string;
  redirectUri: string;
  codeChallenge: string;
  state: string;
}): { ok: true; url: string; scope: string } | { ok: false; error: string } {
  const entry = SYNC_PROVIDER_CATALOG.find((p) => p.id === params.providerId);
  if (!entry?.defaultAuthorizeEndpoint || !entry.defaultOAuthScope) {
    return { ok: false, error: 'Provider does not expose an OAuth PKCE endpoint.' };
  }
  const clientId = params.clientId.trim();
  if (!clientId) {
    return {
      ok: false,
      error: `Enter your own public OAuth Client ID for ${entry.name}. PdfCraft does not bundle cloud secrets or operate a mandatory server.`,
    };
  }
  if (!params.state || params.state.trim().length < 16) {
    return { ok: false, error: 'OAuth PKCE state parameter must be at least 16 characters.' };
  }
  let parsedRedirect: URL;
  try {
    parsedRedirect = new URL(params.redirectUri.trim());
  } catch {
    return { ok: false, error: 'Invalid redirect URI syntax.' };
  }
  const redirHost = parsedRedirect.hostname.toLowerCase();
  const isLoopbackHttp =
    parsedRedirect.protocol === 'http:' &&
    (redirHost === 'localhost' || redirHost === '127.0.0.1' || redirHost === '[::1]');
  if (parsedRedirect.protocol !== 'https:' && !isLoopbackHttp) {
    return { ok: false, error: 'Invalid redirect URI: only HTTPS or loopback HTTP redirects are permitted.' };
  }
  if (parsedRedirect.username || parsedRedirect.password) {
    return { ok: false, error: 'Invalid redirect URI: credentials are not permitted.' };
  }
  const redirCheck = { ok: true as const, normalizedUrl: parsedRedirect.toString().replace(/\/+$/, '') };
  const url = new URL(entry.defaultAuthorizeEndpoint);
  url.searchParams.set('response_type', 'code');
  url.searchParams.set('client_id', clientId);
  url.searchParams.set('redirect_uri', redirCheck.normalizedUrl);
  url.searchParams.set('scope', entry.defaultOAuthScope);
  url.searchParams.set('code_challenge', params.codeChallenge);
  url.searchParams.set('code_challenge_method', 'S256');
  url.searchParams.set('state', params.state);
  if (params.providerId === 'google-drive') {
    url.searchParams.set('access_type', 'offline');
    url.searchParams.set('prompt', 'consent');
  }
  return { ok: true, url: url.toString(), scope: entry.defaultOAuthScope };
}
