import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  ALL_DOCUMENT_FORMATS,
  DocumentError,
  InMemoryDocumentSource,
  InMemoryTempFileManager,
  buildConflictFileName,
  containsPdfEncryptMarker,
  createCancellationSource,
  createDocumentAdapterRegistry,
  detectDocumentFormat,
  readImageDimensions,
  type PdfEngineBridge,
  type PdfBridgeOpenInfo,
  type DocumentEditOperation,
  type CancellationToken,
} from '../src/document/index.ts';

function makeFakeZip(entries: string[]): Uint8Array {
  const encoder = new TextEncoder();
  const parts: Uint8Array[] = [];
  for (const name of entries) {
    const nameBytes = encoder.encode(name);
    const header = new Uint8Array(30 + nameBytes.length);
    header[0] = 0x50;
    header[1] = 0x4b;
    header[2] = 0x03;
    header[3] = 0x04;
    header[26] = nameBytes.length & 0xff;
    header[27] = (nameBytes.length >> 8) & 0xff;
    header.set(nameBytes, 30);
    parts.push(header);
  }
  const total = parts.reduce((acc, p) => acc + p.length, 0);
  const out = new Uint8Array(total);
  let offset = 0;
  for (const p of parts) {
    out.set(p, offset);
    offset += p.length;
  }
  return out;
}

function makeFakePng(width: number, height: number): Uint8Array {
  const out = new Uint8Array(24);
  out.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
  out.set([0x00, 0x00, 0x00, 0x0d], 8);
  out.set([0x49, 0x48, 0x44, 0x52], 12); // IHDR
  out[16] = (width >>> 24) & 0xff;
  out[17] = (width >>> 16) & 0xff;
  out[18] = (width >>> 8) & 0xff;
  out[19] = width & 0xff;
  out[20] = (height >>> 24) & 0xff;
  out[21] = (height >>> 16) & 0xff;
  out[22] = (height >>> 8) & 0xff;
  out[23] = height & 0xff;
  return out;
}

function makeFakeJpeg(width: number, height: number): Uint8Array {
  return new Uint8Array([
    0xff, 0xd8, // SOI
    0xff, 0xc0, // SOF0
    0x00, 0x0b, // length
    0x08, // precision
    (height >> 8) & 0xff, height & 0xff,
    (width >> 8) & 0xff, width & 0xff,
    0x03, 0x01, 0x11, 0x00,
    0xff, 0xd9, // EOI
  ]);
}

function makeFakeWebpVP8X(width: number, height: number): Uint8Array {
  const out = new Uint8Array(30);
  out.set([0x52, 0x49, 0x46, 0x46], 0); // RIFF
  out.set([0x57, 0x45, 0x42, 0x50], 8); // WEBP
  out.set([0x56, 0x50, 0x38, 0x58], 12); // VP8X
  const w = width - 1;
  const h = height - 1;
  out[24] = w & 0xff;
  out[25] = (w >> 8) & 0xff;
  out[26] = (w >> 16) & 0xff;
  out[27] = h & 0xff;
  out[28] = (h >> 8) & 0xff;
  out[29] = (h >> 16) & 0xff;
  return out;
}

