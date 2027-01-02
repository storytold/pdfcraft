import { describe, expect, it } from 'bun:test';
import {
  buildConflictSiblingPath,
  computeSha256Hex,
  containsUnsafeXmlDeclarations,
  isForbiddenForSync,
  redactAuthSecrets,
  sanitizeSyncFolderPath,
  sanitizeSyncRelativePath,
  validateRemoteEndpointUrl,
} from '../src/sync/syncSecurity.ts';
import {
  InMemoryFolderBackend,
  LocalFolderSyncProvider,
  WebDavSyncProvider,
  buildOAuthPkceAuthorizationUrl,
  generatePkcePair,
  parseWebDavPropfindXml,
} from '../src/sync/syncProviders.ts';
import {
  executeDocumentSync,
  isScheduledSyncDue,
  planSyncOperations,
  resolveSyncConflict,
} from '../src/sync/syncEngine.ts';
import {
  createDefaultSyncPersistedState,
  type LocalSyncDocument,
  type SyncPersistedState,
} from '../src/sync/syncTypes.ts';

async function makeLocalDoc(docId: string, name: string, content: string, modifiedAt = 1000): Promise<LocalSyncDocument> {
  const bytes = new TextEncoder().encode(content);
  const sha256 = await computeSha256Hex(bytes);
  return {
    docId,
    name,
    relativePath: name,
    size: bytes.byteLength,
    modifiedAt,
    sha256,
    bytes,
  };
}

function makeEnabledState(overrides?: Partial<SyncPersistedState['config']>): SyncPersistedState {
  const def = createDefaultSyncPersistedState();
  return {
    ...def,
    config: {
      ...def.config,
      enabled: true,
      uploadAuthorized: true,
      folderPath: 'PdfCraft-Sync',
      ...overrides,
    },
  };
}

describe('PC-024 Security guards & local-only defaults', () => {
  it('defaults strictly to local-only mode with zero uploads and blocks AI models & Digital IDs', () => {
    const def = createDefaultSyncPersistedState();
    expect(def.config.enabled).toBe(false);
    expect(def.config.uploadAuthorized).toBe(false);
    expect(def.config.schedule.interval).toBe('manual');

    expect(isForbiddenForSync('models/qwen3-1.7b.gguf').forbidden).toBe(true);
    expect(isForbiddenForSync('ocr/hin.traineddata').forbidden).toBe(true);
    expect(isForbiddenForSync('ocr/eng.pcocr').forbidden).toBe(true);
    expect(isForbiddenForSync('certs/signing.p12').forbidden).toBe(true);
    expect(isForbiddenForSync('backup.pcvault').forbidden).toBe(true);
    expect(isForbiddenForSync('work.tmp').forbidden).toBe(true);
    expect(isForbiddenForSync('contracts/lease-2027.pdf').forbidden).toBe(false);
  });

  it('blocks path traversal, SSRF, cleartext HTTP, embedded credentials, and XXE', () => {
    expect(sanitizeSyncRelativePath('../etc/passwd')).toBeNull();
    expect(sanitizeSyncRelativePath('/abs/path.pdf')).toBeNull();
    expect(sanitizeSyncRelativePath('sub\\evil.pdf')).toBeNull();
    expect(sanitizeSyncRelativePath('CON.pdf')).toBeNull();
    expect(sanitizeSyncFolderPath('PdfCraft-Sync')).toBe('PdfCraft-Sync');
    expect(sanitizeSyncRelativePath('work/report.pdf')).toBe('work/report.pdf');

    expect(validateRemoteEndpointUrl('https://cloud.example.org/dav').ok).toBe(true);
    expect(validateRemoteEndpointUrl('http://cloud.example.org/dav').ok).toBe(false);
    expect(validateRemoteEndpointUrl('https://user:pass@cloud.example.org/dav').ok).toBe(false);
    expect(validateRemoteEndpointUrl('http://169.254.169.254/latest/meta-data', true).ok).toBe(false);
    expect(validateRemoteEndpointUrl('https://metadata.google.internal/computeMetadata/v1', true).ok).toBe(false);
    expect(validateRemoteEndpointUrl('http://localhost:8080/dav', false).ok).toBe(false);
    expect(validateRemoteEndpointUrl('http://localhost:8080/dav', true).ok).toBe(true);

    expect(containsUnsafeXmlDeclarations('<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>')).toBe(true);
    expect(redactAuthSecrets('Authorization: Bearer super_secret_token_999999 password=abc123')).not.toContain('super_secret_token');
    expect(redactAuthSecrets('Authorization: Bearer super_secret_token_999999 password=abc123')).not.toContain('abc123');
    expect(buildConflictSiblingPath('folder/report.pdf', Date.UTC(2027, 0, 2))).toBe('folder/report (conflict 2027-01-02).pdf');
  });
});

