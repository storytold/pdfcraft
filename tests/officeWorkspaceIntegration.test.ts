import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  ConversionQueue,
  InMemoryDocumentSource,
  OfficeDocumentAdapter,
  buildUnifiedSavePlan,
  classifyOpenError,
  compareDocuments,
  createCancellationSource,
  DocumentError,
  getMimeTypeForFormat,
  getSupportedConvertTargets,
  inferFormatFromFileName,
  resolveWorkspaceRoute,
} from '../src/document/index.ts';
import { serializeDocxBytes } from '../src/docx/docxCodec.ts';
import { createStarterDocx, nextDocxId } from '../src/docx/docxModel.ts';
import { serializeXlsxBytes } from '../src/xlsx/xlsxCodec.ts';
import {
  createStarterWorkbook,
  parseUserCellInput,
  setCellValueDirect,
} from '../src/xlsx/xlsxModel.ts';
import { serializePptxBytes } from '../src/pptx/pptxCodec.ts';
import {
  addSlideToPresentation,
  createStarterPresentation,
  setObjectPlainText,
} from '../src/pptx/pptxModel.ts';
import { decodeUtf8 } from '../src/docx/opcZip.ts';

describe('PC-016 Unified Office Workspace Integration & Regressions', () => {
  it('routes DOCX, XLSX, and PPTX to native editors via content sniffing even with misleading extensions', async () => {
    const docxBytes = await serializeDocxBytes(createStarterDocx('report', 'Contract'));
    const xlsxBytes = await serializeXlsxBytes(createStarterWorkbook('budget', 'Budget'));
    const pptxBytes = await serializePptxBytes(createStarterPresentation('pitch', 'Deck'));

    // Misleading .zip / .bin extensions must still route to their native Office workspace
    const docxRoute = resolveWorkspaceRoute(docxBytes, 'archive.zip');
    assert.equal(docxRoute.format, 'docx');
    assert.equal(docxRoute.workspace, 'docx-editor');
    assert.equal(docxRoute.preservesNativeStructure, true);
    assert.equal(docxRoute.canConvertToPdf, true);
    assert.ok(docxRoute.recoveryHint?.includes('DOCX'));

    const xlsxRoute = resolveWorkspaceRoute(xlsxBytes, 'data.bin');
    assert.equal(xlsxRoute.format, 'xlsx');
    assert.equal(xlsxRoute.workspace, 'xlsx-editor');
    assert.equal(xlsxRoute.preservesNativeStructure, true);
    assert.deepEqual(getSupportedConvertTargets('xlsx'), ['pdf', 'csv']);

    const pptxRoute = resolveWorkspaceRoute(pptxBytes, 'slides.dat');
    assert.equal(pptxRoute.format, 'pptx');
    assert.equal(pptxRoute.workspace, 'pptx-editor');
    assert.equal(pptxRoute.preservesNativeStructure, true);
    assert.deepEqual(getSupportedConvertTargets('pptx'), ['pdf']);

    // Empty files & OLE2 encrypted Office containers return safe recovery hints
    const emptyRoute = resolveWorkspaceRoute(new Uint8Array(), 'empty.docx');
    assert.equal(emptyRoute.workspace, 'unsupported');
    assert.ok(emptyRoute.recoveryHint?.includes('empty'));

    const oleHeader = new Uint8Array([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0x00, 0x00]);
    const encRoute = resolveWorkspaceRoute(oleHeader, 'locked.xlsx');
    assert.equal(encRoute.workspace, 'unsupported');
    assert.equal(encRoute.format, 'xlsx');
    assert.ok(encRoute.recoveryHint?.toLowerCase().includes('encrypt'));
  });

  it('infers formats and MIME types accurately for all Office and PDF formats (regression)', () => {
    assert.equal(inferFormatFromFileName('Report.DOCX'), 'docx');
    assert.equal(inferFormatFromFileName('Forecast.XLSX'), 'xlsx');
    assert.equal(inferFormatFromFileName('Keynote.PPTX'), 'pptx');
    assert.equal(inferFormatFromFileName('Scan.PDF'), 'pdf');
    assert.equal(inferFormatFromFileName('Export.csv'), 'csv');
    assert.equal(inferFormatFromFileName('Notes.md'), 'markdown');
    assert.equal(inferFormatFromFileName('Photo.webp'), 'webp');

    assert.equal(
      getMimeTypeForFormat('docx'),
      'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    );
    assert.equal(
      getMimeTypeForFormat('xlsx'),
      'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
    );
    assert.equal(
      getMimeTypeForFormat('pptx'),
      'application/vnd.openxmlformats-officedocument.presentationml.presentation'
    );
    assert.equal(getMimeTypeForFormat('pdf'), 'application/pdf');
  });

  it('enforces consistent copy-by-default save plans and blocks cross-format overwrite', () => {
    const defaultPlan = buildUnifiedSavePlan({ sourceFormat: 'docx', hasWarnings: true });
    assert.equal(defaultPlan.mode, 'copy');
    assert.equal(defaultPlan.preservesOriginalExtension, true);
    assert.ok(defaultPlan.warning?.includes('preserved'));

    const overwritePlan = buildUnifiedSavePlan({ sourceFormat: 'pptx', mode: 'overwrite' });
    assert.equal(overwritePlan.mode, 'overwrite');
    assert.ok(overwritePlan.warning?.includes('Overwriting'));

    assert.throws(
      () => buildUnifiedSavePlan({ sourceFormat: 'xlsx', targetFormat: 'pdf', mode: 'overwrite' }),
      (err: unknown) => err instanceof DocumentError && err.code === 'CAPABILITY_UNSUPPORTED'
    );

    const errInfo = classifyOpenError(new DocumentError('PASSWORD_REQUIRED', 'Locked'), 'secret.docx');
    assert.equal(errInfo.code, 'PASSWORD_REQUIRED');
    assert.ok(errInfo.recoveryHint.length > 0);
  });

  it('converts DOCX, XLSX, and PPTX via OfficeDocumentAdapter.convert() with progress, cancellation, and preserved originals', async () => {
    const adapter = new OfficeDocumentAdapter();
    const docxBytes = await serializeDocxBytes(createStarterDocx('report', 'Spec'));
    const xlsxBytes = await serializeXlsxBytes(createStarterWorkbook('sales', 'Sales'));
    const pptxBytes = await serializePptxBytes(createStarterPresentation('minimal', 'Minimal'));

    // DOCX -> PDF with monotonic progress
    const docxProgress: number[] = [];
    const docxRes = await adapter.convert({
      source: new InMemoryDocumentSource({ id: 'd1', displayName: 'spec.docx', bytes: docxBytes }),
      targetFormat: 'pdf',
      onProgress: (p) => docxProgress.push(p.fraction),
    });
    assert.equal(docxRes.targetFormat, 'pdf');
    assert.equal(docxRes.suggestedFileName, 'spec.pdf');
    assert.equal(decodeUtf8(docxRes.bytes.subarray(0, 5)), '%PDF-');
    assert.ok(docxProgress.length >= 3 && docxProgress[docxProgress.length - 1] === 1);
    for (let i = 1; i < docxProgress.length; i++) {
      assert.ok(docxProgress[i]! >= docxProgress[i - 1]!);
    }

    // XLSX -> PDF and XLSX -> CSV
    const xlsxPdf = await adapter.convert({
      source: new InMemoryDocumentSource({ id: 'x1', displayName: 'sales.xlsx', bytes: xlsxBytes }),
      targetFormat: 'pdf',
    });
    assert.equal(xlsxPdf.targetFormat, 'pdf');
    assert.equal(decodeUtf8(xlsxPdf.bytes.subarray(0, 5)), '%PDF-');

    const xlsxCsv = await adapter.convert({
      source: new InMemoryDocumentSource({ id: 'x2', displayName: 'sales.xlsx', bytes: xlsxBytes }),
      targetFormat: 'csv',
    });
    assert.equal(xlsxCsv.targetFormat, 'csv');
    assert.equal(xlsxCsv.suggestedFileName, 'sales.csv');
    assert.ok(decodeUtf8(xlsxCsv.bytes).length > 0);

    // PPTX -> PDF
    const pptxPdf = await adapter.convert({
      source: new InMemoryDocumentSource({ id: 'p1', displayName: 'deck.pptx', bytes: pptxBytes }),
      targetFormat: 'pdf',
    });
    assert.equal(pptxPdf.targetFormat, 'pdf');
    assert.equal(pptxPdf.suggestedFileName, 'deck.pdf');
    assert.equal(decodeUtf8(pptxPdf.bytes.subarray(0, 5)), '%PDF-');

    // Original-format preservation (identity copy)
    const docxOrig = await adapter.convert({
      source: new InMemoryDocumentSource({ id: 'd2', displayName: 'spec.docx', bytes: docxBytes }),
      targetFormat: 'docx',
    });
    assert.deepEqual(Array.from(docxOrig.bytes), Array.from(docxBytes));

    // Cooperative cancellation before conversion runs
    const csrc = createCancellationSource();
    csrc.cancel('User cancelled');
    await assert.rejects(
      () =>
        adapter.convert({
          source: new InMemoryDocumentSource({ id: 'p2', displayName: 'deck.pptx', bytes: pptxBytes }),
          targetFormat: 'pdf',
          cancellationToken: csrc.token,
        }),
      (err: unknown) => err instanceof DocumentError && err.code === 'CANCELLED'
    );
  });

  it('runs background conversions in ConversionQueue with progress, cancellation, and retry recovery', async () => {
    const queue = new ConversionQueue(1);
    let attempts = 0;

    // Job 1 fails on first attempt, succeeds on retry
    const failingId = queue.enqueue({
      sourceDocId: 'doc-fail',
      sourceName: 'report.docx',
      sourceFormat: 'docx',
      targetFormat: 'pdf',
      executor: async ({ onProgress }) => {
        attempts++;
        onProgress({ fraction: 0.3, stage: 'Parsing' });
        if (attempts === 1) {
          throw new Error('Transient storage error');
        }
        onProgress({ fraction: 0.85, stage: 'Finalizing' });
        return {
          result: {
            sourceFormat: 'docx',
            targetFormat: 'pdf',
            mimeType: 'application/pdf',
            bytes: new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d]),
            suggestedFileName: 'report.pdf',
            truncatedUnits: [],
            warnings: [],
          },
          outputDocId: 'pdf-out-1',
        };
      },
    });

    // Job 2 is cancelled while queued
    const cancelId = queue.enqueue({
      sourceDocId: 'doc-cancel',
      sourceName: 'slides.pptx',
      sourceFormat: 'pptx',
      targetFormat: 'pdf',
      executor: async () => {
        throw new Error('Should not execute after cancel');
      },
    });
    assert.equal(queue.cancel(cancelId), true);
    assert.equal(queue.get(cancelId)?.status, 'cancelled');

    await queue.waitForIdle();
    assert.equal(queue.get(failingId)?.status, 'failed');

    // Retry recovers cleanly
    const retryId = queue.retry(failingId);
    assert.ok(retryId);
    await queue.waitForIdle();
    assert.equal(queue.get(retryId)?.status, 'completed');
    assert.equal(queue.get(retryId)?.progress, 1);
    assert.equal(queue.get(retryId)?.outputDocId, 'pdf-out-1');
  });

  it('compares DOCX<->DOCX, XLSX<->XLSX (structured), PPTX<->PPTX (structured), and DOCX<->PDF (cross-format)', async () => {
    // 1. DOCX <-> DOCX text diff
    const d1 = createStarterDocx('notes', 'Notes v1');
    const d2 = createStarterDocx('notes', 'Notes v2');
    d2.blocks.push({
      id: nextDocxId('p'),
      kind: 'paragraph',
      style: 'normal',
      align: 'left',
      runs: [{ text: 'Added approval clause for Q2 release.' }],
    });
    const docxCmp = await compareDocuments(
      { name: 'notes-v1.docx', format: 'docx', bytes: await serializeDocxBytes(d1) },
      { name: 'notes-v2.docx', format: 'docx', bytes: await serializeDocxBytes(d2) }
    );
    assert.equal(docxCmp.mode, 'text-diff');
    assert.equal(docxCmp.summary.identical, false);
    assert.ok(docxCmp.summary.added >= 1);

    // 2. XLSX <-> XLSX structured sheet/cell/formula diff
    const wb1 = createStarterWorkbook('blank', 'Model v1');
    setCellValueDirect(wb1.sheets[0]!, 0, 0, parseUserCellInput('10'));
    setCellValueDirect(wb1.sheets[0]!, 1, 0, parseUserCellInput('=A1*2'));
    const wb2 = createStarterWorkbook('blank', 'Model v2');
    setCellValueDirect(wb2.sheets[0]!, 0, 0, parseUserCellInput('10'));
    setCellValueDirect(wb2.sheets[0]!, 1, 0, parseUserCellInput('=A1*5'));
    setCellValueDirect(wb2.sheets[0]!, 2, 0, parseUserCellInput('New note'));
    const xlsxCmp = await compareDocuments(
      { name: 'model-v1.xlsx', format: 'xlsx', bytes: await serializeXlsxBytes(wb1) },
      { name: 'model-v2.xlsx', format: 'xlsx', bytes: await serializeXlsxBytes(wb2) }
    );
    assert.equal(xlsxCmp.mode, 'xlsx-structured');
    assert.equal(xlsxCmp.summary.modified, 1);
    assert.equal(xlsxCmp.summary.added, 1);
    assert.ok(xlsxCmp.items.some((i) => i.location.endsWith('!A2') && i.after === '=A1*5'));

    // 3. PPTX <-> PPTX structured slide/notes diff
    const p1 = createStarterPresentation('minimal', 'Deck v1');
    let p2 = createStarterPresentation('minimal', 'Deck v2');
    p2.slides[0]!.notes = 'Updated keynote opening remark.';
    p2.slides[0]!.objects[0] = setObjectPlainText(p2.slides[0]!.objects[0]!, 'Revised Keynote Title');
    p2 = addSlideToPresentation(p2, 'blank').presentation;
    const pptxCmp = await compareDocuments(
      { name: 'deck-v1.pptx', format: 'pptx', bytes: await serializePptxBytes(p1) },
      { name: 'deck-v2.pptx', format: 'pptx', bytes: await serializePptxBytes(p2) }
    );
    assert.equal(pptxCmp.mode, 'pptx-structured');
    assert.ok(pptxCmp.summary.added >= 1);
    assert.ok(pptxCmp.summary.modified >= 2);
    assert.ok(pptxCmp.items.some((i) => i.location === 'Slide 1 speaker notes'));

    // 4. Cross-format: DOCX vs exported PDF (using adapter convert -> compare)
    const d1Bytes = await serializeDocxBytes(d1);
    const pdfFromDocx = await new OfficeDocumentAdapter().convert({
      source: new InMemoryDocumentSource({ id: 'cmp-d1', displayName: 'notes-v1.docx', bytes: d1Bytes }),
      targetFormat: 'pdf',
    });
    const crossCmp = await compareDocuments(
      { name: 'notes-v1.docx', format: 'docx', bytes: d1Bytes },
      { name: 'notes-v1.pdf', format: 'pdf', bytes: pdfFromDocx.bytes }
    );
    assert.equal(crossCmp.mode, 'text-diff');
    assert.ok(crossCmp.limitations.some((l) => l.includes('Cross-format')));
  });

  it('bounds FlateDecode fallback against decompression bombs and supports mid-flight queue cancellation', async () => {
    // Build a synthetic PDF containing a compressed 3 MiB payload (> 2 MiB stream cap)
    const bigPayload = new Uint8Array(3 * 1024 * 1024);
    bigPayload.fill(0x20); // spaces compress down to a few KB
    const cs = new CompressionStream('deflate');
    const compressed = new Uint8Array(
      await new Response(new Blob([bigPayload]).stream().pipeThrough(cs)).arrayBuffer()
    );
    const enc = new TextEncoder();
    const header = enc.encode(
      `%PDF-1.4\n1 0 obj\n<< /Length ${compressed.byteLength} /Filter /FlateDecode >>\nstream\n`
    );
    const footer = enc.encode('\nendstream\nendobj\n%%EOF\n');
    const bombPdf = new Uint8Array(header.length + compressed.length + footer.length);
    bombPdf.set(header, 0);
    bombPdf.set(compressed, header.length);
    bombPdf.set(footer, header.length + compressed.length);

    // Must complete cleanly without OOM or throwing
    const d1Bytes = await serializeDocxBytes(createStarterDocx('notes', 'Safe'));
    const report = await compareDocuments(
      { name: 'safe.docx', format: 'docx', bytes: d1Bytes },
      { name: 'bomb.pdf', format: 'pdf', bytes: bombPdf }
    );
    assert.equal(report.mode, 'text-diff');

    // Mid-flight cooperative cancellation
    const queue = new ConversionQueue(1);
    let sawCancelled = false;
    const jobId = queue.enqueue({
      sourceDocId: 'mid',
      sourceName: 'big.xlsx',
      sourceFormat: 'xlsx',
      targetFormat: 'pdf',
      executor: async ({ token }) => {
        await new Promise((r) => setTimeout(r, 30));
        if (token.isCancelled) sawCancelled = true;
        token.throwIfCancelled();
        return {
          result: {
            sourceFormat: 'xlsx',
            targetFormat: 'pdf',
            mimeType: 'application/pdf',
            bytes: new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d]),
            suggestedFileName: 'big.pdf',
            truncatedUnits: [],
            warnings: [],
          },
        };
      },
    });
    await new Promise((r) => setTimeout(r, 10));
    assert.equal(queue.cancel(jobId, 'User stopped job'), true);
    await queue.waitForIdle();
    assert.equal(sawCancelled, true);
    assert.equal(queue.get(jobId)?.status, 'cancelled');
  });
});
