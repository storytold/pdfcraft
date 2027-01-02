/**
 * PC-012 Proof-of-Concept: XLSX parser, formula evaluator, cell editor, round-trip writer, and PDF grid preview.
 * Isolated prototype under `prototypes/office-engines/` — NOT integrated into production app.
 *
 * Models the recommended Rust architecture: `calamine` + `ironcalc` + `umya-spreadsheet`/`rust_xlsxwriter`.
 */

import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';
import {
  asciiSafe,
  escapeXml,
  readXmlEntry,
  readZip,
  stripMacroEntries,
  unescapeXml,
  writeZip,
  type ZipSecurityFlags,
} from './ooxmlZip';

export interface XlsxCell {
  ref: string; // e.g. "B2"
  value?: string | number | boolean;
  formula?: string; // without leading '='
  evaluated?: string | number | boolean | '#CYCLE!' | '#REF!' | '#DIV/0!' | '#ERR!';
}

export interface XlsxSheet {
  name: string;
  cells: Map<string, XlsxCell>;
}

export interface XlsxWorkbookModel {
  sheets: XlsxSheet[];
  security: ZipSecurityFlags;
}

export function colToIndex(col: string): number {
  let idx = 0;
  for (let i = 0; i < col.length; i++) {
    idx = idx * 26 + (col.charCodeAt(i) - 64);
  }
  return idx;
}

export function indexToCol(index: number): string {
  let n = index;
  let out = '';
  while (n > 0) {
    const rem = (n - 1) % 26;
    out = String.fromCharCode(65 + rem) + out;
    n = Math.floor((n - 1) / 26);
  }
  return out;
}

function parseCellRef(ref: string): { col: number; row: number } | null {
  const m = /^([A-Z]+)(\d+)$/i.exec(ref.trim());
  if (!m) return null;
  return { col: colToIndex(m[1]!.toUpperCase()), row: Number(m[2]) };
}

function expandRange(rangeRef: string): string[] {
  const parts = rangeRef.split(':');
  if (parts.length !== 2) return [rangeRef.toUpperCase()];
  const start = parseCellRef(parts[0]!);
  const end = parseCellRef(parts[1]!);
  if (!start || !end) return [];
  const refs: string[] = [];
  const minC = Math.min(start.col, end.col);
  const maxC = Math.max(start.col, end.col);
  const minR = Math.min(start.row, end.row);
  const maxR = Math.max(start.row, end.row);
  for (let r = minR; r <= maxR; r++) {
    for (let c = minC; c <= maxC; c++) {
      refs.push(`${indexToCol(c)}${r}`);
    }
  }
  return refs;
}

function splitTopLevelArgs(argStr: string): string[] {
  const args: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < argStr.length; i++) {
    const ch = argStr[i];
    if (ch === '(') depth++;
    else if (ch === ')') depth--;
    else if (ch === ',' && depth === 0) {
      args.push(argStr.slice(start, i).trim());
      start = i + 1;
    }
  }
  const tail = argStr.slice(start).trim();
  if (tail) args.push(tail);
  return args;
}

function toNumericValues(args: string[], evalCell: (ref: string) => XlsxCell['evaluated'], evalExpr: (e: string) => XlsxCell['evaluated']): number[] {
  const nums: number[] = [];
  for (const arg of args) {
    if (arg.includes(':')) {
      for (const ref of expandRange(arg)) {
        const v = evalCell(ref);
        if (typeof v === 'number' && Number.isFinite(v)) nums.push(v);
      }
    } else if (/^[A-Z]+\d+$/i.test(arg)) {
      const v = evalCell(arg.toUpperCase());
      if (typeof v === 'number' && Number.isFinite(v)) nums.push(v);
    } else {
      const v = evalExpr(arg);
      if (typeof v === 'number' && Number.isFinite(v)) nums.push(v);
    }
  }
  return nums;
}

