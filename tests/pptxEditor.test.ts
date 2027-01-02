import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  SLIDE_SIZE_16_9,
  SLIDE_SIZE_4_3,
  addObjectToSlide,
  addSlideToPresentation,
  applyLayoutToSlide,
  computePresentationStats,
  createPptxHistory,
  createStarterPresentation,
  deleteObjectFromSlide,
  deleteSlideFromPresentation,
  duplicateSlideInPresentation,
  inchesToEmu,
  makeTextParagraph,
  moveSlideInPresentation,
  nextPptxId,
  pushPptxHistory,
  redoPptxHistory,
  reorderObjectLayer,
  replaceTextInPresentation,
  setObjectPlainText,
  setSlideDimensions,
  undoPptxHistory,
  updateObjectOnSlide,
  type PptxTemplateKind,
} from '../src/pptx/pptxModel.ts';
import {
  measurePptxFidelity,
  parsePptxBytes,
  serializePptxBytes,
} from '../src/pptx/pptxCodec.ts';
import { exportPptxToPdf } from '../src/pptx/pptxPdfExport.ts';
import {
  appendPptxVersionCheckpoint,
  clearPptxRecoverySnapshot,
  listPptxVersionCheckpoints,
  loadPptxRecoverySnapshot,
  savePptxRecoverySnapshot,
} from '../src/pptx/pptxRecovery.ts';
import {
  DocxEngineError,
  decodeUtf8,
  encodeUtf8,
  readOpcZip,
  writeOpcZip,
} from '../src/docx/opcZip.ts';
import {
  DocumentAdapterRegistry,
  InMemoryDocumentSource,
  OfficeDocumentAdapter,
} from '../src/document/index.ts';
import { PDFDocument } from 'pdf-lib';

// Valid 1x1 PNG (RGBA blue pixel) for golden image embedding & PDF round-trip tests
const TINY_PNG = new Uint8Array([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
  0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
  0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
  0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
  0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41,
  0x54, 0x78, 0x9c, 0x63, 0x28, 0x65, 0xf4, 0xff,
  0x00, 0x05, 0xfe, 0x02, 0xfe, 0xa3, 0x6c, 0x8d,
  0x1c, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
  0x44, 0xae, 0x42, 0x60, 0x82,
]);

// Minimal in-memory localStorage mock for Node/Bun unit tests
function installMockLocalStorage() {
  const store = new Map<string, string>();
  const mock: Storage = {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(k: string) {
      return store.get(k) ?? null;
    },
    key(i: number) {
      return Array.from(store.keys())[i] ?? null;
    },
    removeItem(k: string) {
      store.delete(k);
    },
    setItem(k: string, v: string) {
      store.set(k, v);
    },
  };
  (globalThis as unknown as { localStorage: Storage }).localStorage = mock;
  return store;
}

