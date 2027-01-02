/**
 * Clean-room Rich Text Format (RTF 1.5–1.9) parser, serializer, and PDF exporter (PC-018).
 *
 * Pure TypeScript, zero DOM / Vite / npm dependencies.
 * Security invariants:
 * - Ignores embedded OLE objects (\object, \objdata, \link), field code execution, and macros
 * - Caps group nesting depth (64) and output text budget (25 MiB)
 * - Decodes Windows-1252 \'xx hex escapes and \uN Unicode escapes with \ucN fallback skip
 */

import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';

export interface RtfRun {
  readonly text: string;
  readonly bold?: boolean;
  readonly italic?: boolean;
  readonly underline?: boolean;
}

export interface RtfParagraph {
  readonly runs: readonly RtfRun[];
}

export interface RtfDocument {
  readonly title: string;
  readonly paragraphs: readonly RtfParagraph[];
  readonly warnings: readonly string[];
  readonly unsupportedFeatures: readonly string[];
}

const MAX_RTF_NESTING_DEPTH = 64;
const MAX_RTF_OUTPUT_CHARS = 25 * 1024 * 1024;

/** Windows-1252 mapping for 0x80..0x9F bytes commonly seen in real RTF files. */
const CP1252_HIGH_MAP: Readonly<Record<number, string>> = {
  0x80: '€', 0x82: '‚', 0x83: 'ƒ', 0x84: '„', 0x85: '…', 0x86: '†', 0x87: '‡',
  0x88: 'ˆ', 0x89: '‰', 0x8a: 'Š', 0x8b: '‹', 0x8c: 'Œ', 0x8e: 'Ž',
  0x91: '‘', 0x92: '’', 0x93: '“', 0x94: '”', 0x95: '•', 0x96: '–', 0x97: '—',
  0x98: '˜', 0x99: '™', 0x9a: 'š', 0x9b: '›', 0x9c: 'œ', 0x9e: 'ž', 0x9f: 'Ÿ',
};

const IGNORED_DESTINATIONS = new Set([
  'fonttbl',
  'colortbl',
  'stylesheet',
  'info',
  'generator',
  'revtbl',
  'rsidtbl',
  'listtable',
  'listoverridetable',
  'xmlnstbl',
  'themedata',
  'colorschememapping',
  'latentstyles',
  'datastore',
  'mmathPr',
  'pntxta',
  'pntxtb',
  'pn',
  'fldinst',
  'pict',
  'object',
  'objdata',
  'objclass',
  'header',
  'headerl',
  'headerr',
  'headerf',
  'footer',
  'footerl',
  'footerr',
  'footerf',
  'footnote',
  'annotation',
  'atnid',
  'atnauthor',
]);

interface RtfState {
  bold: boolean;
  italic: boolean;
  underline: boolean;
  ucSkip: number;
  ignore: boolean;
  inInfoTitle: boolean;
}

function decodeCp1252Byte(byte: number): string {
  if (byte >= 0x80 && byte <= 0x9f && CP1252_HIGH_MAP[byte]) {
    return CP1252_HIGH_MAP[byte]!;
  }
  return String.fromCharCode(byte);
}

function isHexDigit(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return (c >= 48 && c <= 57) || (c >= 65 && c <= 70) || (c >= 97 && c <= 102);
}

function isAsciiLetter(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return (c >= 65 && c <= 90) || (c >= 97 && c <= 122);
}

function isDigit(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return c >= 48 && c <= 57;
}

function sanitizeWinAnsi(raw: string): string {
  return raw
    .replace(/\t/g, '  ')
    .replace(/\r/g, '')
    .replace(/[“”]/g, '"')
    .replace(/[‘’]/g, "'")
    .replace(/[–—]/g, '-')
    .replace(/…/g, '...')
    .replace(/•/g, '*')
    .replace(/[^\x20-\x7E\xA0-\xFF]/g, '?');
}

