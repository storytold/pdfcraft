/**
 * PC-012 Proof-of-Concept: DOCX parser, editor, round-trip writer, and PDF preview renderer.
 * Isolated prototype under `prototypes/office-engines/` — NOT integrated into production app.
 *
 * Models the recommended Rust architecture: `zip` + `quick-xml` streaming AST + `typst`/PdfCraft layout export.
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

export interface DocxRun {
  text: string;
  bold?: boolean;
  italic?: boolean;
}

export interface DocxParagraph {
  kind: 'paragraph';
  style?: 'Heading1' | 'Heading2' | 'Normal';
  runs: DocxRun[];
}

export interface DocxTable {
  kind: 'table';
  rows: string[][];
}

export type DocxBlock = DocxParagraph | DocxTable;

export interface DocxDocumentModel {
  title: string;
  blocks: DocxBlock[];
  imageRefs: string[];
  security: ZipSecurityFlags;
}

const CONTENT_TYPES_XML = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>`;

const ROOT_RELS_XML = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>`;

function serializeParagraph(p: DocxParagraph): string {
  const pPr = p.style && p.style !== 'Normal' ? `<w:pPr><w:pStyle w:val="${p.style}"/></w:pPr>` : '';
  const runs = p.runs
    .map((r) => {
      const rPrParts: string[] = [];
      if (r.bold) rPrParts.push('<w:b/>');
      if (r.italic) rPrParts.push('<w:i/>');
      const rPr = rPrParts.length > 0 ? `<w:rPr>${rPrParts.join('')}</w:rPr>` : '';
      return `<w:r>${rPr}<w:t xml:space="preserve">${escapeXml(r.text)}</w:t></w:r>`;
    })
    .join('');
  return `<w:p>${pPr}${runs}</w:p>`;
}

function serializeTable(t: DocxTable): string {
  const rowsXml = t.rows
    .map((row) => {
      const cellsXml = row
        .map(
          (cell) =>
            `<w:tc><w:p><w:r><w:t xml:space="preserve">${escapeXml(cell)}</w:t></w:r></w:p></w:tc>`,
        )
        .join('');
      return `<w:tr>${cellsXml}</w:tr>`;
    })
    .join('');
  return `<w:tbl>${rowsXml}</w:tbl>`;
}

export function buildDocxBytes(model: Omit<DocxDocumentModel, 'security'>): Uint8Array {
  const body = model.blocks
    .map((b) => (b.kind === 'paragraph' ? serializeParagraph(b) : serializeTable(b)))
    .join('');

  const documentXml = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>${body}</w:body>
</w:document>`;

  const coreXml = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>${escapeXml(model.title)}</dc:title>
</cp:coreProperties>`;

  const relsEntries = model.imageRefs
    .map(
      (target, idx) =>
        `<Relationship Id="rIdImg${idx + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="${escapeXml(target)}"/>`,
    )
    .join('');

  const docRelsXml = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">${relsEntries}</Relationships>`;

  const entries = new Map<string, string | Uint8Array>([
    ['[Content_Types].xml', CONTENT_TYPES_XML],
    ['_rels/.rels', ROOT_RELS_XML],
    ['docProps/core.xml', coreXml],
    ['word/document.xml', documentXml],
    ['word/_rels/document.xml.rels', docRelsXml],
  ]);

  return writeZip(entries);
}

function parseRuns(xml: string): DocxRun[] {
  const runs: DocxRun[] = [];
  const runRegex = /<w:r\b[^>]*>([\s\S]*?)<\/w:r>/g;
  let rm: RegExpExecArray | null;
  while ((rm = runRegex.exec(xml)) !== null) {
    const inner = rm[1]!;
    const bold = /<w:b(?:\s*\/>|\s+w:val="(?:true|1)")/i.test(inner);
    const italic = /<w:i(?:\s*\/>|\s+w:val="(?:true|1)")/i.test(inner);
    const tMatch = /<w:t(?:\s+[^>]*)?>([\s\S]*?)<\/w:t>/.exec(inner);
    if (tMatch) {
      runs.push({
        text: unescapeXml(tMatch[1]!),
        ...(bold ? { bold: true } : {}),
        ...(italic ? { italic: true } : {}),
      });
    }
  }
  return runs;
}

export function parseDocxBytes(bytes: Uint8Array): DocxDocumentModel {
  const { entries, security } = readZip(bytes);
  const docXml = readXmlEntry(entries, 'word/document.xml');
  if (!docXml) {
    throw new Error('Missing word/document.xml in DOCX container');
  }

  const coreXml = readXmlEntry(entries, 'docProps/core.xml') ?? '';
  const titleMatch = /<dc:title>([\s\S]*?)<\/dc:title>/.exec(coreXml);
  const title = titleMatch ? unescapeXml(titleMatch[1]!) : 'Untitled Document';

  const bodyMatch = /<w:body>([\s\S]*?)<\/w:body>/.exec(docXml);
  const bodyXml = bodyMatch ? bodyMatch[1]! : docXml;

  const blocks: DocxBlock[] = [];
  // Scan top-level <w:tbl> and <w:p> in document order.
  const tokenRegex = /<w:tbl\b[^>]*>[\s\S]*?<\/w:tbl>|<w:p\b[^>]*>[\s\S]*?<\/w:p>/g;
  let m: RegExpExecArray | null;
  while ((m = tokenRegex.exec(bodyXml)) !== null) {
    const snippet = m[0];
    if (snippet.startsWith('<w:tbl')) {
      const rows: string[][] = [];
      const trRegex = /<w:tr\b[^>]*>([\s\S]*?)<\/w:tr>/g;
      let tr: RegExpExecArray | null;
      while ((tr = trRegex.exec(snippet)) !== null) {
        const cells: string[] = [];
        const tcRegex = /<w:tc\b[^>]*>([\s\S]*?)<\/w:tc>/g;
        let tc: RegExpExecArray | null;
        while ((tc = tcRegex.exec(tr[1]!)) !== null) {
          const tParts = Array.from(tc[1]!.matchAll(/<w:t(?:\s+[^>]*)?>([\s\S]*?)<\/w:t>/g)).map(
            (x) => unescapeXml(x[1]!),
          );
          cells.push(tParts.join(''));
        }
        rows.push(cells);
      }
      blocks.push({ kind: 'table', rows });
    } else {
      const styleMatch = /<w:pStyle\s+w:val="([^"]+)"/.exec(snippet);
      const rawStyle = styleMatch?.[1];
      const style = rawStyle === 'Heading1' || rawStyle === 'Heading2' ? rawStyle : 'Normal';
      blocks.push({ kind: 'paragraph', style, runs: parseRuns(snippet) });
    }
  }

  const relsXml = readXmlEntry(entries, 'word/_rels/document.xml.rels') ?? '';
  const imageRefs = Array.from(
    relsXml.matchAll(/relationships\/image"\s+Target="([^"]+)"/g),
  ).map((x) => unescapeXml(x[1]!));

  return { title, blocks, imageRefs, security };
}

export function extractDocxText(model: DocxDocumentModel): string {
  const lines: string[] = [];
  for (const b of model.blocks) {
    if (b.kind === 'paragraph') {
      lines.push(b.runs.map((r) => r.text).join(''));
    } else {
      for (const row of b.rows) {
        lines.push(row.join(' | '));
      }
    }
  }
  return lines.join('\n');
}

export function saveDocxSafeRoundTrip(originalBytes: Uint8Array, updated: DocxDocumentModel): Uint8Array {
  const { entries } = readZip(originalBytes);
  const safeEntries = stripMacroEntries(entries);
  const rebuilt = readZip(buildDocxBytes(updated)).entries;
  safeEntries.set('word/document.xml', rebuilt.get('word/document.xml')!);
  safeEntries.set('docProps/core.xml', rebuilt.get('docProps/core.xml')!);
  return writeZip(safeEntries);
}

export async function renderDocxPreviewPdf(model: DocxDocumentModel): Promise<Uint8Array> {
  const pdf = await PDFDocument.create();
  pdf.setTitle(asciiSafe(model.title));
  const regular = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  const pageWidth = 612;
  const pageHeight = 792;
  const margin = 54;
  const contentWidth = pageWidth - margin * 2;

  let page = pdf.addPage([pageWidth, pageHeight]);
  let y = pageHeight - margin;

  const ensureSpace = (needed: number) => {
    if (y - needed < margin) {
      page = pdf.addPage([pageWidth, pageHeight]);
      y = pageHeight - margin;
    }
  };

  for (const block of model.blocks) {
    if (block.kind === 'paragraph') {
      const size = block.style === 'Heading1' ? 18 : block.style === 'Heading2' ? 14 : 11;
      const lineHeight = size * 1.38;
      const isHeading = block.style === 'Heading1' || block.style === 'Heading2';
      const fullText = asciiSafe(block.runs.map((r) => r.text).join(''));
      const font = isHeading || block.runs.some((r) => r.bold) ? bold : regular;

      const words = fullText.split(/\s+/).filter(Boolean);
      let line = '';
      for (const word of words) {
        const candidate = line ? `${line} ${word}` : word;
        if (font.widthOfTextAtSize(candidate, size) > contentWidth && line) {
          ensureSpace(lineHeight);
          page.drawText(line, { x: margin, y, size, font, color: rgb(0.1, 0.12, 0.16) });
          y -= lineHeight;
          line = word;
        } else {
          line = candidate;
        }
      }
      if (line || words.length === 0) {
        ensureSpace(lineHeight);
        if (line) {
          page.drawText(line, { x: margin, y, size, font, color: rgb(0.1, 0.12, 0.16) });
        }
        y -= lineHeight + (isHeading ? 4 : 6);
      }
    } else {
      const rowHeight = 20;
      const cols = Math.max(1, ...block.rows.map((r) => r.length));
      const colW = contentWidth / cols;
      for (let rIdx = 0; rIdx < block.rows.length; rIdx++) {
        ensureSpace(rowHeight + 4);
        const row = block.rows[rIdx]!;
        for (let cIdx = 0; cIdx < cols; cIdx++) {
          const x = margin + cIdx * colW;
          page.drawRectangle({
            x,
            y: y - rowHeight + 4,
            width: colW,
            height: rowHeight,
            borderColor: rgb(0.75, 0.78, 0.82),
            borderWidth: 0.75,
            color: rIdx === 0 ? rgb(0.93, 0.95, 0.98) : rgb(1, 1, 1),
          });
          page.drawText(asciiSafe(row[cIdx] ?? '').slice(0, 32), {
            x: x + 5,
            y: y - rowHeight + 10,
            size: 9,
            font: rIdx === 0 ? bold : regular,
            color: rgb(0.12, 0.14, 0.18),
          });
        }
        y -= rowHeight;
      }
      y -= 10;
    }
  }

  return pdf.save();
}

export function createSyntheticDocxFixture(paragraphCount: number, tableRows: number): Omit<DocxDocumentModel, 'security'> {
  const blocks: DocxBlock[] = [
    { kind: 'paragraph', style: 'Heading1', runs: [{ text: 'PdfCraft Office Evaluation Report', bold: true }] },
    {
      kind: 'paragraph',
      style: 'Normal',
      runs: [
        { text: 'Prepared offline using synthetic fixture data. ' },
        { text: 'Zero Adobe assets.', bold: true },
        { text: ' Tested for round-trip stability.', italic: true },
      ],
    },
  ];
  for (let i = 1; i <= paragraphCount; i++) {
    if (i % 8 === 0) {
      blocks.push({ kind: 'paragraph', style: 'Heading2', runs: [{ text: `Section ${i / 8}`, bold: true }] });
    }
    blocks.push({
      kind: 'paragraph',
      style: 'Normal',
      runs: [
        {
          text: `Paragraph ${i}: Evaluating structured OOXML parsing, paragraph run fidelity, safe ZIP handling, and deterministic PDF preview pagination.`,
        },
      ],
    });
  }
  const rows: string[][] = [['Item', 'Category', 'Status', 'Notes']];
  for (let r = 1; r <= tableRows; r++) {
    rows.push([`REQ-${r}`, r % 2 === 0 ? 'Layout' : 'Security', 'Evaluated', `Synthetic row ${r}`]);
  }
  blocks.push({ kind: 'table', rows });
  return {
    title: 'PdfCraft Office Evaluation Report',
    blocks,
    imageRefs: ['media/diagram1.png'],
  };
}
