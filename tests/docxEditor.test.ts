import { describe, expect, test } from 'bun:test';
import {
  addTableColumn,
  addTableRow,
  appendDocxVersionCheckpoint,
  applyParagraphFormatting,
  applyRunFormattingToParagraph,
  clearDocxRecoverySnapshot,
  countDocxMatches,
  createDocxHistory,
  createStarterDocx,
  deleteTableColumn,
  deleteTableRow,
  extractDocxPlainText,
  findAndReplaceDocx,
  listDocxVersionCheckpoints,
  loadDocxRecoverySnapshot,
  makeParagraph,
  makeTable,
  nextDocxId,
  pushDocxHistory,
  redoDocxHistory,
  saveDocxRecoverySnapshot,
  undoDocxHistory,
  updateTableCellText,
  type DocxDocument,
  type DocxImageBlock,
} from '../src/docx/docxModel.ts';
import {
  exportDocxToPdf,
  measureDocxFidelity,
  parseDocxBytes,
  serializeDocxBytes,
} from '../src/docx/docxCodec.ts';
import {
  DocxEngineError,
  bytesToBase64,
  encodeUtf8,
  readOpcZip,
  writeOpcZip,
} from '../src/docx/opcZip.ts';

// Minimal valid 1x1 PNG (67 bytes, contributor-original synthetic pixel)
const TINY_PNG_BYTES = new Uint8Array([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
  0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
  0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
  0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
  0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41,
  0x54, 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
  0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d,
  0xb0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
  0x44, 0xae, 0x42, 0x60, 0x82,
]);

function isPdfHeader(bytes: Uint8Array): boolean {
  return bytes.length > 8 && bytes[0] === 0x25 && bytes[1] === 0x50 && bytes[2] === 0x44 && bytes[3] === 0x46;
}

function makeMemoryStorage() {
  const map = new Map<string, string>();
  return {
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => {
      map.set(k, v);
    },
    removeItem: (k: string) => {
      map.delete(k);
    },
  };
}

function buildRichCorpusDocument(): DocxDocument {
  const doc = createStarterDocx('report', 'PC-013 Rich Corpus');
  doc.metadata.author = 'PdfCraft QA';
  doc.metadata.subject = 'Fidelity Test Corpus';
  doc.metadata.keywords = 'docx,tables,images,headers,footers';
  doc.pageSize = { preset: 'a4', widthPt: 595, heightPt: 842, orientation: 'portrait' };
  doc.margins = { topPt: 54, rightPt: 54, bottomPt: 54, leftPt: 54, headerPt: 28, footerPt: 28 };
  doc.header = { text: 'Confidential Architecture Draft', alignment: 'right', showPageNumber: false };
  doc.footer = { text: 'Offline DOCX Engine', alignment: 'center', showPageNumber: true };

  const img: DocxImageBlock = {
    id: nextDocxId('img'),
    kind: 'image',
    relId: '',
    mediaPath: 'word/media/image1.png',
    mimeType: 'image/png',
    dataBase64: bytesToBase64(TINY_PNG_BYTES),
    widthPt: 180,
    heightPt: 120,
    altText: 'Synthetic 1x1 test graphic',
    alignment: 'center',
  };

  doc.blocks = [
    makeParagraph('Quarterly Architecture Review', {
      style: 'Title',
      alignment: 'center',
      run: { fontFamily: 'Georgia', fontSizePt: 22, bold: true, colorHex: '0F2F63' },
    }),
    makeParagraph('Rich Character Formatting & Special Chars: <alpha> & "beta"', {
      style: 'Normal',
      alignment: 'justify',
      lineSpacing: 1.5,
      run: {
        fontFamily: 'Calibri',
        fontSizePt: 12,
        bold: true,
        italic: true,
        underline: true,
        strikethrough: true,
        colorHex: 'B91C1C',
        highlightHex: 'FFF3A3',
      },
    }),
    makeParagraph('First bullet item', { list: { kind: 'bullet', level: 0 } }),
    makeParagraph('Nested bullet item', { list: { kind: 'bullet', level: 1 } }),
    makeParagraph('Numbered step one', { list: { kind: 'numbered', level: 0 } }),
    makeParagraph('Numbered step two', { list: { kind: 'numbered', level: 0 } }),
    makeParagraph('Block quote styling sample', { style: 'Quote', indentLeftPt: 18 }),
    makeTable([
      ['Metric', 'Target', 'Measured', 'Notes'],
      ['Text similarity', '>= 98%', '100%', 'Preserves <XML> & quotes'],
      ['Tables', 'Exact', 'Exact', 'Header shading preserved'],
    ]),
    img,
    { id: nextDocxId('pb'), kind: 'pageBreak' },
    makeParagraph('Page Two Continuation', { style: 'Heading1' }),
    makeParagraph('Explicit page breaks split pages cleanly during preview and PDF export.'),
  ];
  return doc;
}

