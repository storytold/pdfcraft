/**
 * Pure TypeScript Excel-compatible formula parser & dependency-ordered evaluator (PC-014).
 *
 * Zero `eval` / `Function` calls — strictly a deterministic recursive-descent parser.
 * Supports:
 * - Arithmetic (`+`, `-`, `*`, `/`, `^`, unary `-`/`+`), string concat (`&`), comparisons (`=`, `<>`, `<`, `<=`, `>`, `>=`)
 * - Cell references (`A1`, `$B$2`), ranges (`A1:C10`), and cross-sheet refs (`Sheet2!B4`, `'Monthly Budget'!B7:B12`)
 * - Functions: SUM, AVERAGE, AVG, MIN, MAX, COUNT, COUNTA, COUNTIF, SUMIF, IF, AND, OR, NOT,
 *   ABS, ROUND, ROUNDUP, ROUNDDOWN, INT, MOD, SQRT, POWER, FLOOR, CEIL,
 *   LEN, LOWER, UPPER, TRIM, LEFT, RIGHT, MID, CONCAT, CONCATENATE,
 *   IFERROR, ISBLANK, ISNUMBER, ISTEXT, TRUE, FALSE, PI, VLOOKUP, INDEX, MATCH
 *
 * Explicitly reports unsupported functions (`#UNSUPPORTED!`) and cycles (`#CYCLE!`)
 * without ever overwriting `cell.formula`.
 */

import {
  cellKey,
  parseCellKey,
  parseCellRef,
  type XlsxErrorValue,
  type XlsxScalarValue,
  type XlsxSheet,
  type XlsxWorkbook,
} from './xlsxModel.ts';

export const SUPPORTED_EXCEL_FUNCTIONS = new Set([
  'SUM', 'AVERAGE', 'AVG', 'MIN', 'MAX', 'COUNT', 'COUNTA', 'COUNTIF', 'SUMIF',
  'IF', 'AND', 'OR', 'NOT', 'IFERROR', 'ISBLANK', 'ISNUMBER', 'ISTEXT',
  'ABS', 'ROUND', 'ROUNDUP', 'ROUNDDOWN', 'INT', 'MOD', 'SQRT', 'POWER', 'FLOOR', 'CEIL',
  'LEN', 'LOWER', 'UPPER', 'TRIM', 'LEFT', 'RIGHT', 'MID', 'CONCAT', 'CONCATENATE',
  'TRUE', 'FALSE', 'PI', 'VLOOKUP', 'INDEX', 'MATCH',
]);

type Token =
  | { type: 'number'; value: number }
  | { type: 'string'; value: string }
  | { type: 'bool'; value: boolean }
  | { type: 'error'; value: XlsxErrorValue }
  | { type: 'ref'; sheet?: string; ref: string }
  | { type: 'ident'; value: string }
  | { type: 'op'; value: string }
  | { type: 'lparen' }
  | { type: 'rparen' }
  | { type: 'comma' }
  | { type: 'colon' }
  | { type: 'eof' };

type EvalValue =
  | { kind: 'scalar'; v: XlsxScalarValue }
  | { kind: 'error'; e: XlsxErrorValue }
  | { kind: 'range'; cells: EvalValue[]; matrix: EvalValue[][] };

class FormulaEvalAbort extends Error {
  constructor(
    public readonly err: XlsxErrorValue,
    public readonly unsupportedFn?: string
  ) {
    super(err);
  }
}

const MAX_AST_DEPTH = 48;
const MAX_CELL_EXPAND = 25_000;