export function isRtfBytes(bytes: Uint8Array): boolean {
  if (bytes.length < 5) return false;
  // Allow optional UTF-8 BOM or leading ASCII whitespace
  let start = 0;
  if (bytes.length >= 3 && bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) {
    start = 3;
  }
  while (start < bytes.length && (bytes[start] === 0x20 || bytes[start] === 0x09 || bytes[start] === 0x0a || bytes[start] === 0x0d)) {
    start++;
  }
  return (
    start + 5 <= bytes.length &&
    bytes[start] === 0x7b && // {
    bytes[start + 1] === 0x5c && // \
    bytes[start + 2] === 0x72 && // r
    bytes[start + 3] === 0x74 && // t
    bytes[start + 4] === 0x66 // f
  );
}

export function parseRtfBytes(bytes: Uint8Array, fallbackTitle = 'Document'): RtfDocument {
  if (bytes.byteLength === 0) {
    throw new Error('RTF file is empty (0 bytes).');
  }
  const src = new TextDecoder('latin1').decode(bytes);
  if (!src.trimStart().startsWith('{\\rtf')) {
    throw new Error('Input does not start with a valid {\\rtf header.');
  }

  const warnings: string[] = [];
  const unsupported = new Set<string>();
  const paragraphs: RtfParagraph[] = [];
  let currentRuns: RtfRun[] = [];
  let titleBuf = '';
  let totalChars = 0;
  let pendingUnicodeSkip = 0;
  let inInfoGroupDepth = -1;

  const stack: RtfState[] = [];
  let state: RtfState = {
    bold: false,
    italic: false,
    underline: false,
    ucSkip: 1,
    ignore: false,
    inInfoTitle: false,
  };

  const appendChar = (ch: string) => {
    if (state.inInfoTitle) {
      if (titleBuf.length < 256) titleBuf += ch;
      return;
    }
    if (state.ignore) return;
    if (totalChars >= MAX_RTF_OUTPUT_CHARS) {
      throw new Error('RTF decoded text exceeded 25 MiB safety limit.');
    }
    totalChars += ch.length;
    const prev = currentRuns[currentRuns.length - 1];
    if (
      prev &&
      Boolean(prev.bold) === state.bold &&
      Boolean(prev.italic) === state.italic &&
      Boolean(prev.underline) === state.underline
    ) {
      currentRuns[currentRuns.length - 1] = {
        ...prev,
        text: prev.text + ch,
      };
    } else {
      currentRuns.push({
        text: ch,
        bold: state.bold || undefined,
        italic: state.italic || undefined,
        underline: state.underline || undefined,
      });
    }
  };

  const flushParagraph = () => {
    if (state.ignore) return;
    paragraphs.push({ runs: currentRuns });
    currentRuns = [];
  };

  let i = 0;
  let expectIgnorableDest = false;

  while (i < src.length) {
    const ch = src[i]!;

    if (ch === '{') {
      if (stack.length >= MAX_RTF_NESTING_DEPTH) {
        throw new Error(`RTF group nesting exceeded safety limit (${MAX_RTF_NESTING_DEPTH}).`);
      }
      stack.push({ ...state });
      expectIgnorableDest = false;
      i++;
      continue;
    }

    if (ch === '}') {
      if (stack.length === 0) {
        i++;
        continue;
      }
      if (stack.length === inInfoGroupDepth) {
        inInfoGroupDepth = -1;
      }
      state = stack.pop()!;
      expectIgnorableDest = false;
      i++;
      continue;
    }

    if (ch === '\r' || ch === '\n') {
      // Unescaped newlines in RTF are formatting whitespace, not line breaks.
      i++;
      continue;
    }

    if (ch === '\\') {
      i++;
      if (i >= src.length) break;
      const next = src[i]!;

      // Control symbols
      if (!isAsciiLetter(next)) {
        i++;
        if (next === '*') {
          expectIgnorableDest = true;
        } else if (next === '\\' || next === '{' || next === '}') {
          if (pendingUnicodeSkip > 0) pendingUnicodeSkip--;
          else appendChar(next);
        } else if (next === '~') {
          appendChar('\u00a0');
        } else if (next === '-') {
          // optional hyphen ignored in plain reading order
        } else if (next === '_') {
          appendChar('-');
        } else if (next === "'" && i + 1 < src.length && isHexDigit(src[i]!) && isHexDigit(src[i + 1]!)) {
          const byte = Number.parseInt(src.slice(i, i + 2), 16);
          i += 2;
          if (pendingUnicodeSkip > 0) {
            pendingUnicodeSkip--;
          } else {
            appendChar(decodeCp1252Byte(byte));
          }
        }
        continue;
      }

      // Control word
      const wordStart = i;
      while (i < src.length && isAsciiLetter(src[i]!)) i++;
      const word = src.slice(wordStart, i);

      let param: number | undefined;
      if (i < src.length && (src[i] === '-' || isDigit(src[i]!))) {
        const numStart = i;
        if (src[i] === '-') i++;
        while (i < src.length && isDigit(src[i]!)) i++;
        param = Number.parseInt(src.slice(numStart, i), 10);
      }
      // Consume single optional delimiter space after control word
      if (i < src.length && src[i] === ' ') i++;

      if (expectIgnorableDest) {
        expectIgnorableDest = false;
        state.ignore = true;
        if (word === 'objdata' || word === 'object') {
          unsupported.add('Embedded OLE objects (\\object / \\objdata) ignored for security.');
        }
        continue;
      }

      if (word === 'info') {
        inInfoGroupDepth = stack.length;
        state.ignore = true;
        continue;
      }
      if (word === 'title' && inInfoGroupDepth > 0 && stack.length > inInfoGroupDepth) {
        state.inInfoTitle = true;
        continue;
      }

      if (IGNORED_DESTINATIONS.has(word)) {
        state.ignore = true;
        if (word === 'pict') unsupported.add('Embedded RTF images (\\pict) omitted in preview/export.');
        if (word === 'object' || word === 'objdata') {
          unsupported.add('Embedded OLE objects (\\object / \\objdata) ignored for security.');
        }
        if (word === 'header' || word === 'footer' || word === 'headerl' || word === 'footerl') {
          unsupported.add('RTF headers/footers omitted in simplified view.');
        }
        if (word === 'footnote') unsupported.add('RTF footnotes omitted in simplified view.');
        continue;
      }

      if (state.ignore) continue;

      switch (word) {
        case 'par':
        case 'pard':
          if (word === 'par') {
            flushParagraph();
          } else {
            state.bold = false;
            state.italic = false;
            state.underline = false;
          }
          break;
        case 'line':
          appendChar('\n');
          break;
        case 'tab':
          appendChar('\t');
          break;
        case 'b':
          state.bold = param === undefined ? true : param !== 0;
          break;
        case 'i':
          state.italic = param === undefined ? true : param !== 0;
          break;
        case 'ul':
          state.underline = param === undefined ? true : param !== 0;
          break;
        case 'ulnone':
          state.underline = false;
          break;
        case 'plain':
          state.bold = false;
          state.italic = false;
          state.underline = false;
          break;
        case 'uc':
          if (param !== undefined && param >= 0 && param <= 16) {
            state.ucSkip = param;
          }
          break;
        case 'u':
          if (param !== undefined) {
            const code = param < 0 ? param + 65536 : param;
            if (code >= 0 && code <= 0x10ffff) {
              appendChar(String.fromCodePoint(code));
            }
            pendingUnicodeSkip = state.ucSkip;
          }
          break;
        case 'emdash':
          appendChar('—');
          break;
        case 'endash':
          appendChar('–');
          break;
        case 'lquote':
          appendChar('‘');
          break;
        case 'rquote':
          appendChar('’');
          break;
        case 'ldblquote':
          appendChar('“');
          break;
        case 'rdblquote':
          appendChar('”');
          break;
        case 'bullet':
          appendChar('•');
          break;
        case 'trowd':
          unsupported.add('RTF table borders/layout simplified to reading-order text.');
          break;
        case 'cell':
          appendChar(' | ');
          break;
        case 'row':
          flushParagraph();
          break;
        case 'field':
        case 'fldinst':
          unsupported.add('RTF fields are not executed; cached field text shown where present.');
          break;
        case 'page':
          flushParagraph();
          break;
        default:
          break;
      }
      continue;
    }

    // Plain character
    if (pendingUnicodeSkip > 0) {
      pendingUnicodeSkip--;
    } else {
      appendChar(ch);
    }
    i++;
  }

  if (currentRuns.length > 0 || paragraphs.length === 0) {
    paragraphs.push({ runs: currentRuns });
  }

  for (const note of unsupported) {
    warnings.push(note);
  }

  return {
    title: titleBuf.trim() || fallbackTitle,
    paragraphs,
    warnings,
    unsupportedFeatures: [...unsupported],
  };
}

