/**
 * Native DOCX Document Model, Editing Operations, Undo/Redo History,
 * and Safe Autosave Recovery / Versioning (PC-013).
 *
 * Pure TypeScript — zero React/DOM dependency so it is 100% unit-testable.
 */

export type DocxFontFamily =
  | 'Inter'
  | 'Calibri'
  | 'Arial'
  | 'Georgia'
  | 'Times New Roman'
  | 'JetBrains Mono'
  | 'Courier New';

export const DOCX_FONT_FAMILIES: readonly DocxFontFamily[] = [
  'Inter',
  'Calibri',
  'Arial',
  'Georgia',
  'Times New Roman',
  'JetBrains Mono',
  'Courier New',
];

export const DOCX_FONT_SIZES: readonly number[] = [
  8, 9, 10, 11, 12, 14, 16, 18, 20, 22, 24, 28, 32, 36,
];

export type DocxParagraphStyle =
  | 'Normal'
  | 'Title'
  | 'Subtitle'
  | 'Heading1'
  | 'Heading2'
  | 'Heading3'
  | 'Quote'
  | 'Code';

export const DOCX_STYLE_LABELS: Record<DocxParagraphStyle, string> = {
  Normal: 'Normal',
  Title: 'Title',
  Subtitle: 'Subtitle',
  Heading1: 'Heading 1',
  Heading2: 'Heading 2',
  Heading3: 'Heading 3',
  Quote: 'Quote',
  Code: 'Code',
};

export type DocxAlignment = 'left' | 'center' | 'right' | 'justify';

export interface DocxRun {
  id: string;
  text: string;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  strikethrough?: boolean;
  fontFamily?: DocxFontFamily;
  fontSizePt?: number;
  colorHex?: string; // e.g. '1A1A1A' (no '#')
  highlightHex?: string; // e.g. 'FFF3A3' (no '#')
}

export interface DocxListInfo {
  kind: 'bullet' | 'numbered';
  level: 0 | 1 | 2;
}

export interface DocxParagraph {
  id: string;
  kind: 'paragraph';
  style: DocxParagraphStyle;
  alignment: DocxAlignment;
  spaceBeforePt?: number;
  spaceAfterPt?: number;
  lineSpacing?: number; // multiplier e.g. 1.0, 1.15, 1.5, 2.0
  indentLeftPt?: number;
  firstLineIndentPt?: number;
  pageBreakBefore?: boolean;
  list?: DocxListInfo;
  runs: DocxRun[];
}

export interface DocxTableCell {
  id: string;
  paragraphs: DocxParagraph[];
  shadingHex?: string; // e.g. 'EEF2F9'
  colSpan?: number;
}

export interface DocxTableRow {
  id: string;
  cells: DocxTableCell[];
  isHeader?: boolean;
}

export interface DocxTable {
  id: string;
  kind: 'table';
  rows: DocxTableRow[];
  borderColorHex?: string;
}

export interface DocxImageBlock {
  id: string;
  kind: 'image';
  relId: string;
  mediaPath: string; // e.g. 'word/media/image1.png'
  mimeType: 'image/png' | 'image/jpeg';
  dataBase64: string;
  widthPt: number;
  heightPt: number;
  altText: string;
  alignment: 'left' | 'center' | 'right';
}

export interface DocxPageBreakBlock {
  id: string;
  kind: 'pageBreak';
}

export type DocxBlock = DocxParagraph | DocxTable | DocxImageBlock | DocxPageBreakBlock;

export interface DocxPageSize {
  preset: 'letter' | 'a4' | 'legal' | 'custom';
  widthPt: number;
  heightPt: number;
  orientation: 'portrait' | 'landscape';
}

export interface DocxMargins {
  topPt: number;
  rightPt: number;
  bottomPt: number;
  leftPt: number;
  headerPt: number;
  footerPt: number;
}

export interface DocxHeaderFooter {
  text: string;
  alignment: 'left' | 'center' | 'right';
  showPageNumber?: boolean;
}

export interface DocxMetadata {
  title: string;
  author: string;
  subject: string;
  keywords: string;
  modifiedAt: string;
}

