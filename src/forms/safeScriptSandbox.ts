/**
 * Pure, zero-eval sandboxed expression evaluator for PDF form calculations and validations.
 *
 * Security model:
 * - Never calls `eval`, `new Function`, dynamic `import`, or any DOM/network/storage API.
 * - Uses an explicit tokenizer and bounded recursive-descent parser/evaluator.
 * - Enforces hard limits on input length, token count, AST/recursion depth, and execution steps.
 * - Blocks prototype/constructor access, loops, declarations, and global host identifiers.
 * - Supports a safe Acrobat-inspired subset: arithmetic, comparisons, boolean logic, ternary,
 *   `event.value`, `getField("Name").value`, and allowlisted pure helper functions.
 */

export const SANDBOX_LIMITS = {
  maxSourceLength: 2_048,
  maxTokens: 256,
  maxDepth: 20,
  maxSteps: 500,
  maxArgs: 32,
  maxStringLength: 1_024,
} as const;

export const BLOCKED_IDENTIFIERS = new Set<string>([
  'eval',
  'function',
  'constructor',
  '__proto__',
  'prototype',
  'window',
  'document',
  'globalthis',
  'self',
  'top',
  'parent',
  'frames',
  'navigator',
  'location',
  'history',
  'fetch',
  'xmlhttprequest',
  'websocket',
  'eventsource',
  'worker',
  'sharedworker',
  'serviceworker',
  'localstorage',
  'sessionstorage',
  'indexeddb',
  'cookie',
  'caches',
  'import',
  'require',
  'module',
  'exports',
  'process',
  'buffer',
  'global',
  'settimeout',
  'setinterval',
  'setimmediate',
  'requestanimationframe',
  'proxy',
  'reflect',
  'object',
  'array',
  'promise',
  'symbol',
  'regExp'.toLowerCase(),
  'error',
  'date',
  'alert',
  'prompt',
  'confirm',
  'open',
  'postmessage',
  'app',
  'util',
  'this',
  'new',
  'class',
  'for',
  'while',
  'do',
  'switch',
  'try',
  'catch',
  'finally',
  'throw',
  'delete',
  'void',
  'typeof',
  'in',
  'instanceof',
  'var',
  'let',
  'const',
  'return',
  'async',
  'await',
  'yield',
]);

export type SandboxPrimitive = number | string | boolean | null;

export interface SandboxResult {
  ok: boolean;
  value: SandboxPrimitive;
  error?: string;
  blockedReason?: string;
  stepsUsed: number;
  referencedFields: string[];
}

export interface SandboxContext {
  fields: Record<string, string | number | boolean | string[] | null | undefined>;
  eventValue?: SandboxPrimitive;
  maxSteps?: number;
  maxDepth?: number;
}

type TokenType =
  | 'number'
  | 'string'
  | 'ident'
  | 'op'
  | 'lparen'
  | 'rparen'
  | 'comma'
  | 'dot'
  | 'qmark'
  | 'colon'
  | 'eq_assign'
  | 'eof';

interface Token {
  type: TokenType;
  value: string;
  pos: number;
}

const TWO_CHAR_OPS = new Set(['<=', '>=', '==', '!=', '&&', '||']);
const THREE_CHAR_OPS = new Set(['===', '!==']);
const SINGLE_OPS = new Set(['+', '-', '*', '/', '%', '<', '>', '!']);

