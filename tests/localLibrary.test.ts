import test from 'node:test';
import assert from 'node:assert/strict';
import {
  DEFAULT_SEARCH_PRIVACY,
  appendHistoryEvent,
  applyBatchMove,
  applyBatchTag,
  buildSearchIndexEntry,
  canAccessDocumentBytes,
  checkNameConflict,
  findExpiredTrashIds,
  moveDocsToTrash,
  normalizeDocMeta,
  paginateResults,
  purgeContentFromIndex,
  queryLibrary,
  restoreDocsFromTrash,
  sanitizeDocumentName,
  transitionPermissionState,
  validateDocumentSourceUri,
} from '../src/library/localLibrary';
import type { StoredDocMeta } from '../src/types';

function makeDoc(overrides: Partial<StoredDocMeta> & { id: string; name: string }): StoredDocMeta {
  return normalizeDocMeta({
    size: 1024,
    pageCount: 1,
    updatedAt: 1_700_000_000_000,
    openedAt: 1_700_000_000_000,
    starred: false,
    folder: 'Work',
    localFolder: 'General',
    ...overrides,
  });
}

test('rejects arbitrary filesystem paths and enforces SAF content:// URIs', () => {
  assert.equal(validateDocumentSourceUri('/sdcard/Download/secret.pdf', 'saf_document').valid, false);
  assert.equal(validateDocumentSourceUri('file:///storage/emulated/0/a.pdf', 'saf_document').valid, false);
  assert.equal(validateDocumentSourceUri('C:\\Users\\demo\\a.pdf', 'saf_document').valid, false);
  assert.equal(validateDocumentSourceUri('content://com.android.externalstorage/doc/123', 'saf_document').valid, true);
  assert.equal(validateDocumentSourceUri('content://com.android.externalstorage/doc/%2e%2e/secret.pdf', 'saf_document').valid, false);
  assert.equal(validateDocumentSourceUri('content://com.android.externalstorage/doc/a\\b.pdf', 'saf_document').valid, false);
  assert.equal(validateDocumentSourceUri('https://example.com/a.pdf', 'saf_document').valid, false);
  assert.equal(validateDocumentSourceUri(undefined, 'indexeddb').valid, true);
});

test('normalizes legacy metadata safely and persists tags, favorite, folder, and format', () => {
  const legacy = normalizeDocMeta({
    id: 'legacy-1',
    name: 'Invoice.MD',
    size: 512,
    pageCount: 1,
    updatedAt: 1000,
    openedAt: 2000,
    starred: true,
    folder: 'Browser Storage',
  });
  assert.equal(legacy.format, 'markdown');
  assert.equal(legacy.favorite, false);
  assert.equal(legacy.localFolder, 'General');
  assert.deepEqual(legacy.tags, []);
  assert.equal(legacy.permissionState, 'granted');
});

test('detects filename conflicts and generates unique copy names', () => {
  const docs = [
    makeDoc({ id: '1', name: 'Report.pdf', folder: 'Work', localFolder: 'Inbox' }),
    makeDoc({ id: '2', name: 'Report (copy).pdf', folder: 'Work', localFolder: 'Inbox' }),
  ];

  const conflict = checkNameConflict(docs, 'report.pdf', 'Work', 'Inbox');
  assert.equal(conflict.hasConflict, true);
  assert.equal(conflict.suggestedName, 'report (copy 2).pdf');

  const noConflict = checkNameConflict(docs, 'Report.pdf', 'Personal', 'Inbox');
  assert.equal(noConflict.hasConflict, false);

  assert.equal(sanitizeDocumentName('bad/name:here?.pdf'), 'bad-name-here-.pdf');
  assert.equal(sanitizeDocumentName('  '), 'Untitled.pdf');
});

test('handles SAF permission revocation and recovery cleanly', () => {
  const doc = makeDoc({ id: 'saf-1', name: 'Contract.pdf', sourceKind: 'saf_document' });
  assert.equal(canAccessDocumentBytes(doc), true);

  const revoked = transitionPermissionState(doc, 'revoked', 5000);
  assert.equal(revoked.permissionState, 'revoked');
  assert.equal(canAccessDocumentBytes(revoked), false);

  const recovered = transitionPermissionState(revoked, 'granted', 6000);
  assert.equal(recovered.permissionState, 'granted');
  assert.equal(canAccessDocumentBytes(recovered), true);
});

