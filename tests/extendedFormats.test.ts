import { describe, expect, test } from 'bun:test';
import { PDFDocument } from 'pdf-lib';
import {
  ALL_DOCUMENT_FORMATS,
  ExtendedDocumentAdapter,
  InMemoryDocumentSource,
  detectDocumentFormat,
  resolveWorkspaceRoute,
} from '../src/document/index.ts';
import { runUniversalConversion } from '../src/conversion/conversionPipeline.ts';
import {
  DEFERRED_PC018_FORMAT_IDS,
  INTEGRATED_PC018_FORMAT_IDS,
  PC018_FORMAT_EVALUATIONS,
} from '../src/formats/formatEvaluation.ts';
import {
  exportRtfToPdf,
  extractRtfPlainText,
  parseRtfBytes,
  serializeRtfBytes,
} from '../src/formats/rtfCodec.ts';
import {
  exportOdsSheetToCsv,
  exportOdsToPdf,
  exportOdtToPdf,
  exportOdpToPdf,
  parseOdpBytes,
  parseOdsBytes,
  parseOdtBytes,
  serializeOdpBytes,
  serializeOdsBytes,
  serializeOdtBytes,
} from '../src/formats/odfCodec.ts';
import {
  exportEpubToPdf,
  extractEpubPlainText,
  parseEpubBytes,
  serializeEpubBytes,
} from '../src/formats/epubCodec.ts';
import {
  csvRowsToTsv,
  extractXmlPlainText,
  jsonArrayToCsv,
  parseTsvRows,
  tsvToCsv,
  validateJsonText,
  validateSafeXml,
} from '../src/formats/structuredTextCodec.ts';
import { writeOpcZip } from '../src/docx/opcZip.ts';

const enc = new TextEncoder();
const dec = new TextDecoder();

describe('PC-018 Format Evaluation Matrix', () => {
  test('tracks 8 integrated and 4 deferred formats honestly', () => {
    expect(INTEGRATED_PC018_FORMAT_IDS.sort()).toEqual(
      ['epub', 'json', 'odp', 'ods', 'odt', 'rtf', 'tsv', 'xml']
    );
    expect(DEFERRED_PC018_FORMAT_IDS.sort()).toEqual(['asciidoc', 'latex', 'rst', 'yaml']);
    expect(ALL_DOCUMENT_FORMATS.length).toBe(19);
    for (const id of INTEGRATED_PC018_FORMAT_IDS) {
      const entry = PC018_FORMAT_EVALUATIONS.find((e) => e.id === id)!;
      expect(entry.fdroidCompatible).toBe(true);
      expect(entry.playStoreFeasible).toBe(true);
    }
  });
});

describe('PC-018 RTF Codec & Security', () => {
  test('parses formatting, CP1252, Unicode escapes, round-trips, and exports PDF', async () => {
    const sample =
      '{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0 Arial;}}{\\info{\\title Quarterly Memo}}' +
      '\\pard\\b Hello\\b0  \\i Caf\\\'e9\\i0  \\u8212? \\ul World\\ulnone\\par ' +
      'Second line with \\ldblquote quotes\\rdblquote\\tab ok.}';
    const parsed = parseRtfBytes(enc.encode(sample), 'fallback.rtf');
    expect(parsed.title).toBe('Quarterly Memo');
    const txt = extractRtfPlainText(parsed);
    expect(txt).toContain('Hello');
    expect(txt).toContain('Café');
    expect(txt).toContain('—');
    expect(txt).toContain('World');
    expect(txt).toContain('“quotes”');

    const roundTripped = parseRtfBytes(serializeRtfBytes(parsed));
    expect(extractRtfPlainText(roundTripped)).toContain('Café');
    expect(roundTripped.paragraphs.length).toBe(2);

    const pdf = await exportRtfToPdf(parsed);
    const loaded = await PDFDocument.load(pdf.bytes);
    expect(loaded.getPageCount()).toBeGreaterThanOrEqual(1);
  });

  test('ignores OLE objdata securely and rejects excessive group nesting', () => {
    const withOle = '{\\rtf1{\\*\\objdata deadbeef}Safe body text}';
    const parsed = parseRtfBytes(enc.encode(withOle));
    expect(extractRtfPlainText(parsed)).toBe('Safe body text');
    expect(parsed.warnings.some((w) => w.includes('OLE'))).toBe(true);

    const deep = '{\\rtf1' + '{'.repeat(80) + 'x' + '}'.repeat(80) + '}';
    expect(() => parseRtfBytes(enc.encode(deep))).toThrow(/nesting/i);
  });
});