export function evaluateSheetFormulas(sheet: XlsxSheet): void {
  const visiting = new Set<string>();
  const memo = new Map<string, XlsxCell['evaluated']>();

  const evalCell = (rawRef: string): XlsxCell['evaluated'] => {
    const ref = rawRef.toUpperCase();
    if (memo.has(ref)) return memo.get(ref);
    if (visiting.has(ref)) return '#CYCLE!';
    const cell = sheet.cells.get(ref);
    if (!cell) return 0;
    if (!cell.formula) {
      memo.set(ref, cell.value);
      cell.evaluated = cell.value;
      return cell.value;
    }
    visiting.add(ref);
    const res = evalExpr(cell.formula);
    visiting.delete(ref);
    memo.set(ref, res);
    cell.evaluated = res;
    return res;
  };

  const evalExpr = (raw: string): XlsxCell['evaluated'] => {
    const expr = raw.trim().replace(/^=/, '');
    if (!expr) return '';

    // Function calls: SUM, AVERAGE, MIN, MAX, COUNT, IF
    const fnMatch = /^([A-Z]+)\(([\s\S]*)\)$/i.exec(expr);
    if (fnMatch) {
      const fn = fnMatch[1]!.toUpperCase();
      const args = splitTopLevelArgs(fnMatch[2]!);
      if (fn === 'SUM') return toNumericValues(args, evalCell, evalExpr).reduce((a, b) => a + b, 0);
      if (fn === 'AVERAGE') {
        const vals = toNumericValues(args, evalCell, evalExpr);
        return vals.length === 0 ? '#DIV/0!' : vals.reduce((a, b) => a + b, 0) / vals.length;
      }
      if (fn === 'MIN') {
        const vals = toNumericValues(args, evalCell, evalExpr);
        return vals.length === 0 ? 0 : Math.min(...vals);
      }
      if (fn === 'MAX') {
        const vals = toNumericValues(args, evalCell, evalExpr);
        return vals.length === 0 ? 0 : Math.max(...vals);
      }
      if (fn === 'COUNT') {
        return toNumericValues(args, evalCell, evalExpr).length;
      }
      if (fn === 'IF' && args.length >= 2) {
        const cond = evalExpr(args[0]!);
        const truthy = cond === true || (typeof cond === 'number' && cond !== 0);
        return truthy ? evalExpr(args[1]!) : args[2] !== undefined ? evalExpr(args[2]) : false;
      }
      return '#ERR!';
    }

    // String literal
    if (expr.startsWith('"') && expr.endsWith('"')) {
      return expr.slice(1, -1);
    }

    // Simple binary comparison (>, <, >=, <=, =, <>)
    const cmpMatch = /^(.+?)(>=|<=|<>|>|<|=)(.+)$/.exec(expr);
    if (cmpMatch) {
      const l = evalExpr(cmpMatch[1]!);
      const op = cmpMatch[2]!;
      const r = evalExpr(cmpMatch[3]!);
      if (typeof l === 'string' && l.startsWith('#')) return l;
      if (typeof r === 'string' && r.startsWith('#')) return r;
      if (op === '>') return Number(l) > Number(r);
      if (op === '<') return Number(l) < Number(r);
      if (op === '>=') return Number(l) >= Number(r);
      if (op === '<=') return Number(l) <= Number(r);
      if (op === '<>') return l !== r;
      return l === r;
    }

    // Safe arithmetic (+ - * /) without eval()/new Function()
    if (/^[+\-]?(?:\d+(?:\.\d+)?|\.\d+)$/.test(expr)) {
      return Number(expr);
    }
    if (/^[A-Z]+\d+$/i.test(expr)) {
      return evalCell(expr);
    }

    // Binary + or - (right-to-left scan outside parens)
    let depth = 0;
    for (let i = expr.length - 1; i > 0; i--) {
      const ch = expr[i]!;
      if (ch === ')') depth++;
      else if (ch === '(') depth--;
      else if (depth === 0 && (ch === '+' || ch === '-')) {
        const l = evalExpr(expr.slice(0, i));
        const r = evalExpr(expr.slice(i + 1));
        if (typeof l === 'string' && l.startsWith('#')) return l;
        if (typeof r === 'string' && r.startsWith('#')) return r;
        return ch === '+' ? Number(l) + Number(r) : Number(l) - Number(r);
      }
    }
    // Binary * or /
    depth = 0;
    for (let i = expr.length - 1; i > 0; i--) {
      const ch = expr[i]!;
      if (ch === ')') depth++;
      else if (ch === '(') depth--;
      else if (depth === 0 && (ch === '*' || ch === '/')) {
        const l = evalExpr(expr.slice(0, i));
        const r = evalExpr(expr.slice(i + 1));
        if (typeof l === 'string' && l.startsWith('#')) return l;
        if (typeof r === 'string' && r.startsWith('#')) return r;
        if (ch === '/' && Number(r) === 0) return '#DIV/0!';
        return ch === '*' ? Number(l) * Number(r) : Number(l) / Number(r);
      }
    }
    if (expr.startsWith('(') && expr.endsWith(')')) {
      return evalExpr(expr.slice(1, -1));
    }
    return '#ERR!';
  };

  for (const ref of sheet.cells.keys()) {
    evalCell(ref);
  }
}