function tokenize(source: string): { ok: true; tokens: Token[] } | { ok: false; error: string; blockedReason?: string } {
  if (typeof source !== 'string') {
    return { ok: false, error: 'Script must be a string.' };
  }
  if (source.length > SANDBOX_LIMITS.maxSourceLength) {
    return {
      ok: false,
      error: `Script exceeds maximum length (${SANDBOX_LIMITS.maxSourceLength} characters).`,
      blockedReason: 'SCRIPT_TOO_LONG',
    };
  }

  const tokens: Token[] = [];
  let i = 0;
  while (i < source.length) {
    const ch = source[i];
    if (/\s/.test(ch)) {
      i++;
      continue;
    }

    if (tokens.length >= SANDBOX_LIMITS.maxTokens) {
      return {
        ok: false,
        error: `Script exceeds token limit (${SANDBOX_LIMITS.maxTokens}).`,
        blockedReason: 'TOO_MANY_TOKENS',
      };
    }

    // Disallow characters outside the safe expression grammar
    if (ch === ';' || ch === '{' || ch === '}' || ch === '[' || ch === ']' || ch === '`' || ch === '\\') {
      return {
        ok: false,
        error: `Blocked syntax character "${ch}" at position ${i}.`,
        blockedReason: 'BLOCKED_SYNTAX',
      };
    }

    // Number literal
    if (/[0-9]/.test(ch) || (ch === '.' && i + 1 < source.length && /[0-9]/.test(source[i + 1]))) {
      const start = i;
      let seenDot = ch === '.';
      i++;
      while (i < source.length) {
        const c = source[i];
        if (/[0-9]/.test(c)) {
          i++;
        } else if (c === '.' && !seenDot) {
          seenDot = true;
          i++;
        } else {
          break;
        }
      }
      const raw = source.slice(start, i);
      const parsed = Number(raw);
      if (!Number.isFinite(parsed)) {
        return { ok: false, error: `Invalid numeric literal "${raw}".` };
      }
      tokens.push({ type: 'number', value: raw, pos: start });
      continue;
    }

    // String literal ('...' or "...")
    if (ch === '"' || ch === "'") {
      const quote = ch;
      const start = i;
      i++;
      let value = '';
      let closed = false;
      while (i < source.length) {
        const c = source[i];
        if (c === quote) {
          closed = true;
          i++;
          break;
        }
        if (value.length >= SANDBOX_LIMITS.maxStringLength) {
          return {
            ok: false,
            error: `String literal exceeds ${SANDBOX_LIMITS.maxStringLength} characters.`,
            blockedReason: 'STRING_TOO_LONG',
          };
        }
        value += c;
        i++;
      }
      if (!closed) {
        return { ok: false, error: `Unterminated string literal at position ${start}.` };
      }
      tokens.push({ type: 'string', value, pos: start });
      continue;
    }

    // Identifier
    if (/[a-zA-Z_$]/.test(ch)) {
      const start = i;
      i++;
      while (i < source.length && /[a-zA-Z0-9_$]/.test(source[i])) {
        i++;
      }
      const ident = source.slice(start, i);
      const lower = ident.toLowerCase();
      if (BLOCKED_IDENTIFIERS.has(lower)) {
        return {
          ok: false,
          error: `Blocked identifier "${ident}" is not permitted in the PDF form sandbox.`,
          blockedReason: 'BLOCKED_IDENTIFIER',
        };
      }
      tokens.push({ type: 'ident', value: ident, pos: start });
      continue;
    }

    // Multi-char operators
    const three = source.slice(i, i + 3);
    if (THREE_CHAR_OPS.has(three)) {
      tokens.push({ type: 'op', value: three, pos: i });
      i += 3;
      continue;
    }
    const two = source.slice(i, i + 2);
    if (TWO_CHAR_OPS.has(two)) {
      tokens.push({ type: 'op', value: two, pos: i });
      i += 2;
      continue;
    }

    if (SINGLE_OPS.has(ch)) {
      tokens.push({ type: 'op', value: ch, pos: i });
      i++;
      continue;
    }
    if (ch === '(') {
      tokens.push({ type: 'lparen', value: ch, pos: i });
      i++;
      continue;
    }
    if (ch === ')') {
      tokens.push({ type: 'rparen', value: ch, pos: i });
      i++;
      continue;
    }
    if (ch === ',') {
      tokens.push({ type: 'comma', value: ch, pos: i });
      i++;
      continue;
    }
    if (ch === '.') {
      tokens.push({ type: 'dot', value: ch, pos: i });
      i++;
      continue;
    }
    if (ch === '?') {
      tokens.push({ type: 'qmark', value: ch, pos: i });
      i++;
      continue;
    }
    if (ch === ':') {
      tokens.push({ type: 'colon', value: ch, pos: i });
      i++;
      continue;
    }
    if (ch === '=') {
      tokens.push({ type: 'eq_assign', value: ch, pos: i });
      i++;
      continue;
    }

    return {
      ok: false,
      error: `Unexpected character "${ch}" at position ${i}.`,
      blockedReason: 'BLOCKED_SYNTAX',
    };
  }

  tokens.push({ type: 'eof', value: '', pos: source.length });
  return { ok: true, tokens };
}

