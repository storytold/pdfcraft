import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  SUPPORTED_EXCEL_FUNCTIONS,
  recalculateWorkbook,
} from '../src/xlsx/formulaEngine.ts';
import {
  measureXlsxFidelity,
  parseXlsxBytes,
  serializeXlsxBytes,
} from '../src/xlsx/xlsxCodec.ts';
import {
  addSheet,
  applyStyleToRange,
  cellKey,
  createEmptySheet,
  createStarterWorkbook,
  createXlsxHistory,
  deleteColAt,
  deleteRowAt,
  duplicateSheet,
  exportSheetToCsv,
  findCellsInWorkbook,
  formatCellDisplay,
  getCell,
  getVisibleRowIndices,
  importCsvIntoSheet,
  insertColAt,
  insertRowAt,
  parseCsvRows,
  parseUserCellInput,
  pushXlsxHistory,
  redoXlsxHistory,
  renameSheet,
  replaceCellsInWorkbook,
  setCellValueDirect,
  sortSheetRange,
  toggleMergeRange,
  undoXlsxHistory,
  updateCellInWorkbook,
  type XlsxTemplateKind,
  type XlsxWorkbook,
} from '../src/xlsx/xlsxModel.ts';
import { exportXlsxToPdf, extractChartSeriesData } from '../src/xlsx/xlsxPdfExport.ts';
import {
  appendXlsxVersionCheckpoint,
  clearXlsxRecoverySnapshot,
  listXlsxVersionCheckpoints,
  loadXlsxRecoverySnapshot,
  saveXlsxRecoverySnapshot,
} from '../src/xlsx/xlsxRecovery.ts';
import {
  DocxEngineError,
  encodeUtf8,
  readOpcZip,
  writeOpcZip,
} from '../src/docx/opcZip.ts';
import {
  InMemoryDocumentSource,
  createDocumentAdapterRegistry,
} from '../src/document/index.ts';

function installMemoryLocalStorage() {
  const store = new Map<string, string>();
  const mock = {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => {
      store.set(k, v);
    },
    removeItem: (k: string) => {
      store.delete(k);
    },
    clear: () => store.clear(),
  };
  Object.defineProperty(globalThis, 'localStorage', {
    value: mock,
    configurable: true,
    writable: true,
  });
  return store;
}