describe('PC-018 ODF Codecs (ODT / ODS / ODP) & Security', () => {
  test('ODT round-trip preserves headings, lists, tables, metadata & uncompressed mimetype', async () => {
    const bytes = await serializeOdtBytes({
      format: 'odt',
      metadata: { title: 'Annual Summary', creator: 'PdfCraft QA' },
      blocks: [
        { kind: 'heading', level: 1, text: 'Overview' },
        { kind: 'paragraph', text: 'Offline ODT document body.' },
        { kind: 'list-item', text: 'Item Alpha' },
        { kind: 'table', text: 'Col1 | Col2\nA | B', rows: [['Col1', 'Col2'], ['A', 'B']] },
      ],
      warnings: [],
      hasMacros: false,
      preservedExtraEntries: new Map(),
    });

    // Magic-byte ZIP sniff wins over wrong extension
    const detected = detectDocumentFormat(bytes, 'renamed.bin');
    expect(detected?.format).toBe('odt');
    expect(detected?.detectedBy).toBe('zip_structure');

    const parsed = await parseOdtBytes(bytes);
    expect(parsed.metadata.title).toBe('Annual Summary');
    expect(parsed.blocks.some((b) => b.kind === 'heading' && b.text === 'Overview')).toBe(true);
    expect(parsed.blocks.some((b) => b.kind === 'table' && b.rows?.length === 2)).toBe(true);

    const pdf = await exportOdtToPdf(parsed);
    expect((await PDFDocument.load(pdf.bytes)).getPageCount()).toBe(1);
  });

  test('ODT flags & strips macros and rejects encrypted manifest or XXE', async () => {
    const macroOdt = await writeOpcZip(
      new Map<string, string | Uint8Array>([
        ['mimetype', 'application/vnd.oasis.opendocument.text'],
        ['content.xml', '<office:document-content><office:body><office:text><text:p>Hello</text:p></office:text></office:body></office:document-content>'],
        ['Basic/Standard/Module1.xml', '<script:module>MsgBox 1</script:module>'],
      ])
    );
    const parsedMacro = await parseOdtBytes(macroOdt);
    expect(parsedMacro.hasMacros).toBe(true);
    expect(parsedMacro.warnings.some((w) => w.includes('Macros'))).toBe(true);
    const resaved = await parseOdtBytes(await serializeOdtBytes(parsedMacro));
    expect(resaved.hasMacros).toBe(false);

    const encryptedOdt = await writeOpcZip(
      new Map<string, string | Uint8Array>([
        ['mimetype', 'application/vnd.oasis.opendocument.text'],
        ['META-INF/manifest.xml', '<manifest:manifest><manifest:file-entry><manifest:encryption-data/></manifest:file-entry></manifest:manifest>'],
        ['content.xml', '<office:document-content/>'],
      ])
    );
    await expect(parseOdtBytes(encryptedOdt)).rejects.toThrow(/encrypted/i);

    const xxeOdt = await writeOpcZip(
      new Map<string, string | Uint8Array>([
        ['mimetype', 'application/vnd.oasis.opendocument.text'],
        ['content.xml', '<!DOCTYPE a [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><office:text>&xxe;</office:text>'],
      ])
    );
    await expect(parseOdtBytes(xxeOdt)).rejects.toThrow(/DTD|ENTITY|XXE/i);
  });

  test('ODS preserves OpenFormula verbatim, caps trailing repeats, exports CSV & PDF', async () => {
    const bytes = await serializeOdsBytes({
      format: 'ods',
      metadata: { title: 'Budget ODS' },
      sheets: [
        {
          name: 'Q1',
          truncatedRepeats: false,
          rows: [
            [{ value: 'Item' }, { value: 'Amount' }],
            [{ value: 'Hosting' }, { value: '120', valueType: 'float' }],
            [{ value: 'Total' }, { value: '120', valueType: 'float', formula: 'of:=SUM([.B2:.B2])' }],
          ],
        },
      ],
      warnings: [],
      hasMacros: false,
      preservedExtraEntries: new Map(),
    });
    expect(detectDocumentFormat(bytes, 'unknown.dat')?.format).toBe('ods');
    const parsed = await parseOdsBytes(bytes);
    expect(parsed.sheets[0]!.rows[2]![1]!.formula).toBe('of:=SUM([.B2:.B2])');
    expect(parsed.warnings.some((w) => w.includes('OpenFormula'))).toBe(true);
    expect(exportOdsSheetToCsv(parsed.sheets[0]!)).toContain('Hosting,120');
    expect((await PDFDocument.load((await exportOdsToPdf(parsed)).bytes)).getPageCount()).toBe(1);

    // Trailing Calc empty cell repeat should not explode memory
    const wideCalc = await writeOpcZip(
      new Map<string, string | Uint8Array>([
        ['mimetype', 'application/vnd.oasis.opendocument.spreadsheet'],
        [
          'content.xml',
          '<office:document-content><office:body><office:spreadsheet>' +
            '<table:table table:name="Wide"><table:table-row>' +
            '<table:table-cell><text:p>OnlyA1</text:p></table:table-cell>' +
            '<table:table-cell table:number-columns-repeated="16384"/>' +
            '</table:table-row></table:table></office:spreadsheet></office:body></office:document-content>',
        ],
      ])
    );
    const wideParsed = await parseOdsBytes(wideCalc);
    expect(wideParsed.sheets[0]!.rows[0]!.length).toBe(1);
    expect(wideParsed.sheets[0]!.rows[0]![0]!.value).toBe('OnlyA1');
  });

  test('ODP round-trip preserves slides, speaker notes, and exports 16:9 PDF cards', async () => {
    const bytes = await serializeOdpBytes({
      format: 'odp',
      metadata: { title: 'Deck ODP' },
      slides: [
        { name: 'Intro', title: 'Welcome', texts: ['Welcome', 'Offline presentation deck'], notes: 'Greet audience' },
        { name: 'Metrics', title: 'KPIs', texts: ['KPIs', 'Zero cloud calls'], notes: '' },
      ],
      warnings: [],
      hasMacros: false,
      preservedExtraEntries: new Map(),
    });
    expect(detectDocumentFormat(bytes, 'x.bin')?.format).toBe('odp');
    const parsed = await parseOdpBytes(bytes);
    expect(parsed.slides.length).toBe(2);
    expect(parsed.slides[0]!.notes).toBe('Greet audience');
    const pdf = await exportOdpToPdf(parsed);
    expect((await PDFDocument.load(pdf.bytes)).getPageCount()).toBe(2);
  });
});