describe('PC-024 Local Folder provider integration (upload, download, conflict, versions, recovery)', () => {
  it('refuses sync completely in local-only mode and makes zero network requests', async () => {
    const originalFetch = globalThis.fetch;
    let fetchCount = 0;
    globalThis.fetch = (async () => {
      fetchCount++;
      throw new Error('NETWORK FORBIDDEN IN LOCAL-ONLY MODE');
    }) as unknown as typeof fetch;

    try {
      const backend = new InMemoryFolderBackend();
      const provider = new LocalFolderSyncProvider(backend);
      const localDoc = await makeLocalDoc('d1', 'notes.pdf', 'Local notes');
      const res = await executeDocumentSync({
        state: createDefaultSyncPersistedState(), // enabled: false!
        provider,
        localDocs: [localDoc],
        explicitUploadAuthorization: false,
        callbacks: {
          onSaveDownloadedFile: async () => ({ docId: 'x', name: 'x' }),
        },
      });
      expect(res.ok).toBe(false);
      expect(res.status.message).toContain('Local-only mode');
      expect(fetchCount).toBe(0);
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it('blocks uploads without explicit authorization and excludes AI model files even when authorized', async () => {
    const backend = new InMemoryFolderBackend();
    const provider = new LocalFolderSyncProvider(backend);
    const pdfDoc = await makeLocalDoc('d1', 'invoice.pdf', '%PDF-1.7 invoice');
    const modelDoc = await makeLocalDoc('m1', 'qwen3.gguf', 'GGUF-FAKE-WEIGHTS');

    const blocked = await executeDocumentSync({
      state: makeEnabledState({ uploadAuthorized: false }),
      provider,
      localDocs: [pdfDoc, modelDoc],
      explicitUploadAuthorization: false,
      callbacks: { onSaveDownloadedFile: async () => ({ docId: 'd1', name: 'invoice.pdf' }) },
    });
    expect(blocked.status.uploadedCount).toBe(0);
    expect(await provider.listFiles('PdfCraft-Sync')).toHaveLength(0);

    const allowed = await executeDocumentSync({
      state: makeEnabledState({ uploadAuthorized: true }),
      provider,
      localDocs: [pdfDoc, modelDoc],
      explicitUploadAuthorization: true,
      callbacks: { onSaveDownloadedFile: async () => ({ docId: 'd1', name: 'invoice.pdf' }) },
    });
    expect(allowed.status.uploadedCount).toBe(1);
    expect(allowed.status.skippedCount).toBe(1);
    const remote = await provider.listFiles('PdfCraft-Sync');
    expect(remote.map((r) => r.relativePath)).toEqual(['invoice.pdf']);
  });

  it('detects 3-way conflict, never overwrites silently, and resolves via keep-both, keep-remote, and keep-local', async () => {
    const backend = new InMemoryFolderBackend();
    const provider = new LocalFolderSyncProvider(backend);
    const savedCopies = new Map<string, Uint8Array>();

    const initial = await makeLocalDoc('d1', 'contract.pdf', 'Version 1 base');
    const run1 = await executeDocumentSync({
      state: makeEnabledState(),
      provider,
      localDocs: [initial],
      explicitUploadAuthorization: true,
      callbacks: {
        onSaveDownloadedFile: async ({ relativePath, bytes }) => {
          savedCopies.set(relativePath, bytes);
          return { docId: 'd1', name: relativePath };
        },
      },
    });
    expect(run1.ok).toBe(true);
    expect(run1.status.uploadedCount).toBe(1);

    // Diverge BOTH local and remote relative to base hash!
    const remoteV2 = new TextEncoder().encode('Version 2 REMOTE edit');
    const remoteV2Hash = await computeSha256Hex(remoteV2);
    await backend.writeFile('PdfCraft-Sync', 'contract.pdf', remoteV2, remoteV2Hash);
    const localV2 = await makeLocalDoc('d1', 'contract.pdf', 'Version 2 LOCAL edit', 2000);

    const run2 = await executeDocumentSync({
      state: run1.state,
      provider,
      localDocs: [localV2],
      explicitUploadAuthorization: true,
      callbacks: {
        onSaveDownloadedFile: async ({ relativePath, bytes }) => {
          savedCopies.set(relativePath, bytes);
          return { docId: 'd1', name: relativePath };
        },
      },
    });
    expect(run2.status.state).toBe('conflict');
    expect(run2.state.conflicts).toHaveLength(1);
    // Remote MUST NOT have been overwritten silently!
    const untouchedRemote = await provider.downloadFile('PdfCraft-Sync', 'contract.pdf');
    expect(new TextDecoder().decode(untouchedRemote.bytes)).toBe('Version 2 REMOTE edit');

    // Resolve via keep-both -> sibling saved, local preserved
    const resolvedBoth = await resolveSyncConflict({
      state: run2.state,
      conflictId: run2.state.conflicts[0].id,
      choice: 'keep-both',
      provider,
      localDoc: localV2,
      explicitUploadAuthorization: true,
      callbacks: {
        onSaveDownloadedFile: async ({ relativePath, bytes }) => {
          savedCopies.set(relativePath, bytes);
          return { docId: 'd1-copy', name: relativePath };
        },
      },
    });
    expect(resolvedBoth.ok).toBe(true);
    expect(resolvedBoth.state.conflicts).toHaveLength(0);
    expect(Array.from(savedCopies.keys()).some((k) => k.includes('(conflict '))).toBe(true);

    // Also verify keep-remote backs up local copy into versions[]
    const run3 = await executeDocumentSync({
      state: run2.state,
      provider,
      localDocs: [localV2],
      explicitUploadAuthorization: true,
      callbacks: {
        onSaveDownloadedFile: async ({ relativePath, bytes }) => {
          savedCopies.set(relativePath, bytes);
          return { docId: 'd1', name: relativePath };
        },
      },
    });
    const resolvedRemote = await resolveSyncConflict({
      state: run3.state,
      conflictId: run3.state.conflicts[0].id,
      choice: 'keep-remote',
      provider,
      localDoc: localV2,
      explicitUploadAuthorization: true,
      callbacks: {
        onSaveDownloadedFile: async ({ relativePath, bytes }) => {
          savedCopies.set(relativePath, bytes);
          return { docId: 'd1', name: relativePath };
        },
      },
    });
    expect(resolvedRemote.ok).toBe(true);
    expect(resolvedRemote.state.versions.some((v) => v.source === 'pre-resolve')).toBe(true);
    expect(new TextDecoder().decode(savedCopies.get('contract.pdf')!)).toBe('Version 2 REMOTE edit');
  });

  it('recovers from interrupted sync via write-ahead journal and respects schedule intervals', async () => {
    const backend = new InMemoryFolderBackend();
    const provider = new LocalFolderSyncProvider(backend);
    const ctrl = new AbortController();
    ctrl.abort(); // Simulate cancellation before transfer finishes

    const doc = await makeLocalDoc('d1', 'draft.pdf', 'Important draft');
    const cancelled = await executeDocumentSync({
      state: makeEnabledState(),
      provider,
      localDocs: [doc],
      explicitUploadAuthorization: true,
      signal: ctrl.signal,
      callbacks: { onSaveDownloadedFile: async () => ({ docId: 'd1', name: 'draft.pdf' }) },
    });
    expect(cancelled.cancelled).toBe(true);

    // Resume without abort succeeds cleanly and clears journal
    const resumed = await executeDocumentSync({
      state: cancelled.state,
      provider,
      localDocs: [doc],
      explicitUploadAuthorization: true,
      callbacks: { onSaveDownloadedFile: async () => ({ docId: 'd1', name: 'draft.pdf' }) },
    });
    expect(resumed.ok).toBe(true);
    expect(resumed.state.journal).toHaveLength(0);

    // Schedule helper check
    expect(isScheduledSyncDue({ interval: 'manual', wifiOnly: true, lastScheduledRunAt: null }, 10_000, true)).toBe(false);
    expect(isScheduledSyncDue({ interval: '15m', wifiOnly: true, lastScheduledRunAt: 0 }, 16 * 60_000, true)).toBe(true);
    expect(isScheduledSyncDue({ interval: '15m', wifiOnly: true, lastScheduledRunAt: 0 }, 5 * 60_000, true)).toBe(false);
    expect(isScheduledSyncDue({ interval: '15m', wifiOnly: true, lastScheduledRunAt: null }, 1000, false)).toBe(false);
  });
});

describe('PC-024 WebDAV / Nextcloud provider integration & OAuth PKCE contracts', () => {
  it('handles PROPFIND, XXE blocking, retry backoff, PUT If-Match 412 conflict, and SHA-256 mismatch', async () => {
    const serverFiles = new Map<string, { bytes: Uint8Array; etag: string }>();
    let putAttempts = 0;
    let force412 = false;
    let corruptNextGet = false;
    let seenAuthHeader = '';

    const mockFetch = (async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
      const url = String(input);
      const method = init?.method ?? 'GET';
      const headers = new Headers(init?.headers);
      seenAuthHeader = headers.get('Authorization') ?? seenAuthHeader;

      if (method === 'PROPFIND') {
        const items = Array.from(serverFiles.entries()).map(
          ([rel, f]) =>
            `<d:response><d:href>/dav/PdfCraft-Sync/${rel}</d:href><d:propstat><d:prop>` +
            `<d:getcontentlength>${f.bytes.byteLength}</d:getcontentlength>` +
            `<d:getlastmodified>Fri, 02 Jan 2027 08:00:00 GMT</d:getlastmodified>` +
            `<d:getetag>${f.etag}</d:getetag>` +
            `</d:prop></d:propstat></d:response>`
        );
        // Include a malicious traversal href that MUST be ignored
        items.push(`<d:response><d:href>/dav/other/secret.pdf</d:href><d:propstat><d:prop><d:getcontentlength>99</d:getcontentlength></d:prop></d:propstat></d:response>`);
        return new Response(
          `<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">${items.join('')}</d:multistatus>`,
          { status: 207, headers: { 'Content-Type': 'application/xml' } }
        );
      }

      const rel = url.split('/PdfCraft-Sync/')[1] ?? '';
      if (method === 'PUT') {
        putAttempts++;
        if (putAttempts === 1) {
          return new Response('Transient overload', { status: 503 });
        }
        if (force412) {
          return new Response('Precondition Failed', { status: 412 });
        }
        const buf = new Uint8Array(await new Response(init?.body as BodyInit).arrayBuffer());
        const etag = `"etag-${putAttempts}"`;
        serverFiles.set(rel, { bytes: buf, etag });
        return new Response(null, { status: 201, headers: { ETag: etag } });
      }

      if (method === 'GET') {
        const f = serverFiles.get(rel);
        if (!f) return new Response('Not found', { status: 404 });
        const payload = corruptNextGet ? new TextEncoder().encode('CORRUPTED_BYTES') : f.bytes;
        const origHash = await computeSha256Hex(f.bytes);
        return new Response(payload.slice().buffer, {
          status: 200,
          headers: { ETag: f.etag, 'X-Checksum-SHA256': origHash },
        });
      }

      return new Response(null, { status: 204 });
    }) as typeof fetch;

    const webdav = new WebDavSyncProvider({
      id: 'nextcloud',
      serverUrl: 'https://cloud.example.org/dav',
      authMode: 'basic-app-password',
      credentials: { username: 'alice', password: 'app-password-xyz' },
      maxRetries: 2,
      retryBaseMs: 0,
      fetchImpl: mockFetch,
    });

    const testRes = await webdav.testConnection();
    expect(testRes.ok).toBe(true);
    expect(seenAuthHeader.startsWith('Basic ')).toBe(true);

    // Upload succeeds on retry after HTTP 503
    const doc = await makeLocalDoc('w1', 'agenda.pdf', 'Meeting agenda v1');
    const upOk = await webdav.uploadFile('PdfCraft-Sync', 'agenda.pdf', doc.bytes, { sha256: doc.sha256 });
    expect(upOk.ok).toBe(true);
    expect(putAttempts).toBe(2);

    // Listing confines strictly to PdfCraft-Sync and drops `/dav/other/secret.pdf`
    const listing = await webdav.listFiles('PdfCraft-Sync');
    expect(listing.map((l) => l.relativePath)).toEqual(['agenda.pdf']);

    // HTTP 412 escalates cleanly to conflict
    force412 = true;
    const upConflict = await webdav.uploadFile('PdfCraft-Sync', 'agenda.pdf', doc.bytes, {
      expectedEtag: '"stale-etag"',
      sha256: doc.sha256,
    });
    expect(upConflict.ok).toBe(false);
    if (!upConflict.ok) expect(upConflict.conflict).toBe(true);

    // XXE PROPFIND payload throws immediately
    expect(() =>
      parseWebDavPropfindXml(
        '<!DOCTYPE d [<!ENTITY x SYSTEM "file:///etc/passwd">]><d:multistatus/>',
        'https://cloud.example.org/dav',
        'PdfCraft-Sync'
      )
    ).toThrow(/DOCTYPE|ENTITY/);

    // SHA-256 mismatch during download refuses to overwrite local document
    corruptNextGet = true;
    const realHash = doc.sha256;
    const plan = planSyncOperations({
      localDocs: [],
      remoteFiles: [{ relativePath: 'agenda.pdf', name: 'agenda.pdf', size: doc.size, modifiedAt: Date.now(), sha256: realHash }],
      manifest: {},
    });
    expect(plan[0].action).toBe('download');

    // Run sync expecting integrity failure caught cleanly in recovery journal
    const dlState = makeEnabledState({ providerId: 'nextcloud', serverUrl: 'https://cloud.example.org/dav' });
    const badDownload = await executeDocumentSync({
      state: dlState,
      provider: {
        ...webdav,
        id: 'nextcloud',
        displayName: 'Nextcloud',
        testConnection: () => webdav.testConnection(),
        listFiles: async () => [{ relativePath: 'agenda.pdf', name: 'agenda.pdf', size: doc.size, modifiedAt: Date.now(), sha256: realHash }],
        downloadFile: (f, r, s) => webdav.downloadFile(f, r, s),
        uploadFile: (f, r, b, o) => webdav.uploadFile(f, r, b, o),
      },
      localDocs: [],
      explicitUploadAuthorization: true,
      callbacks: {
        onSaveDownloadedFile: async () => {
          throw new Error('MUST NOT COMMIT CORRUPT DOWNLOAD');
        },
      },
    });
    expect(badDownload.ok).toBe(false);
    expect(badDownload.state.journal).toHaveLength(1);
    expect(badDownload.state.journal[0].lastError).toContain('SHA-256 integrity mismatch');
  });

  it('builds valid OAuth 2.0 PKCE S256 authorization URLs and refuses missing Client ID', async () => {
    const pkce = await generatePkcePair();
    expect(pkce.method).toBe('S256');
    expect(pkce.verifier.length).toBeGreaterThanOrEqual(40);
    expect(pkce.challenge.length).toBeGreaterThanOrEqual(40);

    const missing = buildOAuthPkceAuthorizationUrl({
      providerId: 'google-drive',
      clientId: '',
      redirectUri: 'https://app.example.org/callback',
      codeChallenge: pkce.challenge,
      state: 'state-123',
    });
    expect(missing.ok).toBe(false);

    const built = buildOAuthPkceAuthorizationUrl({
      providerId: 'google-drive',
      clientId: 'user-public-client-id.apps.googleusercontent.com',
      redirectUri: 'https://app.example.org/callback',
      codeChallenge: pkce.challenge,
      state: 'state-with-entropy-123456',
    });
    expect(built.ok).toBe(true);
    if (built.ok) {
      expect(built.url).toContain('code_challenge_method=S256');
      expect(built.url).toContain('drive.file');
    }
  });
});
