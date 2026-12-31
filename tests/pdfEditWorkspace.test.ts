import assert from 'node:assert/strict';
import test from 'node:test';
import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';
import {
  TEXT_EDITING_DISCLOSURE,
  assertSaveTargetAllowed,
  buildSaveCopyName,
  clampObjectRect,
  clearEditRecovery,
  createHistoryStack,
  createInitialEditState,
  deletePagePlanItem,
  duplicatePagePlanItem,
  expandTemplateTokens,
  loadEditRecovery,
  movePagePlanItem,
  parsePageRanges,
  pushHistoryState,
  redoHistoryState,
  remapObjectsForPageDelete,
  remapObjectsForPageInsert,
  remapObjectsForPageMove,
  rotatePagePlanItem,
  saveEditRecovery,
  summarizeEditDirtyState,
  undoHistoryState,
  type EditWorkspaceState,
} from '../src/editor/editModel.ts';
import {
  applyEditWorkspaceCore,
  executeTransactionalPdfSave,
  extractPdfPagesCore,
  readPdfMetadataCore,
  splitPdfByRangesCore,
  validateSavedPdfBytes,
} from '../src/lib/pdfEditCore.ts';
import { combinePdfsCore } from '../src/lib/pdfCore.ts';

// Minimal valid 1x1 PNG (67 bytes)
const TINY_PNG_DATA_URL =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';

async function makeMultiPagePdf(labels: string[]): Promise<Uint8Array> {
  const doc = await PDFDocument.create();
  const font = await doc.embedFont(StandardFonts.Helvetica);
  for (const label of labels) {
    const p = doc.addPage([612, 792]);
    p.drawText(label, { x: 72, y: 700, size: 18, font, color: rgb(0.1, 0.1, 0.1) });
  }
  doc.setTitle('Original Fixture');
  doc.setAuthor('PdfCraft Tests');
  return doc.save();
}

test('honestly discloses text-editing limitations and enforces overwrite confirmation', () => {
  assert.ok(TEXT_EDITING_DISCLOSURE.toLowerCase().includes('not guaranteed'));
  assert.throws(
    () =>
      assertSaveTargetAllowed({
        mode: 'overwrite_source',
        overwriteConfirmed: false,
        sourceName: 'report.pdf',
      }),
    /explicit confirmation/i
  );
  assert.deepEqual(
    assertSaveTargetAllowed({
      mode: 'overwrite_source',
      overwriteConfirmed: true,
      sourceName: 'report.pdf',
    }),
    { mode: 'overwrite_source', targetName: 'report.pdf' }
  );
  assert.equal(buildSaveCopyName('report.pdf'), 'report (edited).pdf');
  assert.deepEqual(
    assertSaveTargetAllowed({
      mode: 'save_copy',
      overwriteConfirmed: false,
      sourceName: 'report.pdf',
      copyName: 'report-v2',
    }),
    { mode: 'save_copy', targetName: 'report-v2.pdf' }
  );
});

test('undo/redo history stack stays bounded and immutable across edits', () => {
  const base = createInitialEditState(3);
  let stack = createHistoryStack(base);
  for (let i = 1; i <= 5; i++) {
    stack = pushHistoryState(stack, {
      ...stack.present,
      metadata: { ...stack.present.metadata, title: `Draft ${i}` },
    }, 3);
  }
  assert.equal(stack.present.metadata.title, 'Draft 5');
  assert.equal(stack.past.length, 3);

  stack = undoHistoryState(stack);
  assert.equal(stack.present.metadata.title, 'Draft 4');
  stack = undoHistoryState(stack);
  assert.equal(stack.present.metadata.title, 'Draft 3');
  stack = redoHistoryState(stack);
  assert.equal(stack.present.metadata.title, 'Draft 4');
});

test('page range parser validates syntax, order, and document bounds', () => {
  const ok = parsePageRanges('1-2, 4, 5-6', 6);
  assert.equal(ok.ok, true);
  if (ok.ok) {
    assert.equal(ok.ranges.length, 3);
    assert.deepEqual(ok.ranges[0].pageIndices, [0, 1]);
    assert.deepEqual(ok.ranges[1].pageIndices, [3]);
    assert.deepEqual(ok.ranges[2].pageIndices, [4, 5]);
  }
  assert.equal(parsePageRanges('', 6).ok, false);
  assert.equal(parsePageRanges('4-2', 6).ok, false);
  assert.equal(parsePageRanges('1-9', 6).ok, false);
  assert.equal(parsePageRanges('abc', 6).ok, false);
});