function toNumber(v: SandboxPrimitive): number {
  if (typeof v === 'number') return Number.isFinite(v) ? v : 0;
  if (typeof v === 'boolean') return v ? 1 : 0;
  if (typeof v === 'string') {
    const cleaned = v.replace(/[$,\s]/g, '');
    if (!cleaned) return 0;
    const n = Number(cleaned);
    return Number.isFinite(n) ? n : 0;
  }
  return 0;
}

function resolveFieldPrimitive(
  fields: SandboxContext['fields'],
  name: string
): SandboxPrimitive {
  if (!Object.prototype.hasOwnProperty.call(fields, name)) {
    return null;
  }
  const raw = fields[name];
  if (raw === undefined || raw === null) return null;
  if (typeof raw === 'number') return Number.isFinite(raw) ? raw : 0;
  if (typeof raw === 'boolean' || typeof raw === 'string') return raw;
  if (Array.isArray(raw)) return raw.join(', ');
  return null;
}

function evalBuiltin(name: string, args: SandboxPrimitive[]): { ok: true; value: SandboxPrimitive } | { ok: false; error: string; blockedReason?: string } {
  const upper = name.toUpperCase();
  if (args.length > SANDBOX_LIMITS.maxArgs) {
    return { ok: false, error: `Function ${name} exceeds max argument count (${SANDBOX_LIMITS.maxArgs}).`, blockedReason: 'TOO_MANY_ARGS' };
  }

  switch (upper) {
    case 'SUM':
      return { ok: true, value: args.reduce<number>((acc, v) => acc + toNumber(v), 0) };
    case 'PROD':
      return {
        ok: true,
        value: args.length === 0 ? 0 : args.reduce<number>((acc, v) => acc * toNumber(v), 1),
      };
    case 'AVG':
      return {
        ok: true,
        value: args.length === 0 ? 0 : args.reduce<number>((acc, v) => acc + toNumber(v), 0) / args.length,
      };
    case 'MIN':
      return { ok: true, value: args.length === 0 ? 0 : Math.min(...args.map(toNumber)) };
    case 'MAX':
      return { ok: true, value: args.length === 0 ? 0 : Math.max(...args.map(toNumber)) };
    case 'ABS':
      return { ok: true, value: Math.abs(toNumber(args[0] ?? 0)) };
    case 'FLOOR':
      return { ok: true, value: Math.floor(toNumber(args[0] ?? 0)) };
    case 'CEIL':
      return { ok: true, value: Math.ceil(toNumber(args[0] ?? 0)) };
    case 'ROUND': {
      const n = toNumber(args[0] ?? 0);
      const decimals = Math.max(0, Math.min(8, Math.trunc(toNumber(args[1] ?? 0))));
      const factor = Math.pow(10, decimals);
      return { ok: true, value: Math.round(n * factor) / factor };
    }
    case 'IF': {
      const cond = Boolean(args[0]);
      return { ok: true, value: cond ? (args[1] ?? null) : (args[2] ?? null) };
    }
    case 'CONCAT':
      return { ok: true, value: args.map((v) => (v === null ? '' : String(v))).join('').slice(0, SANDBOX_LIMITS.maxStringLength) };
    case 'LEN':
      return { ok: true, value: args[0] === null || args[0] === undefined ? 0 : String(args[0]).length };
    case 'LOWER':
      return { ok: true, value: String(args[0] ?? '').toLowerCase() };
    case 'UPPER':
      return { ok: true, value: String(args[0] ?? '').toUpperCase() };
    case 'TRIM':
      return { ok: true, value: String(args[0] ?? '').trim() };
    case 'ISNUMBER': {
      const v = args[0];
      if (typeof v === 'number') return { ok: true, value: Number.isFinite(v) };
      if (typeof v === 'string' && v.trim() !== '') {
        return { ok: true, value: Number.isFinite(Number(v.replace(/[$,\s]/g, ''))) };
      }
      return { ok: true, value: false };
    }
    default:
      return {
        ok: false,
        error: `Function "${name}" is not allowed in the PDF form sandbox.`,
        blockedReason: 'BLOCKED_FUNCTION',
      };
  }
}