export function buildXlsxBytes(sheets: XlsxSheet[]): Uint8Array {
  const sharedStrings: string[] = [];
  const sharedIndex = new Map<string, number>();
  const intern = (s: string): number => {
    const existing = sharedIndex.get(s);
    if (existing !== undefined) return existing;
    const idx = sharedStrings.length;
    sharedStrings.push(s);
    sharedIndex.set(s, idx);
    return idx;
  };

  const entries = new Map<string, string | Uint8Array>();

  const sheetOverrides = sheets
    .map(
      (_, idx) =>
        `<Override PartName="/xl/worksheets/sheet${idx + 1}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>`,
    )
    .join('');

  entries.set(
    '[Content_Types].xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>
  ${sheetOverrides}
</Types>`,
  );

  entries.set(
    '_rels/.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>`,
  );

  const wbSheetsXml = sheets
    .map((s, idx) => `<sheet name="${escapeXml(s.name)}" sheetId="${idx + 1}" r:id="rId${idx + 1}"/>`)
    .join('');
  entries.set(
    'xl/workbook.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>${wbSheetsXml}</sheets>
</workbook>`,
  );

  const wbRels = [
    ...sheets.map(
      (_, idx) =>
        `<Relationship Id="rId${idx + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet${idx + 1}.xml"/>`,
    ),
    `<Relationship Id="rIdSS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>`,
  ].join('');
  entries.set(
    'xl/_rels/workbook.xml.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">${wbRels}</Relationships>`,
  );

  sheets.forEach((sheet, idx) => {
    const byRow = new Map<number, XlsxCell[]>();
    for (const cell of sheet.cells.values()) {
      const pos = parseCellRef(cell.ref);
      if (!pos) continue;
      const list = byRow.get(pos.row) ?? [];
      list.push(cell);
      byRow.set(pos.row, list);
    }
    const sortedRows = Array.from(byRow.entries()).sort((a, b) => a[0] - b[0]);
    const rowsXml = sortedRows
      .map(([rowNum, cells]) => {
        cells.sort((a, b) => (parseCellRef(a.ref)?.col ?? 0) - (parseCellRef(b.ref)?.col ?? 0));
        const cellsXml = cells
          .map((cell) => {
            if (cell.formula) {
              const cached = cell.evaluated ?? cell.value;
              const vPart =
                cached !== undefined
                  ? typeof cached === 'string'
                    ? `<v>${escapeXml(cached)}</v>`
                    : typeof cached === 'boolean'
                      ? `<v>${cached ? 1 : 0}</v>`
                      : `<v>${cached}</v>`
                  : '';
              const tAttr = typeof cached === 'string' ? ' t="str"' : typeof cached === 'boolean' ? ' t="b"' : '';
              return `<c r="${cell.ref}"${tAttr}><f>${escapeXml(cell.formula)}</f>${vPart}</c>`;
            }
            if (typeof cell.value === 'string') {
              const sIdx = intern(cell.value);
              return `<c r="${cell.ref}" t="s"><v>${sIdx}</v></c>`;
            }
            if (typeof cell.value === 'boolean') {
              return `<c r="${cell.ref}" t="b"><v>${cell.value ? 1 : 0}</v></c>`;
            }
            if (typeof cell.value === 'number') {
              return `<c r="${cell.ref}"><v>${cell.value}</v></c>`;
            }
            return `<c r="${cell.ref}"/>`;
          })
          .join('');
        return `<row r="${rowNum}">${cellsXml}</row>`;
      })
      .join('');
    entries.set(
      `xl/worksheets/sheet${idx + 1}.xml`,
      `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>${rowsXml}</sheetData></worksheet>`,
    );
  });

  const siXml = sharedStrings.map((s) => `<si><t xml:space="preserve">${escapeXml(s)}</t></si>`).join('');
  entries.set(
    'xl/sharedStrings.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="${sharedStrings.length}" uniqueCount="${sharedStrings.length}">${siXml}</sst>`,
  );

  return writeZip(entries);
}