export interface DocxCompatibilityWarning {
  code:
    | 'MACROS_STRIPPED'
    | 'EXTERNAL_RELATIONSHIPS'
    | 'TRACK_CHANGES'
    | 'COMMENTS_PRESERVED'
    | 'FOOTNOTES_PRESERVED'
    | 'DRAWING_SHAPES'
    | 'CHARTS'
    | 'OMML_MATH'
    | 'TEXT_BOXES'
    | 'FIELDS_TOC'
    | 'EMBEDDED_OLE'
    | 'UNSUPPORTED_IMAGE_FORMAT'
    | 'PRESERVED_AUX_PARTS'
    | 'PAGINATION_APPROXIMATION';
  severity: 'info' | 'warning' | 'error';
  feature: string;
  message: string;
}

export interface DocxDocument {
  metadata: DocxMetadata;
  pageSize: DocxPageSize;
  margins: DocxMargins;
  header: DocxHeaderFooter;
  footer: DocxHeaderFooter;
  blocks: DocxBlock[];
  warnings: DocxCompatibilityWarning[];
  /** Preserved non-regenerated OOXML package entries (themes, settings, comments, customXml, etc.). */
  preservedParts: Record<string, string>; // base64-encoded raw bytes
  hasMacrosOriginally: boolean;
}

export interface DocxFidelityReport {
  overallScore: number; // 0..100
  textSimilarity: number; // 0..100
  structureScore: number; // 0..100
  formattingScore: number; // 0..100
  mediaAndPartsScore: number; // 0..100
  metrics: {
    paragraphsOrig: number;
    paragraphsOut: number;
    tablesOrig: number;
    tablesOut: number;
    tableCellsOrig: number;
    tableCellsOut: number;
    imagesOrig: number;
    imagesOut: number;
    listsOrig: number;
    listsOut: number;
    pageBreaksOrig: number;
    pageBreaksOut: number;
    headerPreserved: boolean;
    footerPreserved: boolean;
    marginsPreserved: boolean;
    preservedAuxParts: number;
    styledRunsOrig: number;
    styledRunsOut: number;
  };
  deltas: string[];
}

export const DOCX_PAGE_PRESETS: Record<'letter' | 'a4' | 'legal', { widthPt: number; heightPt: number; label: string }> = {
  letter: { widthPt: 612, heightPt: 792, label: 'US Letter (8.5 × 11 in)' },
  a4: { widthPt: 595, heightPt: 842, label: 'A4 (210 × 297 mm)' },
  legal: { widthPt: 612, heightPt: 1008, label: 'US Legal (8.5 × 14 in)' },
};

export const DOCX_MARGIN_PRESETS: Record<'normal' | 'narrow' | 'wide', DocxMargins & { label: string }> = {
  normal: { label: 'Normal (1 in)', topPt: 72, rightPt: 72, bottomPt: 72, leftPt: 72, headerPt: 36, footerPt: 36 },
  narrow: { label: 'Narrow (0.5 in)', topPt: 36, rightPt: 36, bottomPt: 36, leftPt: 36, headerPt: 20, footerPt: 20 },
  wide: { label: 'Wide (1.25 in)', topPt: 72, rightPt: 90, bottomPt: 72, leftPt: 90, headerPt: 36, footerPt: 36 },
};

let idCounter = 1;
export function nextDocxId(prefix = 'dx'): string {
  return `${prefix}-${Date.now().toString(36)}-${(idCounter++).toString(36)}`;
}

