import { describe, expect, test } from 'bun:test';
import {
  buildRestorePreview,
  createBackupArchive,
  executeSelectiveRestore,
  inspectBackupArchive,
  isBlockedFromBackup,
  isValidModelStorageKey,
  sanitizeJsonObject,
  validateBackupEntryPath,
} from '../src/backup/backupCodec.ts';
import {
  createDefaultBackupScope,
  BACKUP_MAGIC,
  type BackupDestinationRecord,
  type BackupEnvelopeHeader,
  type BackupJournalEntry,
} from '../src/backup/backupTypes.ts';
import { encodeUtf8, decodeUtf8, readOpcZip, writeOpcZip, bytesToBase64, base64ToBytes } from '../src/docx/opcZip.ts';
import { computeSha256Hex } from '../src/sync/syncSecurity.ts';
import { DEFAULT_PREFS } from '../src/lib/storage.ts';
import type { AIInstalledModelRecord } from '../src/ai/aiModelTypes.ts';
import type { StoredDocMeta } from '../src/types.ts';

function makeFakePdf(text: string): Uint8Array {
  return encodeUtf8(`%PDF-1.4\n1 0 obj<<>>endobj\nstream\n(${text}) Tj\nendstream\n%%EOF\n`);
}

function makeDocMeta(id: string, name: string, bytes: Uint8Array): StoredDocMeta {
  return {
    id,
    name,
    size: bytes.byteLength,
    pageCount: 1,
    updatedAt: 1700000000000,
    openedAt: 1700000000000,
    starred: true,
    folder: 'Work',
    tags: ['backup-test'],
    format: 'pdf',
  };
}

function makeModelRecord(id: string, sha256: string, sizeBytes: number): AIInstalledModelRecord {
  return {
    id,
    displayName: 'Qwen Test 0.5B',
    fileName: `${id}.gguf`,
    storageKey: `models/llm/${sha256}/model.gguf`,
    sha256,
    fileSizeBytes: sizeBytes,
    architecture: 'qwen2',
    quantization: 'Q4_K_M',
    contextLength: 4096,
    source: 'manual-import',
    installedAt: 1700000000000,
    isActive: true,
    healthStatus: 'healthy',
    compatibilityStatus: 'compatible',
    estimatedRamMb: 900,
    category: 'llm',
    storedBytesLocally: true,
  } as AIInstalledModelRecord;
}

const GRANTED_DEST: BackupDestinationRecord = {
  id: 'saf-backups',
  label: 'USB-Backups',
  kind: 'saf_tree',
  permissionState: 'granted',
  lastVerifiedAt: Date.now(),
};