export function parseXlsxBytes(bytes: Uint8Array): XlsxWorkbookModel {
  const { entries, security } = readZip(bytes);
  const wbXml = readXmlEntry(entries, 'xl/workbook.xml');
  if (!wbXml) {
    throw new Error('Missing xl/workbook.xml in XLSX container');
  }

  const ssXml = readXmlEntry(entries, 'xl/sharedStrings.xml') ?? '';
  const sharedStrings = Array.from(ssXml.matchAll(/<t(?:\s+[^>]*)?>([\s\S]*?)<\/t>/g)).map((m) =>
    unescapeXml(m[1]!),
  );

  const sheetMatches = Array.from(wbXml.matchAll(/<sheet\b[^>]*name="([^"]+)"[^>]*\/>/g));
  const sheets: XlsxSheet[] = sheetMatches.map((m, idx) => {
    const name = unescapeXml(m[1]!);
    const sheetXml = readXmlEntry(entries, `xl/worksheets/sheet${idx + 1}.xml`) ?? '';
    const cells = new Map<string, XlsxCell>();
    const cellRegex = /<c\b([^>]*)>([\s\S]*?)<\/c>/g;
    let cm: RegExpExecArray | null;
    while ((cm = cellRegex.exec(sheetXml)) !== null) {
      const attrs = cm[1]!;
      const body = cm[2]!;
      const refM = /r="([A-Z]+\d+)"/i.exec(attrs);
      if (!refM) continue;
      const ref = refM[1]!.toUpperCase();
      const tM = /t="([^"]+)"/.exec(attrs);
      const t = tM?.[1];
      const fM = /<f[^>]*>([\s\S]*?)<\/f>/.exec(body);
      const vM = /<v[^>]*>([\s\S]*?)<\/v>/.exec(body);
      const cell: XlsxCell = { ref };
      if (fM) {
        cell.formula = unescapeXml(fM[1]!);
      }
      if (vM) {
        const rawV = unescapeXml(vM[1]!);
        if (t === 's') {
          const sIdx = Number(rawV);
          cell.value = sharedStrings[sIdx] ?? '';
        } else if (t === 'b') {
          cell.value = rawV === '1';
        } else if (t === 'str') {
          cell.evaluated = rawV;
          if (!cell.formula) cell.value = rawV;
        } else {
          const num = Number(rawV);
          if (cell.formula) {
            cell.evaluated = Number.isFinite(num) ? num : rawV;
          } else {
            cell.value = Number.isFinite(num) ? num : rawV;
          }
        }
      }
      cells.set(ref, cell);
    }
    const sheet: XlsxSheet = { name, cells };
    evaluateSheetFormulas(sheet);
    return sheet;
  });

  return { sheets, security };
}

export function saveXlsxSafeRoundTrip(originalBytes: Uint8Array, workbook: XlsxWorkbookModel): Uint8Array {
  const { entries } = readZip(originalBytes);
  const safe = stripMacroEntries(entries);
  const rebuilt = readZip(buildXlsxBytes(workbook.sheets)).entries;
  for (const [k, v] of rebuilt.entries()) {
    if (k.startsWith('xl/')) safe.set(k, v);
  }
  return writeZip(safe);
}

