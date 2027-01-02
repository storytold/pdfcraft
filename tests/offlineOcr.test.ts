import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { PDFDocument } from 'pdf-lib';
import {
  createOcrCancellationToken,
  getBuiltinEnglishTemplates,
  recognizePixelBuffer,
  renderBitmapTextScene,
  runOcrBatchJob,
} from '../src/ocr/ocrEngine.ts';
import {
  DEFAULT_OCR_LANGUAGE_PACKS,
  canRunOcrForLanguage,
  evaluateOcrAccuracy,
  evaluateOcrMemoryBudget,
  generateSearchablePdfBytes,
  parseOcrPageRange,
  validateLanguagePackBytes,
} from '../src/ocr/ocrModel.ts';

const TINY_PNG_DATA_URL =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';

function makeSyntheticTraineddata(entryCount = 2): Uint8Array {
  const headerLen = 4 + entryCount * 8;
  const bytes = new Uint8Array(headerLen + 64);
  const view = new DataView(bytes.buffer);
  view.setUint32(0, entryCount, true);
  // Entry 0 starts immediately after header
  view.setInt32(4, headerLen, true);
  view.setInt32(8, 0, true);
  // Entry 1 absent (-1)
  view.setInt32(12, -1, true);
  view.setInt32(16, -1, true);
  return bytes;
}

describe('PC-020 Language Pack Architecture & Honest Gating', () => {
  it('enforces honest availability for eng, hin, and guj (no false support claims)', () => {
    const byCode = new Map(DEFAULT_OCR_LANGUAGE_PACKS.map((p) => [p.code, p]));
    const eng = byCode.get('eng');
    const hin = byCode.get('hin');
    const guj = byCode.get('guj');

    assert.ok(eng && hin && guj);
    assert.equal(eng.availability, 'built-in-basic');
    assert.equal(canRunOcrForLanguage(eng), true);

    assert.equal(hin.availability, 'pack-required');
    assert.equal(canRunOcrForLanguage(hin), false);

    assert.equal(guj.availability, 'pack-required');
    assert.equal(canRunOcrForLanguage(guj), false);
  });

  it('validates imported .pcocr and Tesseract .traineddata packs offline and rejects corrupt inputs', async () => {
    const templates = getBuiltinEnglishTemplates().slice(0, 5);
    const validPcocr = new TextEncoder().encode(
      JSON.stringify({
        schemaVersion: 1,
        code: 'eng',
        name: 'English Test',
        script: 'Latin',
        license: 'MIT',
        glyphs: templates,
      })
    );
    const pcocrRes = await validateLanguagePackBytes('eng-test.pcocr', validPcocr);
    assert.equal(pcocrRes.ok, true);
    assert.equal(pcocrRes.meta?.availability, 'imported-active');
    assert.ok(pcocrRes.meta?.sha256 && pcocrRes.meta.sha256.length >= 8);

    // Valid Tesseract .traineddata container
    const tdRes = await validateLanguagePackBytes('hin.traineddata', makeSyntheticTraineddata(2));
    assert.equal(tdRes.ok, true);
    assert.equal(tdRes.meta?.code, 'hin');
    assert.equal(tdRes.meta?.availability, 'imported-native-pending');

    // Reject path traversal, empty, missing license, and bad traineddata header
    assert.equal((await validateLanguagePackBytes('../evil.pcocr', validPcocr)).ok, false);
    assert.equal((await validateLanguagePackBytes('empty.pcocr', new Uint8Array(0))).ok, false);
    assert.equal(
      (
        await validateLanguagePackBytes(
          'bad.pcocr',
          new TextEncoder().encode(JSON.stringify({ schemaVersion: 1, code: 'hin', name: 'Hindi', glyphs: templates }))
        )
      ).ok,
      false
    );
    assert.equal(
      (await validateLanguagePackBytes('corrupt.traineddata', new Uint8Array(64).fill(0xff))).ok,
      false
    );
  });
});

