import { describe, expect, test } from 'bun:test';
import {
  PDFArray,
  PDFDict,
  PDFDocument,
  PDFName,
  PDFRawStream,
  PDFRef,
  PDFString,
  StandardFonts,
  decodePDFRawStream,
  rgb,
} from 'pdf-lib';
import {
  applyProPageNumbersCore,
  applyProWatermarkCore,
  auditPdfAccessibilityCore,
  cleanPdfMetadataCore,
  inspectPdfAComplianceCore,
  inspectPdfMetadataCore,
  planBatchRename,
  preparePdfABestEffortCore,
  redactPdfContentCore,
  validateSafeFileName,
} from '../src/pro/proToolsEngine.ts';

// Minimal valid 1x1 black PNG for rasterize-and-destroy test
const TINY_PNG = new Uint8Array([
  137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
  8, 2, 0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 8, 215, 99, 96, 96, 96,
  0, 0, 0, 4, 0, 1, 39, 52, 3, 24, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
]);

async function buildSecretPdf(): Promise<Uint8Array> {
  const doc = await PDFDocument.create();
  doc.setTitle('Secret Title for alice@secret.example');
  doc.setAuthor('Jane Doe 123-45-6789');
  doc.setSubject('Confidential Contract');
  doc.setKeywords(['TOPSECRET-TOKEN']);
  doc.setCreator('PdfCraft Test');

  const font = await doc.embedFont(StandardFonts.Helvetica);
  const page = doc.addPage([612, 792]);
  page.drawText('Employee SSN: 123-45-6789 Email: alice@secret.example', {
    x: 50,
    y: 700,
    size: 12,
    font,
    color: rgb(0, 0, 0),
  });
  page.drawText('Keep this public text visible.', {
    x: 50,
    y: 670,
    size: 12,
    font,
    color: rgb(0, 0, 0),
  });

  // Add annotation containing a secret
  const annot = doc.context.obj({
    Type: 'Annot',
    Subtype: 'Text',
    Rect: [50, 600, 70, 620],
    Contents: PDFString.of('Review note for alice@secret.example and TOPSECRET-TOKEN'),
  });
  page.node.set(PDFName.of('Annots'), doc.context.obj([doc.context.register(annot)]));

  // Add XMP metadata with secret
  const xmp = `<x:xmpmeta><dc:title>TOPSECRET-TOKEN</dc:title></x:xmpmeta>`;
  doc.catalog.set(
    PDFName.of('Metadata'),
    doc.context.register(
      doc.context.stream(new TextEncoder().encode(xmp), {
        Type: PDFName.of('Metadata'),
        Subtype: PDFName.of('XML'),
      })
    )
  );

  // Add PieceInfo & JavaScript action for metadata-clean & PDF/A tests
  doc.catalog.set(PDFName.of('PieceInfo'), doc.context.obj({ Private: PDFString.of('tracker') }));
  doc.catalog.set(
    PDFName.of('Names'),
    doc.context.obj({
      JavaScript: doc.context.obj({ Names: [PDFString.of('init'), doc.context.obj({ S: 'JavaScript', JS: PDFString.of('app.alert(1)') })] }),
    })
  );

  // Explicitly test a hex-encoded text stream as well on page 2
  const page2 = doc.addPage([612, 792]);
  const hexSecret = Array.from('HEXSECRET-99')
    .map((c) => c.charCodeAt(0).toString(16).padStart(2, '0'))
    .join('')
    .toUpperCase();
  const hexStream = doc.context.flateStream(`BT /F1 12 Tf 50 700 Td <${hexSecret}> Tj ET`);
  page2.node.set(PDFName.of('Resources'), doc.context.obj({ Font: { F1: font.ref } }));
  page2.node.set(PDFName.of('Contents'), doc.context.register(hexStream));

  return doc.save();
}