export async function renderXlsxPreviewPdf(workbook: XlsxWorkbookModel): Promise<Uint8Array> {
  const pdf = await PDFDocument.create();
  const regular = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  for (const sheet of workbook.sheets) {
    const page = pdf.addPage([792, 612]); // landscape
    page.drawText(asciiSafe(`Sheet: ${sheet.name}`), { x: 40, y: 572, size: 14, font: bold, color: rgb(0.1, 0.12, 0.16) });
    let maxRow = 1;
    let maxCol = 1;
    for (const ref of sheet.cells.keys()) {
      const p = parseCellRef(ref);
      if (p) {
        if (p.row > maxRow) maxRow = p.row;
        if (p.col > maxCol) maxCol = p.col;
      }
    }
    const renderRows = Math.min(maxRow, 24);
    const renderCols = Math.min(maxCol, 8);
    const colW = (792 - 80) / renderCols;
    const rowH = 19;
    let y = 548;

    for (let r = 1; r <= renderRows; r++) {
      for (let c = 1; c <= renderCols; c++) {
        const ref = `${indexToCol(c)}${r}`;
        const cell = sheet.cells.get(ref);
        const val = cell?.evaluated ?? cell?.value ?? '';
        const x = 40 + (c - 1) * colW;
        page.drawRectangle({
          x,
          y: y - rowH,
          width: colW,
          height: rowH,
          borderColor: rgb(0.78, 0.81, 0.86),
          borderWidth: 0.6,
          color: r === 1 ? rgb(0.92, 0.94, 0.98) : rgb(1, 1, 1),
        });
        const label =
          typeof val === 'number' ? (Number.isInteger(val) ? String(val) : val.toFixed(2)) : String(val);
        page.drawText(asciiSafe(label).slice(0, 18), {
          x: x + 4,
          y: y - rowH + 6,
          size: 8.5,
          font: r === 1 ? bold : regular,
          color: rgb(0.1, 0.12, 0.16),
        });
      }
      y -= rowH;
    }
  }

  return pdf.save();
}

export function createSyntheticXlsxFixture(dataRows: number): XlsxSheet[] {
  const cells = new Map<string, XlsxCell>([
    ['A1', { ref: 'A1', value: 'Item' }],
    ['B1', { ref: 'B1', value: 'Qty' }],
    ['C1', { ref: 'C1', value: 'UnitPrice' }],
    ['D1', { ref: 'D1', value: 'Total' }],
    ['E1', { ref: 'E1', value: 'Flag' }],
  ]);

  for (let r = 2; r <= dataRows + 1; r++) {
    cells.set(`A${r}`, { ref: `A${r}`, value: `SKU-${r - 1}` });
    cells.set(`B${r}`, { ref: `B${r}`, value: (r % 12) + 1 });
    cells.set(`C${r}`, { ref: `C${r}`, value: 15 + (r % 7) * 5 });
    cells.set(`D${r}`, { ref: `D${r}`, formula: `B${r}*C${r}` });
    cells.set(`E${r}`, { ref: `E${r}`, formula: `IF(D${r}>200,"HIGH","OK")` });
  }
  const totalRow = dataRows + 2;
  cells.set(`A${totalRow}`, { ref: `A${totalRow}`, value: 'Summary' });
  cells.set(`B${totalRow}`, { ref: `B${totalRow}`, formula: `SUM(B2:B${dataRows + 1})` });
  cells.set(`C${totalRow}`, { ref: `C${totalRow}`, formula: `AVERAGE(C2:C${dataRows + 1})` });
  cells.set(`D${totalRow}`, { ref: `D${totalRow}`, formula: `SUM(D2:D${dataRows + 1})` });
  cells.set(`E${totalRow}`, { ref: `E${totalRow}`, formula: `COUNT(D2:D${dataRows + 1})` });

  const sheet: XlsxSheet = { name: 'Budget', cells };
  evaluateSheetFormulas(sheet);
  return [sheet];
}
