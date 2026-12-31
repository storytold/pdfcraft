import test from 'node:test';
import assert from 'node:assert/strict';
import * as pdfjsLib from 'pdfjs-dist/legacy/build/pdf.mjs';
import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';
import {
  PDF_LIMITS,
  PdfEngineError,
  applyOrganizePlanCore,
  bytesToBase64Chunked,
  clampCanvasDimensions,
  combinePdfsCore,
  createPdfFromTextCore,
  cropPdfPagesCore,
  exportPdfWithAnnotationsCore,
  hasPdfEncryptMarker,
  normalizePdfError,
  safeHexToRgb,
  searchPageTexts,
  validatePdfBytes,
} from '../src/lib/pdfCore';
import { WebPdfEngineBridge } from '../src/document/bridges/webPdfBridge';
import { PdfDocumentAdapter } from '../src/document/adapters/pdfAdapter';
import { InMemoryDocumentSource, createCancellationSource } from '../src/document/runtime';
import type { DocAnnotations } from '../src/types';

async function makeFixturePdf(pages: string[]): Promise<Uint8Array> {
  const doc = await PDFDocument.create();
  const font = await doc.embedFont(StandardFonts.Helvetica);
  for (const text of pages) {
    const p = doc.addPage([612, 792]);
    p.drawText(text, { x: 48, y: 720, size: 12, font, color: rgb(0.1, 0.1, 0.1) });
  }
  return doc.save();
}

function makeSeededRng(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 0x100000000;
  };
}

function makeNodeBridge() {
  return new WebPdfEngineBridge({
    loader: (data, password) =>
      pdfjsLib.getDocument({ data, password, verbosity: 0 }).promise,
  });
}

test('validatePdfBytes accepts ISO-offset headers and rejects malformed/empty inputs', () => {
  const enc = new TextEncoder();
  assert.throws(() => validatePdfBytes(new Uint8Array(0)), (e: unknown) => e instanceof PdfEngineError && e.code === 'INVALID_INPUT');
  assert.throws(() => validatePdfBytes(enc.encode('not a pdf at all')), (e: unknown) => e instanceof PdfEngineError && e.code === 'CORRUPTED_PDF');
  assert.doesNotThrow(() => validatePdfBytes(enc.encode('   \n\n%PDF-1.7\n%%EOF')));
  // Header past 1024-byte window must be rejected
  const late = new Uint8Array(1100);
  late.set(enc.encode('%PDF-1.7'), 1050);
  assert.throws(() => validatePdfBytes(late), (e: unknown) => e instanceof PdfEngineError && e.code === 'CORRUPTED_PDF');
});

test('clampCanvasDimensions prevents OOM on extreme boxes or NaN scales', () => {
  const huge = clampCanvasDimensions(50_000, 30_000);
  assert.ok(huge.width <= PDF_LIMITS.maxCanvasDimension);
  assert.ok(huge.height <= PDF_LIMITS.maxCanvasDimension);
  assert.ok(huge.width * huge.height <= PDF_LIMITS.maxCanvasPixels);

  const bad = clampCanvasDimensions(Number.NaN, -50);
  assert.equal(bad.width, 1);
  assert.equal(bad.height, 1);
});

test('safeHexToRgb never produces NaN RGB values', () => {
  const valid3 = safeHexToRgb('#0af');
  assert.ok(Number.isFinite(valid3.red) && Number.isFinite(valid3.green) && Number.isFinite(valid3.blue));

  const bad = safeHexToRgb('not-a-hex!!');
  assert.ok(Number.isFinite(bad.red) && Number.isFinite(bad.green) && Number.isFinite(bad.blue));
});

test('normalizePdfError maps password, invalid password, corruption, limits, and cancellation', () => {
  assert.equal(normalizePdfError(new Error('No password given')).code, 'PASSWORD_REQUIRED');
  assert.equal(normalizePdfError(new Error('Incorrect password')).code, 'INVALID_PASSWORD');
  assert.equal(normalizePdfError(new Error('Invalid PDF structure / xref missing')).code, 'CORRUPTED_PDF');
  assert.equal(normalizePdfError(new Error('Operation cancelled')).code, 'CANCELLED');
  assert.equal(normalizePdfError(new Error('Out of memory')).code, 'RESOURCE_LIMIT_EXCEEDED');
});

test('bytesToBase64Chunked matches standard base64 on empty and large buffers', () => {
  assert.equal(bytesToBase64Chunked(new Uint8Array(0)), '');
  const sample = new Uint8Array(90_000);
  for (let i = 0; i < sample.length; i++) sample[i] = (i * 37) & 0xff;
  const b64 = bytesToBase64Chunked(sample);
  assert.equal(b64.length, Math.ceil(sample.length / 3) * 4);
  const decoded = Buffer.from(b64, 'base64');
  assert.deepEqual(new Uint8Array(decoded), sample);
});