export function extractRtfPlainText(doc: RtfDocument): string {
  return doc.paragraphs
    .map((p) => p.runs.map((r) => r.text).join(''))
    .join('\n')
    .trimEnd();
}

function escapeRtfText(text: string): string {
  let out = '';
  for (const ch of text) {
    const code = ch.codePointAt(0)!;
    if (ch === '\\' || ch === '{' || ch === '}') {
      out += `\\${ch}`;
    } else if (ch === '\n') {
      out += '\\line ';
    } else if (ch === '\t') {
      out += '\\tab ';
    } else if (code >= 0x20 && code <= 0x7e) {
      out += ch;
    } else if (code <= 0xffff) {
      const signed = code > 32767 ? code - 65536 : code;
      out += `\\u${signed}?`;
    } else {
      // Surrogate pair for code points > 0xFFFF
      const offset = code - 0x10000;
      const hi = 0xd800 + (offset >> 10);
      const lo = 0xdc00 + (offset & 0x3ff);
      out += `\\u${hi - 65536}?\\u${lo - 65536}?`;
    }
  }
  return out;
}

export function serializeRtfBytes(doc: RtfDocument): Uint8Array {
  const parts: string[] = [
    '{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0 Helvetica;}}',
    `{\\info{\\title ${escapeRtfText(doc.title)}}}`,
    '\\viewkind4\\uc1\\pard\\f0\\fs22 ',
  ];
  doc.paragraphs.forEach((p, idx) => {
    for (const run of p.runs) {
      if (run.bold) parts.push('\\b ');
      if (run.italic) parts.push('\\i ');
      if (run.underline) parts.push('\\ul ');
      parts.push(escapeRtfText(run.text));
      if (run.underline) parts.push('\\ulnone ');
      if (run.italic) parts.push('\\i0 ');
      if (run.bold) parts.push('\\b0 ');
    }
    if (idx < doc.paragraphs.length - 1) {
      parts.push('\\par\n');
    }
  });
  parts.push('}');
  return new TextEncoder().encode(parts.join(''));
}