function collectAllDecodedStreamText(doc: PDFDocument): string {
  const parts: string[] = [];
  for (let i = 0; i < doc.getPageCount(); i++) {
    const c = doc.getPage(i).node.get(PDFName.of('Contents'));
    const resolved = c instanceof PDFRef ? doc.context.lookup(c) : c;
    const list: PDFRawStream[] = [];
    if (resolved instanceof PDFRawStream) list.push(resolved);
    else if (resolved instanceof PDFArray) {
      for (let k = 0; k < resolved.size(); k++) {
        const it = resolved.get(k);
        const s = it instanceof PDFRef ? doc.context.lookup(it) : it;
        if (s instanceof PDFRawStream) list.push(s);
      }
    }
    for (const s of list) {
      const dec = decodePDFRawStream(s).decode();
      const raw = new TextDecoder('latin1').decode(dec);
      parts.push(raw);
      const hexMatches = raw.matchAll(/<([0-9A-Fa-f]{2,})>/g);
      for (const m of hexMatches) {
        const hex = m[1]!;
        let text = '';
        for (let h = 0; h + 1 < hex.length; h += 2) {
          text += String.fromCharCode(parseInt(hex.slice(h, h + 2), 16));
        }
        parts.push(text);
      }
    }
  }
  return parts.join('\n');
}