function tokenizeFormula(src: string): Token[] {
  const tokens: Token[] = [];
  let i = 0;

  while (i < src.length) {
    const ch = src[i]!;
    if (ch === ' ' || ch === '\t' || ch === '\n' || ch === '\r') {
      i += 1;
      continue;
    }

    // String literal "..." ("" escapes quote)
    if (ch === '"') {
      i += 1;
      let s = '';
      while (i < src.length) {
        if (src[i] === '"') {
          if (src[i + 1] === '"') {
            s += '"';
            i += 2;
          } else {
            i += 1;
            break;
          }
        } else {
          s += src[i]!;
          i += 1;
        }
      }
      tokens.push({ type: 'string', value: s });
      continue;
    }

    // Quoted sheet name 'My Sheet'!A1
    if (ch === "'") {
      i += 1;
      let sheet = '';
      while (i < src.length) {
        if (src[i] === "'") {
          if (src[i + 1] === "'") {
            sheet += "'";
            i += 2;
          } else {
            i += 1;
            break;
          }
        } else {
          sheet += src[i]!;
          i += 1;
        }
      }
      if (src[i] === '!') {
        i += 1;
        const refMatch = /^(\$?[A-Za-z]+\$?\d+)/.exec(src.slice(i));
        if (refMatch) {
          tokens.push({ type: 'ref', sheet, ref: refMatch[1]! });
          i += refMatch[1]!.length;
          continue;
        }
      }
      tokens.push({ type: 'error', value: '#REF!' });
      continue;
    }

    // Error literals like #DIV/0!
    if (ch === '#') {
      const m = /^#(DIV\/0!|VALUE!|REF!|NAME\?|N\/A|NUM!|CYCLE!|UNSUPPORTED!)/.exec(src.slice(i));
      if (m) {
        tokens.push({ type: 'error', value: m[0] as XlsxErrorValue });
        i += m[0].length;
        continue;
      }
      tokens.push({ type: 'error', value: '#NAME?' });
      i += 1;
      continue;
    }

    // Number literal
    if ((ch >= '0' && ch <= '9') || (ch === '.' && src[i + 1] && src[i + 1]! >= '0' && src[i + 1]! <= '9')) {
      const m = /^(\d+(\.\d+)?|\.\d+)([eE][+-]?\d+)?/.exec(src.slice(i));
      if (m) {
        tokens.push({ type: 'number', value: Number(m[0]) });
        i += m[0].length;
        continue;
      }
    }

    // Two-character operators
    const two = src.slice(i, i + 2);
    if (two === '<=' || two === '>=' || two === '<>') {
      tokens.push({ type: 'op', value: two });
      i += 2;
      continue;
    }

    if (ch === '+' || ch === '-' || ch === '*' || ch === '/' || ch === '^' || ch === '&' || ch === '=' || ch === '<' || ch === '>') {
      tokens.push({ type: 'op', value: ch });
      i += 1;
      continue;
    }
    if (ch === '(') {
      tokens.push({ type: 'lparen' });
      i += 1;
      continue;
    }
    if (ch === ')') {
      tokens.push({ type: 'rparen' });
      i += 1;
      continue;
    }
    if (ch === ',' || ch === ';') {
      tokens.push({ type: 'comma' });
      i += 1;
      continue;
    }
    if (ch === ':') {
      tokens.push({ type: 'colon' });
      i += 1;
      continue;
    }

    // Unquoted sheet!ref, cell ref, boolean, or function identifier
    const wordMatch = /^(\$?[A-Za-z_][A-Za-z0-9_.]*\$?\d*)/.exec(src.slice(i));
    if (wordMatch) {
      const word = wordMatch[1]!;
      i += word.length;
      if (src[i] === '!') {
        i += 1;
        const refMatch = /^(\$?[A-Za-z]+\$?\d+)/.exec(src.slice(i));
        if (refMatch) {
          tokens.push({ type: 'ref', sheet: word, ref: refMatch[1]! });
          i += refMatch[1]!.length;
          continue;
        }
        tokens.push({ type: 'error', value: '#REF!' });
        continue;
      }
      const upper = word.toUpperCase();
      if (upper === 'TRUE') {
        tokens.push({ type: 'bool', value: true });
      } else if (upper === 'FALSE') {
        tokens.push({ type: 'bool', value: false });
      } else if (parseCellRef(word) && src[i] !== '(') {
        tokens.push({ type: 'ref', ref: word });
      } else {
        tokens.push({ type: 'ident', value: upper });
      }
      continue;
    }

    throw new FormulaEvalAbort('#NAME?');
  }

  tokens.push({ type: 'eof' });
  return tokens;
}

function toScalar(val: EvalValue): XlsxScalarValue {
  if (val.kind === 'error') throw new FormulaEvalAbort(val.e);
  if (val.kind === 'range') {
    const first = val.cells[0];
    return first ? toScalar(first) : null;
  }
  return val.v;
}

function toNumber(val: EvalValue): number {
  const s = toScalar(val);
  if (s === null || s === '') return 0;
  if (typeof s === 'boolean') return s ? 1 : 0;
  if (typeof s === 'number') {
    if (!Number.isFinite(s)) throw new FormulaEvalAbort('#NUM!');
    return s;
  }
  const n = Number(String(s).replace(/[$,]/g, '').trim());
  if (!Number.isFinite(n)) throw new FormulaEvalAbort('#VALUE!');
  return n;
}