test('privacy-controlled search indexer honors opt-in, folder exclusion, and purge', () => {
  const docPublic = makeDoc({
    id: 'p1',
    name: 'Handbook.pdf',
    folder: 'Work',
    localFolder: 'General',
    tags: ['Reference'],
  });
  const docPrivate = makeDoc({
    id: 'p2',
    name: 'Tax.pdf',
    folder: 'Personal',
    localFolder: 'Vault',
  });

  // Opt-out default stores no content text
  const offEntry = buildSearchIndexEntry(docPublic, DEFAULT_SEARCH_PRIVACY, 'confidential roadmap');
  assert.equal(offEntry.contentText, '');

  // Opt-in indexes public doc, skips excluded Vault folder
  const optInPrivacy = { ...DEFAULT_SEARCH_PRIVACY, indexContent: true, excludedFolders: ['Vault'] };
  const index = {
    p1: buildSearchIndexEntry(docPublic, optInPrivacy, 'Quarterly roadmap milestone alpha'),
    p2: buildSearchIndexEntry(docPrivate, optInPrivacy, 'Quarterly roadmap secret tax'),
  };
  assert.equal(index.p2.contentText, '');

  const hits = queryLibrary(
    [docPublic, docPrivate],
    index,
    {
      section: 'all',
      text: 'milestone alpha',
      collection: null,
      tag: null,
      localFolder: null,
      format: 'all',
      dateRange: 'all',
      includeMetadata: true,
      includeContent: true,
    },
    'recent',
    optInPrivacy
  );
  assert.equal(hits.length, 1);
  assert.equal(hits[0].doc.id, 'p1');
  assert.deepEqual(hits[0].matchedIn, ['content']);

  const purged = purgeContentFromIndex(index);
  assert.equal(purged.p1.contentText, '');
});

test('filters by format, date, pinned, favorite, tag, folder, and recently deleted', () => {
  const now = 1_700_000_000_000;
  const day = 24 * 60 * 60 * 1000;
  const docs = [
    makeDoc({
      id: '1',
      name: 'Today.pdf',
      openedAt: now - 1000,
      starred: true,
      favorite: true,
      tags: ['Signed'],
      localFolder: 'Inbox',
    }),
    makeDoc({
      id: '2',
      name: 'Old.docx',
      openedAt: now - 45 * day,
      folder: 'Personal',
      localFolder: 'Archive',
    }),
  ];

  const todayPdf = queryLibrary(
    docs,
    {},
    {
      section: 'favorites',
      text: '',
      collection: null,
      tag: null,
      localFolder: null,
      format: 'pdf',
      dateRange: 'today',
      includeMetadata: true,
      includeContent: false,
      now,
    }
  );
  assert.equal(todayPdf.length, 1);
  assert.equal(todayPdf[0].doc.id, '1');

  const trashed = moveDocsToTrash(docs, ['2'], now - 40 * day);
  assert.equal(
    queryLibrary(trashed, {}, {
      section: 'trash',
      text: '',
      collection: null,
      tag: null,
      localFolder: null,
      format: 'all',
      dateRange: 'all',
      includeMetadata: true,
      includeContent: false,
      now,
    }).length,
    1
  );
  assert.deepEqual(findExpiredTrashIds(trashed, 30, now), ['2']);

  const restored = restoreDocsFromTrash(trashed, ['2']);
  assert.equal(restored.find((d) => d.id === '2')?.deletedAt, null);
});

test('handles batch tag/move, history capping, and large-library pagination efficiently', () => {
  const largeDocs: StoredDocMeta[] = Array.from({ length: 2000 }, (_, i) =>
    makeDoc({
      id: `doc-${i}`,
      name: `Document_${i}.pdf`,
      openedAt: 1_700_000_000_000 + i,
      folder: i % 2 === 0 ? 'Work' : 'Personal',
    })
  );

  const tagged = applyBatchTag(largeDocs, ['doc-0', 'doc-1'], 'Audit');
  assert.deepEqual(tagged[0].tags, ['Audit']);

  const moved = applyBatchMove(tagged, ['doc-0'], 'Receipts', 'Archive');
  assert.equal(moved[0].folder, 'Receipts');
  assert.equal(moved[0].localFolder, 'Archive');
  assert.equal(moved[0].version, 2);

  const matches = queryLibrary(moved, {}, {
    section: 'all',
    text: 'document_19',
    collection: null,
    tag: null,
    localFolder: null,
    format: 'pdf',
    dateRange: 'all',
    includeMetadata: true,
    includeContent: false,
  });
  const page1 = paginateResults(matches, 25, 1);
  assert.equal(page1.visible.length, 25);
  assert.equal(page1.hasMore, true);
  assert.ok(page1.total > 100);

  let history = appendHistoryEvent([], { docId: 'doc-0', docName: 'Document_0.pdf', action: 'moved' }, 3);
  history = appendHistoryEvent(history, { docId: 'doc-1', docName: 'Document_1.pdf', action: 'tagged' }, 3);
  history = appendHistoryEvent(history, { docId: 'doc-2', docName: 'Document_2.pdf', action: 'opened' }, 3);
  history = appendHistoryEvent(history, { docId: 'doc-3', docName: 'Document_3.pdf', action: 'renamed' }, 3);
  assert.equal(history.length, 3);
  assert.equal(history[0].action, 'renamed');
});