describe('PC-026 Professional PdfCraft Tools — Security & Integrity', () => {
  test('verified irreversible redaction removes underlying stream, hex, annotation & metadata secrets', async () => {
    const origFetch = globalThis.fetch;
    let fetchCalls = 0;
    globalThis.fetch = (async () => {
      fetchCalls++;
      throw new Error('Network forbidden in pro toolkit!');
    }) as unknown as typeof fetch;

    try {
      const srcBytes = await buildSecretPdf();

      // Must reject without explicit irreversible confirmation
      await expect(
        redactPdfContentCore(srcBytes, {
          mode: 'content-scrub',
          terms: ['TOPSECRET-TOKEN'],
          confirmedIrreversible: false,
        })
      ).rejects.toThrow(/confirmation/i);

      const res = await redactPdfContentCore(srcBytes, {
        mode: 'content-scrub',
        terms: ['TOPSECRET-TOKEN', 'HEXSECRET-99'],
        patterns: ['email', 'ssn'],
        replacementToken: '[REDACTED]',
        scrubMetadata: true,
        scrubAnnotations: true,
        confirmedIrreversible: true,
      });

      expect(res.verification.verifiedClean).toBe(true);
      expect(res.verification.remainingMatches).toEqual([]);
      expect(res.verification.removedStreamMatches).toBeGreaterThanOrEqual(3);
      expect(res.verification.removedAnnotationMatches).toBeGreaterThanOrEqual(2);
      expect(res.verification.removedMetadataMatches).toBeGreaterThanOrEqual(3);

      // Independently reopen & decode EVERY stream to confirm content is genuinely destroyed
      const reopened = await PDFDocument.load(res.bytes);
      const streamDump = collectAllDecodedStreamText(reopened);
      expect(streamDump).not.toContain('123-45-6789');
      expect(streamDump).not.toContain('alice@secret.example');
      expect(streamDump).not.toContain('HEXSECRET-99');
      // Verify hex-encoded secret is gone even as raw hex
      const hexNeedle = Array.from('HEXSECRET-99').map((c) => c.charCodeAt(0).toString(16).padStart(2, '0')).join('').toUpperCase();
      expect(streamDump.toUpperCase()).not.toContain(hexNeedle);
      // Public non-redacted text stays intact
      expect(streamDump).toContain('Keep this public text visible.');

      // Verify raw output PDF bytes do not contain secret literals
      const rawText = new TextDecoder('latin1').decode(res.bytes);
      expect(rawText).not.toContain('TOPSECRET-TOKEN');
      expect(rawText).not.toContain('123-45-6789');
      expect(rawText).not.toContain('alice@secret.example');
      expect(fetchCalls).toBe(0);
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  test('rasterize-and-destroy redaction removes original streams, annotations & metadata completely', async () => {
    const srcBytes = await buildSecretPdf();
    const res = await redactPdfContentCore(srcBytes, {
      mode: 'rasterize-pages',
      terms: ['TOPSECRET-TOKEN', '123-45-6789'],
      rasterizedPages: [
        { pageIndex: 0, imageBytes: TINY_PNG, format: 'png', widthPt: 612, heightPt: 792 },
        { pageIndex: 1, imageBytes: TINY_PNG, format: 'png', widthPt: 612, heightPt: 792 },
      ],
      confirmedIrreversible: true,
    });

    expect(res.verification.verifiedClean).toBe(true);
    expect(res.verification.rasterizedPageCount).toBe(2);

    const reopened = await PDFDocument.load(res.bytes);
    const annots = reopened.getPage(0).node.Annots();
    expect(annots ? annots.size() : 0).toBe(0);
    expect(reopened.catalog.has(PDFName.of('Metadata'))).toBe(false);
    const streamDump = collectAllDecodedStreamText(reopened);
    expect(streamDump).not.toContain('123-45-6789');
    expect(streamDump).not.toContain('Keep this public text visible.');
    const rawDump = new TextDecoder('latin1').decode(res.bytes);
    expect(rawDump).not.toContain('TOPSECRET-TOKEN');
    expect(rawDump).not.toContain('alice@secret.example');
  });

  test('metadata cleanup strips Info dict, XMP, PieceInfo, JavaScript & verifies clean after reload', async () => {
    const srcBytes = await buildSecretPdf();
    const before = await inspectPdfMetadataCore(srcBytes);
    expect(before.author).toContain('Jane Doe');
    expect(before.hasXmpMetadata).toBe(true);
    expect(before.hasPieceInfo).toBe(true);
    expect(before.hasJavaScript).toBe(true);

    await expect(
      cleanPdfMetadataCore(srcBytes, {
        stripInfoDict: true,
        stripXmpMetadata: true,
        stripPieceInfo: true,
        stripJavaScript: true,
        stripEmbeddedFiles: false,
        stripAnnotations: false,
        confirmedDestructive: false,
      })
    ).rejects.toThrow(/confirmation/i);

    const cleaned = await cleanPdfMetadataCore(srcBytes, {
      stripInfoDict: true,
      stripXmpMetadata: true,
      stripPieceInfo: true,
      stripJavaScript: true,
      stripEmbeddedFiles: true,
      stripAnnotations: true,
      confirmedDestructive: true,
    });

    expect(cleaned.verifiedClean).toBe(true);
    expect(cleaned.after.title).toBe('');
    expect(cleaned.after.author).toBe('');
    expect(cleaned.after.hasXmpMetadata).toBe(false);
    expect(cleaned.after.hasPieceInfo).toBe(false);
    expect(cleaned.after.hasJavaScript).toBe(false);
    expect(cleaned.after.annotationCount).toBe(0);
  });

  test('batch rename preserves extensions, resolves collisions, blocks unsafe/reserved names & provides undo map', () => {
    expect(validateSafeFileName('safe_report-1.pdf').ok).toBe(true);
    expect(validateSafeFileName('../escape.pdf').ok).toBe(false);
    expect(validateSafeFileName('CON.pdf').ok).toBe(false);
    expect(validateSafeFileName('bad:name.pdf').ok).toBe(false);

    const plan = planBatchRename(
      [
        { id: '1', name: 'Draft Contract.pdf' },
        { id: '2', name: 'Draft Contract.pdf' },
        { id: '3', name: 'notes.docx' },
      ],
      ['doc_01.pdf'],
      {
        pattern: 'doc_{nn}',
        caseMode: 'lower',
        startNumber: 1,
        dateLabel: '2027-01-02',
      }
    );

    expect(plan.blockedCount).toBe(0);
    expect(plan.collisionCount).toBe(1);
    expect(plan.items[0]?.proposedName).toBe('doc_01 (2).pdf');
    expect(plan.items[1]?.proposedName).toBe('doc_02.pdf');
    expect(plan.items[2]?.proposedName).toBe('doc_03.docx'); // Extension preserved!
    expect(plan.undoMap.length).toBe(3);

    const blockedPlan = planBatchRename(
      [{ id: 'b', name: 'file.pdf' }],
      [],
      { pattern: '../evil' }
    );
    expect(blockedPlan.blockedCount).toBe(1);
    expect(blockedPlan.items[0]?.blockedReason).toContain('traversal');
  });

  test('PDF/A check stays strictly honest and prepare strips forbidden JS + adds XMP pdfaid packet', async () => {
    const srcBytes = await buildSecretPdf();
    const before = await inspectPdfAComplianceCore(srcBytes);
    expect(before.canClaimFullCertification).toBe(false);
    expect(before.overallStatus).toBe('non-compliant');
    expect(before.blockers.some((b) => /JavaScript/i.test(b))).toBe(true);
    expect(before.blockers.some((b) => /pdfaid/i.test(b))).toBe(true);

    const prepared = await preparePdfABestEffortCore(srcBytes);
    expect(prepared.reportAfter.canClaimFullCertification).toBe(false); // Never lies about veraPDF
    expect(prepared.reportAfter.checks.find((c) => c.id === 'no-js')?.status).toBe('pass');
    expect(prepared.reportAfter.checks.find((c) => c.id === 'xmp-pdfaid')?.status).toBe('pass');
  });

  test('accessibility audit distinguishes bare untagged PDFs from tagged accessible PDFs', async () => {
    const bareDoc = await PDFDocument.create();
    bareDoc.addPage([612, 792]);
    const bareBytes = await bareDoc.save();
    const bareReport = await auditPdfAccessibilityCore(bareBytes);
    expect(bareReport.isTagged).toBe(false);
    expect(bareReport.score).toBeLessThan(50);

    const taggedDoc = await PDFDocument.create();
    taggedDoc.setTitle('Accessible Annual Report');
    taggedDoc.catalog.set(PDFName.of('Lang'), PDFString.of('en-US'));
    taggedDoc.catalog.set(PDFName.of('MarkInfo'), taggedDoc.context.obj({ Marked: true }));
    taggedDoc.catalog.set(PDFName.of('StructTreeRoot'), taggedDoc.context.obj({ Type: 'StructTreeRoot' }));
    taggedDoc.catalog.set(PDFName.of('ViewerPreferences'), taggedDoc.context.obj({ DisplayDocTitle: true }));
    taggedDoc.addPage([612, 792]);
    const taggedBytes = await taggedDoc.save();
    const taggedReport = await auditPdfAccessibilityCore(taggedBytes);
    expect(taggedReport.isTagged).toBe(true);
    expect(taggedReport.hasLang).toBe(true);
    expect(taggedReport.score).toBeGreaterThan(bareReport.score);
    expect(taggedReport.score).toBe(100);
  });

  test('watermark and page numbering produce valid PDFs honoring skipFirstPage and page ranges', async () => {
    const doc = await PDFDocument.create();
    doc.addPage([612, 792]);
    doc.addPage([612, 792]);
    doc.addPage([612, 792]);
    const src = await doc.save();

    const wm = await applyProWatermarkCore(src, {
      text: 'DRAFT',
      fontSize: 48,
      opacity: 0.25,
      rotationDeg: 45,
      color: '#B91C1C',
      skipFirstPage: true,
      pageRange: '1-3',
    });
    expect(wm.pageCount).toBe(3);
    expect(wm.stampedPages).toBe(2);
    const wmDoc = await PDFDocument.load(wm.bytes);
    expect(wmDoc.getPageCount()).toBe(3);

    const pn = await applyProPageNumbersCore(wm.bytes, {
      template: 'Page {page} of {total}',
      position: 'bottom-center',
      fontSize: 10,
      color: '#111827',
      startNumber: 1,
      marginPt: 24,
      skipFirstPage: true,
    });
    expect(pn.pageCount).toBe(3);
    expect(pn.numberedPages).toBe(2);
    const pnDump = collectAllDecodedStreamText(await PDFDocument.load(pn.bytes));
    expect(pnDump).toContain('Page 2 of 3');
    expect(pnDump).toContain('Page 3 of 3');
    expect(pnDump).not.toContain('Page 1 of 3');
  });
});