test('combine, organize, crop, create, and annotate representative PDF fixtures cleanly', async () => {
  const pdfA = await makeFixturePdf(['Alpha page one', 'Alpha page two']);
  const pdfB = await makeFixturePdf(['Beta page one']);
  const textPdf = await createPdfFromTextCore('Title — Hello ✓', 'Body with unicode — café and 中文 fallback.');

  const combined = await combinePdfsCore([pdfA, pdfB, textPdf]);
  const loaded = await PDFDocument.load(combined);
  assert.equal(loaded.getPageCount(), 4);

  const organized = await applyOrganizePlanCore(combined, [
    { kind: 'source', sourceIndex: 2, rotateDelta: 90 },
    { kind: 'blank' },
    { kind: 'source', sourceIndex: 0, rotateDelta: -90 },
  ]);
  const orgLoaded = await PDFDocument.load(organized);
  assert.equal(orgLoaded.getPageCount(), 3);
  assert.equal(orgLoaded.getPage(0).getRotation().angle, 90);
  assert.equal(orgLoaded.getPage(2).getRotation().angle, 270);

  // Out-of-bounds organize index rejected cleanly
  await assert.rejects(
    () => applyOrganizePlanCore(pdfA, [{ kind: 'source', sourceIndex: 99, rotateDelta: 0 }]),
    (e: unknown) => e instanceof PdfEngineError && e.code === 'INVALID_INPUT'
  );

  // Crop with NaN margins must stay safe
  const cropped = await cropPdfPagesCore(pdfA, { top: Number.NaN, right: 80, bottom: -5, left: 10 }, 0);
  const cropBox = (await PDFDocument.load(cropped)).getPage(0).getCropBox();
  assert.ok(Number.isFinite(cropBox.width) && cropBox.width >= 50);

  // Annotations with out-of-range page index, NaN coords, and bad hex colors must not crash
  const annots: DocAnnotations = {
    inks: [{ id: 'i1', page: 0, points: [{ x: Number.NaN, y: 0.1 }, { x: 0.5, y: 2 }], color: 'bad', width: Number.NaN, opacity: 1 }],
    markups: [{ id: 'm1', page: 99, kind: 'highlight', x: 0.1, y: 0.1, w: 0.2, h: 0.1, color: '#ff0', opacity: 0.3 }],
    comments: [{ id: 'c1', page: 0, x: 0.2, y: 0.2, text: 'Note', author: 'QA', createdAt: 1 }],
    texts: [{ id: 't1', page: 0, x: 0.3, y: 0.3, text: 'Check ✓', color: '#112233', fontSize: 500 }],
    fillSigns: [{ id: 'f1', page: 0, kind: 'check', x: 0.4, y: 0.4, value: '', color: '#000000' }],
  };
  const exported = await exportPdfWithAnnotationsCore(pdfA, annots);
  assert.ok(exported.byteLength > pdfA.byteLength);
});

test('WebPdfEngineBridge caches page text, enforces handle limits, handles idempotent close and cancellation', async () => {
  const fixture = await makeFixturePdf(['First milestone alpha', 'Second milestone beta', 'Third gamma']);
  let loadCalls = 0;
  const bridge = new WebPdfEngineBridge({
    maxConcurrentHandles: 2,
    loader: async (data, password) => {
      loadCalls++;
      return pdfjsLib.getDocument({ data, password, verbosity: 0 }).promise;
    },
  });

  const info = await bridge.open(fixture);
  assert.equal(info.pageCount, 3);
  assert.equal(bridge.openHandleCount, 1);
  assert.equal(loadCalls, 1);

  // Multiple extractions & searches must reuse the cached page text (only 1 additional load total)
  assert.ok((await bridge.extractPageText(info.handleId, 0)).includes('milestone alpha'));
  assert.ok((await bridge.extractPageText(info.handleId, 2)).includes('gamma'));
  const hits1 = await bridge.search(info.handleId, 'milestone');
  const hits2 = await bridge.search(info.handleId, 'beta');
  assert.equal(hits1.length, 2);
  assert.equal(hits2.length, 1);
  assert.equal(loadCalls, 2);

  // releaseMemory clears cached texts cleanly
  bridge.releaseMemory(info.handleId);
  assert.ok((await bridge.extractPageText(info.handleId, 1)).includes('beta'));
  assert.equal(loadCalls, 3);

  // Handle cap enforced
  const info2 = await bridge.open(fixture);
  await assert.rejects(() => bridge.open(fixture), /Maximum concurrent PDF handles/);

  // Cooperative cancellation
  const cancelSource = createCancellationSource();
  cancelSource.cancel('user stopped');
  await assert.rejects(() => bridge.search(info.handleId, 'alpha', { cancellationToken: cancelSource.token }));

  // Idempotent close & use-after-close protection
  await bridge.close(info.handleId);
  await bridge.close(info.handleId);
  await assert.rejects(() => bridge.extractPageText(info.handleId, 0), /closed/);
  await bridge.close(info2.handleId);
  assert.equal(bridge.openHandleCount, 0);
});