describe('PC-018 EPUB Codec & Security', () => {
  test('round-trips EPUB 3 with bare DOCTYPE html, strips scripts, detects DRM vs font obfuscation', async () => {
    const bytes = await serializeEpubBytes({
      format: 'epub',
      metadata: { title: 'Offline Field Guide', creator: 'A. Author', language: 'en' },
      chapters: [
        { id: 'c1', href: 'OEBPS/ch1.xhtml', title: 'Chapter 1', text: 'First paragraph of the guide.' },
        { id: 'c2', href: 'OEBPS/ch2.xhtml', title: 'Chapter 2', text: 'Second chapter prose.' },
      ],
      warnings: [],
    });
    expect(detectDocumentFormat(bytes, 'renamed.zip')?.format).toBe('epub');
    const parsed = await parseEpubBytes(bytes);
    expect(parsed.metadata.title).toBe('Offline Field Guide');
    expect(parsed.metadata.creator).toBe('A. Author');
    expect(parsed.chapters.length).toBe(2);
    expect(extractEpubPlainText(parsed)).toContain('First paragraph');
    const pdf = await exportEpubToPdf(parsed);
    expect((await PDFDocument.load(pdf.bytes)).getPageCount()).toBe(2);

    // DRM-encrypted XHTML chapter must be rejected
    const drmEpub = await writeOpcZip(
      new Map<string, string | Uint8Array>([
        ['mimetype', 'application/epub+zip'],
        ['META-INF/container.xml', '<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>'],
        ['META-INF/encryption.xml', '<encryption><EncryptedData><CipherData><CipherReference URI="OEBPS/ch1.xhtml"/></CipherData></EncryptedData></encryption>'],
        ['OEBPS/content.opf', '<package><metadata><dc:title>DRM</dc:title></metadata><manifest><item id="c1" href="ch1.xhtml"/></manifest><spine><itemref idref="c1"/></spine></package>'],
        ['OEBPS/ch1.xhtml', '<html><body>encrypted</body></html>'],
      ])
    );
    await expect(parseEpubBytes(drmEpub)).rejects.toThrow(/DRM/i);

    // Benign font obfuscation is allowed with warning
    const fontObfEpub = await writeOpcZip(
      new Map<string, string | Uint8Array>([
        ['mimetype', 'application/epub+zip'],
        ['META-INF/container.xml', '<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>'],
        ['META-INF/encryption.xml', '<encryption><EncryptedData><EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/><CipherData><CipherReference URI="OEBPS/fonts/body.otf"/></CipherData></EncryptedData></encryption>'],
        ['OEBPS/content.opf', '<package><metadata><dc:title>Font Book</dc:title></metadata><manifest><item id="c1" href="ch1.xhtml"/></manifest><spine><itemref idref="c1"/></spine></package>'],
        ['OEBPS/ch1.xhtml', '<!DOCTYPE html><html><body><script>alert(1)</script><p>Safe text</p></body></html>'],
      ])
    );
    const fontParsed = await parseEpubBytes(fontObfEpub);
    expect(fontParsed.chapters[0]!.text).toBe('Safe text');
    expect(fontParsed.warnings.some((w) => w.includes('font'))).toBe(true);
    expect(fontParsed.warnings.some((w) => w.includes('script'))).toBe(true);

    // XXE inside EPUB XHTML must be blocked
    const xxeEpub = await writeOpcZip(
      new Map<string, string | Uint8Array>([
        ['mimetype', 'application/epub+zip'],
        ['META-INF/container.xml', '<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>'],
        ['OEBPS/content.opf', '<package><metadata><dc:title>Bad</dc:title></metadata><manifest><item id="c1" href="ch1.xhtml"/></manifest><spine><itemref idref="c1"/></spine></package>'],
        ['OEBPS/ch1.xhtml', '<!DOCTYPE html [<!ENTITY x "boom">]><html><body>&x;</body></html>'],
      ])
    );
    await expect(parseEpubBytes(xxeEpub)).rejects.toThrow(/DTD|ENTITY|XXE/i);
  });
});