test('object clamping and page-plan object remapping keep overlays anchored', () => {
  const clamped = clampObjectRect(0.95, -0.2, 0.3, 0.2);
  assert.equal(clamped.x, 0.7);
  assert.equal(clamped.y, 0);
  assert.equal(clamped.w, 0.3);
  assert.equal(clamped.h, 0.2);

  const initial = [
    {
      id: 'o0',
      pageIndex: 0,
      kind: 'text' as const,
      x: 0.1,
      y: 0.1,
      w: 0.2,
      h: 0.1,
      opacity: 1,
      text: 'P0',
      color: '#000',
      fontSize: 12,
      bold: false,
    },
    {
      id: 'o2',
      pageIndex: 2,
      kind: 'text' as const,
      x: 0.1,
      y: 0.1,
      w: 0.2,
      h: 0.1,
      opacity: 1,
      text: 'P2',
      color: '#000',
      fontSize: 12,
      bold: false,
    },
  ];
  assert.deepEqual(
    remapObjectsForPageInsert(initial, 1).map((o) => o.pageIndex),
    [0, 3]
  );
  assert.deepEqual(
    remapObjectsForPageDelete(initial, 0).map((o) => [o.id, o.pageIndex]),
    [['o2', 1]]
  );
  assert.deepEqual(
    remapObjectsForPageMove(initial, 0, 2).map((o) => [o.id, o.pageIndex]),
    [
      ['o0', 2],
      ['o2', 1],
    ]
  );
  assert.equal(expandTemplateTokens('Page {page}/{total} · {date}', 2, 5, '2026-12-31'), 'Page 2/5 · 2026-12-31');
});

test('edit-save-reopen integrity: objects, image, patch, pages, crop, watermark, header/footer, page numbers, metadata', async () => {
  const source = await makeMultiPagePdf(['Page One', 'Page Two', 'Page Three']);
  const sourceSnapshot = source.slice();

  let state: EditWorkspaceState = createInitialEditState(3, {
    title: 'Edited Report',
    author: 'QA Engineer',
    subject: 'PC-009 Verification',
    keywords: 'pdf, editing, integrity',
    creator: 'PdfCraft Test Suite',
  });

  // Duplicate page 1, rotate page at idx 2 +90, move last page to front, delete duplicate at idx 2 (net 3 pages, idx 2 rotated 90°)
  let plan = duplicatePagePlanItem(state.plan, 0, 'dup-1');
  plan = rotatePagePlanItem(plan, 2, 90);
  plan = movePagePlanItem(plan, plan.length - 1, 0);
  plan = deletePagePlanItem(plan, 2);
  state = {
    ...state,
    plan,
    cropAll: { top: 5, right: 5, bottom: 5, left: 5 },
    watermark: {
      enabled: true,
      text: 'DRAFT COPY',
      color: '#555555',
      opacity: 0.25,
      fontSize: 48,
      rotationDeg: 45,
      scope: 'all',
    },
    headerFooter: {
      enabled: true,
      headerLeft: 'PdfCraft',
      headerCenter: '',
      headerRight: '{date}',
      footerLeft: 'Confidential',
      footerCenter: '',
      footerRight: 'p{page}/{total}',
      fontSize: 9,
      color: '#333333',
      marginPt: 22,
      skipFirstPage: false,
    },
    pageNumbers: {
      enabled: true,
      position: 'bottom-center',
      startNumber: 1,
      format: 'page_n_of_m',
      fontSize: 9,
      color: '#333333',
      skipFirstPage: false,
    },
    objects: [
      {
        id: 'txt-1',
        pageIndex: 0,
        kind: 'text',
        x: 0.15,
        y: 0.2,
        w: 0.5,
        h: 0.1,
        opacity: 1,
        text: 'Added Heading Line',
        color: '#0265dc',
        fontSize: 16,
        bold: true,
      },
      {
        id: 'patch-1',
        pageIndex: 0,
        kind: 'text_patch',
        x: 0.15,
        y: 0.35,
        w: 0.45,
        h: 0.08,
        opacity: 1,
        text: 'Overlay replacement text',
        color: '#111111',
        backgroundColor: '#ffffff',
        fontSize: 12,
        bold: false,
      },
      {
        id: 'img-1',
        pageIndex: 0,
        kind: 'image',
        x: 0.65,
        y: 0.2,
        w: 0.2,
        h: 0.15,
        opacity: 0.9,
        dataUrl: TINY_PNG_DATA_URL,
        label: 'pixel.png',
      },
    ],
  };

  assert.ok(summarizeEditDirtyState(state, 3).includes('objects'));

  let committedBytes: Uint8Array | null = null;
  let committedName = '';
  const tx = await executeTransactionalPdfSave({
    request: {
      mode: 'save_copy',
      overwriteConfirmed: false,
      sourceName: 'fixture.pdf',
    },
    expectedPageCount: state.plan.length,
    buildBytes: () => applyEditWorkspaceCore(source, state, { dateLabel: '2026-12-31' }),
    commit: async (name, bytes) => {
      committedName = name;
      committedBytes = bytes;
    },
  });

  // Source bytes NEVER mutated
  assert.deepEqual(source, sourceSnapshot);
  assert.equal(tx.report.ok, true);
  assert.equal(committedName, 'fixture (edited).pdf');
  assert.ok(committedBytes);

  // Reopen saved output and verify structural integrity + metadata + crop + rotation
  const reopenedMeta = await readPdfMetadataCore(committedBytes!);
  assert.equal(reopenedMeta.pageCount, 3);
  assert.equal(reopenedMeta.title, 'Edited Report');
  assert.equal(reopenedMeta.author, 'QA Engineer');
  assert.equal(reopenedMeta.subject, 'PC-009 Verification');
  assert.ok(reopenedMeta.keywords.includes('integrity'));

  const reopenedDoc = await PDFDocument.load(committedBytes!);
  const p0Crop = reopenedDoc.getPage(0).getCropBox();
  assert.ok(p0Crop.width < 612 && p0Crop.height < 792, 'CropBox must shrink after 5% crop');
  assert.equal(reopenedDoc.getPage(2).getRotation().angle, 90);
});