function makeMockPdfBridge(): PdfEngineBridge & { closedHandles: number[]; trimmedHandles: number[]; shouldPanic?: boolean } {
  const docs = new Map<number, { bytes: Uint8Array; pageCount: number; text: string[] }>();
  let nextId = 1;
  const bridge = {
    engineName: 'mock-rust-mobile-session',
    closedHandles: [] as number[],
    trimmedHandles: [] as number[],
    shouldPanic: false,
    async open(bytes: Uint8Array, password?: string, token?: CancellationToken): Promise<PdfBridgeOpenInfo> {
      token?.throwIfCancelled();
      if (bridge.shouldPanic) throw new Error('simulated Rust panic');
      const raw = new TextDecoder('latin1').decode(bytes);
      const encrypted = /\/Encrypt\b/.test(raw);
      if (encrypted && !password) {
        throw new DocumentError('PASSWORD_REQUIRED', 'Password required');
      }
      if (encrypted && password !== 'secret') {
        throw new DocumentError('INVALID_PASSWORD', 'Wrong password');
      }
      const id = nextId++;
      docs.set(id, {
        bytes: bytes.slice(),
        pageCount: 2,
        text: ['Hello PdfCraft page one', 'Second page with invoice total 420'],
      });
      return {
        handleId: id,
        pageCount: 2,
        title: 'Sample PDF',
        encrypted,
        allowsPrinting: true,
        allowsCopying: true,
        allowsAnnotations: true,
      };
    },
    async extractPageText(handleId: number, pageIndex: number, token?: CancellationToken): Promise<string> {
      token?.throwIfCancelled();
      return docs.get(handleId)?.text[pageIndex] ?? '';
    },
    async search(handleId: number, query: string) {
      const d = docs.get(handleId)!;
      const hits: Array<{ unitIndex: number; offset: number; length: number; snippet: string }> = [];
      d.text.forEach((t, idx) => {
        const at = t.toLowerCase().indexOf(query.toLowerCase());
        if (at >= 0) hits.push({ unitIndex: idx, offset: at, length: query.length, snippet: t });
      });
      return hits;
    },
    async applyEdit(handleId: number, operation: DocumentEditOperation, token?: CancellationToken) {
      token?.throwIfCancelled();
      const d = docs.get(handleId)!;
      if (operation.type === 'delete_page') d.pageCount = Math.max(1, d.pageCount - 1);
      const updated = new TextEncoder().encode(`%PDF-1.7\n%edit:${operation.type}`);
      d.bytes = updated;
      return { bytes: updated, pageCount: d.pageCount, description: `Applied ${operation.type}` };
    },
    async save(handleId: number, token?: CancellationToken) {
      token?.throwIfCancelled();
      return docs.get(handleId)!.bytes.slice();
    },
    releaseMemory(handleId: number) {
      bridge.trimmedHandles.push(handleId);
    },
    async close(handleId: number) {
      bridge.closedHandles.push(handleId);
      docs.delete(handleId);
    },
  };
  return bridge;
}

function makeTestRegistry(pdfBridge = makeMockPdfBridge()) {
  const registry = createDocumentAdapterRegistry({
    pdfBridge,
    textToPdf: async (title, text, token) => {
      token?.throwIfCancelled();
      return {
        bytes: new TextEncoder().encode(`%PDF-1.7\n%title:${title}\n${text}`),
        pageCount: 1,
      };
    },
    imageToPdf: async (bytes, fmt, title, token) => {
      token?.throwIfCancelled();
      return {
        bytes: new TextEncoder().encode(`%PDF-1.7\n%img:${fmt}:${title}:${bytes.length}`),
        pageCount: 1,
      };
    },
  });
  return { registry, pdfBridge };
}