export function normalizeHex(hex: string | undefined, fallback = '181A1F'): string {
  if (!hex) return fallback;
  const clean = hex.replace(/^#/, '').trim().toUpperCase();
  return /^[0-9A-F]{6}$/.test(clean) ? clean : fallback;
}

export function makeParagraph(
  text: string,
  overrides: Partial<Omit<DocxParagraph, 'id' | 'kind' | 'runs'>> & {
    run?: Partial<Omit<DocxRun, 'id' | 'text'>>;
    runs?: DocxRun[];
  } = {}
): DocxParagraph {
  const { run, runs, ...rest } = overrides;
  return {
    id: nextDocxId('p'),
    kind: 'paragraph',
    style: rest.style ?? 'Normal',
    alignment: rest.alignment ?? 'left',
    spaceAfterPt: rest.spaceAfterPt ?? 6,
    lineSpacing: rest.lineSpacing ?? 1.2,
    ...rest,
    runs:
      runs ??
      [
        {
          id: nextDocxId('r'),
          text,
          ...(run ?? {}),
        },
      ],
  };
}

export function makeTable(rows: string[][], headerShadingHex = 'EEF2F9'): DocxTable {
  return {
    id: nextDocxId('t'),
    kind: 'table',
    borderColorHex: 'C5CBD6',
    rows: rows.map((cells, rIdx) => ({
      id: nextDocxId('tr'),
      isHeader: rIdx === 0,
      cells: cells.map((text) => ({
        id: nextDocxId('tc'),
        shadingHex: rIdx === 0 ? headerShadingHex : undefined,
        paragraphs: [
          makeParagraph(text, {
            spaceAfterPt: 0,
            run: rIdx === 0 ? { bold: true, fontSizePt: 10.5 } : { fontSizePt: 10.5 },
          }),
        ],
      })),
    })),
  };
}

export function cloneDocxDocument(doc: DocxDocument): DocxDocument {
  return {
    metadata: { ...doc.metadata },
    pageSize: { ...doc.pageSize },
    margins: { ...doc.margins },
    header: { ...doc.header },
    footer: { ...doc.footer },
    hasMacrosOriginally: doc.hasMacrosOriginally,
    warnings: doc.warnings.map((w) => ({ ...w })),
    preservedParts: { ...doc.preservedParts },
    blocks: doc.blocks.map((b) => {
      if (b.kind === 'paragraph') {
        return {
          ...b,
          list: b.list ? { ...b.list } : undefined,
          runs: b.runs.map((r) => ({ ...r })),
        };
      }
      if (b.kind === 'table') {
        return {
          ...b,
          rows: b.rows.map((row) => ({
            ...row,
            cells: row.cells.map((cell) => ({
              ...cell,
              paragraphs: cell.paragraphs.map((p) => ({
                ...p,
                list: p.list ? { ...p.list } : undefined,
                runs: p.runs.map((r) => ({ ...r })),
              })),
            })),
          })),
        };
      }
      return { ...b };
    }),
  };
}

export function getStyleDefaults(style: DocxParagraphStyle): {
  fontSizePt: number;
  bold: boolean;
  italic: boolean;
  fontFamily?: DocxFontFamily;
  colorHex: string;
  spaceBeforePt: number;
  spaceAfterPt: number;
} {
  switch (style) {
    case 'Title':
      return { fontSizePt: 24, bold: true, italic: false, colorHex: '111827', spaceBeforePt: 0, spaceAfterPt: 8 };
    case 'Subtitle':
      return { fontSizePt: 14, bold: false, italic: true, colorHex: '4B5563', spaceBeforePt: 0, spaceAfterPt: 10 };
    case 'Heading1':
      return { fontSizePt: 18, bold: true, italic: false, colorHex: '0F2F63', spaceBeforePt: 14, spaceAfterPt: 6 };
    case 'Heading2':
      return { fontSizePt: 14, bold: true, italic: false, colorHex: '1E3A5F', spaceBeforePt: 10, spaceAfterPt: 4 };
    case 'Heading3':
      return { fontSizePt: 12, bold: true, italic: false, colorHex: '334155', spaceBeforePt: 8, spaceAfterPt: 3 };
    case 'Quote':
      return { fontSizePt: 11, bold: false, italic: true, colorHex: '475569', spaceBeforePt: 6, spaceAfterPt: 6 };
    case 'Code':
      return { fontSizePt: 9.5, bold: false, italic: false, fontFamily: 'JetBrains Mono', colorHex: '1E293B', spaceBeforePt: 4, spaceAfterPt: 6 };
    default:
      return { fontSizePt: 11, bold: false, italic: false, colorHex: '181A1F', spaceBeforePt: 0, spaceAfterPt: 6 };
  }
}

export function createStarterDocx(
  template: 'blank' | 'letter' | 'report' | 'notes' = 'blank',
  title = 'Untitled Document'
): DocxDocument {
  const nowIso = new Date().toISOString();
  const base: DocxDocument = {
    metadata: {
      title,
      author: '',
      subject: '',
      keywords: '',
      modifiedAt: nowIso,
    },
    pageSize: { preset: 'letter', widthPt: 612, heightPt: 792, orientation: 'portrait' },
    margins: { ...DOCX_MARGIN_PRESETS.normal },
    header: { text: '', alignment: 'right', showPageNumber: false },
    footer: { text: '', alignment: 'center', showPageNumber: true },
    blocks: [],
    warnings: [],
    preservedParts: {},
    hasMacrosOriginally: false,
  };

  if (template === 'blank') {
    base.blocks = [makeParagraph('')];
    return base;
  }

  if (template === 'letter') {
    base.metadata.title = title === 'Untitled Document' ? 'Formal Letter' : title;
    base.header = { text: base.metadata.title, alignment: 'right', showPageNumber: false };
    base.blocks = [
      makeParagraph('Your Name', { style: 'Heading2', spaceAfterPt: 2 }),
      makeParagraph('Street Address · City, State · email@example.com', {
        spaceAfterPt: 16,
        run: { fontSizePt: 9.5, colorHex: '64748B' },
      }),
      makeParagraph(new Date().toLocaleDateString('en-US', { year: 'numeric', month: 'long', day: 'numeric' }), {
        spaceAfterPt: 14,
      }),
      makeParagraph('Dear Recipient,', { spaceAfterPt: 10 }),
      makeParagraph('Start typing your letter here. All edits stay fully offline and save as standard OOXML (.docx).', {
        spaceAfterPt: 10,
      }),
      makeParagraph('Sincerely,', { spaceBeforePt: 12, spaceAfterPt: 20 }),
      makeParagraph('Your Name', { run: { bold: true } }),
    ];
    return base;
  }

  if (template === 'report') {
    base.metadata.title = title === 'Untitled Document' ? 'Project Report' : title;
    base.header = { text: base.metadata.title, alignment: 'right', showPageNumber: false };
    base.footer = { text: 'Draft · Offline Document', alignment: 'left', showPageNumber: true };
    base.blocks = [
      makeParagraph(base.metadata.title, { style: 'Title' }),
      makeParagraph('Executive Summary', { style: 'Subtitle' }),
      makeParagraph('Overview', { style: 'Heading1' }),
      makeParagraph('Summarize key goals, milestones, and findings below. Use the toolbar to format text, add tables, insert images, or export directly to PDF.'),
      makeParagraph('Key Highlights', { style: 'Heading2' }),
      makeParagraph('Offline-first native OOXML (.docx) editing', { list: { kind: 'bullet', level: 0 }, spaceAfterPt: 3 }),
      makeParagraph('Preserves untouched styles, themes, and relationships', { list: { kind: 'bullet', level: 0 }, spaceAfterPt: 3 }),
      makeParagraph('Safe autosave recovery and version checkpoints', { list: { kind: 'bullet', level: 0 }, spaceAfterPt: 8 }),
      makeParagraph('Deliverables', { style: 'Heading2' }),
      makeTable([
        ['Milestone', 'Owner', 'Status', 'Notes'],
        ['Draft outline', 'Team', 'Complete', 'Reviewed locally'],
        ['Final review', 'Lead', 'In progress', 'Export PDF for sign-off'],
      ]),
    ];
    return base;
  }

  // notes
  base.metadata.title = title === 'Untitled Document' ? 'Meeting Notes' : title;
  base.blocks = [
    makeParagraph('Meeting Notes', { style: 'Title' }),
    makeParagraph('Agenda', { style: 'Heading2' }),
    makeParagraph('Review previous action items', { list: { kind: 'numbered', level: 0 }, spaceAfterPt: 3 }),
    makeParagraph('Confirm milestones and owners', { list: { kind: 'numbered', level: 0 }, spaceAfterPt: 3 }),
    makeParagraph('Assign next steps', { list: { kind: 'numbered', level: 0 }, spaceAfterPt: 8 }),
    makeParagraph('Action Items', { style: 'Heading2' }),
    makeTable([
      ['Action', 'Assignee', 'Due'],
      ['Prepare draft', 'TBD', 'Next week'],
    ]),
  ];
  return base;
}

export function extractParagraphText(p: DocxParagraph): string {
  return p.runs.map((r) => r.text).join('');
}

export function extractDocxPlainText(doc: DocxDocument): string {
  const parts: string[] = [];
  if (doc.header.text.trim()) parts.push(doc.header.text.trim());
  for (const b of doc.blocks) {
    if (b.kind === 'paragraph') {
      parts.push(extractParagraphText(b));
    } else if (b.kind === 'table') {
      for (const row of b.rows) {
        parts.push(row.cells.map((c) => c.paragraphs.map(extractParagraphText).join(' ')).join(' | '));
      }
    } else if (b.kind === 'image' && b.altText) {
      parts.push(`[Image: ${b.altText}]`);
    } else if (b.kind === 'pageBreak') {
      parts.push('\f');
    }
  }
  if (doc.footer.text.trim()) parts.push(doc.footer.text.trim());
  return parts.join('\n');
}

export function computeDocxStats(doc: DocxDocument): {
  words: number;
  characters: number;
  paragraphs: number;
  tables: number;
  images: number;
} {
  let text = '';
  let paragraphs = 0;
  let tables = 0;
  let images = 0;

  for (const b of doc.blocks) {
    if (b.kind === 'paragraph') {
      paragraphs += 1;
      text += ' ' + extractParagraphText(b);
    } else if (b.kind === 'table') {
      tables += 1;
      for (const row of b.rows) {
        for (const cell of row.cells) {
          for (const p of cell.paragraphs) {
            text += ' ' + extractParagraphText(p);
          }
        }
      }
    } else if (b.kind === 'image') {
      images += 1;
    }
  }

  const trimmed = text.trim();
  const words = trimmed ? trimmed.split(/\s+/).length : 0;
  return {
    words,
    characters: trimmed.length,
    paragraphs,
    tables,
    images,
  };
}

export interface FindReplaceOptions {
  caseSensitive?: boolean;
  wholeWord?: boolean;
}

function buildSearchRegex(query: string, opts: FindReplaceOptions): RegExp | null {
  if (!query) return null;
  const escaped = query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const pattern = opts.wholeWord ? `\\b${escaped}\\b` : escaped;
  return new RegExp(pattern, opts.caseSensitive ? 'g' : 'gi');
}

export function countDocxMatches(
  doc: DocxDocument,
  query: string,
  opts: FindReplaceOptions = {}
): number {
  const re = buildSearchRegex(query, opts);
  if (!re) return 0;
  let count = 0;
  const scan = (s: string) => {
    const m = s.match(re);
    if (m) count += m.length;
  };
  scan(doc.header.text);
  scan(doc.footer.text);
  for (const b of doc.blocks) {
    if (b.kind === 'paragraph') {
      for (const r of b.runs) scan(r.text);
    } else if (b.kind === 'table') {
      for (const row of b.rows) {
        for (const cell of row.cells) {
          for (const p of cell.paragraphs) {
            for (const r of p.runs) scan(r.text);
          }
        }
      }
    }
  }
  return count;
}

export function findAndReplaceDocx(
  doc: DocxDocument,
  query: string,
  replacement: string,
  opts: FindReplaceOptions & { replaceAll?: boolean } = {}
): { doc: DocxDocument; replacements: number } {
  const re = buildSearchRegex(query, opts);
  if (!re) return { doc, replacements: 0 };

  const next = cloneDocxDocument(doc);
  const replaceAll = opts.replaceAll ?? true;
  let replacements = 0;

  const applyStr = (str: string): string => {
    if (!replaceAll && replacements > 0) return str;
    if (replaceAll) {
      return str.replace(re, () => {
        replacements += 1;
        return replacement;
      });
    }
    const singleRe = new RegExp(re.source, opts.caseSensitive ? '' : 'i');
    return str.replace(singleRe, () => {
      replacements += 1;
      return replacement;
    });
  };

  next.header.text = applyStr(next.header.text);
  for (const b of next.blocks) {
    if (!replaceAll && replacements > 0) break;
    if (b.kind === 'paragraph') {
      for (const r of b.runs) {
        r.text = applyStr(r.text);
        if (!replaceAll && replacements > 0) break;
      }
    } else if (b.kind === 'table') {
      for (const row of b.rows) {
        for (const cell of row.cells) {
          for (const p of cell.paragraphs) {
            for (const r of p.runs) {
              r.text = applyStr(r.text);
              if (!replaceAll && replacements > 0) break;
            }
          }
        }
      }
    }
  }
  next.footer.text = applyStr(next.footer.text);
  if (replacements > 0) {
    next.metadata.modifiedAt = new Date().toISOString();
  }
  return { doc: next, replacements };
}

export function patchParagraph(
  doc: DocxDocument,
  blockId: string,
  updater: (p: DocxParagraph) => DocxParagraph
): DocxDocument {
  const next = cloneDocxDocument(doc);
  next.blocks = next.blocks.map((b) =>
    b.id === blockId && b.kind === 'paragraph' ? updater(b) : b
  );
  next.metadata.modifiedAt = new Date().toISOString();
  return next;
}

export function applyParagraphFormatting(
  doc: DocxDocument,
  blockId: string,
  patch: Partial<Omit<DocxParagraph, 'id' | 'kind' | 'runs'>>
): DocxDocument {
  return patchParagraph(doc, blockId, (p) => ({ ...p, ...patch }));
}

export function applyRunFormattingToParagraph(
  doc: DocxDocument,
  blockId: string,
  patch: Partial<Omit<DocxRun, 'id' | 'text'>>
): DocxDocument {
  return patchParagraph(doc, blockId, (p) => ({
    ...p,
    runs: (p.runs.length > 0 ? p.runs : [{ id: nextDocxId('r'), text: '' }]).map((r) => ({
      ...r,
      ...patch,
    })),
  }));
}

export function updateParagraphPlainText(
  doc: DocxDocument,
  blockId: string,
  newText: string
): DocxDocument {
  return patchParagraph(doc, blockId, (p) => {
    const first = p.runs[0] ?? { id: nextDocxId('r'), text: '' };
    return {
      ...p,
      runs: [{ ...first, text: newText }],
    };
  });
}

export function updateTableCellText(
  doc: DocxDocument,
  tableId: string,
  rowIdx: number,
  colIdx: number,
  newText: string
): DocxDocument {
  const next = cloneDocxDocument(doc);
  for (const b of next.blocks) {
    if (b.id !== tableId || b.kind !== 'table') continue;
    const cell = b.rows[rowIdx]?.cells[colIdx];
    if (!cell) continue;
    const p0 = cell.paragraphs[0] ?? makeParagraph('', { spaceAfterPt: 0 });
    const r0 = p0.runs[0] ?? { id: nextDocxId('r'), text: '' };
    cell.paragraphs = [{ ...p0, runs: [{ ...r0, text: newText }] }];
  }
  next.metadata.modifiedAt = new Date().toISOString();
  return next;
}

export function addTableRow(doc: DocxDocument, tableId: string): DocxDocument {
  const next = cloneDocxDocument(doc);
  for (const b of next.blocks) {
    if (b.id !== tableId || b.kind !== 'table') continue;
    const cols = Math.max(1, b.rows[0]?.cells.length ?? 2);
    b.rows.push({
      id: nextDocxId('tr'),
      cells: Array.from({ length: cols }, () => ({
        id: nextDocxId('tc'),
        paragraphs: [makeParagraph('', { spaceAfterPt: 0, run: { fontSizePt: 10.5 } })],
      })),
    });
  }
  next.metadata.modifiedAt = new Date().toISOString();
  return next;
}

export function deleteTableRow(doc: DocxDocument, tableId: string, rowIdx: number): DocxDocument {
  const next = cloneDocxDocument(doc);
  for (const b of next.blocks) {
    if (b.id !== tableId || b.kind !== 'table' || b.rows.length <= 1) continue;
    b.rows.splice(rowIdx, 1);
  }
  next.metadata.modifiedAt = new Date().toISOString();
  return next;
}

export function addTableColumn(doc: DocxDocument, tableId: string): DocxDocument {
  const next = cloneDocxDocument(doc);
  for (const b of next.blocks) {
    if (b.id !== tableId || b.kind !== 'table') continue;
    b.rows.forEach((row, rIdx) => {
      row.cells.push({
        id: nextDocxId('tc'),
        shadingHex: rIdx === 0 ? 'EEF2F9' : undefined,
        paragraphs: [
          makeParagraph(rIdx === 0 ? `Col ${row.cells.length + 1}` : '', {
            spaceAfterPt: 0,
            run: rIdx === 0 ? { bold: true, fontSizePt: 10.5 } : { fontSizePt: 10.5 },
          }),
        ],
      });
    });
  }
  next.metadata.modifiedAt = new Date().toISOString();
  return next;
}

export function deleteTableColumn(doc: DocxDocument, tableId: string, colIdx: number): DocxDocument {
  const next = cloneDocxDocument(doc);
  for (const b of next.blocks) {
    if (b.id !== tableId || b.kind !== 'table') continue;
    if ((b.rows[0]?.cells.length ?? 0) <= 1) continue;
    b.rows.forEach((row) => {
      if (row.cells.length > colIdx) row.cells.splice(colIdx, 1);
    });
  }
  next.metadata.modifiedAt = new Date().toISOString();
  return next;
}

export function insertBlockAfter(
  doc: DocxDocument,
  afterBlockId: string | null,
  newBlock: DocxBlock
): DocxDocument {
  const next = cloneDocxDocument(doc);
  if (!afterBlockId) {
    next.blocks.push(newBlock);
  } else {
    const idx = next.blocks.findIndex((b) => b.id === afterBlockId);
    if (idx < 0) next.blocks.push(newBlock);
    else next.blocks.splice(idx + 1, 0, newBlock);
  }
  next.metadata.modifiedAt = new Date().toISOString();
  return next;
}

export function deleteBlock(doc: DocxDocument, blockId: string): DocxDocument {
  const next = cloneDocxDocument(doc);
  next.blocks = next.blocks.filter((b) => b.id !== blockId);
  if (next.blocks.length === 0) {
    next.blocks.push(makeParagraph(''));
  }
  next.metadata.modifiedAt = new Date().toISOString();
  return next;
}

export function moveBlock(doc: DocxDocument, blockId: string, delta: -1 | 1): DocxDocument {
  const next = cloneDocxDocument(doc);
  const idx = next.blocks.findIndex((b) => b.id === blockId);
  const target = idx + delta;
  if (idx < 0 || target < 0 || target >= next.blocks.length) return doc;
  const [item] = next.blocks.splice(idx, 1);
  if (!item) return doc;
  next.blocks.splice(target, 0, item);
  next.metadata.modifiedAt = new Date().toISOString();
  return next;
}

/**
 * Bounded immutable undo/redo history manager.
 */
export interface DocxHistoryState {
  past: DocxDocument[];
  present: DocxDocument;
  future: DocxDocument[];
  maxSteps: number;
}

export function createDocxHistory(initial: DocxDocument, maxSteps = 50): DocxHistoryState {
  return { past: [], present: cloneDocxDocument(initial), future: [], maxSteps };
}

export function pushDocxHistory(state: DocxHistoryState, nextDoc: DocxDocument): DocxHistoryState {
  const past = [...state.past, cloneDocxDocument(state.present)];
  while (past.length > state.maxSteps) past.shift();
  return {
    past,
    present: cloneDocxDocument(nextDoc),
    future: [],
    maxSteps: state.maxSteps,
  };
}

export function undoDocxHistory(state: DocxHistoryState): DocxHistoryState {
  if (state.past.length === 0) return state;
  const prev = state.past[state.past.length - 1]!;
  return {
    past: state.past.slice(0, -1),
    present: prev,
    future: [cloneDocxDocument(state.present), ...state.future].slice(0, state.maxSteps),
    maxSteps: state.maxSteps,
  };
}

export function redoDocxHistory(state: DocxHistoryState): DocxHistoryState {
  if (state.future.length === 0) return state;
  const next = state.future[0]!;
  return {
    past: [...state.past, cloneDocxDocument(state.present)].slice(-state.maxSteps),
    present: next,
    future: state.future.slice(1),
    maxSteps: state.maxSteps,
  };
}

/**
 * Safe autosave recovery & local version checkpoints (never overwrites original DOCX!).
 */
const RECOVERY_PREFIX = 'pdfcraft_docx_recovery_v1:';
const VERSIONS_PREFIX = 'pdfcraft_docx_versions_v1:';
const MAX_VERSIONS_PER_DOC = 12;
const MAX_AUTOSAVE_BYTES = 1_500_000; // ~1.5 MB JSON cap per snapshot

export interface DocxRecoverySnapshot {
  docId: string;
  docName: string;
  savedAt: number;
  wordCount: number;
  document: DocxDocument;
}

export interface DocxVersionCheckpoint {
  id: string;
  label: string;
  savedAt: number;
  wordCount: number;
  document: DocxDocument;
}

function getStorage(custom?: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>): Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> | null {
  if (custom) return custom;
  return typeof localStorage !== 'undefined' ? localStorage : null;
}

export function saveDocxRecoverySnapshot(
  docId: string,
  docName: string,
  document: DocxDocument,
  storage?: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>
): boolean {
  const store = getStorage(storage);
  if (!store) return false;
  try {
    const snap: DocxRecoverySnapshot = {
      docId,
      docName,
      savedAt: Date.now(),
      wordCount: computeDocxStats(document).words,
      document,
    };
    const serialized = JSON.stringify(snap);
    if (serialized.length > MAX_AUTOSAVE_BYTES) {
      // Drop bulky preserved binary parts inside autosave journal only (never on actual save!)
      const lean: DocxRecoverySnapshot = {
        ...snap,
        document: { ...document, preservedParts: {} },
      };
      const leanJson = JSON.stringify(lean);
      if (leanJson.length > MAX_AUTOSAVE_BYTES) return false;
      store.setItem(RECOVERY_PREFIX + docId, leanJson);
      return true;
    }
    store.setItem(RECOVERY_PREFIX + docId, serialized);
    return true;
  } catch {
    return false;
  }
}

export function loadDocxRecoverySnapshot(
  docId: string,
  storage?: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>
): DocxRecoverySnapshot | null {
  const store = getStorage(storage);
  if (!store) return null;
  try {
    const raw = store.getItem(RECOVERY_PREFIX + docId);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<DocxRecoverySnapshot>;
    if (!parsed || !parsed.document || !Array.isArray(parsed.document.blocks)) return null;
    return parsed as DocxRecoverySnapshot;
  } catch {
    return null;
  }
}

export function clearDocxRecoverySnapshot(
  docId: string,
  storage?: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>
): void {
  const store = getStorage(storage);
  if (!store) return;
  try {
    store.removeItem(RECOVERY_PREFIX + docId);
  } catch {
    // ignore
  }
}

export function appendDocxVersionCheckpoint(
  docId: string,
  label: string,
  document: DocxDocument,
  storage?: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>
): DocxVersionCheckpoint[] {
  const store = getStorage(storage);
  const checkpoint: DocxVersionCheckpoint = {
    id: nextDocxId('ver'),
    label,
    savedAt: Date.now(),
    wordCount: computeDocxStats(document).words,
    document: cloneDocxDocument(document),
  };
  if (!store) return [checkpoint];
  const existing = listDocxVersionCheckpoints(docId, store);
  const next = [checkpoint, ...existing].slice(0, MAX_VERSIONS_PER_DOC);
  try {
    const serialized = JSON.stringify(next);
    if (serialized.length <= MAX_AUTOSAVE_BYTES * 2) {
      store.setItem(VERSIONS_PREFIX + docId, serialized);
    } else {
      // Keep lean checkpoints without bulky raw parts
      const lean = next.map((c) => ({ ...c, document: { ...c.document, preservedParts: {} } }));
      store.setItem(VERSIONS_PREFIX + docId, JSON.stringify(lean.slice(0, 6)));
    }
  } catch {
    // ignore quota errors
  }
  return next;
}

export function listDocxVersionCheckpoints(
  docId: string,
  storage?: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>
): DocxVersionCheckpoint[] {
  const store = getStorage(storage);
  if (!store) return [];
  try {
    const raw = store.getItem(VERSIONS_PREFIX + docId);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? (parsed as DocxVersionCheckpoint[]) : [];
  } catch {
    return [];
  }
}