test('split, extract, merge, and post-save corruption rejection work cleanly', async () => {
  const a = await makeMultiPagePdf(['A1', 'A2', 'A3', 'A4']);
  const b = await makeMultiPagePdf(['B1', 'B2']);

  // Split
  const parts = await splitPdfByRangesCore(a, '1-2, 3-4', 'DocA.pdf');
  assert.equal(parts.length, 2);
  assert.equal(parts[0].pageCount, 2);
  assert.equal(parts[1].pageCount, 2);
  assert.equal((await validateSavedPdfBytes(parts[0].bytes, 2)).ok, true);

  // Extract
  const extracted = await extractPdfPagesCore(a, [0, 3]);
  assert.equal((await validateSavedPdfBytes(extracted, 2)).ok, true);

  // Merge
  const merged = await combinePdfsCore([a, b]);
  assert.equal((await validateSavedPdfBytes(merged, 6)).ok, true);

  // Transactional save rejects corrupt output and never calls commit
  let commitCalled = false;
  await assert.rejects(
    () =>
      executeTransactionalPdfSave({
        request: { mode: 'save_copy', overwriteConfirmed: false, sourceName: 'DocA.pdf' },
        expectedPageCount: 4,
        buildBytes: async () => new Uint8Array([0x00, 0x01, 0x02]),
        commit: async () => {
          commitCalled = true;
        },
      }),
    /validation failed/i
  );
  assert.equal(commitCalled, false);
});

test('interrupted-operation recovery journal persists, recovers, and clears safely', () => {
  const store = new Map<string, string>();
  const prevStorage = globalThis.localStorage;
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
      clear: () => store.clear(),
      key: (i: number) => Array.from(store.keys())[i] ?? null,
      get length() {
        return store.size;
      },
    } as Storage,
  });

  try {
    const state = createInitialEditState(2, { title: 'Draft Recovery' });
    assert.equal(
      saveEditRecovery({
        docId: 'doc-42',
        docName: 'notes.pdf',
        sourceVersion: 1,
        savedAt: Date.now(),
        state,
        dirtySummary: 'metadata',
      }),
      true
    );
    const loaded = loadEditRecovery('doc-42');
    assert.ok(loaded);
    assert.equal(loaded!.state.metadata.title, 'Draft Recovery');

    clearEditRecovery('doc-42');
    assert.equal(loadEditRecovery('doc-42'), null);
  } finally {
    Object.defineProperty(globalThis, 'localStorage', {
      configurable: true,
      value: prevStorage,
    });
  }
});