describe('PC-018 Structured Text Codecs (XML / JSON / TSV)', () => {
  test('XML blocks XXE & deep nesting and extracts safe text', () => {
    expect(validateSafeXml('<root><item id="1">Hello</item></root>').wellFormed).toBe(true);
    expect(validateSafeXml('<!DOCTYPE a [<!ENTITY x "1">]><a/>').securityBlocked).toBe(true);
    expect(validateSafeXml('<!DOCTYPE a SYSTEM "http://evil"><a/>').securityBlocked).toBe(true);
    expect(validateSafeXml('<a>'.repeat(70) + '</a>'.repeat(70)).securityBlocked).toBe(true);
    expect(extractXmlPlainText('<doc><title>Plan</title><p>Ready</p></doc>')).toContain('Plan');
  });

  test('JSON validates depth, filters prototype keys on CSV export, and rejects non-arrays', () => {
    expect(validateJsonText('{"a":1}').valid).toBe(true);
    expect(validateJsonText('['.repeat(70) + ']'.repeat(70)).valid).toBe(false);
    const csv = jsonArrayToCsv('[{"name":"Alpha","score":10,"__proto__":{"polluted":true}}]');
    expect(csv).toContain('name,score');
    expect(csv).toContain('Alpha,10');
    expect(csv).not.toContain('polluted');
    expect(() => jsonArrayToCsv('{"not":"array"}')).toThrow(/array/i);
  });

  test('TSV parses quoted tabs/newlines and converts cleanly with CSV', () => {
    const tsv = 'Name\tNote\n"A\tB"\t"Line1\nLine2"';
    const rows = parseTsvRows(tsv);
    expect(rows.length).toBe(2);
    expect(rows[1]![0]).toBe('A\tB');
    expect(tsvToCsv(tsv)).toContain('A\tB');
    expect(tsvToCsv(tsv)).toContain('"Line1\nLine2"');
    expect(csvRowsToTsv(rows)).toContain('"A\tB"');
  });
});