function toStringVal(val: EvalValue): string {
  const s = toScalar(val);
  if (s === null) return '';
  if (typeof s === 'boolean') return s ? 'TRUE' : 'FALSE';
  return String(s);
}

function toBool(val: EvalValue): boolean {
  const s = toScalar(val);
  if (typeof s === 'boolean') return s;
  if (typeof s === 'number') return s !== 0;
  if (s === null || s === '') return false;
  const u = s.toUpperCase();
  if (u === 'TRUE') return true;
  if (u === 'FALSE') return false;
  throw new FormulaEvalAbort('#VALUE!');
}

function flattenArgs(args: EvalValue[]): EvalValue[] {
  const out: EvalValue[] = [];
  for (const a of args) {
    if (a.kind === 'range') out.push(...a.cells);
    else out.push(a);
  }
  return out;
}

function matchesCriteria(target: XlsxScalarValue, criteria: XlsxScalarValue): boolean {
  if (typeof criteria === 'string') {
    const m = /^(<=|>=|<>|<|>|=)(.*)$/.exec(criteria);
    if (m) {
      const op = m[1]!;
      const rhsRaw = m[2]!;
      const rhsNum = Number(rhsRaw);
      if (typeof target === 'number' && rhsRaw !== '' && Number.isFinite(rhsNum)) {
        if (op === '<') return target < rhsNum;
        if (op === '<=') return target <= rhsNum;
        if (op === '>') return target > rhsNum;
        if (op === '>=') return target >= rhsNum;
        if (op === '=') return target === rhsNum;
        if (op === '<>') return target !== rhsNum;
      }
      const lhsStr = target === null ? '' : String(target).toLowerCase();
      const rhsStr = rhsRaw.toLowerCase();
      if (op === '=') return lhsStr === rhsStr;
      if (op === '<>') return lhsStr !== rhsStr;
      if (op === '<') return lhsStr < rhsStr;
      if (op === '<=') return lhsStr <= rhsStr;
      if (op === '>') return lhsStr > rhsStr;
      if (op === '>=') return lhsStr >= rhsStr;
    }
    return String(target ?? '').toLowerCase() === criteria.toLowerCase();
  }
  return target === criteria;
}