describe('PC-020 Documented English Test Corpus Accuracy & Degradation', () => {
  it('measures CER, WER, confidence, and latency across clean, receipt, and shadowed English pages', () => {
    const corpus: Array<{
      id: string;
      lines: string[];
      shadow?: boolean;
      lowLight?: boolean;
    }> = [
      {
        id: 'clean-memo',
        lines: ['PDFCRAFT OFFLINE OCR', 'NO CLOUD SERVICES', 'PRIVACY FIRST'],
      },
      {
        id: 'receipt-totals',
        lines: ['CORNER COFFEE', 'DATE 2027-01-01', 'CORTADO $4.50', 'TOTAL $13.50'],
      },
      {
        id: 'shadowed-low-light',
        lines: ['LOW LIGHT SCAN TEST', 'SHADOW REMOVAL OK'],
        shadow: true,
        lowLight: true,
      },
    ];

    let totalCharDist = 0;
    let totalChars = 0;
    let totalWordDist = 0;
    let totalWords = 0;

    console.log('[PC-020 MEASURED OCR CORPUS — eng / pdfcraft-glyph-eng-v1]');
    for (const sample of corpus) {
      const buf = renderBitmapTextScene(sample.lines, {
        scale: 4,
        shadow: sample.shadow,
        lowLight: sample.lowLight,
      });
      const result = recognizePixelBuffer(buf, { pageNumber: 1, language: 'eng' });
      const reference = sample.lines.join(' ');
      const metrics = evaluateOcrAccuracy(reference, result.text);

      totalCharDist += metrics.charDistance;
      totalChars += metrics.charCount;
      totalWordDist += metrics.wordDistance;
      totalWords += metrics.wordCount;

      console.log(
        `  ${sample.id}: charAcc=${(metrics.charAccuracy * 100).toFixed(1)}% wordAcc=${(
          metrics.wordAccuracy * 100
        ).toFixed(1)}% CER=${(metrics.cer * 100).toFixed(1)}% avgConf=${result.averageConfidence}% time=${result.processingMs}ms`
      );

      assert.ok(result.lines.length >= sample.lines.length - 1);
      assert.ok(metrics.charAccuracy >= 0.85, `${sample.id} charAcc=${metrics.charAccuracy} text="${result.text}"`);
      assert.ok(result.averageConfidence >= 70);
    }

    const overallCharAcc = 1 - totalCharDist / Math.max(1, totalChars);
    const overallWordAcc = 1 - totalWordDist / Math.max(1, totalWords);
    console.log(
      `  OVERALL: charAcc=${(overallCharAcc * 100).toFixed(1)}% wordAcc=${(
        overallWordAcc * 100
      ).toFixed(1)}%`
    );
    assert.ok(overallCharAcc >= 0.9);
  });
});