describe('PC-015 Native PPTX Presentation Editor', () => {
  it('round-trips all 4 starter templates at 100.0% fidelity and exports valid PDFs', async () => {
    const templates: PptxTemplateKind[] = ['pitch', 'proposal', 'minimal', 'blank'];
    for (const tpl of templates) {
      const pres = createStarterPresentation(tpl, `Golden ${tpl}`);
      const bytes = await serializePptxBytes(pres);
      const reparsed = await parsePptxBytes(bytes);
      const fidelity = measurePptxFidelity(pres, reparsed);

      assert.equal(fidelity.overallPct, 100, `Template ${tpl} fidelity: ${JSON.stringify(fidelity)}`);
      assert.equal(fidelity.dimensionsMatch, true);
      assert.equal(fidelity.mastersPreserved, true);
      assert.equal(reparsed.slides.length, pres.slides.length);

      const pdfRes = await exportPptxToPdf(reparsed, { includeNotesPages: false });
      assert.equal(decodeUtf8(pdfRes.bytes.subarray(0, 5)), '%PDF-');
      assert.equal(pdfRes.pageCount, pres.slides.length);

      const loadedPdf = await PDFDocument.load(pdfRes.bytes);
      assert.equal(loadedPdf.getPageCount(), pres.slides.length);
      const firstSize = loadedPdf.getPage(0).getSize();
      assert.ok(Math.abs(firstSize.width - 960) < 2, `Expected 16:9 width ~960pt, got ${firstSize.width}`);
      assert.ok(Math.abs(firstSize.height - 540) < 2, `Expected 16:9 height ~540pt, got ${firstSize.height}`);
    }
  });

  it('supports import -> edit -> export -> reopen for text, shapes, images, tables, layers, layouts, dimensions, and notes', async () => {
    const original = createStarterPresentation('minimal', 'Golden Edit Deck');
    const origBytes = await serializePptxBytes(original);
    let pres = await parsePptxBytes(origBytes);

    // 1. Add, duplicate, move, and delete slides
    let addRes = addSlideToPresentation(pres, 'twoColumn', 0);
    pres = addRes.presentation;
    assert.equal(pres.slides.length, 3);

    const dupRes = duplicateSlideInPresentation(pres, 1);
    pres = dupRes.presentation;
    assert.equal(pres.slides.length, 4);

    const moveRes = moveSlideInPresentation(pres, 2, 1);
    pres = moveRes.presentation;

    const delRes = deleteSlideFromPresentation(pres, 3);
    pres = delRes.presentation;
    assert.equal(pres.slides.length, 3);

    // 2. Edit text, formatting, background, transition, and speaker notes
    const titleObj = pres.slides[0]!.objects.find((o) => o.placeholderType === 'ctrTitle')!;
    pres = updateObjectOnSlide(pres, 0, titleObj.id, (o) => {
      const updated = setObjectPlainText(o, 'Edited Keynote Title');
      if (updated.kind === 'text') {
        updated.paragraphs[0]!.runs[0]!.bold = true;
        updated.paragraphs[0]!.runs[0]!.italic = true;
        updated.paragraphs[0]!.runs[0]!.underline = true;
        updated.paragraphs[0]!.runs[0]!.colorHex = '2563EB';
        updated.paragraphs[0]!.runs[0]!.fontSizePt = 38;
      }
      return updated;
    });
    pres.slides[0]!.backgroundHex = 'F1F5F9';
    pres.slides[0]!.transition = { kind: 'push', durationMs: 420 };
    pres.slides[0]!.notes = 'Edited speaker note line 1\nLine 2 with details';

    // 3. Add shape, image, and table
    const shapeId = nextPptxId('shape');
    pres = addObjectToSlide(pres, 0, {
      id: shapeId,
      kind: 'shape',
      name: 'Callout Diamond',
      preset: 'diamond',
      xEmu: inchesToEmu(1.5),
      yEmu: inchesToEmu(4.5),
      wEmu: inchesToEmu(1.6),
      hEmu: inchesToEmu(1.2),
      fillHex: '0F766E',
      strokeHex: '0F172A',
      strokeWidthPt: 2,
      paragraphs: [makeTextParagraph('NEW', { bold: true, colorHex: 'FFFFFF', fontSizePt: 14, align: 'ctr' })],
    });

    const mediaId = nextPptxId('img');
    pres.media.set(mediaId, {
      id: mediaId,
      partName: 'ppt/media/golden1.png',
      mimeType: 'image/png',
      ext: 'png',
      bytes: TINY_PNG,
    });
    pres = addObjectToSlide(pres, 0, {
      id: nextPptxId('pic'),
      kind: 'image',
      name: 'Logo Pixel',
      mediaId,
      altText: 'Brand Mark',
      xEmu: inchesToEmu(9.2),
      yEmu: inchesToEmu(0.6),
      wEmu: inchesToEmu(1.4),
      hEmu: inchesToEmu(1.4),
    });

    pres = addObjectToSlide(pres, 1, {
      id: nextPptxId('tbl'),
      kind: 'table',
      name: 'Metrics',
      xEmu: inchesToEmu(1),
      yEmu: inchesToEmu(2),
      wEmu: inchesToEmu(6),
      hEmu: inchesToEmu(2.4),
      headerRow: true,
      borderHex: 'CBD5E1',
      rows: [
        [{ text: 'Metric', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF' }, { text: 'Value', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF' }],
        [{ text: 'Score', fillHex: 'FFFFFF', colorHex: '0F172A' }, { text: '99%', fillHex: 'ECFDF5', colorHex: '047857' }],
      ],
    });

    // 4. Position, resize, and reorder layers
    pres = updateObjectOnSlide(pres, 0, shapeId, (o) => ({
      ...o,
      xEmu: inchesToEmu(2.2),
      wEmu: inchesToEmu(2.1),
    }));
    pres = reorderObjectLayer(pres, 0, shapeId, 'back');
    assert.equal(pres.slides[0]!.objects[0]!.id, shapeId);

    // 5. Switch layout & resize slide dimensions 16:9 -> 4:3
    pres = applyLayoutToSlide(pres, 2, 'sectionHeader');
    pres = setSlideDimensions(pres, SLIDE_SIZE_4_3.widthEmu, SLIDE_SIZE_4_3.heightEmu, true);

    // 6. Export -> Reopen -> Verify everything survived intact
    const savedBytes = await serializePptxBytes(pres);
    const reopened = await parsePptxBytes(savedBytes);

    assert.equal(reopened.slides.length, 3);
    assert.equal(reopened.slideWidthEmu, SLIDE_SIZE_4_3.widthEmu);
    assert.equal(reopened.slideHeightEmu, SLIDE_SIZE_4_3.heightEmu);
    assert.equal(reopened.slides[0]!.backgroundHex, 'F1F5F9');
    assert.equal(reopened.slides[0]!.transition.kind, 'push');
    assert.equal(reopened.slides[0]!.notes, 'Edited speaker note line 1\nLine 2 with details');
    assert.equal(reopened.media.size, 1);

    const reopenedImage = reopened.slides[0]!.objects.find((o) => o.kind === 'image');
    assert.ok(reopenedImage);
    const reopenedAsset = reopened.media.get(reopenedImage.mediaId);
    assert.ok(reopenedAsset);
    assert.deepEqual(Array.from(reopenedAsset.bytes), Array.from(TINY_PNG));

    const reopenedTitle = reopened.slides[0]!.objects.find((o) => o.placeholderType === 'ctrTitle');
    assert.ok(reopenedTitle && reopenedTitle.kind === 'text');
    assert.equal(reopenedTitle.paragraphs[0]!.runs[0]!.text, 'Edited Keynote Title');
    assert.equal(reopenedTitle.paragraphs[0]!.runs[0]!.bold, true);
    assert.equal(reopenedTitle.paragraphs[0]!.runs[0]!.italic, true);
    assert.equal(reopenedTitle.paragraphs[0]!.runs[0]!.underline, true);
    assert.equal(reopenedTitle.paragraphs[0]!.runs[0]!.colorHex, '2563EB');

    const reopenedTable = reopened.slides[1]!.objects.find((o) => o.kind === 'table');
    assert.ok(reopenedTable && reopenedTable.kind === 'table');
    assert.equal(reopenedTable.rows[1]![1]!.text, '99%');
    // 16:9 (13.333") -> 4:3 (10") scales x/w by 0.75: 6" -> 4.5" (4,114,800 EMU), y=2" (1,828,800 EMU), h=2.4" (2,194,560 EMU)
    assert.ok(Math.abs(reopenedTable.wEmu - inchesToEmu(4.5)) < 1000, `Expected ~4.5" width after 4:3 scale, got ${reopenedTable.wEmu}`);
    assert.ok(Math.abs(reopenedTable.hEmu - inchesToEmu(2.4)) < 1000, `Expected ~2.4" height, got ${reopenedTable.hEmu}`);
    assert.ok(Math.abs(reopenedTable.yEmu - inchesToEmu(2)) < 1000, `Expected ~2" y offset, got ${reopenedTable.yEmu}`);
    assert.equal(reopenedTable.rows[0]![0]!.fillHex, '0F172A', 'Header cell fill must not be shadowed by border color');
    assert.equal(reopenedTable.rows[1]![1]!.fillHex, 'ECFDF5', 'Body cell fill must round-trip cleanly');

    // Verify layer ordering preserved (diamond remained first object in spTree)
    assert.equal(reopened.slides[0]!.objects[0]!.kind, 'shape');

    // Verify PDF export includes notes page and matches 4:3 dimensions (720 x 540 pt)
    const pdfRes = await exportPptxToPdf(reopened, { includeNotesPages: true });
    const pdfDoc = await PDFDocument.load(pdfRes.bytes);
    assert.ok(pdfDoc.getPageCount() >= 4, 'Expected 3 slides + at least 1 notes page');
    assert.ok(Math.abs(pdfDoc.getPage(0).getSize().width - 720) < 2);
    assert.ok(Math.abs(pdfDoc.getPage(0).getSize().height - 540) < 2);

    // Undo / redo + find/replace checks
    let hist = createPptxHistory(original);
    hist = pushPptxHistory(hist, pres);
    assert.equal(undoPptxHistory(hist).present.slides.length, original.slides.length);
    assert.equal(redoPptxHistory(undoPptxHistory(hist)).present.slides.length, 3);

    const replaced = replaceTextInPresentation(reopened, 'Edited Keynote Title', 'Final Keynote');
    assert.equal(replaced.replacements, 1);

    const afterDelete = deleteObjectFromSlide(reopened, 0, reopened.slides[0]!.objects[0]!.id);
    assert.equal(afterDelete.slides[0]!.objects.length, reopened.slides[0]!.objects.length - 1);
  });

  it('preserves slide masters, relationships, raw animations, charts, SmartArt, and strips VBA macros with warnings', async () => {
    const base = createStarterPresentation('minimal', 'Complex Deck');
    const baseBytes = await serializePptxBytes(base);
    const { entries } = await readOpcZip(baseBytes);

    // Inject raw chart part, comment part, macro payload, external relationship, SmartArt & <p:timing> animation
    const customChartBytes = encodeUtf8('<c:chartSpace><c:customMarker val="preserve-me"/></c:chartSpace>');
    entries.set('ppt/charts/chart1.xml', customChartBytes);
    entries.set('ppt/comments/comment1.xml', encodeUtf8('<p:cmLst/>'));
    entries.set('ppt/vbaProject.bin', new Uint8Array([0xde, 0xad, 0xbe, 0xef]));

    const slide1Rels = decodeUtf8(entries.get('ppt/slides/_rels/slide1.xml.rels')!).replace(
      '</Relationships>',
      `  <Relationship Id="rId90" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="../charts/chart1.xml"/>
  <Relationship Id="rId91" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com" TargetMode="External"/>
</Relationships>`
    );
    entries.set('ppt/slides/_rels/slide1.xml.rels', encodeUtf8(slide1Rels));

    const timingBlock = `<p:timing><p:tnLst><p:par><p:cTn id="1" presetClass="entr" presetID="16"><p:childTnLst/></p:cTn></p:par></p:tnLst></p:timing>`;
    const smartArtFrame = `<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="99" name="Diagram"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="500000" y="500000"/><a:ext cx="3000000" cy="2000000"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/diagram"><dgm:relIds/></a:graphicData></a:graphic></p:graphicFrame>`;
    const slide1Xml = decodeUtf8(entries.get('ppt/slides/slide1.xml')!)
      .replace('</p:spTree>', `${smartArtFrame}</p:spTree>`)
      .replace('</p:sld>', `${timingBlock}</p:sld>`);
    entries.set('ppt/slides/slide1.xml', encodeUtf8(slide1Xml));

    const complexBytes = await writeOpcZip(entries, true);
    const parsed = await parsePptxBytes(complexBytes);

    const codes = new Set(parsed.warnings.map((w) => w.code));
    assert.equal(codes.has('MACRO_STRIPPED'), true);
    assert.equal(codes.has('EXTERNAL_LINK_DETECTED'), true);
    assert.equal(codes.has('COMMENT_NOTES_PRESERVED'), true);
    assert.equal(codes.has('SMARTART_PRESERVED'), true);
    assert.equal(codes.has('COMPLEX_ANIMATION_PRESERVED'), true);
    assert.ok(parsed.slides[0]!.animations?.rawTimingXml?.includes('presetID="16"'));

    // Re-save and confirm macros are stripped while chart XML, slide master, and animation timing stay byte-for-byte intact
    const resaved = await serializePptxBytes(parsed);
    const reopenedZip = await readOpcZip(resaved);
    assert.equal(reopenedZip.entries.has('ppt/vbaProject.bin'), false, 'VBA macro must be stripped on save');
    assert.deepEqual(
      Array.from(reopenedZip.entries.get('ppt/charts/chart1.xml')!),
      Array.from(customChartBytes),
      'Chart XML must be preserved byte-for-byte'
    );
    assert.equal(reopenedZip.entries.has('ppt/slideMasters/slideMaster1.xml'), true);
    assert.ok(decodeUtf8(reopenedZip.entries.get('ppt/slides/slide1.xml')!).includes('presetID="16"'));
    assert.ok(decodeUtf8(reopenedZip.entries.get('ppt/slides/_rels/slide1.xml.rels')!).includes('rId90'));
  });

  it('enforces OOXML security limits (OLE2 encrypted, XXE/DTD, path traversal)', async () => {
    const ole = new Uint8Array([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0x00, 0x00]);
    await assert.rejects(
      () => parsePptxBytes(ole),
      (err: unknown) => err instanceof DocxEngineError && err.code === 'ENCRYPTED_OOXML'
    );

    const xxeEntries = new Map<string, Uint8Array>([
      ['[Content_Types].xml', encodeUtf8('<Types/>')],
      ['ppt/presentation.xml', encodeUtf8('<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><p:presentation/>')],
    ]);
    const xxeZip = await writeOpcZip(xxeEntries, true);
    await assert.rejects(
      () => parsePptxBytes(xxeZip),
      (err: unknown) => err instanceof DocxEngineError && err.code === 'XXE_DETECTED'
    );

    const badPathEntries = new Map<string, Uint8Array>([
      ['../evil.xml', encodeUtf8('<evil/>')],
    ]);
    await assert.rejects(
      () => writeOpcZip(badPathEntries, false),
      (err: unknown) => err instanceof DocxEngineError && err.code === 'PATH_TRAVERSAL'
    );
  });

  it('integrates with OfficeDocumentAdapter (preview, search, export PDF & PPTX)', async () => {
    const pres = createStarterPresentation('pitch', 'Adapter Deck');
    const bytes = await serializePptxBytes(pres);
    const registry = new DocumentAdapterRegistry().register(new OfficeDocumentAdapter());
    const source = new InMemoryDocumentSource({
      id: 'pptx-adapter-1',
      displayName: 'review.pptx',
      bytes,
    });

    const session = await registry.open(source);
    assert.equal(session.format, 'pptx');
    assert.equal(session.permissions.canWrite, true);
    assert.equal(registry.canConvert('pptx', 'pdf'), true);

    const preview = await session.preview();
    assert.match(preview.textSnippet ?? '', /Quarterly Business Review/);

    const hits = await session.search('EMEA');
    assert.ok(hits.length >= 1);

    const pdfExport = await session.exporter.export('pdf');
    assert.equal(pdfExport.targetFormat, 'pdf');
    assert.equal(decodeUtf8(pdfExport.bytes.subarray(0, 5)), '%PDF-');

    const pptxExport = await session.exporter.export('pptx');
    assert.equal(pptxExport.targetFormat, 'pptx');
    assert.equal(pptxExport.bytes.byteLength, bytes.byteLength);
  });

  it('persists and restores PPTX recovery snapshots and version checkpoints', () => {
    installMockLocalStorage();
    const pres = createStarterPresentation('minimal', 'Recovery Deck');
    const saved = savePptxRecoverySnapshot('doc-p1', 'recovery.pptx', pres);
    assert.equal(saved, true);

    const loaded = loadPptxRecoverySnapshot('doc-p1');
    assert.ok(loaded);
    assert.equal(loaded.slideCount, pres.slides.length);
    assert.equal(loaded.presentation.metadata.title, 'Recovery Deck');

    const cps = appendPptxVersionCheckpoint('doc-p1', 'Before polish', pres);
    assert.equal(cps.length, 1);
    assert.equal(listPptxVersionCheckpoints('doc-p1').length, 1);

    clearPptxRecoverySnapshot('doc-p1');
    assert.equal(loadPptxRecoverySnapshot('doc-p1'), null);
  });

  it('benchmarks a 40-slide deck with shapes, tables, text, and notes', async () => {
    const t0 = performance.now();
    let pres = createStarterPresentation('blank', 'Large 40-Slide Deck');
    for (let i = 1; i < 40; i++) {
      const added = addSlideToPresentation(pres, i % 3 === 0 ? 'twoColumn' : 'titleContent');
      pres = added.presentation;
      pres.slides[added.newIndex]!.notes = `Speaker note for slide ${i + 1} with talking points.`;
      if (i % 4 === 0) {
        pres = addObjectToSlide(pres, added.newIndex, {
          id: nextPptxId('tbl'),
          kind: 'table',
          name: `Data ${i}`,
          xEmu: inchesToEmu(1),
          yEmu: inchesToEmu(2.4),
          wEmu: inchesToEmu(10),
          hEmu: inchesToEmu(3),
          headerRow: true,
          rows: [
            [{ text: 'Col A', bold: true }, { text: 'Col B', bold: true }, { text: 'Col C', bold: true }],
            [{ text: `Row ${i}-1` }, { text: '100' }, { text: 'OK' }],
            [{ text: `Row ${i}-2` }, { text: '200' }, { text: 'OK' }],
          ],
        });
      }
    }
    const buildMs = performance.now() - t0;

    const t1 = performance.now();
    const bytes = await serializePptxBytes(pres);
    const serializeMs = performance.now() - t1;

    const t2 = performance.now();
    const reparsed = await parsePptxBytes(bytes);
    const parseMs = performance.now() - t2;

    const stats = computePresentationStats(reparsed);
    assert.equal(stats.slideCount, 40);
    assert.equal(stats.tableCount, 9);
    assert.equal(stats.notesCount, 39);
    console.log(
      `[PC-015 40-slide bench] slides=${stats.slideCount} objects=${stats.objectCount} build=${buildMs.toFixed(1)}ms serialize=${serializeMs.toFixed(1)}ms parse=${parseMs.toFixed(1)}ms zipBytes=${bytes.byteLength}`
    );
    assert.ok(parseMs < 4000, `40-slide parse exceeded budget: ${parseMs.toFixed(1)}ms`);
  });
});