function invokeExcelFunction(
  name: string,
  args: EvalValue[],
  unsupportedCollector: Set<string>
): EvalValue {
  if (!SUPPORTED_EXCEL_FUNCTIONS.has(name)) {
    unsupportedCollector.add(name);
    throw new FormulaEvalAbort('#UNSUPPORTED!', name);
  }

  switch (name) {
    case 'TRUE': return { kind: 'scalar', v: true };
    case 'FALSE': return { kind: 'scalar', v: false };
    case 'PI': return { kind: 'scalar', v: Math.PI };

    case 'SUM': {
      let sum = 0;
      for (const item of flattenArgs(args)) {
        if (item.kind === 'error') throw new FormulaEvalAbort(item.e);
        if (item.kind === 'scalar' && typeof item.v === 'number') sum += item.v;
        else if (item.kind === 'scalar' && typeof item.v === 'boolean') sum += item.v ? 1 : 0;
      }
      return { kind: 'scalar', v: sum };
    }
    case 'AVERAGE':
    case 'AVG': {
      let sum = 0;
      let count = 0;
      for (const item of flattenArgs(args)) {
        if (item.kind === 'error') throw new FormulaEvalAbort(item.e);
        if (item.kind === 'scalar' && typeof item.v === 'number') {
          sum += item.v;
          count += 1;
        }
      }
      if (count === 0) throw new FormulaEvalAbort('#DIV/0!');
      return { kind: 'scalar', v: sum / count };
    }
    case 'MIN': {
      let best: number | null = null;
      for (const item of flattenArgs(args)) {
        if (item.kind === 'error') throw new FormulaEvalAbort(item.e);
        if (item.kind === 'scalar' && typeof item.v === 'number') {
          best = best === null ? item.v : Math.min(best, item.v);
        }
      }
      return { kind: 'scalar', v: best ?? 0 };
    }
    case 'MAX': {
      let best: number | null = null;
      for (const item of flattenArgs(args)) {
        if (item.kind === 'error') throw new FormulaEvalAbort(item.e);
        if (item.kind === 'scalar' && typeof item.v === 'number') {
          best = best === null ? item.v : Math.max(best, item.v);
        }
      }
      return { kind: 'scalar', v: best ?? 0 };
    }
    case 'COUNT': {
      let count = 0;
      for (const item of flattenArgs(args)) {
        if (item.kind === 'scalar' && typeof item.v === 'number') count += 1;
      }
      return { kind: 'scalar', v: count };
    }
    case 'COUNTA': {
      let count = 0;
      for (const item of flattenArgs(args)) {
        if (item.kind === 'scalar' && item.v !== null && item.v !== '') count += 1;
      }
      return { kind: 'scalar', v: count };
    }
    case 'COUNTIF': {
      const range = args[0] ? (args[0].kind === 'range' ? args[0].cells : [args[0]]) : [];
      const crit = args[1] ? toScalar(args[1]) : null;
      let count = 0;
      for (const item of range) {
        if (item.kind === 'scalar' && matchesCriteria(item.v, crit)) count += 1;
      }
      return { kind: 'scalar', v: count };
    }
    case 'SUMIF': {
      const range = args[0] ? (args[0].kind === 'range' ? args[0].cells : [args[0]]) : [];
      const crit = args[1] ? toScalar(args[1]) : null;
      const sumRange = args[2] ? (args[2].kind === 'range' ? args[2].cells : [args[2]]) : range;
      let sum = 0;
      for (let i = 0; i < range.length; i++) {
        const cur = range[i]!;
        const tgt = sumRange[i];
        if (cur.kind === 'scalar' && matchesCriteria(cur.v, crit) && tgt?.kind === 'scalar' && typeof tgt.v === 'number') {
          sum += tgt.v;
        }
      }
      return { kind: 'scalar', v: sum };
    }

    case 'AND': {
      const flat = flattenArgs(args);
      if (flat.length === 0) throw new FormulaEvalAbort('#VALUE!');
      return { kind: 'scalar', v: flat.every((a) => toBool(a)) };
    }
    case 'OR': {
      const flat = flattenArgs(args);
      if (flat.length === 0) throw new FormulaEvalAbort('#VALUE!');
      return { kind: 'scalar', v: flat.some((a) => toBool(a)) };
    }
    case 'NOT': return { kind: 'scalar', v: !toBool(args[0] ?? { kind: 'scalar', v: false }) };

    case 'ISBLANK': {
      const s = args[0] ? toScalar(args[0]) : null;
      return { kind: 'scalar', v: s === null || s === '' };
    }
    case 'ISNUMBER': {
      const a = args[0];
      return { kind: 'scalar', v: Boolean(a && a.kind === 'scalar' && typeof a.v === 'number') };
    }
    case 'ISTEXT': {
      const a = args[0];
      return { kind: 'scalar', v: Boolean(a && a.kind === 'scalar' && typeof a.v === 'string') };
    }

    case 'ABS': return { kind: 'scalar', v: Math.abs(toNumber(args[0]!)) };
    case 'SQRT': {
      const n = toNumber(args[0]!);
      if (n < 0) throw new FormulaEvalAbort('#NUM!');
      return { kind: 'scalar', v: Math.sqrt(n) };
    }
    case 'POWER': return { kind: 'scalar', v: Math.pow(toNumber(args[0]!), toNumber(args[1]!)) };
    case 'INT': return { kind: 'scalar', v: Math.floor(toNumber(args[0]!)) };
    case 'MOD': {
      const a = toNumber(args[0]!);
      const b = toNumber(args[1]!);
      if (b === 0) throw new FormulaEvalAbort('#DIV/0!');
      return { kind: 'scalar', v: a - b * Math.floor(a / b) };
    }
    case 'ROUND': {
      const n = toNumber(args[0]!);
      const d = args[1] ? Math.trunc(toNumber(args[1])) : 0;
      const f = Math.pow(10, d);
      return { kind: 'scalar', v: Math.round(n * f) / f };
    }
    case 'ROUNDUP': {
      const n = toNumber(args[0]!);
      const d = args[1] ? Math.trunc(toNumber(args[1])) : 0;
      const f = Math.pow(10, d);
      return { kind: 'scalar', v: (n >= 0 ? Math.ceil(n * f) : Math.floor(n * f)) / f };
    }
    case 'ROUNDDOWN': {
      const n = toNumber(args[0]!);
      const d = args[1] ? Math.trunc(toNumber(args[1])) : 0;
      const f = Math.pow(10, d);
      return { kind: 'scalar', v: Math.trunc(n * f) / f };
    }
    case 'FLOOR': {
      const n = toNumber(args[0]!);
      const sig = args[1] ? toNumber(args[1]) : 1;
      if (sig === 0) throw new FormulaEvalAbort('#DIV/0!');
      return { kind: 'scalar', v: Math.floor(n / sig) * sig };
    }
    case 'CEIL': {
      const n = toNumber(args[0]!);
      const sig = args[1] ? toNumber(args[1]) : 1;
      if (sig === 0) throw new FormulaEvalAbort('#DIV/0!');
      return { kind: 'scalar', v: Math.ceil(n / sig) * sig };
    }

    case 'LEN': return { kind: 'scalar', v: toStringVal(args[0]!).length };
    case 'LOWER': return { kind: 'scalar', v: toStringVal(args[0]!).toLowerCase() };
    case 'UPPER': return { kind: 'scalar', v: toStringVal(args[0]!).toUpperCase() };
    case 'TRIM': return { kind: 'scalar', v: toStringVal(args[0]!).trim().replace(/\s+/g, ' ') };
    case 'LEFT': {
      const s = toStringVal(args[0]!);
      const n = args[1] ? Math.max(0, Math.trunc(toNumber(args[1]))) : 1;
      return { kind: 'scalar', v: s.slice(0, n) };
    }
    case 'RIGHT': {
      const s = toStringVal(args[0]!);
      const n = args[1] ? Math.max(0, Math.trunc(toNumber(args[1]))) : 1;
      return { kind: 'scalar', v: n === 0 ? '' : s.slice(-n) };
    }
    case 'MID': {
      const s = toStringVal(args[0]!);
      const start = Math.max(1, Math.trunc(toNumber(args[1]!))) - 1;
      const len = Math.max(0, Math.trunc(toNumber(args[2]!)));
      return { kind: 'scalar', v: s.slice(start, start + len) };
    }
    case 'CONCAT':
    case 'CONCATENATE':
      return { kind: 'scalar', v: flattenArgs(args).map(toStringVal).join('') };

    case 'VLOOKUP': {
      const lookup = toScalar(args[0]!);
      const tbl = args[1];
      const colIdx = Math.trunc(toNumber(args[2]!)) - 1;
      const approx = args[3] ? toBool(args[3]) : true;
      if (!tbl || tbl.kind !== 'range' || colIdx < 0) throw new FormulaEvalAbort('#REF!');
      for (const row of tbl.matrix) {
        const keyCell = row[0];
        if (!keyCell || keyCell.kind !== 'scalar') continue;
        const eq =
          typeof keyCell.v === 'string' && typeof lookup === 'string'
            ? keyCell.v.toLowerCase() === lookup.toLowerCase()
            : keyCell.v === lookup;
        if (eq) {
          const out = row[colIdx];
          if (!out) throw new FormulaEvalAbort('#REF!');
          return out;
        }
      }
      if (approx && typeof lookup === 'number') {
        let best: EvalValue | null = null;
        let bestKey = -Infinity;
        for (const row of tbl.matrix) {
          const keyCell = row[0];
          if (keyCell?.kind === 'scalar' && typeof keyCell.v === 'number' && keyCell.v <= lookup && keyCell.v >= bestKey) {
            bestKey = keyCell.v;
            best = row[colIdx] ?? null;
          }
        }
        if (best) return best;
      }
      throw new FormulaEvalAbort('#N/A');
    }

    case 'INDEX': {
      const arr = args[0];
      const rIdx = Math.trunc(toNumber(args[1]!)) - 1;
      const cIdx = args[2] ? Math.trunc(toNumber(args[2])) - 1 : 0;
      if (!arr || arr.kind !== 'range') throw new FormulaEvalAbort('#REF!');
      const row = arr.matrix[rIdx];
      const item = row?.[cIdx];
      if (!item) throw new FormulaEvalAbort('#REF!');
      return item;
    }

    case 'MATCH': {
      const lookup = toScalar(args[0]!);
      const arr = args[1];
      const items = arr?.kind === 'range' ? arr.cells : arr ? [arr] : [];
      for (let i = 0; i < items.length; i++) {
        const it = items[i]!;
        if (it.kind === 'scalar') {
          const eq =
            typeof it.v === 'string' && typeof lookup === 'string'
              ? it.v.toLowerCase() === lookup.toLowerCase()
              : it.v === lookup;
          if (eq) return { kind: 'scalar', v: i + 1 };
        }
      }
      throw new FormulaEvalAbort('#N/A');
    }

    default:
      unsupportedCollector.add(name);
      throw new FormulaEvalAbort('#UNSUPPORTED!', name);
  }
}