test('PdfDocumentSession caps undo stack memory and clears buffers on releaseMemory/close', async () => {
  const fixture = await makeFixturePdf(['Undo test page']);
  const adapter = new PdfDocumentAdapter({
    engineName: 'fake-undo',
    async open() {
      return {
        handleId: 1,
        pageCount: 1,
        title: 'Undo',
        encrypted: false,
        allowsPrinting: true,
        allowsCopying: true,
        allowsAnnotations: true,
      };
    },
    async extractPageText() { return 'Undo test page'; },
    async search() { return []; },
    async applyEdit() { return { bytes: fixture, pageCount: 1, description: 'rotate' }; },
    async save() { return fixture; },
    releaseMemory() {},
    async close() {},
  });

  const session = await adapter.open(
    new InMemoryDocumentSource({
      id: 'undo-1',
      displayName: 'undo.pdf',
      bytes: fixture,
      mimeTypeHint: 'application/pdf',
    })
  );
  for (let i = 0; i < 25; i++) {
    await session.editor!.apply({ type: 'rotate_page', pageIndex: 0, degrees: 90 });
  }
  const s = session as unknown as { getUndoDepth(): number; getRetainedUndoBytes(): number };
  assert.equal(s.getUndoDepth(), PDF_LIMITS.maxUndoDepth);
  assert.ok(s.getRetainedUndoBytes() <= PDF_LIMITS.maxUndoBytes);

  session.releaseMemory();
  assert.ok(s.getUndoDepth() <= 3);

  await session.close();
  assert.equal(s.getUndoDepth(), 0);
  assert.equal(s.getRetainedUndoBytes(), 0);
});

test('malformed PDF & deterministic byte-mutation fuzz corpus never crashes unexpectedly', async () => {
  const valid = await makeFixturePdf(['Fuzz target baseline document']);
  assert.equal(hasPdfEncryptMarker(valid), false);
  assert.equal(hasPdfEncryptMarker(new TextEncoder().encode('%PDF-1.7\n1 0 obj << /Encrypt 2 0 R >>\n%%EOF')), true);

  const enc = new TextEncoder();
  const malformedCorpus: Uint8Array[] = [
    new Uint8Array(0),
    enc.encode('%PDF-'),
    enc.encode('%PDF-1.7\n'),
    enc.encode('%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 1 0 R >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF'),
    enc.encode('%PDF-1.7\n1 0 obj << /Type /Pages /Kids [1 0 R] /Count 999999 >>\n%%EOF'),
    enc.encode('%PDF-1.7\nxref\n0 999999999\n0000000000 65535 f \ntrailer << /Size 999999999 >>\nstartxref\n-99\n%%EOF'),
    new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x34, 0x0a, 0x00, 0xff, 0xfe]),
  ];

  // Deterministic seeded mutations (40 fuzzed inputs)
  const rng = makeSeededRng(0x000c007 ^ 20261231);
  for (let trial = 0; trial < 40; trial++) {
    const mutated = valid.slice();
    const flips = 1 + Math.floor(rng() * 12);
    for (let f = 0; f < flips; f++) {
      const idx = Math.floor(rng() * mutated.length);
      mutated[idx] = Math.floor(rng() * 256);
    }
    malformedCorpus.push(mutated);
  }

  const bridge = makeNodeBridge();
  for (const sample of malformedCorpus) {
    let openedId: number | null = null;
    try {
      const info = await bridge.open(sample);
      openedId = info.handleId;
      await bridge.extractPageText(info.handleId, 0);
    } catch (err) {
      // Every failure must be a clean typed Error (never raw crash/hang)
      assert.ok(err instanceof Error, `Unexpected non-Error throw: ${String(err)}`);
    } finally {
      if (openedId !== null) {
        await bridge.close(openedId);
      }
    }
  }
  assert.equal(bridge.openHandleCount, 0);
  // Also verify searchPageTexts respects hit cap
  const hits = searchPageTexts(['a a a a a a a a a a'], 'a', 3);
  assert.equal(hits.length, 3);
});
