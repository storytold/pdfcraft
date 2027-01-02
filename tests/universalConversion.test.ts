import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { PDFDocument, StandardFonts } from 'pdf-lib';
import {
  ALL_CONVERSION_INPUT_FORMATS,
  NEVER_PERFECT_DISCLAIMER,
  buildBatchConversionSummary,
  buildConversionPreview,
  getOutputTargetsForInput,
  parseConversionPageRange,
} from '../src/conversion/conversionModel.ts';
import {
  runUniversalConversion,
  validateConversionOutput,
  type ConversionPipelineBridges,
} from '../src/conversion/conversionPipeline.ts';
import { createCancellationSource, DocumentError } from '../src/document/index.ts';
import { serializeDocxBytes } from '../src/docx/docxCodec.ts';
import { createStarterDocx } from '../src/docx/docxModel.ts';
import { serializeXlsxBytes } from '../src/xlsx/xlsxCodec.ts';
import { createStarterWorkbook } from '../src/xlsx/xlsxModel.ts';
import { serializePptxBytes } from '../src/pptx/pptxCodec.ts';
import { createStarterPresentation } from '../src/pptx/pptxModel.ts';

// Minimal valid 1x1 PNG (golden fixture)
const TINY_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
  'base64'
);

// Minimal valid 1x1 JPEG (golden fixture)
const TINY_JPG = Buffer.from(
  '/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////wgALCAABAAEBAREA/8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxA=',
  'base64'
);

// Minimal valid 25-byte VP8L WebP header fixture (golden fixture)
function makeTinyWebp(): Uint8Array {
  const b = new Uint8Array(26);
  b.set(Buffer.from('RIFF'), 0);
  b[4] = 18;
  b.set(Buffer.from('WEBP'), 8);
  b.set(Buffer.from('VP8L'), 12);
  b[16] = 5;
  b[20] = 0x2f; // VP8L signature byte
  b[21] = 0x00; // width = 1
  b[22] = 0x00;
  b[23] = 0x00; // height = 1
  b[24] = 0x00;
  return b;
}

async function makeMultiPagePdf(pageCount: number): Promise<Uint8Array> {
  const doc = await PDFDocument.create();
  const font = await doc.embedFont(StandardFonts.Helvetica);
  for (let i = 0; i < pageCount; i++) {
    const p = doc.addPage([612, 792]);
    p.drawText(`Golden fixture page ${i + 1}`, { x: 72, y: 700, size: 16, font });
  }
  return doc.save();
}