describe('PC-003 Unified Document Adapter Architecture', () => {
  it('registers all 11 required formats', () => {
    const { registry } = makeTestRegistry();
    const registered = new Set(registry.registeredFormats());
    for (const fmt of ALL_DOCUMENT_FORMATS) {
      assert.equal(registered.has(fmt), true, `Missing adapter for format: ${fmt}`);
    }
  });

  it('detects formats via magic bytes, OOXML structure, and OLE encryption headers', () => {
    const pdf = detectDocumentFormat(new TextEncoder().encode('%PDF-1.7\n1 0 obj << /Encrypt 2 0 R >>'), 'unknown.bin');
    assert.equal(pdf?.format, 'pdf');
    assert.equal(pdf?.maybeEncrypted, true);

    const docx = detectDocumentFormat(makeFakeZip(['[Content_Types].xml', 'word/document.xml']), 'renamed.bin');
    assert.equal(docx?.format, 'docx');
    assert.equal(docx?.detectedBy, 'zip_structure');

    const xlsx = detectDocumentFormat(makeFakeZip(['[Content_Types].xml', 'xl/workbook.xml']), 'data.bin');
    assert.equal(xlsx?.format, 'xlsx');

    const pptx = detectDocumentFormat(makeFakeZip(['[Content_Types].xml', 'ppt/presentation.xml']), 'deck.bin');
    assert.equal(pptx?.format, 'pptx');

    const oleDocx = detectDocumentFormat(
      new Uint8Array([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0x00]),
      'locked.docx'
    );
    assert.equal(oleDocx?.format, 'docx');
    assert.equal(oleDocx?.maybeEncrypted, true);

    assert.equal(detectDocumentFormat(makeFakePng(320, 240), 'a.bin')?.format, 'png');
    assert.equal(detectDocumentFormat(makeFakeJpeg(640, 480), 'a.bin')?.format, 'jpg');
    assert.equal(detectDocumentFormat(makeFakeWebpVP8X(800, 600), 'a.bin')?.format, 'webp');
  });

  it('reports honest, non-uniform capabilities across formats', () => {
    const { registry } = makeTestRegistry();
    const pdfCaps = registry.capabilitiesFor('pdf');
    const docxCaps = registry.capabilitiesFor('docx');
    const xlsxCaps = registry.capabilitiesFor('xlsx');
    const txtCaps = registry.capabilitiesFor('txt');
    const pngCaps = registry.capabilitiesFor('png');

    assert.equal(pdfCaps.annotations, 'full');
    assert.equal(pdfCaps.search, 'full');

    // PC-013 upgraded DOCX, PC-014 upgraded XLSX, and PC-015 upgraded PPTX to native partial editing & PDF conversion.
    assert.equal(docxCaps.nativeEditing, 'partial');
    assert.equal(docxCaps.pdfConversion, 'partial');
    assert.equal(xlsxCaps.nativeEditing, 'partial');
    assert.equal(xlsxCaps.pdfConversion, 'partial');
    assert.equal(xlsxCaps.search, 'full');
    assert.equal(registry.canConvert('docx', 'pdf'), true);
    assert.equal(registry.canConvert('xlsx', 'pdf'), true);
    assert.equal(registry.canConvert('xlsx', 'csv'), true);
    assert.equal(registry.canConvert('pptx', 'pdf'), true);
    assert.equal(registry.capabilitiesFor('pptx').nativeEditing, 'partial');
    assert.equal(registry.capabilitiesFor('pptx').search, 'full');

    assert.equal(txtCaps.nativeEditing, 'full');
    assert.equal(registry.canConvert('txt', 'pdf'), true);
    assert.equal(registry.canConvert('markdown', 'html'), true);
    assert.equal(registry.canConvert('png', 'pdf'), true);
    assert.equal(pngCaps.search, 'none');
    assert.equal(pngCaps.annotations, 'none');
  });

  it('opens, previews, searches, edits, undoes, saves, detects conflicts, trims, and closes PDF via bridge', async () => {
    const { registry, pdfBridge } = makeTestRegistry();
    const tempFiles = new InMemoryTempFileManager();
    const source = new InMemoryDocumentSource({
      id: 'pdf-1',
      displayName: 'invoice.pdf',
      bytes: new TextEncoder().encode('%PDF-1.7\nbody'),
    });

    const session = await registry.open(source, { tempFiles });
    assert.equal(session.format, 'pdf');
    assert.equal(session.unitCount, 2);

    const preview = await session.preview({ unitIndex: 0 });
    assert.match(preview.textSnippet ?? '', /PdfCraft page one/);

    const hits = await session.search('invoice');
    assert.equal(hits.length, 1);
    assert.equal(hits[0].unitIndex, 1);

    const editor = session.editor;
    assert.ok(editor);
    const edit = await editor.apply({ type: 'delete_page', page: 1 });
    assert.equal(edit.applied, true);
    assert.equal(session.isDirty, true);
    assert.equal(session.unitCount, 1);

    assert.equal(await editor.undo(), true);
    assert.equal(session.unitCount, 2);
    assert.equal(await editor.redo(), true);

    // Concurrent external write triggers conflict copy instead of silent overwrite
    await source.simulateExternalWrite(new TextEncoder().encode('%PDF-1.7\nexternal-change'));
    const conflictRes = await session.save({ conflictPolicy: 'keep_both_conflict_copy', deviceTag: 'tab' });
    assert.equal(conflictRes.status, 'conflict_copy_created');
    assert.equal(source.conflictCopies.size, 1);

    const saved = await session.save({ conflictPolicy: 'overwrite' });
    assert.equal(saved.status, 'saved');
    assert.equal(session.isDirty, false);

    session.releaseMemory();
    assert.equal(pdfBridge.trimmedHandles.length, 1);

    await session.close();
    assert.equal(session.isClosed, true);
    assert.equal(pdfBridge.closedHandles.length, 1);
    await assert.rejects(() => session.preview(), (err: unknown) => err instanceof DocumentError && err.code === 'SESSION_CLOSED');
  });

  it('handles encrypted PDF passwords, native panics, and temp file scrubbing', async () => {
    const { registry, pdfBridge } = makeTestRegistry();
    const tempFiles = new InMemoryTempFileManager();
    const encryptedSource = new InMemoryDocumentSource({
      id: 'enc-pdf',
      displayName: 'secret.pdf',
      bytes: new TextEncoder().encode('%PDF-1.7\n<< /Encrypt 1 0 R >>'),
    });

    await assert.rejects(
      () => registry.open(encryptedSource, { tempFiles }),
      (err: unknown) => err instanceof DocumentError && err.code === 'PASSWORD_REQUIRED'
    );

    await assert.rejects(
      () => registry.open(encryptedSource, { password: 'wrong', tempFiles }),
      (err: unknown) => err instanceof DocumentError && err.code === 'INVALID_PASSWORD'
    );
    assert.equal(tempFiles.listActive().length, 0);

    const session = await registry.open(encryptedSource, { password: 'secret', tempFiles });
    assert.equal(tempFiles.listActive().length, 1);
    assert.equal(tempFiles.listActive()[0].sensitive, true);
    await session.close();
    assert.equal(tempFiles.listActive().length, 0);

    pdfBridge.shouldPanic = true;
    await assert.rejects(
      () => registry.open(encryptedSource, { password: 'secret' }),
      (err: unknown) => err instanceof DocumentError && err.code === 'ENGINE_PANIC'
    );
  });

  it('supports editing, searching, conflict policies, and PDF conversion on text-family formats', async () => {
    const { registry } = makeTestRegistry();
    const source = new InMemoryDocumentSource({
      id: 'md-1',
      displayName: 'notes.md',
      bytes: new TextEncoder().encode('# Architecture\nOffline PDF tools work locally.'),
    });

    const session = await registry.open(source);
    assert.equal(session.format, 'markdown');

    const hits = await session.search('offline', { wholeWords: true });
    assert.equal(hits.length, 1);
    assert.equal(hits[0].unitIndex, 1);

    await session.editor!.apply({ type: 'append_text', text: '\nSecond line added.' });
    assert.equal(session.isDirty, true);

    await source.simulateExternalWrite(new TextEncoder().encode('# Architecture\nModified on tablet.'));
    const saveConflict = await session.save({ conflictPolicy: 'keep_both_conflict_copy', deviceTag: 'phone' });
    assert.equal(saveConflict.status, 'conflict_copy_created');
    assert.ok(saveConflict.conflictCopyUri);
    assert.equal(source.conflictCopies.size, 1);

    await assert.rejects(
      () => session.save({ conflictPolicy: 'abort_and_report' }),
      (err: unknown) => err instanceof DocumentError && err.code === 'SAVE_CONFLICT'
    );

    const overwritten = await session.save({ conflictPolicy: 'overwrite' });
    assert.equal(overwritten.status, 'saved');
    assert.equal(session.isDirty, false);

    const stages: string[] = [];
    const html = await session.exporter.export('html');
    assert.match(new TextDecoder().decode(html.bytes), /<h1>Architecture<\/h1>/);

    const pdf = await registry.convert({
      source,
      targetFormat: 'pdf',
      onProgress: (p) => stages.push(p.stage),
    });
    assert.equal(pdf.targetFormat, 'pdf');
    assert.ok(stages.length >= 2);
    assert.ok(new TextDecoder().decode(pdf.bytes).startsWith('%PDF-1.7'));
  });

  it('strips scripts in HTML preview/PDF export and enforces cancellation', async () => {
    const { registry } = makeTestRegistry();
    const htmlSource = new InMemoryDocumentSource({
      id: 'html-1',
      displayName: 'page.html',
      bytes: new TextEncoder().encode('<html><body><script>alert(1)</script><p>Safe text</p></body></html>'),
    });

    const session = await registry.open(htmlSource);
    const preview = await session.preview();
    assert.equal(preview.textSnippet?.includes('alert'), false);
    assert.match(preview.textSnippet ?? '', /Safe text/);

    const cancelSrc = createCancellationSource();
    cancelSrc.cancel('User cancelled');
    await assert.rejects(
      () => registry.convert({ source: htmlSource, targetFormat: 'pdf', cancellationToken: cancelSrc.token }),
      (err: unknown) => err instanceof DocumentError && err.code === 'CANCELLED'
    );
  });

  it('inspects OOXML Office containers honestly and blocks macros on PPTX', async () => {
    const { registry } = makeTestRegistry();
    const pptxSource = new InMemoryDocumentSource({
      id: 'deck-1',
      displayName: 'pitch.pptx',
      bytes: makeFakeZip(['[Content_Types].xml', 'ppt/presentation.xml', 'ppt/vbaProject.bin']),
    });

    const session = await registry.open(pptxSource);
    assert.equal(session.format, 'pptx');
    assert.equal(session.editor, null); // Interactive editing lives in PptxEditorWorkspace
    const preview = await session.preview();
    assert.equal(preview.metadata.hasMacros, true);
    assert.equal(preview.metadata.macrosExecuted, false);

    // Unsupported target format (e.g. PPTX -> CSV) remains cleanly rejected
    await assert.rejects(
      () => registry.convert({ source: pptxSource, targetFormat: 'csv' }),
      (err: unknown) => err instanceof DocumentError && err.code === 'CAPABILITY_UNSUPPORTED'
    );

    const exported = await session.exporter.export('pptx');
    assert.equal(exported.targetFormat, 'pptx');
    assert.equal(exported.bytes.byteLength, pptxSource.sizeBytes);
  });

  it('parses JPG/PNG/WebP headers safely and converts images to PDF', async () => {
    const { registry } = makeTestRegistry();
    assert.deepEqual(readImageDimensions(makeFakePng(320, 240), 'png'), { width: 320, height: 240 });
    assert.deepEqual(readImageDimensions(makeFakeJpeg(640, 480), 'jpg'), { width: 640, height: 480 });
    assert.deepEqual(readImageDimensions(makeFakeWebpVP8X(800, 600), 'webp'), { width: 800, height: 600 });

    const pngSource = new InMemoryDocumentSource({
      id: 'img-1',
      displayName: 'scan.png',
      bytes: makeFakePng(1024, 768),
    });

    const session = await registry.open(pngSource);
    const preview = await session.preview();
    assert.deepEqual(preview.dimensions, { width: 1024, height: 768 });
    assert.equal(session.editor, null);

    await assert.rejects(
      () => session.search('ocr'),
      (err: unknown) => err instanceof DocumentError && err.code === 'CAPABILITY_UNSUPPORTED'
    );

    const pdf = await registry.convert({ source: pngSource, targetFormat: 'pdf' });
    assert.equal(pdf.targetFormat, 'pdf');
    assert.equal(pdf.suggestedFileName, 'scan.pdf');
  });

  it('enforces read-only permissions, conflict naming, and orphan temp file sweeping', async () => {
    const { registry } = makeTestRegistry();
    const roSource = new InMemoryDocumentSource({
      id: 'ro-1',
      displayName: 'readonly.txt',
      bytes: new TextEncoder().encode('immutable'),
      permissions: { canRead: false },
    });
    await assert.rejects(
      () => registry.open(roSource),
      (err: unknown) => err instanceof DocumentError && err.code === 'PERMISSION_DENIED'
    );

    const conflictName = buildConflictFileName('report.pdf', Date.UTC(2026, 11, 30, 12, 0, 5), 'pixel8');
    assert.equal(conflictName, 'report (conflict 20261230_120005 pixel8).pdf');

    const tmp = new InMemoryTempFileManager();
    tmp.create({ sessionId: 's1', prefix: 'print', extension: 'pdf', mimeType: 'application/pdf', bytes: new Uint8Array([1, 2, 3]), sensitive: true });
    assert.equal(tmp.listActive().length, 1);
    assert.equal(tmp.sweepOrphans(0, Date.now() + 10_000), 1);
    assert.equal(tmp.listActive().length, 0);
  });

  it('rejects unlocking encrypted OLE Office files even when a password is supplied', async () => {
    const { registry } = makeTestRegistry();
    const lockedDocx = new InMemoryDocumentSource({
      id: 'locked-docx',
      displayName: 'confidential.docx',
      bytes: new Uint8Array([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0x00, 0x00]),
    });

    await assert.rejects(
      () => registry.open(lockedDocx),
      (err: unknown) => err instanceof DocumentError && err.code === 'PASSWORD_REQUIRED'
    );
    await assert.rejects(
      () => registry.open(lockedDocx, { password: 'secret' }),
      (err: unknown) => err instanceof DocumentError && err.code === 'CAPABILITY_UNSUPPORTED'
    );
  });

  it('validates replace_range bounds strictly and enforces readOnly save guards', async () => {
    const { registry } = makeTestRegistry();
    const txtSource = new InMemoryDocumentSource({
      id: 'txt-bounds',
      displayName: 'bounds.txt',
      bytes: new TextEncoder().encode('Hello world'),
    });

    const editable = await registry.open(txtSource);
    const editor = editable.editor;
    assert.ok(editor);

    for (const bad of [
      { type: 'replace_range' as const, start: -1, end: 2, replacement: 'x' },
      { type: 'replace_range' as const, start: 5, end: 2, replacement: 'x' },
      { type: 'replace_range' as const, start: 0, end: 99, replacement: 'x' },
      { type: 'replace_range' as const, start: 1.5, end: 3, replacement: 'x' },
    ]) {
      await assert.rejects(
        () => editor.apply(bad),
        (err: unknown) => err instanceof DocumentError && err.code === 'CORRUPTED_INPUT' && err.recoverable
      );
    }
    const valid = await editor.apply({ type: 'replace_range', start: 6, end: 11, replacement: 'PdfCraft' });
    assert.equal(valid.applied, true);
    const preview = await editable.preview();
    assert.equal(preview.textSnippet, 'Hello PdfCraft');
    await editable.close();

    // readOnly session on a writable source must reject save() with PERMISSION_DENIED.
    const roText = await registry.open(txtSource, { readOnly: true });
    assert.equal(roText.editor, null);
    await assert.rejects(
      () => roText.save(),
      (err: unknown) => err instanceof DocumentError && err.code === 'PERMISSION_DENIED'
    );
    await roText.close();

    const pdfSource = new InMemoryDocumentSource({
      id: 'pdf-ro',
      displayName: 'ro.pdf',
      bytes: new TextEncoder().encode('%PDF-1.7\nbody'),
    });
    const roPdf = await registry.open(pdfSource, { readOnly: true });
    assert.equal(roPdf.editor, null);
    await assert.rejects(
      () => roPdf.save(),
      (err: unknown) => err instanceof DocumentError && err.code === 'PERMISSION_DENIED'
    );
    await roPdf.close();
  });

  it('reads source bytes only once through registry open() and convert()', async () => {
    const { registry } = makeTestRegistry();
    let openReads = 0;
    const base = new InMemoryDocumentSource({
      id: 'single-read',
      displayName: 'memo.txt',
      bytes: new TextEncoder().encode('single read check'),
    });
    const countedSource = {
      id: base.id,
      uri: base.uri,
      displayName: base.displayName,
      permissions: base.permissions,
      getVersion: () => base.getVersion(),
      readBytes: async (token?: CancellationToken) => {
        openReads++;
        return base.readBytes(token);
      },
      writeBytes: base.writeBytes?.bind(base),
      writeConflictCopy: base.writeConflictCopy?.bind(base),
    };

    const session = await registry.open(countedSource);
    assert.equal(openReads, 1);
    await session.close();

    openReads = 0;
    const converted = await registry.convert({ source: countedSource, targetFormat: 'pdf' });
    assert.equal(converted.targetFormat, 'pdf');
    assert.equal(openReads, 1);
  });

  it('parses minimal 25-byte VP8L WebP headers, reports partial WebP PDF conversion, and bounds /Encrypt scans', () => {
    const { registry } = makeTestRegistry();
    assert.equal(registry.capabilitiesFor('webp').pdfConversion, 'partial');

    // Minimal 25-byte lossless WebP (VP8L) with width=16, height=8
    const vp8l = new Uint8Array(25);
    vp8l.set([0x52, 0x49, 0x46, 0x46], 0); // RIFF
    vp8l.set([0x57, 0x45, 0x42, 0x50], 8); // WEBP
    vp8l.set([0x56, 0x50, 0x38, 0x4c], 12); // VP8L
    vp8l[20] = 0x2f; // signature byte
    const w = 16 - 1;
    const h = 8 - 1;
    vp8l[21] = w & 0xff;
    vp8l[22] = ((w >> 8) & 0x3f) | ((h & 0x03) << 6);
    vp8l[23] = (h >> 2) & 0xff;
    vp8l[24] = (h >> 10) & 0x0f;
    assert.deepEqual(readImageDimensions(vp8l, 'webp'), { width: 16, height: 8 });

    // Large >2 MB PDF buffer: detects /Encrypt in trailer window and rejects /Encrypted false positive
    const bigPdf = new Uint8Array(2 * 1024 * 1024 + 512);
    bigPdf.set(new TextEncoder().encode('%PDF-1.7\n/Encrypted (false)\n'), 0);
    assert.equal(containsPdfEncryptMarker(bigPdf), false);
    bigPdf.set(new TextEncoder().encode('trailer << /Encrypt 9 0 R >>'), bigPdf.length - 40);
    assert.equal(containsPdfEncryptMarker(bigPdf), true);
  });
});