/**
 * Evaluates an Acrobat-style safe formula/validation expression with zero `eval` or host access.
 *
 * Also supports a single `event.value = <expr>` assignment prefix for common Acrobat calculation scripts.
 */
export function evaluateSafeScript(source: string, context: SandboxContext): SandboxResult {
  const maxSteps = Math.max(1, Math.min(context.maxSteps ?? SANDBOX_LIMITS.maxSteps, 5_000));
  const maxDepth = Math.max(1, Math.min(context.maxDepth ?? SANDBOX_LIMITS.maxDepth, 64));
  const referenced = new Set<string>();
  let stepsUsed = 0;

  const trimmed = (source || '').trim();
  if (!trimmed) {
    return { ok: true, value: null, stepsUsed: 0, referencedFields: [] };
  }

  const lex = tokenize(trimmed);
  if (!lex.ok) {
    return {
      ok: false,
      value: null,
      error: lex.error,
      blockedReason: lex.blockedReason,
      stepsUsed: 0,
      referencedFields: [],
    };
  }

  const tokens = lex.tokens;
  let pos = 0;
  let depth = 0;

  const peek = () => tokens[pos] ?? tokens[tokens.length - 1];
  const consume = () => tokens[pos++];

  const tick = () => {
    stepsUsed++;
    if (stepsUsed > maxSteps) {
      throw Object.assign(new Error(`Execution step limit (${maxSteps}) exceeded.`), {
        blockedReason: 'STEP_LIMIT',
      });
    }
  };

  const enterDepth = () => {
    depth++;
    if (depth > maxDepth) {
      throw Object.assign(new Error(`Nesting depth limit (${maxDepth}) exceeded.`), {
        blockedReason: 'DEPTH_LIMIT',
      });
    }
  };

  const exitDepth = () => {
    depth = Math.max(0, depth - 1);
  };

  const parseStatement = (): SandboxPrimitive => {
    // Allow single `event.value = <expr>` prefix only
    if (
      peek().type === 'ident' &&
      peek().value === 'event' &&
      tokens[pos + 1]?.type === 'dot' &&
      tokens[pos + 2]?.type === 'ident' &&
      tokens[pos + 2]?.value === 'value' &&
      tokens[pos + 3]?.type === 'eq_assign'
    ) {
      pos += 4;
      return parseTernary();
    }
    return parseTernary();
  };

  const parseTernary = (): SandboxPrimitive => {
    tick();
    const cond = parseOr();
    if (peek().type === 'qmark') {
      consume();
      enterDepth();
      const yes = parseTernary();
      exitDepth();
      if (peek().type !== 'colon') {
        throw new Error('Expected ":" in conditional expression.');
      }
      consume();
      enterDepth();
      const no = parseTernary();
      exitDepth();
      return cond ? yes : no;
    }
    return cond;
  };

  const parseOr = (): SandboxPrimitive => {
    let left = parseAnd();
    while (peek().type === 'op' && peek().value === '||') {
      tick();
      consume();
      const right = parseAnd();
      left = Boolean(left) || Boolean(right);
    }
    return left;
  };

  const parseAnd = (): SandboxPrimitive => {
    let left = parseEquality();
    while (peek().type === 'op' && peek().value === '&&') {
      tick();
      consume();
      const right = parseEquality();
      left = Boolean(left) && Boolean(right);
    }
    return left;
  };

  const parseEquality = (): SandboxPrimitive => {
    let left = parseRelational();
    while (peek().type === 'op' && (peek().value === '==' || peek().value === '!=' || peek().value === '===' || peek().value === '!==')) {
      tick();
      const op = consume().value;
      const right = parseRelational();
      if (op === '==' || op === '===') {
        left = left === right || (typeof left === 'number' && typeof right === 'string' && left === toNumber(right));
      } else {
        left = !(left === right || (typeof left === 'number' && typeof right === 'string' && left === toNumber(right)));
      }
    }
    return left;
  };

  const parseRelational = (): SandboxPrimitive => {
    let left = parseAdditive();
    while (peek().type === 'op' && (peek().value === '<' || peek().value === '<=' || peek().value === '>' || peek().value === '>=')) {
      tick();
      const op = consume().value;
      const right = parseAdditive();
      const l = toNumber(left);
      const r = toNumber(right);
      if (op === '<') left = l < r;
      else if (op === '<=') left = l <= r;
      else if (op === '>') left = l > r;
      else left = l >= r;
    }
    return left;
  };

  const parseAdditive = (): SandboxPrimitive => {
    let left = parseMultiplicative();
    while (peek().type === 'op' && (peek().value === '+' || peek().value === '-')) {
      tick();
      const op = consume().value;
      const right = parseMultiplicative();
      if (op === '+') {
        if (typeof left === 'string' || typeof right === 'string') {
          left = `${left ?? ''}${right ?? ''}`.slice(0, SANDBOX_LIMITS.maxStringLength);
        } else {
          left = toNumber(left) + toNumber(right);
        }
      } else {
        left = toNumber(left) - toNumber(right);
      }
    }
    return left;
  };

  const parseMultiplicative = (): SandboxPrimitive => {
    let left = parseUnary();
    while (peek().type === 'op' && (peek().value === '*' || peek().value === '/' || peek().value === '%')) {
      tick();
      const op = consume().value;
      const right = parseUnary();
      const l = toNumber(left);
      const r = toNumber(right);
      if (op === '*') {
        left = l * r;
      } else if (op === '/') {
        if (r === 0) throw new Error('Division by zero in form formula.');
        left = l / r;
      } else {
        if (r === 0) throw new Error('Modulo by zero in form formula.');
        left = l % r;
      }
    }
    return left;
  };

  const parseUnary = (): SandboxPrimitive => {
    tick();
    if (peek().type === 'op' && (peek().value === '-' || peek().value === '+' || peek().value === '!')) {
      const op = consume().value;
      enterDepth();
      const val = parseUnary();
      exitDepth();
      if (op === '-') return -toNumber(val);
      if (op === '+') return toNumber(val);
      return !val;
    }
    return parsePrimary();
  };

  const parsePrimary = (): SandboxPrimitive => {
    tick();
    const tok = peek();

    if (tok.type === 'number') {
      consume();
      return Number(tok.value);
    }
    if (tok.type === 'string') {
      consume();
      return tok.value;
    }
    if (tok.type === 'lparen') {
      consume();
      enterDepth();
      const val = parseTernary();
      exitDepth();
      if (peek().type !== 'rparen') {
        throw new Error('Missing closing parenthesis ")".');
      }
      consume();
      return val;
    }
    if (tok.type === 'ident') {
      consume();
      if (tok.value === 'true') return true;
      if (tok.value === 'false') return false;
      if (tok.value === 'null') return null;

      // event.value
      if (tok.value === 'event') {
        if (peek().type === 'dot') {
          consume();
          const prop = consume();
          if (prop.type === 'ident' && prop.value === 'value') {
            return context.eventValue ?? null;
          }
          throw Object.assign(new Error(`Property "event.${prop.value}" is not allowed.`), {
            blockedReason: 'BLOCKED_PROPERTY',
          });
        }
        throw Object.assign(new Error('Bare "event" object access is not allowed; use event.value.'), {
          blockedReason: 'BLOCKED_PROPERTY',
        });
      }

      // getField("name").value
      if (tok.value === 'getField' && peek().type === 'lparen') {
        consume();
        const nameTok = consume();
        if (nameTok.type !== 'string') {
          throw new Error('getField() requires a string literal field name.');
        }
        if (peek().type !== 'rparen') {
          throw new Error('Missing closing parenthesis after getField().');
        }
        consume();
        if (peek().type !== 'dot') {
          throw Object.assign(new Error('getField() may only access .value inside the sandbox.'), {
            blockedReason: 'BLOCKED_PROPERTY',
          });
        }
        consume();
        const prop = consume();
        if (prop.type !== 'ident' || prop.value !== 'value') {
          throw Object.assign(new Error(`Property ".${prop.value}" is blocked on form fields.`), {
            blockedReason: 'BLOCKED_PROPERTY',
          });
        }
        referenced.add(nameTok.value);
        return resolveFieldPrimitive(context.fields, nameTok.value);
      }

      // Allowlisted helper function call
      if (peek().type === 'lparen') {
        consume();
        const args: SandboxPrimitive[] = [];
        enterDepth();
        if (peek().type !== 'rparen') {
          args.push(parseTernary());
          while (peek().type === 'comma') {
            consume();
            if (args.length >= SANDBOX_LIMITS.maxArgs) {
              throw Object.assign(new Error(`Too many arguments in call to "${tok.value}".`), {
                blockedReason: 'TOO_MANY_ARGS',
              });
            }
            args.push(parseTernary());
          }
        }
        exitDepth();
        if (peek().type !== 'rparen') {
          throw new Error(`Missing closing parenthesis in call to "${tok.value}".`);
        }
        consume();
        const fnResult = evalBuiltin(tok.value, args);
        if (!fnResult.ok) {
          throw Object.assign(new Error(fnResult.error), {
            blockedReason: fnResult.blockedReason,
          });
        }
        return fnResult.value;
      }

      // Any other dot access is blocked
      if (peek().type === 'dot') {
        throw Object.assign(new Error(`Property access on "${tok.value}" is not permitted in the sandbox.`), {
          blockedReason: 'BLOCKED_PROPERTY',
        });
      }

      // Field reference identifier
      referenced.add(tok.value);
      return resolveFieldPrimitive(context.fields, tok.value);
    }

    throw new Error(`Unexpected token "${tok.value || tok.type}" at position ${tok.pos}.`);
  };

  try {
    const result = parseStatement();
    if (peek().type !== 'eof') {
      return {
        ok: false,
        value: null,
        error: `Unexpected trailing token "${peek().value}" at position ${peek().pos}.`,
        blockedReason: 'BLOCKED_SYNTAX',
        stepsUsed,
        referencedFields: [...referenced],
      };
    }
    if (typeof result === 'number' && !Number.isFinite(result)) {
      return {
        ok: false,
        value: null,
        error: 'Formula produced a non-finite number.',
        stepsUsed,
        referencedFields: [...referenced],
      };
    }
    return {
      ok: true,
      value: result,
      stepsUsed,
      referencedFields: [...referenced],
    };
  } catch (err) {
    const e = err as Error & { blockedReason?: string };
    return {
      ok: false,
      value: null,
      error: e.message || 'Sandbox evaluation failed.',
      blockedReason: e.blockedReason,
      stepsUsed,
      referencedFields: [...referenced],
    };
  }
}

/**
 * Extracts referenced field identifiers from a formula without evaluating side effects.
 */
export function extractScriptFieldRefs(source: string): string[] {
  const lex = tokenize((source || '').trim());
  if (!lex.ok) return [];
  const refs = new Set<string>();
  const tokens = lex.tokens;
  for (let i = 0; i < tokens.length; i++) {
    const t = tokens[i];
    if (t.type === 'ident' && t.value === 'getField' && tokens[i + 1]?.type === 'lparen' && tokens[i + 2]?.type === 'string') {
      refs.add(tokens[i + 2].value);
      i += 2;
      continue;
    }
    if (
      t.type === 'ident' &&
      t.value !== 'true' &&
      t.value !== 'false' &&
      t.value !== 'null' &&
      t.value !== 'event' &&
      tokens[i + 1]?.type !== 'lparen' &&
      tokens[i - 1]?.type !== 'dot'
    ) {
      refs.add(t.value);
    }
  }
  return [...refs];
}