describe('PC-020 Batch Jobs, Cancellation, Memory Budget & Searchable PDF', () => {
  it('runs sequential multi-page OCR with low-memory release callback and supports mid-job cancellation', async () => {
    const released: number[] = [];
    const token = createOcrCancellationToken();
    const phases: string[] = [];

    const fullJob = await runOcrBatchJob({
      pageNumbers: [1, 2],
      language: 'eng',
      maxDimensionPx: 1400,
      token,
      loadPageBuffer: async (p) => renderBitmapTextScene([`PAGE ${p} HELLO`], { scale: 3 }),
      onReleasePage: (p) => released.push(p),
      onProgress: (prog) => phases.push(`${prog.status}:${prog.completedPages}/${prog.totalPages}`),
    });

    assert.equal(fullJob.status, 'completed');
    assert.equal(fullJob.results.length, 2);
    assert.deepEqual(released, [1, 2]);
    assert.ok(fullJob.results[0].text.includes('PAGE 1'));
    assert.ok(fullJob.results[1].text.includes('PAGE 2'));
    assert.ok(phases.length >= 3);

    // Mid-job cancellation test
    const cancelToken = createOcrCancellationToken();
    const cancelledJob = await runOcrBatchJob({
      pageNumbers: [1, 2, 3],
      language: 'eng',
      token: cancelToken,
      loadPageBuffer: async (p) => {
        if (p === 2) cancelToken.cancel();
        return renderBitmapTextScene([`PAGE ${p}`], { scale: 3 });
      },
      onProgress: () => {},
    });
    assert.equal(cancelledJob.status, 'cancelled');
    assert.equal(cancelledJob.results.length, 1);

    // Memory budgets & page range parsing
    assert.equal(evaluateOcrMemoryBudget({ deviceMemoryGb: 2, hardwareConcurrency: 2 }).profile, 'low-memory');
    assert.equal(evaluateOcrMemoryBudget({ deviceMemoryGb: 8, hardwareConcurrency: 8 }).profile, 'high-performance');
    assert.deepEqual(parseOcrPageRange('1-2, 4', 5), [1, 2, 4]);
    assert.throws(() => parseOcrPageRange('9', 3));
  });

  it('builds a searchable PDF with invisible text layer, honors corrections, and warns on non-WinAnsi Unicode', async () => {
    const buf = renderBitmapTextScene(['INVOICE 2027', 'TOTAL $99.00'], { scale: 3 });
    const ocr = recognizePixelBuffer(buf, { pageNumber: 1, language: 'eng' });

    const out = await generateSearchablePdfBytes(
      [
        {
          imageDataUrl: TINY_PNG_DATA_URL,
          imageWidth: buf.width,
          imageHeight: buf.height,
          ocr,
          correctedText: 'INVOICE 2027\nTOTAL $99.00\nहिन्दी नमस्ते',
        },
      ],
      'Invoice Searchable.pdf'
    );

    assert.equal(new TextDecoder().decode(out.bytes.slice(0, 5)), '%PDF-');
    assert.ok(out.embeddedLineCount >= 2);
    assert.ok(out.warnings.length >= 1, 'Expected WinAnsi warning for Devanagari characters');

    const parsed = await PDFDocument.load(out.bytes);
    assert.equal(parsed.getPageCount(), 1);
    assert.equal(parsed.getCreator(), 'PdfCraft Offline OCR');
    assert.equal(parsed.getTitle(), 'Invoice Searchable');
  });

  it('rejects poisoned .pcocr glyph features, control-char names, and invalid .traineddata offsets', async () => {
    const good = getBuiltinEnglishTemplates()[0];
    const enc = (obj: unknown) => new TextEncoder().encode(JSON.stringify(obj));

    // Out-of-range feature value (1.5)
    const badRange = {
      schemaVersion: 1,
      code: 'eng',
      name: 'Poisoned Range',
      script: 'Latin',
      license: 'MIT',
      glyphs: [{ char: 'A', aspect: 0.7, features: [1.5, ...good.features.slice(1)] }],
    };
    assert.equal((await validateLanguagePackBytes('bad-range.pcocr', enc(badRange))).ok, false);

    // Non-numeric / null feature value (JSON serialization of NaN produces null)
    const badType = {
      schemaVersion: 1,
      code: 'eng',
      name: 'Poisoned Null',
      script: 'Latin',
      license: 'MIT',
      glyphs: [{ char: 'A', aspect: 0.7, features: [null, ...good.features.slice(1)] }],
    };
    assert.equal((await validateLanguagePackBytes('bad-null.pcocr', enc(badType))).ok, false);

    // Oversized glyph char string
    const badChar = {
      schemaVersion: 1,
      code: 'eng',
      name: 'Long Char',
      script: 'Latin',
      license: 'MIT',
      glyphs: [{ char: 'X'.repeat(32), aspect: 0.7, features: good.features }],
    };
    assert.equal((await validateLanguagePackBytes('bad-char.pcocr', enc(badChar))).ok, false);

    // Control char in filename
    assert.equal(
      (await validateLanguagePackBytes('evil\u0000.traineddata', makeSyntheticTraineddata(2))).ok,
      false
    );

    // .traineddata entry offset pointing inside header (0 < headerLen)
    const insideHeader = makeSyntheticTraineddata(2);
    new DataView(insideHeader.buffer).setInt32(4, 4, true);
    assert.equal((await validateLanguagePackBytes('eng.traineddata', insideHeader)).ok, false);

    // .traineddata entry with invalid non-zero upper 32-bit offset
    const badUpper = makeSyntheticTraineddata(2);
    new DataView(badUpper.buffer).setInt32(8, 1, true);
    assert.equal((await validateLanguagePackBytes('eng.traineddata', badUpper)).ok, false);

    // Blank white page should return cleanly with empty lines and warning
    const blank = { data: new Uint8ClampedArray(200 * 100 * 4).fill(255), width: 200, height: 100 };
    const blankRes = recognizePixelBuffer(blank, { pageNumber: 1, language: 'eng' });
    assert.equal(blankRes.lines.length, 0);
    assert.equal(blankRes.averageConfidence, 0);
    assert.ok(blankRes.warnings.length >= 1);

    // Batch job failure surfaces cleanly without throwing
    const failToken = createOcrCancellationToken();
    const failedJob = await runOcrBatchJob({
      pageNumbers: [1],
      language: 'eng',
      token: failToken,
      loadPageBuffer: async () => {
        throw new Error('Synthetic decode failure');
      },
      onProgress: () => {},
    });
    assert.equal(failedJob.status, 'failed');
    assert.match(failedJob.error ?? '', /Synthetic decode failure/);
  });
});