export interface FormulaRecalcReport {
  formulasEvaluated: number;
  errorCells: number;
  unsupportedFunctions: string[];
  cycleCells: string[];
}

/**
 * Evaluate all formulas across the entire workbook using memoized DFS with
 * explicit cycle detection. Updates ONLY `calculatedValue`, `error`, and
 * `unsupportedFunctions`; NEVER overwrites `cell.formula`.
 */
export function recalculateWorkbook(wb: XlsxWorkbook): FormulaRecalcReport {
  const sheetByLowerName = new Map<string, { index: number; sheet: XlsxSheet }>();
  wb.sheets.forEach((sheet, index) => {
    sheetByLowerName.set(sheet.name.toLowerCase(), { index, sheet });
  });

  const cache = new Map<string, EvalValue>();
  const visiting = new Set<string>();
  const allUnsupported = new Set<string>();
  const cycleCells: string[] = [];
  let formulasEvaluated = 0;
  let errorCells = 0;

  const evalCell = (sheetIdx: number, row: number, col: number): EvalValue => {
    const id = `${sheetIdx}!${row},${col}`;
    const cached = cache.get(id);
    if (cached) return cached;

    const sheet = wb.sheets[sheetIdx];
    const cell = sheet?.cells.get(cellKey(row, col));
    if (!cell) {
      const empty: EvalValue = { kind: 'scalar', v: null };
      cache.set(id, empty);
      return empty;
    }

    if (cell.formula === undefined) {
      const out: EvalValue = cell.error
        ? { kind: 'error', e: cell.error }
        : { kind: 'scalar', v: cell.value };
      cache.set(id, out);
      return out;
    }

    if (visiting.has(id)) {
      cycleCells.push(`${sheet!.name}!${cellKey(row, col)}`);
      const cyc: EvalValue = { kind: 'error', e: '#CYCLE!' };
      cell.calculatedValue = null;
      cell.error = '#CYCLE!';
      cell.unsupportedFunctions = undefined;
      return cyc;
    }

    visiting.add(id);
    const localUnsupported = new Set<string>();
    let result: EvalValue;
    try {
      result = evalFormulaExpression(cell.formula, sheetIdx, localUnsupported);
      if (result.kind === 'range') {
        const first = result.cells[0];
        result = first ?? { kind: 'scalar', v: null };
      }
      if (result.kind === 'error') {
        cell.calculatedValue = null;
        cell.error = result.e;
        errorCells += 1;
      } else if (result.kind === 'scalar') {
        cell.calculatedValue = result.v;
        cell.error = undefined;
      } else {
        cell.calculatedValue = null;
        cell.error = '#VALUE!';
        errorCells += 1;
      }
      if (localUnsupported.size > 0) {
        cell.unsupportedFunctions = Array.from(localUnsupported);
        for (const fn of localUnsupported) allUnsupported.add(fn);
      } else {
        cell.unsupportedFunctions = undefined;
      }
    } catch (err) {
      const abortErr = err instanceof FormulaEvalAbort ? err : new FormulaEvalAbort('#VALUE!');
      cell.calculatedValue = null;
      cell.error = abortErr.err;
      errorCells += 1;
      if (abortErr.unsupportedFn) {
        localUnsupported.add(abortErr.unsupportedFn);
        allUnsupported.add(abortErr.unsupportedFn);
      }
      cell.unsupportedFunctions = localUnsupported.size > 0 ? Array.from(localUnsupported) : undefined;
      result = { kind: 'error', e: abortErr.err };
    } finally {
      visiting.delete(id);
      formulasEvaluated += 1;
    }

    cache.set(id, result);
    return result;
  };

  const resolveSheetIndex = (sheetName: string | undefined, fallbackIdx: number): number => {
    if (!sheetName) return fallbackIdx;
    const hit = sheetByLowerName.get(sheetName.toLowerCase());
    if (!hit) throw new FormulaEvalAbort('#REF!');
    return hit.index;
  };

  const evalFormulaExpression = (
    expr: string,
    defaultSheetIdx: number,
    unsupportedCollector: Set<string>
  ): EvalValue => {
    const tokens = tokenizeFormula(expr);
    let pos = 0;

    const peek = () => tokens[pos] ?? { type: 'eof' as const };
    const next = () => tokens[pos++] ?? { type: 'eof' as const };

    const parseComparison = (depth: number): EvalValue => {
      if (depth > MAX_AST_DEPTH) throw new FormulaEvalAbort('#VALUE!');
      let left = parseConcat(depth + 1);
      while (peek().type === 'op' && ['=', '<>', '<', '<=', '>', '>='].includes((peek() as { value: string }).value)) {
        const op = (next() as { value: string }).value;
        const right = parseConcat(depth + 1);
        const l = toScalar(left);
        const r = toScalar(right);
        const cmp =
          typeof l === 'string' && typeof r === 'string'
            ? l.toLowerCase().localeCompare(r.toLowerCase())
            : (Number(l ?? 0) - Number(r ?? 0));
        let res = false;
        if (op === '=') res = typeof l === 'string' && typeof r === 'string' ? cmp === 0 : l === r || (l === null && r === 0) || (r === null && l === 0);
        else if (op === '<>') res = !(typeof l === 'string' && typeof r === 'string' ? cmp === 0 : l === r);
        else if (op === '<') res = cmp < 0;
        else if (op === '<=') res = cmp <= 0;
        else if (op === '>') res = cmp > 0;
        else if (op === '>=') res = cmp >= 0;
        left = { kind: 'scalar', v: res };
      }
      return left;
    };

    const parseConcat = (depth: number): EvalValue => {
      let left = parseAddSub(depth + 1);
      while (peek().type === 'op' && (peek() as { value: string }).value === '&') {
        next();
        const right = parseAddSub(depth + 1);
        left = { kind: 'scalar', v: `${toStringVal(left)}${toStringVal(right)}` };
      }
      return left;
    };

    const parseAddSub = (depth: number): EvalValue => {
      let left = parseMulDiv(depth + 1);
      while (peek().type === 'op' && ((peek() as { value: string }).value === '+' || (peek() as { value: string }).value === '-')) {
        const op = (next() as { value: string }).value;
        const right = parseMulDiv(depth + 1);
        const a = toNumber(left);
        const b = toNumber(right);
        left = { kind: 'scalar', v: op === '+' ? a + b : a - b };
      }
      return left;
    };

    const parseMulDiv = (depth: number): EvalValue => {
      let left = parsePower(depth + 1);
      while (peek().type === 'op' && ((peek() as { value: string }).value === '*' || (peek() as { value: string }).value === '/')) {
        const op = (next() as { value: string }).value;
        const right = parsePower(depth + 1);
        const a = toNumber(left);
        const b = toNumber(right);
        if (op === '/') {
          if (b === 0) throw new FormulaEvalAbort('#DIV/0!');
          left = { kind: 'scalar', v: a / b };
        } else {
          left = { kind: 'scalar', v: a * b };
        }
      }
      return left;
    };

    const parsePower = (depth: number): EvalValue => {
      const base = parseUnary(depth + 1);
      if (peek().type === 'op' && (peek() as { value: string }).value === '^') {
        next();
        const exp = parsePower(depth + 1);
        const v = Math.pow(toNumber(base), toNumber(exp));
        if (!Number.isFinite(v)) throw new FormulaEvalAbort('#NUM!');
        return { kind: 'scalar', v };
      }
      return base;
    };

    const parseUnary = (depth: number): EvalValue => {
      if (peek().type === 'op' && (peek() as { value: string }).value === '-') {
        next();
        return { kind: 'scalar', v: -toNumber(parseUnary(depth + 1)) };
      }
      if (peek().type === 'op' && (peek() as { value: string }).value === '+') {
        next();
        return { kind: 'scalar', v: toNumber(parseUnary(depth + 1)) };
      }
      return parsePrimary(depth + 1);
    };

    /** Skip a balanced parenthesized/expression argument without evaluating (for IF/IFERROR lazy branches). */
    const captureArgTokens = (): number => {
      const start = pos;
      let paren = 0;
      while (pos < tokens.length) {
        const t = tokens[pos]!;
        if (t.type === 'lparen') paren += 1;
        else if (t.type === 'rparen') {
          if (paren === 0) break;
          paren -= 1;
        } else if (t.type === 'comma' && paren === 0) {
          break;
        } else if (t.type === 'eof') {
          break;
        }
        pos += 1;
      }
      return start;
    };

    const parsePrimary = (depth: number): EvalValue => {
      if (depth > MAX_AST_DEPTH) throw new FormulaEvalAbort('#VALUE!');
      const t = next();

      if (t.type === 'number') return { kind: 'scalar', v: t.value };
      if (t.type === 'string') return { kind: 'scalar', v: t.value };
      if (t.type === 'bool') return { kind: 'scalar', v: t.value };
      if (t.type === 'error') throw new FormulaEvalAbort(t.value);

      if (t.type === 'lparen') {
        const inner = parseComparison(depth + 1);
        if (peek().type === 'rparen') next();
        return inner;
      }

      if (t.type === 'ref') {
        const si = resolveSheetIndex(t.sheet, defaultSheetIdx);
        const start = parseCellRef(t.ref);
        if (!start) throw new FormulaEvalAbort('#REF!');
        if (peek().type === 'colon') {
          next();
          const endTok = next();
          if (endTok.type !== 'ref') throw new FormulaEvalAbort('#REF!');
          const end = parseCellRef(endTok.ref);
          if (!end) throw new FormulaEvalAbort('#REF!');
          const r1 = Math.min(start.row, end.row);
          const r2 = Math.max(start.row, end.row);
          const c1 = Math.min(start.col, end.col);
          const c2 = Math.max(start.col, end.col);
          if ((r2 - r1 + 1) * (c2 - c1 + 1) > MAX_CELL_EXPAND) throw new FormulaEvalAbort('#NUM!');
          const cells: EvalValue[] = [];
          const matrix: EvalValue[][] = [];
          for (let r = r1; r <= r2; r++) {
            const rowVals: EvalValue[] = [];
            for (let c = c1; c <= c2; c++) {
              const v = evalCell(si, r, c);
              cells.push(v);
              rowVals.push(v);
            }
            matrix.push(rowVals);
          }
          return { kind: 'range', cells, matrix };
        }
        return evalCell(si, start.row, start.col);
      }

      if (t.type === 'ident') {
        if (peek().type !== 'lparen') {
          unsupportedCollector.add(t.value);
          throw new FormulaEvalAbort('#NAME?', t.value);
        }
        next(); // consume '('

        // Lazy evaluation for IF & IFERROR so dead branches never trigger #DIV/0! or #UNSUPPORTED!
        if (t.value === 'IF') {
          const cond = toBool(parseComparison(depth + 1));
          if (peek().type === 'comma') next();
          if (cond) {
            const val = parseComparison(depth + 1);
            if (peek().type === 'comma') {
              next();
              captureArgTokens();
            }
            if (peek().type === 'rparen') next();
            return val;
          }
          captureArgTokens();
          let falseVal: EvalValue = { kind: 'scalar', v: false };
          if (peek().type === 'comma') {
            next();
            falseVal = parseComparison(depth + 1);
          }
          if (peek().type === 'rparen') next();
          return falseVal;
        }

        if (t.value === 'IFERROR') {
          const savedStart = pos;
          let firstVal: EvalValue | null = null;
          let failed = false;
          try {
            firstVal = parseComparison(depth + 1);
          } catch (err) {
            failed = true;
            pos = savedStart;
            captureArgTokens();
          }
          if (peek().type === 'comma') next();
          if (!failed && firstVal && firstVal.kind !== 'error') {
            captureArgTokens();
            if (peek().type === 'rparen') next();
            return firstVal;
          }
          const fallback = peek().type !== 'rparen' ? parseComparison(depth + 1) : { kind: 'scalar' as const, v: '' };
          if (peek().type === 'rparen') next();
          return fallback;
        }

        const args: EvalValue[] = [];
        if (peek().type !== 'rparen') {
          while (true) {
            args.push(parseComparison(depth + 1));
            if (peek().type === 'comma') {
              next();
            } else {
              break;
            }
          }
        }
        if (peek().type === 'rparen') next();
        return invokeExcelFunction(t.value, args, unsupportedCollector);
      }

      throw new FormulaEvalAbort('#VALUE!');
    };

    const res = parseComparison(0);
    return res;
  };

  wb.sheets.forEach((sheet, sheetIdx) => {
    for (const [k, cell] of sheet.cells.entries()) {
      if (cell.formula === undefined) continue;
      const { row, col } = parseCellKey(k);
      evalCell(sheetIdx, row, col);
    }
  });

  return {
    formulasEvaluated,
    errorCells,
    unsupportedFunctions: Array.from(allUnsupported).sort(),
    cycleCells,
  };
}