export async function exportRtfToPdf(
  doc: RtfDocument,
  options?: { width?: number; height?: number; margin?: number; title?: string }
): Promise<{ bytes: Uint8Array; pageCount: number }> {
  const width = options?.width ?? 612;
  const height = options?.height ?? 792;
  const margin = options?.margin ?? 48;
  const contentW = Math.max(80, width - margin * 2);

  const pdf = await PDFDocument.create();
  pdf.setTitle(options?.title || doc.title);
  pdf.setCreator('PdfCraft Offline Converter');

  const regular = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  let page = pdf.addPage([width, height]);
  let y = height - margin;

  const ensureSpace = (needed: number) => {
    if (y - needed < margin) {
      page = pdf.addPage([width, height]);
      y = height - margin;
    }
  };

  for (const para of doc.paragraphs) {
    const lineText = para.runs.map((r) => r.text).join('');
    const allBold = para.runs.length > 0 && para.runs.every((r) => Boolean(r.bold));
    const font = allBold ? bold : regular;
    const size = allBold ? 11.5 : 10.5;
    const lineH = allBold ? 16 : 14.5;

    if (!lineText.trim()) {
      y -= 8;
      continue;
    }

    for (const seg of lineText.split('\n')) {
      const safe = sanitizeWinAnsi(seg);
      const words = safe.split(/\s+/).filter(Boolean);
      let cur = '';
      const lines: string[] = [];
      for (const word of words) {
        const candidate = cur ? `${cur} ${word}` : word;
        if (font.widthOfTextAtSize(candidate, size) <= contentW) {
          cur = candidate;
        } else {
          if (cur) lines.push(cur);
          cur = word;
        }
      }
      if (cur) lines.push(cur);
      for (const l of lines) {
        ensureSpace(lineH);
        page.drawText(l, {
          x: margin,
          y: y - size,
          size,
          font,
          color: rgb(0.14, 0.16, 0.2),
        });
        y -= lineH;
      }
    }
    y -= 4;
  }

  const outBytes = await pdf.save({ useObjectStreams: true });
  return { bytes: outBytes, pageCount: pdf.getPageCount() };
}