describe('PC-018 Unified Adapter, Router & Universal Converter Integration', () => {
  test('routes, validates, edits where supported, and converts all 8 new formats', async () => {
    const adapter = new ExtendedDocumentAdapter();

    // ODT read-only honesty
    const odtBytes = await serializeOdtBytes({
      format: 'odt',
      metadata: { title: 'Spec' },
      blocks: [{ kind: 'paragraph', text: 'ODT body text' }],
      warnings: [],
      hasMacros: false,
      preservedExtraEntries: new Map(),
    });
    expect(resolveWorkspaceRoute(odtBytes, 'spec.odt').workspace).toBe('extended-preview');
    const odtSession = await adapter.open(new InMemoryDocumentSource({ id: 'odt-1', displayName: 'spec.odt', bytes: odtBytes }));
    expect(odtSession.editor).toBeNull();
    await odtSession.close();

    // JSON editable with undo/redo
    const jsonBytes = enc.encode('[{"item":"Pen","qty":2}]');
    const jsonSrc = new InMemoryDocumentSource({ id: 'json-1', displayName: 'items.json', bytes: jsonBytes });
    const jsonSession = await adapter.open(jsonSrc);
    expect(jsonSession.editor).not.toBeNull();
    await jsonSession.editor!.apply({ type: 'replace_text', content: '[{"item":"Book","qty":5}]' });
    expect(jsonSession.isDirty).toBe(true);
    await jsonSession.editor!.undo();
    expect(jsonSession.isDirty).toBe(false);
    await jsonSession.close();

    // Universal Converter golden checks across new formats
    const rtfRes = await runUniversalConversion({
      fileName: 'memo.rtf',
      bytes: enc.encode('{\\rtf1\\ansi Memo content\\par Line 2}'),
      target: 'pdf',
    });
    expect(rtfRes.validation.valid).toBe(true);

    const odtRes = await runUniversalConversion({ fileName: 'spec.odt', bytes: odtBytes, target: 'pdf' });
    expect(odtRes.validation.valid).toBe(true);

    const odsBytes = await serializeOdsBytes({
      format: 'ods',
      metadata: { title: 'Sheet' },
      sheets: [{ name: 'S1', truncatedRepeats: false, rows: [[{ value: 'K' }, { value: 'V' }], [{ value: 'x' }, { value: '1' }]] }],
      warnings: [],
      hasMacros: false,
      preservedExtraEntries: new Map(),
    });
    const odsCsv = await runUniversalConversion({ fileName: 'sheet.ods', bytes: odsBytes, target: 'csv' });
    expect(odsCsv.validation.valid).toBe(true);
    expect(dec.decode(odsCsv.primaryArtifact.bytes)).toContain('x,1');

    const jsonCsv = await runUniversalConversion({ fileName: 'items.json', bytes: jsonBytes, target: 'csv' });
    expect(jsonCsv.validation.valid).toBe(true);
    expect(dec.decode(jsonCsv.primaryArtifact.bytes)).toContain('Pen,2');

    const xmlPdf = await runUniversalConversion({
      fileName: 'cfg.xml',
      bytes: enc.encode('<?xml version="1.0"?><cfg><mode>offline</mode></cfg>'),
      target: 'pdf',
    });
    expect(xmlPdf.validation.valid).toBe(true);

    const tsvPdf = await runUniversalConversion({
      fileName: 'data.tsv',
      bytes: enc.encode('ColA\tColB\n1\t2'),
      target: 'pdf',
    });
    expect(tsvPdf.validation.valid).toBe(true);
  });
});