describe('PC-013 Native DOCX Editor & Test Corpus', () => {
  test('Corpus: Blank & starter templates round-trip with 100% fidelity and valid PDF', async () => {
    for (const template of ['blank', 'letter', 'report', 'notes'] as const) {
      const orig = createStarterDocx(template, `Template-${template}`);
      const bytes = await serializeDocxBytes(orig);
      const reopened = await parseDocxBytes(bytes);
      const fidelity = measureDocxFidelity(orig, reopened);
      expect(fidelity.overallScore).toBe(100);
      expect(fidelity.textSimilarity).toBe(100);
      expect(fidelity.structureScore).toBe(100);
      expect(fidelity.formattingScore).toBe(100);
      expect(fidelity.mediaAndPartsScore).toBe(100);

      const pdf = await exportDocxToPdf(reopened);
      expect(isPdfHeader(pdf)).toBe(true);
    }
  });

  test('Corpus: Rich formatting, lists, tables, PNG image, headers/footers, margins & page break fidelity', async () => {
    const orig = buildRichCorpusDocument();
    const bytes = await serializeDocxBytes(orig);
    const reopened = await parseDocxBytes(bytes);
    const fidelity = measureDocxFidelity(orig, reopened);

    console.log(
      `[PC-013 FIDELITY · Rich Corpus] overall=${fidelity.overallScore}% text=${fidelity.textSimilarity}% struct=${fidelity.structureScore}% fmt=${fidelity.formattingScore}% media=${fidelity.mediaAndPartsScore}% deltas=${JSON.stringify(fidelity.deltas)}`
    );

    expect(fidelity.overallScore).toBeGreaterThanOrEqual(99);
    expect(fidelity.textSimilarity).toBe(100);
    expect(fidelity.metrics.headerPreserved).toBe(true);
    expect(fidelity.metrics.footerPreserved).toBe(true);
    expect(fidelity.metrics.marginsPreserved).toBe(true);
    expect(fidelity.metrics.imagesOut).toBe(1);
    expect(fidelity.metrics.tablesOut).toBe(1);
    expect(fidelity.metrics.tableCellsOut).toBe(12);
    expect(fidelity.metrics.listsOut).toBe(4);
    expect(fidelity.metrics.pageBreaksOut).toBe(1);
    expect(reopened.pageSize.preset).toBe('a4');
    expect(reopened.footer.showPageNumber).toBe(true);
    expect(reopened.metadata.author).toBe('PdfCraft QA');

    const richPara = reopened.blocks.find(
      (b) => b.kind === 'paragraph' && b.runs[0]?.text.includes('<alpha>')
    );
    expect(richPara?.kind).toBe('paragraph');
    if (richPara?.kind === 'paragraph') {
      const r0 = richPara.runs[0]!;
      expect(r0.bold).toBe(true);
      expect(r0.italic).toBe(true);
      expect(r0.underline).toBe(true);
      expect(r0.strikethrough).toBe(true);
      expect(r0.fontFamily).toBe('Calibri');
      expect(r0.fontSizePt).toBe(12);
      expect(r0.colorHex).toBe('B91C1C');
      expect(r0.highlightHex).toBe('FFF3A3');
      expect(richPara.alignment).toBe('justify');
    }

    const pdf = await exportDocxToPdf(reopened);
    expect(isPdfHeader(pdf)).toBe(true);
    expect(pdf.length).toBeGreaterThan(2000);
  });

  test('Corpus: Complex unsupported Word features trigger warnings AND preserve auxiliary XML parts', async () => {
    const entries = new Map<string, string | Uint8Array>([
      ['[Content_Types].xml', '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>'],
      ['_rels/.rels', '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>'],
      [
        'word/document.xml',
        `<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p><w:ins w:id="1" w:author="Reviewer"><w:r><w:t>Inserted edit</w:t></w:r></w:ins><w:r><w:t>Visible body</w:t></w:r></w:p>
    <w:p><m:oMath><m:r><m:t>x^2</m:t></m:r></m:oMath><w:r><w:t>Equation note</w:t></w:r></w:p>
    <w:p><w:r><w:instrText> TOC \\o "1-3" </w:instrText></w:r></w:p>
    <w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr>
  </w:body>
</w:document>`,
      ],
      ['word/comments.xml', '<w:comments><w:comment w:id="0"><w:p><w:r><w:t>Review me</w:t></w:r></w:p></w:comment></w:comments>'],
      ['word/footnotes.xml', '<w:footnotes/>'],
      ['word/theme/theme1.xml', '<a:theme name="CustomTheme"/>'],
      ['word/charts/chart1.xml', '<c:chartSpace/>'],
      ['word/diagrams/data1.xml', '<dgm:dataModel/>'],
      ['word/embeddings/sheet.xlsx', new Uint8Array([0x50, 0x4b, 0x03, 0x04])],
      ['word/vbaProject.bin', new Uint8Array([0xd0, 0xcf, 0x11, 0xe0, 0x01])],
      [
        'word/_rels/document.xml.rels',
        '<Relationships><Relationship Id="rExt" TargetMode="External" Target="https://example.invalid/tmpl.dotm"/></Relationships>',
      ],
    ]);

    const raw = await writeOpcZip(entries);
    const parsed = await parseDocxBytes(raw);
    const codes = new Set(parsed.warnings.map((w) => w.code));

    expect(codes.has('MACROS_STRIPPED')).toBe(true);
    expect(codes.has('EXTERNAL_RELATIONSHIPS')).toBe(true);
    expect(codes.has('TRACK_CHANGES')).toBe(true);
    expect(codes.has('COMMENTS_PRESERVED')).toBe(true);
    expect(codes.has('FOOTNOTES_PRESERVED')).toBe(true);
    expect(codes.has('OMML_MATH')).toBe(true);
    expect(codes.has('CHARTS')).toBe(true);
    expect(codes.has('DRAWING_SHAPES')).toBe(true);
    expect(codes.has('EMBEDDED_OLE')).toBe(true);
    expect(codes.has('FIELDS_TOC')).toBe(true);

    // Re-save must preserve auxiliary XML parts AND strip dangerous VBA macros
    const resaved = await serializeDocxBytes(parsed);
    const zipCheck = await readOpcZip(resaved);
    expect(zipCheck.security.hasMacros).toBe(false);
    expect(zipCheck.entries.has('word/vbaProject.bin')).toBe(false);
    expect(zipCheck.entries.has('word/comments.xml')).toBe(true);
    expect(zipCheck.entries.has('word/theme/theme1.xml')).toBe(true);
    expect(zipCheck.entries.has('word/charts/chart1.xml')).toBe(true);
    expect(zipCheck.entries.has('word/diagrams/data1.xml')).toBe(true);
    expect(zipCheck.entries.has('word/embeddings/sheet.xlsx')).toBe(true);
  });

  test('Editing operations: tables, formatting, find & replace, undo/redo, autosave recovery & versions', () => {
    let doc = createStarterDocx('report', 'Ops Test');
    const p0 = doc.blocks[0]!;
    doc = applyParagraphFormatting(doc, p0.id, { alignment: 'center' });
    doc = applyRunFormattingToParagraph(doc, p0.id, { bold: true, fontSizePt: 20, colorHex: '1D4ED8' });

    const table = doc.blocks.find((b) => b.kind === 'table')!;
    doc = addTableRow(doc, table.id);
    doc = addTableColumn(doc, table.id);
    doc = updateTableCellText(doc, table.id, 3, 4, 'AddedCell');
    doc = deleteTableRow(doc, table.id, 1);
    doc = deleteTableColumn(doc, table.id, 0);
    expect(extractDocxPlainText(doc)).toContain('AddedCell');

    expect(countDocxMatches(doc, 'Offline', { caseSensitive: false })).toBeGreaterThanOrEqual(2);
    const single = findAndReplaceDocx(doc, 'Offline', 'Local', { replaceAll: false });
    expect(single.replacements).toBe(1);
    const all = findAndReplaceDocx(single.doc, 'Draft', 'Final', { replaceAll: true });
    expect(all.replacements).toBeGreaterThanOrEqual(1);
    expect(all.doc.footer.text).toContain('Final');

    // Bounded undo / redo
    let hist = createDocxHistory(doc, 3);
    hist = pushDocxHistory(hist, single.doc);
    hist = pushDocxHistory(hist, all.doc);
    expect(hist.past.length).toBe(2);
    hist = undoDocxHistory(hist);
    expect(extractDocxPlainText(hist.present)).not.toContain('Final');
    hist = redoDocxHistory(hist);
    expect(extractDocxPlainText(hist.present)).toContain('Final');

    // Safe autosave recovery & version checkpoints
    const store = makeMemoryStorage();
    expect(saveDocxRecoverySnapshot('doc-1', 'Ops Test.docx', hist.present, store)).toBe(true);
    const rec = loadDocxRecoverySnapshot('doc-1', store);
    expect(rec?.docId).toBe('doc-1');
    expect(rec?.wordCount).toBeGreaterThan(5);
    clearDocxRecoverySnapshot('doc-1', store);
    expect(loadDocxRecoverySnapshot('doc-1', store)).toBeNull();

    appendDocxVersionCheckpoint('doc-1', 'v1', doc, store);
    appendDocxVersionCheckpoint('doc-1', 'v2', hist.present, store);
    const vers = listDocxVersionCheckpoints('doc-1', store);
    expect(vers.length).toBe(2);
    expect(vers[0]!.label).toBe('v2');
  });

  test('Security: rejects OLE-encrypted DOCX, XXE/DTD payloads, path traversal, and invalid archives', async () => {
    const ole = new Uint8Array([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0x00, 0x00]);
    await expect(parseDocxBytes(ole)).rejects.toThrow(DocxEngineError);

    const xxeZip = await writeOpcZip(
      new Map([
        ['word/document.xml', '<!DOCTYPE doc [<!ENTITY x SYSTEM "file:///etc/passwd">]><doc>&x;</doc>'],
      ])
    );
    await expect(parseDocxBytes(xxeZip)).rejects.toThrow(DocxEngineError);

    await expect(writeOpcZip(new Map([['../escape.xml', encodeUtf8('<x/>')]]))).rejects.toThrow(DocxEngineError);
    await expect(parseDocxBytes(new Uint8Array([1, 2, 3, 4]))).rejects.toThrow(DocxEngineError);
  });
});