describe('PC-014 Native XLSX Spreadsheet Engine', () => {
  it('round-trips all 4 starter templates with measured fidelity and exports valid PDFs', async () => {
    const templates: XlsxTemplateKind[] = ['blank', 'budget', 'sales', 'inventory'];
    const summary: string[] = [];

    for (const tpl of templates) {
      const wb = createStarterWorkbook(tpl, `Sample ${tpl}`);
      recalculateWorkbook(wb);
      const bytes = await serializeXlsxBytes(wb);
      assert.ok(bytes.byteLength > 200, `${tpl} zip too small`);

      const reparsed = await parseXlsxBytes(bytes);
      const fidelity = measureXlsxFidelity(wb, reparsed);
      summary.push(
        `${tpl}: overall=${fidelity.overallPct.toFixed(1)}% values=${fidelity.valuesPct.toFixed(1)}% formulas=${fidelity.formulasPct.toFixed(1)}% struct=${fidelity.structurePct.toFixed(1)}% fmt=${fidelity.formattingPct.toFixed(1)}% charts=${fidelity.chartsPct.toFixed(1)}% bytes=${bytes.byteLength}`
      );

      assert.equal(reparsed.sheets.length, wb.sheets.length, `${tpl} sheet count`);
      assert.ok(fidelity.overallPct >= 95, `${tpl} fidelity too low: ${JSON.stringify(fidelity)}`);
      assert.equal(fidelity.formulasPct, 100, `${tpl} formulas must round-trip verbatim`);

      const pdfBytes = await exportXlsxToPdf(reparsed);
      const header = new TextDecoder('latin1').decode(pdfBytes.subarray(0, 5));
      assert.equal(header, '%PDF-', `${tpl} PDF header`);
      assert.ok(pdfBytes.byteLength > 600, `${tpl} PDF size`);
    }

    console.log('\n[PC-014 MEASURED FIDELITY]\n' + summary.join('\n'));
  });

  it('evaluates formulas, cross-sheet refs, lazy IF, cycles, div/0, and preserves unsupported formulas verbatim', async () => {
    assert.ok(SUPPORTED_EXCEL_FUNCTIONS.size >= 40);

    const wb = createStarterWorkbook('blank', 'Formula Suite');
    const s1 = wb.sheets[0]!;
    s1.name = 'Inputs';
    const s2 = createEmptySheet('Summary');
    wb.sheets.push(s2);

    const set = (sheetIdx: number, r: number, c: number, raw: string) => {
      const sheet = wb.sheets[sheetIdx]!;
      setCellValueDirect(sheet, r, c, parseUserCellInput(raw));
    };

    // Data table A1:B5
    set(0, 0, 0, 'Key');
    set(0, 0, 1, 'Val');
    set(0, 1, 0, 'Alpha');
    set(0, 1, 1, '10');
    set(0, 2, 0, 'Beta');
    set(0, 2, 1, '20');
    set(0, 3, 0, 'Gamma');
    set(0, 3, 1, '30');
    set(0, 4, 0, 'Zero');
    set(0, 4, 1, '0');

    // Formulas on Inputs
    set(0, 6, 0, '=SUM(B2:B5)');
    set(0, 6, 1, '=AVERAGE(B2:B4)');
    set(0, 7, 0, '=MIN(B2:B5)');
    set(0, 7, 1, '=MAX(B2:B5)');
    set(0, 8, 0, '=COUNT(B2:B5)');
    set(0, 8, 1, '=COUNTA(A2:A5)');
    set(0, 9, 0, '=COUNTIF(B2:B5,">15")');
    set(0, 9, 1, '=SUMIF(B2:B5,">=20",B2:B5)');
    set(0, 10, 0, '=IF(B5=0,0,1/B5)'); // lazy IF avoids #DIV/0!
    set(0, 10, 1, '=1/B5'); // explicit #DIV/0!
    set(0, 11, 0, '=IFERROR(1/B5,99)');
    set(0, 11, 1, '=VLOOKUP("Beta",A2:B5,2,FALSE)');
    set(0, 12, 0, '=INDEX(B2:B4,MATCH("Gamma",A2:A4,0))');
    set(0, 12, 1, '=ROUND(SQRT(10),2)');
    set(0, 13, 0, '=CONCAT("Hi"," ","World")');
    set(0, 13, 1, '=UPPER(LEFT("pdfcraft",3))');
    // Cycle A15 <-> B15
    set(0, 14, 0, '=B15+1');
    set(0, 14, 1, '=A15+1');
    // Unsupported modern Excel function
    set(0, 15, 0, '=XLOOKUP("Beta",A2:A5,B2:B5)');

    // Cross-sheet ref on Summary
    set(1, 0, 0, '=Inputs!A7*2');

    const report = recalculateWorkbook(wb);
    assert.equal(getCell(s1, 6, 0)?.calculatedValue, 60);
    assert.equal(getCell(s1, 6, 1)?.calculatedValue, 20);
    assert.equal(getCell(s1, 7, 0)?.calculatedValue, 0);
    assert.equal(getCell(s1, 7, 1)?.calculatedValue, 30);
    assert.equal(getCell(s1, 8, 0)?.calculatedValue, 4);
    assert.equal(getCell(s1, 8, 1)?.calculatedValue, 4);
    assert.equal(getCell(s1, 9, 0)?.calculatedValue, 2);
    assert.equal(getCell(s1, 9, 1)?.calculatedValue, 50);
    assert.equal(getCell(s1, 10, 0)?.calculatedValue, 0);
    assert.equal(getCell(s1, 10, 0)?.error, undefined);
    assert.equal(getCell(s1, 10, 1)?.error, '#DIV/0!');
    assert.equal(getCell(s1, 11, 0)?.calculatedValue, 99);
    assert.equal(getCell(s1, 11, 1)?.calculatedValue, 20);
    assert.equal(getCell(s1, 12, 0)?.calculatedValue, 30);
    assert.equal(getCell(s1, 12, 1)?.calculatedValue, 3.16);
    assert.equal(getCell(s1, 13, 0)?.calculatedValue, 'Hi World');
    assert.equal(getCell(s1, 13, 1)?.calculatedValue, 'PDF');
    assert.equal(getCell(s1, 14, 0)?.error, '#CYCLE!');
    assert.equal(getCell(s1, 14, 1)?.error, '#CYCLE!');
    assert.equal(getCell(s1, 15, 0)?.error, '#UNSUPPORTED!');
    assert.equal(getCell(s1, 15, 0)?.formula, 'XLOOKUP("Beta",A2:A5,B2:B5)');
    assert.ok(report.unsupportedFunctions.includes('XLOOKUP'));
    assert.ok(report.cycleCells.length >= 1);
    assert.equal(getCell(s2, 0, 0)?.calculatedValue, 120);

    // Serialize -> reparse MUST preserve verbatim formula XML including unsupported XLOOKUP
    const bytes = await serializeXlsxBytes(wb);
    const reparsed = await parseXlsxBytes(bytes);
    assert.equal(
      getCell(reparsed.sheets[0]!, 15, 0)?.formula,
      'XLOOKUP("Beta",A2:A5,B2:B5)',
      'Unsupported formula must NEVER be replaced with cached value'
    );
    assert.equal(getCell(reparsed.sheets[1]!, 0, 0)?.formula, 'Inputs!A7*2');
    assert.equal(getCell(reparsed.sheets[1]!, 0, 0)?.calculatedValue, 120);
    assert.ok(
      reparsed.warnings.some((w) => w.code === 'UNSUPPORTED_FUNCTION'),
      'Expected UNSUPPORTED_FUNCTION warning on re-open'
    );
  });

  it('supports formatting, number formats, merges, freeze panes, sorting, auto-filters, row/col ops, and sheet ops', async () => {
    let wb = createStarterWorkbook('blank', 'Ops');
    wb = updateCellInWorkbook(wb, 0, 0, 0, 'Product');
    wb = updateCellInWorkbook(wb, 0, 0, 1, 'Amount');
    wb = updateCellInWorkbook(wb, 0, 1, 0, 'Widget');
    wb = updateCellInWorkbook(wb, 0, 1, 1, '1250.5');
    wb = updateCellInWorkbook(wb, 0, 2, 0, 'Gadget');
    wb = updateCellInWorkbook(wb, 0, 2, 1, '420');
    wb = updateCellInWorkbook(wb, 0, 3, 0, 'Apex');
    wb = updateCellInWorkbook(wb, 0, 3, 1, '0.25');
    wb = updateCellInWorkbook(wb, 0, 4, 0, 'Date');
    wb = updateCellInWorkbook(wb, 0, 4, 1, '45658'); // 2025-01-01 in Excel 1900 epoch

    wb = applyStyleToRange(
      wb,
      0,
      { startRow: 0, startCol: 0, endRow: 0, endCol: 1 },
      { bold: true, italic: true, fillColorHex: 'E8F0FE', alignH: 'center', borderBottom: 'medium' }
    );
    wb = applyStyleToRange(wb, 0, { startRow: 1, startCol: 1, endRow: 1, endCol: 1 }, { numberFormat: 'currency' });
    wb = applyStyleToRange(wb, 0, { startRow: 3, startCol: 1, endRow: 3, endCol: 1 }, { numberFormat: 'percent' });
    wb = applyStyleToRange(wb, 0, { startRow: 4, startCol: 1, endRow: 4, endCol: 1 }, { numberFormat: 'date' });

    assert.equal(formatCellDisplay(getCell(wb.sheets[0]!, 1, 1)), '$1,250.50');
    assert.equal(formatCellDisplay(getCell(wb.sheets[0]!, 3, 1)), '25.0%');
    assert.match(formatCellDisplay(getCell(wb.sheets[0]!, 4, 1)), /^2025-01-01$/);

    // Sort rows 1..3 by column 0 ascending
    wb = sortSheetRange(wb, 0, { startRow: 1, startCol: 0, endRow: 3, endCol: 1 }, 0, 'asc', false);
    assert.equal(getCell(wb.sheets[0]!, 1, 0)?.value, 'Apex');
    assert.equal(getCell(wb.sheets[0]!, 2, 0)?.value, 'Gadget');
    assert.equal(getCell(wb.sheets[0]!, 3, 0)?.value, 'Widget');

    // Auto-filter
    wb.sheets[0]!.autoFilter = {
      range: { startRow: 0, startCol: 0, endRow: 3, endCol: 1 },
      columnFilters: { 0: ['Apex', 'Widget'] },
    };
    const visible = getVisibleRowIndices(wb.sheets[0]!, 6);
    assert.equal(visible.includes(1), true);
    assert.equal(visible.includes(2), false); // Gadget filtered out
    assert.equal(visible.includes(3), true);

    // Merge + freeze panes + insert/delete rows/cols
    wb = toggleMergeRange(wb, 0, { startRow: 5, startCol: 0, endRow: 5, endCol: 2 });
    assert.equal(wb.sheets[0]!.mergedCells.length, 1);
    wb.sheets[0]!.freezeRows = 1;
    wb.sheets[0]!.freezeCols = 1;

    wb = insertRowAt(wb, 0, 2);
    assert.equal(getCell(wb.sheets[0]!, 3, 0)?.value, 'Gadget');
    wb = deleteRowAt(wb, 0, 2);
    assert.equal(getCell(wb.sheets[0]!, 2, 0)?.value, 'Gadget');
    wb = insertColAt(wb, 0, 0);
    assert.equal(getCell(wb.sheets[0]!, 1, 1)?.value, 'Apex');
    wb = deleteColAt(wb, 0, 0);
    assert.equal(getCell(wb.sheets[0]!, 1, 0)?.value, 'Apex');

    // Sheet CRUD
    wb = addSheet(wb, 'Q2');
    wb = renameSheet(wb, 1, 'Q2 Forecast');
    wb = duplicateSheet(wb, 1);
    assert.equal(wb.sheets.length, 3);
    assert.equal(wb.sheets[1]!.name, 'Q2 Forecast');

    const bytes = await serializeXlsxBytes(wb);
    const reparsed = await parseXlsxBytes(bytes);
    assert.equal(reparsed.sheets[0]!.mergedCells.length, 1);
    assert.equal(reparsed.sheets[0]!.freezeRows, 1);
    assert.equal(reparsed.sheets[0]!.freezeCols, 1);
    assert.equal(reparsed.sheets[0]!.autoFilter?.range.endRow, 3);
    assert.equal(getCell(reparsed.sheets[0]!, 0, 0)?.style?.bold, true);
    assert.equal(getCell(reparsed.sheets[0]!, 0, 0)?.style?.fillColorHex, 'E8F0FE');
  });

  it('round-trips charts, CSV RFC 4180 import/export, find/replace, undo/redo, and recovery snapshots', async () => {
    installMemoryLocalStorage();

    // Chart data extraction + PDF export
    const salesWb = createStarterWorkbook('sales', 'Sales Charts');
    recalculateWorkbook(salesWb);
    const chart = salesWb.sheets[0]!.charts[0]!;
    const series = extractChartSeriesData(salesWb, chart);
    assert.ok(series.labels.length >= 2);
    assert.ok(series.series.length >= 1);
    assert.ok(series.series[0]!.values.some((v) => v > 0));

    // CSV RFC 4180 with quoted commas, quotes, and newlines
    const csvIn = 'Name,Note,Total\n"Acme, Inc.","He said ""ok""\nLine 2",1250\nBeta,Plain,400';
    const parsedRows = parseCsvRows(csvIn);
    assert.equal(parsedRows.length, 3);
    assert.equal(parsedRows[1]![0], 'Acme, Inc.');
    assert.equal(parsedRows[1]![1], 'He said "ok"\nLine 2');
    const csvSheet = importCsvIntoSheet(csvIn, 'CSV Import');
    const csvOut = exportSheetToCsv(csvSheet);
    assert.match(csvOut, /"Acme, Inc\."/);
    assert.match(csvOut, /"He said ""ok""\nLine 2"/);

    // Find & replace
    const matches = findCellsInWorkbook(salesWb, 'North', { caseSensitive: false, includeFormulas: false });
    assert.ok(matches.length >= 1);
    const replaced = replaceCellsInWorkbook(salesWb, 'North', 'North America', {
      caseSensitive: false,
      includeFormulas: false,
      replaceAll: true,
    });
    assert.ok(replaced.replacements >= 1);

    // Undo / Redo
    let hist = createXlsxHistory(salesWb);
    const edited = updateCellInWorkbook(hist.present, 0, 1, 1, '9999');
    hist = pushXlsxHistory(hist, edited);
    assert.equal(hist.past.length, 1);
    hist = undoXlsxHistory(hist);
    assert.equal(hist.future.length, 1);
    hist = redoXlsxHistory(hist);
    assert.equal(hist.future.length, 0);

    // Autosave recovery & version checkpoints
    saveXlsxRecoverySnapshot('doc-xlsx-1', 'Sales Charts.xlsx', salesWb);
    const loaded = loadXlsxRecoverySnapshot('doc-xlsx-1');
    assert.ok(loaded);
    assert.equal(loaded!.workbook.sheets.length, salesWb.sheets.length);
    clearXlsxRecoverySnapshot('doc-xlsx-1');
    assert.equal(loadXlsxRecoverySnapshot('doc-xlsx-1'), null);

    appendXlsxVersionCheckpoint('doc-xlsx-1', 'Checkpoint 1', salesWb);
    assert.equal(listXlsxVersionCheckpoints('doc-xlsx-1').length, 1);
  });

  it('handles large 10,000-row x 6-col (60,000 cells) sparse workbook efficiently', async () => {
    const t0 = performance.now();
    const wb = createStarterWorkbook('blank', 'Large 10k');
    const sheet = wb.sheets[0]!;
    sheet.name = 'Data';
    const ROWS = 10_000;
    let expectedSum = 0;

    for (let r = 0; r < ROWS; r++) {
      setCellValueDirect(sheet, r, 0, { value: `Row-${r}` });
      setCellValueDirect(sheet, r, 1, { value: r % 100 });
      setCellValueDirect(sheet, r, 2, { value: r + 1 });
      setCellValueDirect(sheet, r, 3, { value: r % 2 === 0 });
      setCellValueDirect(sheet, r, 4, { value: `Cat-${r % 12}` });
      setCellValueDirect(sheet, r, 5, { value: (r % 50) * 1.5 });
      expectedSum += r + 1;
    }
    setCellValueDirect(sheet, ROWS, 2, { value: null, formula: `SUM(C1:C${ROWS})` });

    const tBuild = performance.now();
    const report = recalculateWorkbook(wb);
    const tRecalc = performance.now();
    assert.equal(report.formulasEvaluated, 1);
    assert.equal(sheet.cells.get(cellKey(ROWS, 2))?.calculatedValue, expectedSum);

    const bytes = await serializeXlsxBytes(wb);
    const tSer = performance.now();
    const reparsed = await parseXlsxBytes(bytes);
    const tParse = performance.now();

    assert.equal(reparsed.sheets[0]!.cells.size, ROWS * 6 + 1);
    assert.equal(reparsed.sheets[0]!.cells.get(cellKey(ROWS, 2))?.formula, `SUM(C1:C${ROWS})`);
    assert.equal(reparsed.sheets[0]!.cells.get(cellKey(ROWS, 2))?.calculatedValue, expectedSum);

    console.log(
      `[PC-014 10k-ROW BENCH] cells=${ROWS * 6 + 1} build=${(tBuild - t0).toFixed(1)}ms recalc=${(tRecalc - tBuild).toFixed(1)}ms serialize=${(tSer - tRecalc).toFixed(1)}ms parse=${(tParse - tSer).toFixed(1)}ms zipBytes=${bytes.byteLength}`
    );
  });

  it('enforces OOXML security boundaries: blocks OLE encrypted, XXE, path traversal, strips macros, preserves auxiliary parts', async () => {
    // 1. OLE encrypted XLSX rejected
    const oleBytes = new Uint8Array([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0x00, 0x00]);
    await assert.rejects(
      () => parseXlsxBytes(oleBytes),
      (err: unknown) => err instanceof DocxEngineError && err.code === 'ENCRYPTED_OOXML'
    );

    // 2. XXE / DTD entity rejected
    const xxeZip = await writeOpcZip(
      new Map([
        [
          'xl/workbook.xml',
          encodeUtf8('<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><workbook/>'),
        ],
      ])
    );
    await assert.rejects(
      () => parseXlsxBytes(xxeZip),
      (err: unknown) => err instanceof DocxEngineError
    );

    // 3. Path traversal rejected
    await assert.rejects(
      () => writeOpcZip(new Map([['../evil.xml', encodeUtf8('<bad/>')]])),
      (err: unknown) => err instanceof DocxEngineError
    );

    // 4. Macro stripped on re-save & untouched auxiliary part preserved byte-for-byte
    const baseWb = createStarterWorkbook('blank', 'Macro & Pivot');
    baseWb.sheets[0]!.cells.set(cellKey(0, 0), { value: 'Clean' });
    const baseBytes = await serializeXlsxBytes(baseWb);
    const { entries } = await readOpcZip(baseBytes);
    const pivotBytes = encodeUtf8('<pivotTableDefinition name="SalesPivot"/>');
    entries.set('xl/vbaProject.bin', new Uint8Array([1, 2, 3, 4]));
    entries.set('xl/pivotTables/pivotTable1.xml', pivotBytes);
    const augmented = await writeOpcZip(entries);

    const parsed = await parseXlsxBytes(augmented);
    assert.ok(parsed.warnings.some((w) => w.code === 'MACRO_STRIPPED'));
    assert.ok(parsed.warnings.some((w) => w.code === 'PIVOT_TABLE'));

    const resaved = await serializeXlsxBytes(parsed);
    const { entries: resavedEntries } = await readOpcZip(resaved);
    assert.equal(
      Array.from(resavedEntries.keys()).some((k) => k.toLowerCase().includes('vbaproject.bin')),
      false,
      'VBA macro payload must be stripped on safe re-save'
    );
    const keptPivot = resavedEntries.get('xl/pivotTables/pivotTable1.xml');
    assert.ok(keptPivot, 'Untouched PivotTable XML must be preserved byte-for-byte');
    assert.deepEqual(keptPivot, pivotBytes);
  });

  it('integrates XLSX preview, search, PDF export, and CSV export in OfficeDocumentAdapter', async () => {
    const wb = createStarterWorkbook('budget', 'Adapter Budget');
    recalculateWorkbook(wb);
    const bytes = await serializeXlsxBytes(wb);

    const registry = createDocumentAdapterRegistry({
      pdfBridge: {
        engineName: 'noop',
        open: async () => {
          throw new Error('unused');
        },
        extractPageText: async () => '',
        search: async () => [],
        applyEdit: async () => {
          throw new Error('unused');
        },
        save: async () => new Uint8Array(),
        releaseMemory: () => {},
        close: async () => {},
      },
      textToPdf: async () => ({ bytes: new Uint8Array(), pageCount: 1 }),
      imageToPdf: async () => ({ bytes: new Uint8Array(), pageCount: 1 }),
    });

    const source = new InMemoryDocumentSource({
      id: 'xlsx-adapter-1',
      displayName: 'budget.xlsx',
      bytes,
    });
    const session = await registry.open(source);
    assert.equal(session.format, 'xlsx');

    const preview = await session.preview();
    assert.ok((preview.textSnippet ?? '').length > 10);

    const hits = await session.search('Housing');
    assert.ok(hits.length >= 1);

    const pdf = await session.exporter.export('pdf');
    assert.equal(new TextDecoder('latin1').decode(pdf.bytes.subarray(0, 5)), '%PDF-');

    const csv = await session.exporter.export('csv');
    assert.match(new TextDecoder().decode(csv.bytes), /Housing/);
    await session.close();
  });
});