describe('PC-025 Encrypted Backup, Integrity & Selective Restore', () => {
  test('round-trips encrypted backup with documents, metadata, annotations, settings, model metadata & explicit model files', async () => {
    const origFetch = globalThis.fetch;
    let fetchCalls = 0;
    globalThis.fetch = (async () => {
      fetchCalls++;
      throw new Error('Network forbidden during backup/restore!');
    }) as unknown as typeof fetch;

    try {
      const pdfA = makeFakePdf('Confidential Contract');
      const pdfB = makeFakePdf('Receipt 2027');
      const modelBytes = new Uint8Array([0x47, 0x47, 0x55, 0x46, 3, 0, 0, 0, 1, 2, 3, 4]);
      const modelSha = await computeSha256Hex(modelBytes);
      const modelRec = makeModelRecord('qwen-test', modelSha, modelBytes.byteLength);

      const created = await createBackupArchive({
        label: 'Full Encrypted Backup',
        destination: GRANTED_DEST,
        scopes: {
          includeDocuments: true,
          includeDocumentMetadata: true,
          includeSettings: true,
          includeModelMetadata: true,
          includeModelFiles: true, // Explicit opt-in
        },
        encrypted: true,
        password: 'CorrectHorseBattery!1',
        iterations: 15_000, // Fast test iteration count (still within valid bounds)
        documents: [
          {
            meta: makeDocMeta('doc-a', 'contract.pdf', pdfA),
            bytes: pdfA,
            annotations: {
              inks: [],
              markups: [],
              comments: [{ id: 'c1', page: 0, x: 0.2, y: 0.3, text: 'Reviewed', author: 'Tester', createdAt: 1, color: '#fff', replies: [] }],
              texts: [],
              fillSigns: [],
            },
          },
          { meta: makeDocMeta('doc-b', 'receipt.pdf', pdfB), bytes: pdfB },
        ],
        preferences: { ...DEFAULT_PREFS, author: 'BackupTester' },
        history: [{ id: 'h1', docId: 'doc-a', docName: 'contract.pdf', action: 'imported', timestamp: 1 }],
        searchIndex: {},
        models: [{ record: modelRec, bytes: modelBytes }],
      });

      expect(created.versionRecord.versionNumber).toBe(1);
      expect(created.versionRecord.encrypted).toBe(true);
      expect(created.versionRecord.documentCount).toBe(2);
      expect(created.versionRecord.modelMetadataCount).toBe(1);
      expect(created.versionRecord.modelFileCount).toBe(1);

      // Opening without password must request password without exposing payload
      const noPw = await inspectBackupArchive(created.backupBytes);
      expect(noPw.ok).toBe(false);
      expect(noPw.needsPassword).toBe(true);
      expect(noPw.manifest).toBeUndefined();

      // Wrong password must fail
      const badPw = await inspectBackupArchive(created.backupBytes, { password: 'WrongPassword123!' });
      expect(badPw.ok).toBe(false);
      expect(badPw.needsPassword).toBe(true);

      // Correct password decrypts & verifies integrity
      const okInspect = await inspectBackupArchive(created.backupBytes, { password: 'CorrectHorseBattery!1' });
      expect(okInspect.ok).toBe(true);
      expect(okInspect.integrityStatus).toBe('verified');
      expect(okInspect.corruptedEntries).toEqual([]);

      // Restore preview defaults model files OFF (explicit opt-in even on restore)
      const preview = buildRestorePreview(okInspect, [], [], false);
      const modelFileItem = preview.items.find((i) => i.kind === 'model-file');
      expect(modelFileItem?.selectedByDefault).toBe(false);

      const savedDocs: Array<{ fileName: string; bytes: Uint8Array; hasAnnot: boolean }> = [];
      let savedAuthor = '';
      let savedModelMeta = 0;
      let savedModelWeights = 0;

      const restoreRes = await executeSelectiveRestore({
        inspection: okInspect,
        plan: [
          { key: 'doc:doc-a', conflictAction: 'keep-both' },
          { key: 'settings:prefs', conflictAction: 'replace' },
          { key: 'model-meta:qwen-test', conflictAction: 'keep-both' },
          { key: 'model-file:qwen-test', conflictAction: 'keep-both' },
        ],
        explicitOverwriteConfirmed: true,
        callbacks: {
          getExistingDocs: () => [],
          getExistingModels: () => [],
          saveDocument: async ({ fileName, bytes, annotations }) => {
            savedDocs.push({ fileName, bytes, hasAnnot: Boolean(annotations?.comments?.length) });
            return { docId: `new-${savedDocs.length}`, name: fileName };
          },
          savePreferences: async (p) => {
            savedAuthor = p.author;
          },
          saveModelMetadata: async () => {
            savedModelMeta++;
          },
          saveModelFile: async () => {
            savedModelWeights++;
          },
        },
      });

      expect(restoreRes.ok).toBe(true);
      expect(restoreRes.restoredDocuments).toBe(1); // Selective: only doc-a restored!
      expect(savedDocs[0]?.fileName).toBe('contract.pdf');
      expect(savedDocs[0]?.hasAnnot).toBe(true);
      expect(savedAuthor).toBe('BackupTester');
      expect(savedModelMeta).toBe(1);
      expect(savedModelWeights).toBe(1);
      expect(fetchCalls).toBe(0);
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  test('detects header AAD tampering and ciphertext bit-flips cleanly', async () => {
    const pdf = makeFakePdf('Tamper Test');
    const created = await createBackupArchive({
      label: 'Tamper Check',
      destination: GRANTED_DEST,
      scopes: createDefaultBackupScope(),
      encrypted: true,
      password: 'StrongPassword!9',
      iterations: 15_000,
      documents: [{ meta: makeDocMeta('d1', 'doc.pdf', pdf), bytes: pdf }],
    });

    const headerJson = JSON.parse(decodeUtf8(created.backupBytes.subarray(BACKUP_MAGIC.length))) as BackupEnvelopeHeader;

    // 1. Tamper versionNumber in header (AAD mismatch)
    const tamperedHeader = { ...headerJson, versionNumber: 99 };
    const tamperedAadBytes = encodeUtf8(BACKUP_MAGIC + JSON.stringify(tamperedHeader));
    const aadCheck = await inspectBackupArchive(tamperedAadBytes, { password: 'StrongPassword!9' });
    expect(aadCheck.ok).toBe(false);
    expect(aadCheck.integrityStatus).toBe('corrupted');

    // 2. Flip a byte inside encrypted payload (GCM tag rejection)
    const payload = base64ToBytes(headerJson.payloadBase64);
    payload[0] = payload[0]! ^ 0xff;
    const flippedHeader = { ...headerJson, payloadBase64: bytesToBase64(payload) };
    const flippedBytes = encodeUtf8(BACKUP_MAGIC + JSON.stringify(flippedHeader));
    const flipCheck = await inspectBackupArchive(flippedBytes, { password: 'StrongPassword!9' });
    expect(flipCheck.ok).toBe(false);
    expect(flipCheck.integrityStatus).toBe('corrupted');

    // 3. Invalid KDF iteration downgrade
    const lowIter = { ...headerJson, iterations: 100 };
    const lowIterCheck = await inspectBackupArchive(encodeUtf8(BACKUP_MAGIC + JSON.stringify(lowIter)), {
      password: 'StrongPassword!9',
    });
    expect(lowIterCheck.ok).toBe(false);
  });

  test('detects single-entry corruption and supports partial restore of healthy entries', async () => {
    const goodPdf = makeFakePdf('Healthy Document');
    const badPdf = makeFakePdf('Will Be Corrupted');
    const created = await createBackupArchive({
      label: 'Partial Corruption',
      destination: GRANTED_DEST,
      scopes: { ...createDefaultBackupScope(), includeSettings: false, includeDocumentMetadata: false },
      encrypted: false,
      documents: [
        { meta: makeDocMeta('good', 'good.pdf', goodPdf), bytes: goodPdf },
        { meta: makeDocMeta('bad', 'bad.pdf', badPdf), bytes: badPdf },
      ],
    });

    // Mutate only bad.pdf inside the unencrypted ZIP payload
    const header = JSON.parse(decodeUtf8(created.backupBytes.subarray(BACKUP_MAGIC.length))) as BackupEnvelopeHeader;
    const unzipped = await readOpcZip(base64ToBytes(header.payloadBase64));
    const entries = new Map(unzipped.entries);
    entries.set('documents/bad/bad.pdf', makeFakePdf('CORRUPTED BYTES'));
    const rezipped = await writeOpcZip(entries);
    const mutatedHeader: BackupEnvelopeHeader = {
      ...header,
      payloadBase64: bytesToBase64(rezipped),
      // Keep original archiveSha256Hex so outer warning also triggers
    };
    const mutatedBytes = encodeUtf8(BACKUP_MAGIC + JSON.stringify(mutatedHeader));

    const inspected = await inspectBackupArchive(mutatedBytes);
    expect(inspected.ok).toBe(true);
    expect(inspected.integrityStatus).toBe('partial');
    expect(inspected.corruptedEntries).toContain('documents/bad/bad.pdf');

    const preview = buildRestorePreview(inspected, [], [], false);
    const badItem = preview.items.find((i) => i.id === 'bad');
    const goodItem = preview.items.find((i) => i.id === 'good');
    expect(badItem?.corrupted).toBe(true);
    expect(badItem?.selectedByDefault).toBe(false);
    expect(goodItem?.corrupted).toBe(false);
    expect(goodItem?.selectedByDefault).toBe(true);

    // Attempting to restore both must restore good.pdf and block corrupted bad.pdf
    const saved: string[] = [];
    const res = await executeSelectiveRestore({
      inspection: inspected,
      plan: [
        { key: 'doc:good', conflictAction: 'keep-both' },
        { key: 'doc:bad', conflictAction: 'keep-both' },
      ],
      explicitOverwriteConfirmed: false,
      callbacks: {
        getExistingDocs: () => [],
        getExistingModels: () => [],
        saveDocument: async ({ fileName }) => {
          saved.push(fileName);
          return { docId: `r-${saved.length}`, name: fileName };
        },
      },
    });
    expect(saved).toEqual(['good.pdf']);
    expect(res.failedItems.length).toBe(1);
    expect(res.failedItems[0]?.key).toBe('doc:bad');
  });

  test('never silently overwrites conflicting documents during restore', async () => {
    const originalPdf = makeFakePdf('Original Current Copy');
    const backupPdf = makeFakePdf('Backup Version Copy');
    const existingDoc = makeDocMeta('doc-1', 'budget.pdf', originalPdf);

    const created = await createBackupArchive({
      label: 'Conflict Test',
      destination: GRANTED_DEST,
      scopes: { ...createDefaultBackupScope(), includeSettings: false, includeDocumentMetadata: false },
      encrypted: false,
      documents: [{ meta: makeDocMeta('doc-1', 'budget.pdf', backupPdf), bytes: backupPdf }],
    });

    const inspected = await inspectBackupArchive(created.backupBytes);
    const preview = buildRestorePreview(inspected, [existingDoc], [], false);
    expect(preview.items[0]?.hasConflict).toBe(true);
    expect(preview.items[0]?.defaultConflictAction).toBe('keep-both');

    // 1. keep-both preserves original and creates dated restored copy
    const store = new Map<string, { name: string; bytes: Uint8Array }>([
      ['doc-1', { name: 'budget.pdf', bytes: originalPdf }],
    ]);
    await executeSelectiveRestore({
      inspection: inspected,
      plan: [{ key: 'doc:doc-1', conflictAction: 'keep-both' }],
      explicitOverwriteConfirmed: false,
      callbacks: {
        getExistingDocs: () => [existingDoc],
        getExistingModels: () => [],
        saveDocument: async ({ fileName, bytes, existingDocId }) => {
          const id = existingDocId ?? 'doc-copy-1';
          store.set(id, { name: fileName, bytes });
          return { docId: id, name: fileName };
        },
      },
    });
    expect(decodeUtf8(store.get('doc-1')!.bytes)).toContain('Original Current Copy');
    expect(store.size).toBe(2);
    expect(store.get('doc-copy-1')!.name).toMatch(/^budget \(restored \d{4}-\d{2}-\d{2}\)\.pdf$/);

    // 2. replace without explicit confirmation MUST be rejected
    const refused = await executeSelectiveRestore({
      inspection: inspected,
      plan: [{ key: 'doc:doc-1', conflictAction: 'replace' }],
      explicitOverwriteConfirmed: false,
      callbacks: {
        getExistingDocs: () => [existingDoc],
        getExistingModels: () => [],
        saveDocument: async () => {
          throw new Error('Should not be called!');
        },
      },
    });
    expect(refused.ok).toBe(false);
    expect(refused.failedItems[0]?.reason).toContain('explicit confirmation');

    // 3. replace WITH explicit confirmation succeeds
    const allowed = await executeSelectiveRestore({
      inspection: inspected,
      plan: [{ key: 'doc:doc-1', conflictAction: 'replace' }],
      explicitOverwriteConfirmed: true,
      callbacks: {
        getExistingDocs: () => [existingDoc],
        getExistingModels: () => [],
        saveDocument: async ({ fileName, bytes, existingDocId }) => {
          store.set(existingDocId!, { name: fileName, bytes });
          return { docId: existingDocId!, name: fileName };
        },
      },
    });
    expect(allowed.ok).toBe(true);
    expect(decodeUtf8(store.get('doc-1')!.bytes)).toContain('Backup Version Copy');
  });

  test('enforces SAF destination permissions, secret/exec blocklist, traversal guard, versioning & interrupted recovery', async () => {
    const pdf1 = makeFakePdf('Page 1');
    const pdf2 = makeFakePdf('Page 2');

    // 1. Revoked destination permission blocks backup cleanly
    await expect(
      createBackupArchive({
        label: 'Blocked',
        destination: { ...GRANTED_DEST, permissionState: 'revoked' },
        scopes: createDefaultBackupScope(),
        encrypted: false,
        documents: [{ meta: makeDocMeta('d1', 'a.pdf', pdf1), bytes: pdf1 }],
      })
    ).rejects.toThrow(/revoked/i);

    // 2. Secret keys & executables blocked; path traversal rejected
    expect(isBlockedFromBackup('signing.p12').blocked).toBe(true);
    expect(isBlockedFromBackup('id.pcvault').blocked).toBe(true);
    expect(isBlockedFromBackup('malware.apk').blocked).toBe(true);
    expect(() => validateBackupEntryPath('../escape.pdf')).toThrow();
    expect(() => validateBackupEntryPath('C:\\Windows\\bad.pdf')).toThrow();

    // 3. Interrupted operation writes recoverable journal entry & preserves untouched data
    const ctrl = new AbortController();
    const journalSnapshots: BackupJournalEntry[] = [];
    await expect(
      createBackupArchive({
        label: 'Interrupted Backup',
        destination: GRANTED_DEST,
        scopes: createDefaultBackupScope(),
        encrypted: false,
        signal: ctrl.signal,
        documents: [
          { meta: makeDocMeta('d1', 'first.pdf', pdf1), bytes: pdf1 },
          { meta: makeDocMeta('d2', 'second.pdf', pdf2), bytes: pdf2 },
        ],
        onJournalCheckpoint: (j) => {
          journalSnapshots.push(j);
          if (j.completedSteps.length === 1) ctrl.abort();
        },
      })
    ).rejects.toThrow(/cancelled/i);
    const last = journalSnapshots[journalSnapshots.length - 1]!;
    expect(last.status).toBe('cancelled');
    expect(last.resumable).toBe(true);

    // 4. Version chaining increments versionNumber & sets parentBackupId
    const v1 = await createBackupArchive({
      label: 'Weekly',
      destination: GRANTED_DEST,
      scopes: createDefaultBackupScope(),
      encrypted: false,
      documents: [{ meta: makeDocMeta('d1', 'first.pdf', pdf1), bytes: pdf1 }],
    });
    const v2 = await createBackupArchive({
      label: 'Weekly',
      destination: GRANTED_DEST,
      scopes: createDefaultBackupScope(),
      encrypted: false,
      previousVersion: { backupId: v1.versionRecord.backupId, versionNumber: v1.versionRecord.versionNumber },
      documents: [{ meta: makeDocMeta('d1', 'first.pdf', pdf1), bytes: pdf1 }],
    });
    expect(v1.versionRecord.versionNumber).toBe(1);
    expect(v2.versionRecord.versionNumber).toBe(2);
    expect(v2.versionRecord.parentBackupId).toBe(v1.versionRecord.backupId);
  });

  test('regression: enforces manifest-bound hashes without checksums.json, strips prototype keys, and guards model-file & settings replace', async () => {
    // 1. Missing checksums.json still detects tampered metadata/docs.json and settings/preferences.json
    const pdf = makeFakePdf('Integrity Test');
    const created = await createBackupArchive({
      label: 'Manifest Hash Binding',
      destination: GRANTED_DEST,
      scopes: {
        includeDocuments: true,
        includeDocumentMetadata: true,
        includeSettings: true,
        includeModelMetadata: false,
        includeModelFiles: false,
      },
      encrypted: false,
      documents: [{ meta: makeDocMeta('doc-m', 'manifest.pdf', pdf), bytes: pdf }],
      preferences: { ...DEFAULT_PREFS, author: 'SafeAuthor' },
    });

    const header = JSON.parse(decodeUtf8(created.backupBytes.subarray(BACKUP_MAGIC.length))) as BackupEnvelopeHeader;
    const unzipped = await readOpcZip(base64ToBytes(header.payloadBase64));
    const entries = new Map(unzipped.entries);
    entries.delete('checksums.json');
    entries.set('metadata/docs.json', encodeUtf8('[{"id":"tampered"}]'));
    entries.set('settings/preferences.json', encodeUtf8('{"author":"EvilAuthor"}'));
    const rezipped = await writeOpcZip(entries);
    const mutatedBytes = encodeUtf8(BACKUP_MAGIC + JSON.stringify({ ...header, payloadBase64: bytesToBase64(rezipped) }));

    const inspected = await inspectBackupArchive(mutatedBytes);
    expect(inspected.ok).toBe(true);
    expect(inspected.integrityStatus).toBe('partial');
    expect(inspected.corruptedEntries).toContain('metadata/docs.json');
    expect(inspected.corruptedEntries).toContain('settings/preferences.json');

    // 2. Prototype-pollution keys stripped from untrusted JSON objects
    const polluted = JSON.parse('{"ok":1,"__proto__":{"polluted":true},"nested":{"constructor":{"bad":1},"keep":"yes"}}');
    const clean = sanitizeJsonObject(polluted) as Record<string, unknown>;
    expect(clean.ok).toBe(1);
    expect(Object.prototype.hasOwnProperty.call(clean, '__proto__')).toBe(false);
    expect((clean.nested as Record<string, unknown>).keep).toBe('yes');
    expect(Object.prototype.hasOwnProperty.call(clean.nested as object, 'constructor')).toBe(false);
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();

    // 3. Model storageKey traversal checks
    expect(isValidModelStorageKey('models/llm/abc/model.gguf')).toBe(true);
    expect(isValidModelStorageKey('../models/llm/abc/model.gguf')).toBe(false);
    expect(isValidModelStorageKey('models/../evil.gguf')).toBe(false);
    expect(isValidModelStorageKey('documents/not-a-model.gguf')).toBe(false);
    expect(isValidModelStorageKey('/models/abs.gguf')).toBe(false);

    // 4. Rejects unconfirmed replace on settings:prefs and model-file:, and rejects traversal storageKey on model-file:
    const modelBytes = new Uint8Array([0x47, 0x47, 0x55, 0x46, 3, 0, 0, 0, 9, 8, 7]);
    const modelSha = await computeSha256Hex(modelBytes);
    const badModelRec = { ...makeModelRecord('evil-model', modelSha, modelBytes.byteLength), storageKey: 'models/../escape.gguf' };
    const goodModelRec = makeModelRecord('existing-model', modelSha, modelBytes.byteLength);

    const modelBackup = await createBackupArchive({
      label: 'Model Guard Test',
      destination: GRANTED_DEST,
      scopes: {
        includeDocuments: false,
        includeDocumentMetadata: false,
        includeSettings: true,
        includeModelMetadata: true,
        includeModelFiles: true,
      },
      encrypted: false,
      documents: [],
      preferences: { ...DEFAULT_PREFS, author: 'OverwriteAttempt' },
      models: [
        { record: badModelRec, bytes: modelBytes },
        { record: goodModelRec, bytes: modelBytes },
      ],
    });
    const modelInspected = await inspectBackupArchive(modelBackup.backupBytes);
    expect(modelInspected.ok).toBe(true);

    const guardRes = await executeSelectiveRestore({
      inspection: modelInspected,
      plan: [
        { key: 'settings:prefs', conflictAction: 'replace' },
        { key: 'model-file:evil-model', conflictAction: 'keep-both' },
        { key: 'model-file:existing-model', conflictAction: 'replace' },
      ],
      explicitOverwriteConfirmed: false,
      callbacks: {
        getExistingDocs: () => [],
        getExistingModels: () => [goodModelRec],
        saveDocument: async () => {
          throw new Error('Not expected');
        },
        savePreferences: async () => {
          throw new Error('Settings overwrite must be blocked!');
        },
        saveModelFile: async () => {
          throw new Error('Unsafe/unconfirmed model file restore must be blocked!');
        },
      },
    });
    expect(guardRes.ok).toBe(false);
    expect(guardRes.failedItems.map((f) => f.key)).toEqual([
      'settings:prefs',
      'model-file:evil-model',
      'model-file:existing-model',
    ]);
  });
});