describe('PC-017 Universal Offline Document Conversion (Golden-File Tests)', () => {
  it('registers all 19 supported input formats with honest previews and disclaimers', () => {
    assert.equal(ALL_CONVERSION_INPUT_FORMATS.length, 19);
    for (const fmt of ALL_CONVERSION_INPUT_FORMATS) {
      const targets = getOutputTargetsForInput(fmt);
      assert.ok(targets.includes('pdf'), `${fmt} must support PDF target`);
      assert.ok(targets.includes('original'), `${fmt} must support original format copy`);
      const preview = buildConversionPreview(fmt, 'pdf', {
        pageSize: 'a4',
        orientation: 'landscape',
        marginsPt: 48,
        compression: 'balanced',
        imageQuality: 0.8,
      });
      assert.equal(preview.supported, true);
      assert.equal(preview.pageWidthPt, 842);
      assert.equal(preview.pageHeightPt, 595);
      assert.equal(preview.disclaimer, NEVER_PERFECT_DISCLAIMER);
    }
  });

  it('parses and validates page ranges strictly', () => {
    assert.deepEqual([...parseConversionPageRange('1-2, 4, 2', 5).indices], [0, 1, 3]);
    assert.deepEqual([...parseConversionPageRange('', 3).indices], [0, 1, 2]);
    assert.equal(parseConversionPageRange('3-1', 5).ok, false);
    assert.equal(parseConversionPageRange('1-6', 5).ok, false);
    assert.equal(parseConversionPageRange('0', 5).ok, false);
    assert.equal(parseConversionPageRange('abc', 5).ok, false);
  });

  it('golden-converts DOCX, XLSX, PPTX to PDF, TXT, CSV, and byte-exact originals', async () => {
    const docxBytes = await serializeDocxBytes(createStarterDocx('report', 'Quarterly Report'));
    const xlsxBytes = await serializeXlsxBytes(createStarterWorkbook('budget', 'FY Budget'));
    const pptxBytes = await serializePptxBytes(createStarterPresentation('minimal', 'Deck'));

    // DOCX -> PDF & TXT & Original
    const docxPdf = await runUniversalConversion({
      fileName: 'report.docx',
      bytes: docxBytes,
      target: 'pdf',
      options: { pageSize: 'a4', orientation: 'portrait', compression: 'compact' },
    });
    assert.equal(docxPdf.validation.valid, true);
    assert.equal(docxPdf.primaryArtifact.fileName, 'report.pdf');
    assert.equal(docxPdf.fidelity.disclaimer, NEVER_PERFECT_DISCLAIMER);
    assert.ok(docxPdf.fidelity.preservedElements.length > 0);
    const loadedDocxPdf = await PDFDocument.load(docxPdf.primaryArtifact.bytes);
    assert.equal(Math.round(loadedDocxPdf.getPage(0).getSize().width), 595);

    const docxTxt = await runUniversalConversion({ fileName: 'report.docx', bytes: docxBytes, target: 'txt' });
    assert.equal(docxTxt.validation.valid, true);
    assert.equal(docxTxt.fidelity.rating, 'lossy');
    assert.ok(new TextDecoder().decode(docxTxt.primaryArtifact.bytes).length > 10);

    const docxOrig = await runUniversalConversion({ fileName: 'report.docx', bytes: docxBytes, target: 'original' });
    assert.equal(docxOrig.validation.valid, true);
    assert.deepEqual(Array.from(docxOrig.primaryArtifact.bytes), Array.from(docxBytes));

    // XLSX -> PDF, CSV, TXT
    const xlsxPdf = await runUniversalConversion({ fileName: 'budget.xlsx', bytes: xlsxBytes, target: 'pdf' });
    assert.equal(xlsxPdf.validation.valid, true);
    assert.ok(xlsxPdf.fidelity.droppedElements.some((d) => d.toLowerCase().includes('formula')));

    const xlsxCsv = await runUniversalConversion({
      fileName: 'budget.xlsx',
      bytes: xlsxBytes,
      target: 'csv',
      options: { pageRange: '1' },
    });
    assert.equal(xlsxCsv.validation.valid, true);
    assert.equal(xlsxCsv.fidelity.rating, 'lossy');
    assert.ok(xlsxCsv.fidelity.warnings.some((w) => w.includes('one sheet')));

    // PPTX -> PDF & TXT
    const pptxPdf = await runUniversalConversion({ fileName: 'deck.pptx', bytes: pptxBytes, target: 'pdf' });
    assert.equal(pptxPdf.validation.valid, true);
    assert.ok(pptxPdf.fidelity.droppedElements.some((d) => d.toLowerCase().includes('animation')));

    const pptxTxt = await runUniversalConversion({ fileName: 'deck.pptx', bytes: pptxBytes, target: 'txt' });
    assert.equal(pptxTxt.validation.valid, true);
    assert.ok(new TextDecoder().decode(pptxTxt.primaryArtifact.bytes).length > 5);
  });

  it('golden-converts TXT, CSV, Markdown, and HTML (with XSS/script stripping) to PDF, TXT, and CSV', async () => {
    const enc = new TextEncoder();

    const txtPdf = await runUniversalConversion({
      fileName: 'notes.txt',
      bytes: enc.encode('Offline note line 1\nLine 2 with unicode ☕ — preserved safely'),
      target: 'pdf',
      options: { pageSize: 'legal', orientation: 'landscape', marginsPt: 72 },
    });
    assert.equal(txtPdf.validation.valid, true);
    const legalSize = (await PDFDocument.load(txtPdf.primaryArtifact.bytes)).getPage(0).getSize();
    assert.equal(Math.round(legalSize.width), 1008);
    assert.equal(Math.round(legalSize.height), 612);

    const mdPdf = await runUniversalConversion({
      fileName: 'readme.md',
      bytes: enc.encode('# Title\n\n- Bullet **one**\n- Bullet two\n\n```ts\nconst x = 1;\n```'),
      target: 'pdf',
    });
    assert.equal(mdPdf.validation.valid, true);
    assert.ok(mdPdf.fidelity.preservedElements.some((p) => p.includes('Headings')));

    const csvPdf = await runUniversalConversion({
      fileName: 'sales.csv',
      bytes: enc.encode('Region,Q1,Q2\n"North, US",120,145\nEMEA,98,112'),
      target: 'pdf',
    });
    assert.equal(csvPdf.validation.valid, true);

    const htmlSample = enc.encode(
      '<html><head><style>body{color:red}</style><script>alert("xss")</script></head>' +
        '<body><h1>Summary</h1><table><tr><th>Item</th><th>Qty</th></tr><tr><td>Pen</td><td>4</td></tr></table>' +
        '<iframe src="https://evil.example"></iframe><p>Done &amp; verified.</p></body></html>'
    );
    const htmlPdf = await runUniversalConversion({ fileName: 'page.html', bytes: htmlSample, target: 'pdf' });
    assert.equal(htmlPdf.validation.valid, true);
    assert.ok(htmlPdf.fidelity.warnings.some((w) => w.includes('Stripped')));

    const htmlTxt = await runUniversalConversion({ fileName: 'page.html', bytes: htmlSample, target: 'txt' });
    const extractedTxt = new TextDecoder().decode(htmlTxt.primaryArtifact.bytes);
    assert.ok(extractedTxt.includes('Summary'));
    assert.ok(extractedTxt.includes('Done & verified.'));
    assert.ok(!extractedTxt.includes('alert("xss")'));
    assert.ok(!extractedTxt.includes('evil.example'));

    const htmlCsv = await runUniversalConversion({ fileName: 'page.html', bytes: htmlSample, target: 'csv' });
    assert.equal(htmlCsv.validation.valid, true);
    const csvOut = new TextDecoder().decode(htmlCsv.primaryArtifact.bytes);
    assert.ok(csvOut.includes('Item,Qty'));
    assert.ok(csvOut.includes('Pen,4'));
  });

  it('golden-converts JPG, PNG, WebP (via transcoder bridge) and PDF (page-range, images, TXT)', async () => {
    let sawQuality = 0;
    const mockBridges: ConversionPipelineBridges = {
      imageTranscoder: async ({ quality, targetFormat }) => {
        sawQuality = quality;
        return targetFormat === 'png' ? new Uint8Array(TINY_PNG) : new Uint8Array(TINY_JPG);
      },
      pdfPageRenderer: async ({ pageIndices, quality, scale }) => {
        assert.ok(scale >= 1);
        assert.ok(quality > 0 && quality <= 1);
        return pageIndices.map((idx) => ({ pageIndex: idx, bytes: new Uint8Array(TINY_PNG) }));
      },
    };

    const pngPdf = await runUniversalConversion({
      fileName: 'pixel.png',
      bytes: new Uint8Array(TINY_PNG),
      target: 'pdf',
      options: { pageSize: 'letter', marginsPt: 36 },
    });
    assert.equal(pngPdf.validation.valid, true);

    const jpgPdf = await runUniversalConversion({
      fileName: 'photo.jpg',
      bytes: new Uint8Array(TINY_JPG),
      target: 'pdf',
      options: { pageSize: 'a4', orientation: 'landscape' },
    });
    assert.equal(jpgPdf.validation.valid, true);

    const webpPdf = await runUniversalConversion({
      fileName: 'modern.webp',
      bytes: makeTinyWebp(),
      target: 'pdf',
      options: { imageQuality: 0.72 },
      bridges: mockBridges,
    });
    assert.equal(webpPdf.validation.valid, true);
    assert.equal(sawQuality, 0.72);
    assert.ok(webpPdf.fidelity.warnings.some((w) => w.includes('WebP')));

    // Without transcoder bridge, WebP -> PDF fails honestly
    await assert.rejects(
      () =>
        runUniversalConversion({
          fileName: 'modern.webp',
          bytes: makeTinyWebp(),
          target: 'pdf',
        }),
      (err: unknown) => err instanceof DocumentError && err.code === 'CAPABILITY_UNSUPPORTED'
    );

    // Multi-page PDF -> PDF page-range extraction & original preserved
    const srcPdf = await makeMultiPagePdf(4);
    const subsetPdf = await runUniversalConversion({
      fileName: 'handbook.pdf',
      bytes: srcPdf,
      target: 'pdf',
      options: { pageRange: '2-3', compression: 'compact' },
    });
    assert.equal(subsetPdf.validation.valid, true);
    assert.equal(subsetPdf.validation.unitCount, 2);
    assert.equal((await PDFDocument.load(srcPdf)).getPageCount(), 4);

    // PDF -> multi-page PNG images via bridge
    const pdfImgs = await runUniversalConversion({
      fileName: 'handbook.pdf',
      bytes: srcPdf,
      target: 'png',
      options: { pageRange: '1, 4', imageQuality: 0.9, compression: 'balanced' },
      bridges: mockBridges,
    });
    assert.equal(pdfImgs.artifacts.length, 2);
    assert.equal(pdfImgs.artifacts[0]!.fileName, 'handbook-p1.png');
    assert.equal(pdfImgs.artifacts[1]!.fileName, 'handbook-p4.png');
    assert.equal(pdfImgs.validation.valid, true);

    // PDF -> TXT fallback extracts embedded literal text
    const pdfTxt = await runUniversalConversion({
      fileName: 'handbook.pdf',
      bytes: srcPdf,
      target: 'txt',
    });
    assert.equal(pdfTxt.validation.valid, true);
  });

  it('rejects empty, OLE-encrypted, invalid ranges, and cancelled conversions safely', async () => {
    await assert.rejects(
      () => runUniversalConversion({ fileName: 'empty.pdf', bytes: new Uint8Array(), target: 'pdf' }),
      (err: unknown) => err instanceof DocumentError && err.code === 'CORRUPTED_INPUT'
    );

    const oleHeader = new Uint8Array([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0x00, 0x00]);
    await assert.rejects(
      () => runUniversalConversion({ fileName: 'secret.docx', bytes: oleHeader, target: 'pdf' }),
      (err: unknown) => err instanceof DocumentError && err.code === 'PASSWORD_REQUIRED'
    );

    const csrc = createCancellationSource();
    csrc.cancel('Stopped');
    await assert.rejects(
      () =>
        runUniversalConversion({
          fileName: 'a.txt',
          bytes: new TextEncoder().encode('hello'),
          target: 'pdf',
          cancellationToken: csrc.token,
        }),
      (err: unknown) => err instanceof DocumentError && err.code === 'CANCELLED'
    );

    const badValidation = await validateConversionOutput({
      fileName: 'broken.pdf',
      format: 'pdf',
      mimeType: 'application/pdf',
      bytes: new TextEncoder().encode('not a pdf'),
    });
    assert.equal(badValidation.valid, false);
    assert.ok(badValidation.errors.length > 0);

    const summary = buildBatchConversionSummary([
      { status: 'completed', sourceBytes: 100, outputBytes: 80, artifactCount: 2 },
      { status: 'failed', sourceBytes: 50 },
      { status: 'cancelled', sourceBytes: 25 },
    ]);
    assert.equal(summary.total, 3);
    assert.equal(summary.completed, 1);
    assert.equal(summary.failed, 1);
    assert.equal(summary.cancelled, 1);
    assert.equal(summary.totalArtifacts, 2);
  });
});
