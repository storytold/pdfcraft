/**
 * PC-012 Proof-of-Concept: PPTX parser, slide editor, reorder/append, round-trip writer, and 16:9 PDF export.
 * Isolated prototype under `prototypes/office-engines/` — NOT integrated into production app.
 *
 * Models the recommended Rust architecture: `zip` + `quick-xml` / `ppt-rs` + vector slide-to-PDF export.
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

export interface PptxSlide {
  id: number;
  title: string;
  bullets: string[];
  notes?: string;
  imageRefs: string[];
}

export interface PptxDeckModel {
  title: string;
  slides: PptxSlide[];
  security: ZipSecurityFlags;
}

function buildSlideXml(slide: PptxSlide): string {
  const titleShape = `<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>${escapeXml(slide.title)}</a:t></a:r></a:p></p:txBody></p:sp>`;
  const bulletParas = slide.bullets
    .map((b) => `<a:p><a:r><a:t>${escapeXml(b)}</a:t></a:r></a:p>`)
    .join('');
  const bodyShape = `<p:sp><p:nvSpPr><p:cNvPr id="3" name="Content"/><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:txBody>${bulletParas}</p:txBody></p:sp>`;
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree>${titleShape}${bodyShape}</p:spTree></p:cSld>
</p:sld>`;
}

function buildNotesXml(notes: string): string {
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>${escapeXml(notes)}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:notes>`;
}

export function buildPptxBytes(deck: Omit<PptxDeckModel, 'security'>): Uint8Array {
  const entries = new Map<string, string | Uint8Array>();

  const slideOverrides = deck.slides
    .map(
      (_, i) =>
        `<Override PartName="/ppt/slides/slide${i + 1}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>`,
    )
    .join('');
  entries.set(
    '[Content_Types].xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
  ${slideOverrides}
</Types>`,
  );

  entries.set(
    '_rels/.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>
</Relationships>`,
  );

  entries.set(
    'docProps/core.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>${escapeXml(deck.title)}</dc:title>
</cp:coreProperties>`,
  );

  const sldIds = deck.slides
    .map((s, i) => `<p:sldId id="${256 + s.id}" r:id="rId${i + 1}"/>`)
    .join('');
  entries.set(
    'ppt/presentation.xml',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>${sldIds}</p:sldIdLst>
</p:presentation>`,
  );

  const presRels = deck.slides
    .map(
      (_, i) =>
        `<Relationship Id="rId${i + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide${i + 1}.xml"/>`,
    )
    .join('');
  entries.set(
    'ppt/_rels/presentation.xml.rels',
    `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">${presRels}</Relationships>`,
  );

  deck.slides.forEach((slide, i) => {
    const idx = i + 1;
    entries.set(`ppt/slides/slide${idx}.xml`, buildSlideXml(slide));
    const rels: string[] = [];
    if (slide.notes) {
      entries.set(`ppt/notesSlides/notesSlide${idx}.xml`, buildNotesXml(slide.notes));
      rels.push(
        `<Relationship Id="rIdNotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide${idx}.xml"/>`,
      );
    }
    slide.imageRefs.forEach((img, j) => {
      rels.push(
        `<Relationship Id="rIdImg${j + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="${escapeXml(img)}"/>`,
      );
    });
    entries.set(
      `ppt/slides/_rels/slide${idx}.xml.rels`,
      `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">${rels.join('')}</Relationships>`,
    );
  });

  return writeZip(entries);
}

export function parsePptxBytes(bytes: Uint8Array): PptxDeckModel {
  const { entries, security } = readZip(bytes);
  const presXml = readXmlEntry(entries, 'ppt/presentation.xml');
  if (!presXml) {
    throw new Error('Missing ppt/presentation.xml in PPTX container');
  }
  const coreXml = readXmlEntry(entries, 'docProps/core.xml') ?? '';
  const titleMatch = /<dc:title>([\s\S]*?)<\/dc:title>/.exec(coreXml);
  const deckTitle = titleMatch ? unescapeXml(titleMatch[1]!) : 'Untitled Presentation';

  const relsXml = readXmlEntry(entries, 'ppt/_rels/presentation.xml.rels') ?? '';
  const relMap = new Map<string, string>();
  for (const m of relsXml.matchAll(/<Relationship\b[^>]*Id="([^"]+)"[^>]*Target="([^"]+)"/g)) {
    relMap.set(m[1]!, unescapeXml(m[2]!));
  }

  const slides: PptxSlide[] = [];
  const sldIdRegex = /<p:sldId\b[^>]*id="(\d+)"[^>]*r:id="([^"]+)"/g;
  let sm: RegExpExecArray | null;
  while ((sm = sldIdRegex.exec(presXml)) !== null) {
    const rawId = Number(sm[1]) - 256;
    const target = relMap.get(sm[2]!);
    if (!target) continue;
    const slidePath = target.startsWith('ppt/') ? target : `ppt/${target}`;
    const slideXml = readXmlEntry(entries, slidePath) ?? '';

    const shapeTexts: string[][] = [];
    for (const sp of slideXml.matchAll(/<p:sp\b[^>]*>([\s\S]*?)<\/p:sp>/g)) {
      const paras = Array.from(sp[1]!.matchAll(/<a:p\b[^>]*>([\s\S]*?)<\/a:p>/g)).map((pm) =>
        Array.from(pm[1]!.matchAll(/<a:t(?:\s+[^>]*)?>([\s\S]*?)<\/a:t>/g))
          .map((tm) => unescapeXml(tm[1]!))
          .join(''),
      );
      shapeTexts.push(paras);
    }
    const title = shapeTexts[0]?.[0] ?? 'Untitled Slide';
    const bullets = shapeTexts.slice(1).flat().filter(Boolean);

    const slideRelsPath = slidePath.replace('ppt/slides/', 'ppt/slides/_rels/') + '.rels';
    const slideRels = readXmlEntry(entries, slideRelsPath) ?? '';
    const imageRefs = Array.from(
      slideRels.matchAll(/relationships\/image"\s+Target="([^"]+)"/g),
    ).map((x) => unescapeXml(x[1]!));

    const notesRel = /relationships\/notesSlide"\s+Target="([^"]+)"/.exec(slideRels);
    let notes: string | undefined;
    if (notesRel) {
      const notesPath = notesRel[1]!.replace('../', 'ppt/');
      const notesXml = readXmlEntry(entries, notesPath) ?? '';
      const nt = Array.from(notesXml.matchAll(/<a:t(?:\s+[^>]*)?>([\s\S]*?)<\/a:t>/g))
        .map((x) => unescapeXml(x[1]!))
        .join(' ');
      if (nt) notes = nt;
    }

    slides.push({ id: rawId, title, bullets, ...(notes ? { notes } : {}), imageRefs });
  }

  return { title: deckTitle, slides, security };
}

export function reorderSlides(deck: PptxDeckModel, fromIndex: number, toIndex: number): PptxDeckModel {
  const next = deck.slides.slice();
  const [moved] = next.splice(fromIndex, 1);
  if (!moved) return deck;
  next.splice(toIndex, 0, moved);
  return { ...deck, slides: next };
}

export function savePptxSafeRoundTrip(originalBytes: Uint8Array, deck: PptxDeckModel): Uint8Array {
  const { entries } = readZip(originalBytes);
  const safe = stripMacroEntries(entries);
  for (const key of Array.from(safe.keys())) {
    if (key.startsWith('ppt/slides/') || key.startsWith('ppt/notesSlides/')) {
      safe.delete(key);
    }
  }
  const rebuilt = readZip(buildPptxBytes(deck)).entries;
  for (const [k, v] of rebuilt.entries()) {
    if (k.startsWith('ppt/') || k === 'docProps/core.xml' || k === '[Content_Types].xml') {
      safe.set(k, v);
    }
  }
  return writeZip(safe);
}

export async function renderPptxPreviewPdf(deck: PptxDeckModel): Promise<Uint8Array> {
  const pdf = await PDFDocument.create();
  pdf.setTitle(asciiSafe(deck.title));
  const regular = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);

  const w = 960;
  const h = 540; // 16:9

  deck.slides.forEach((slide, idx) => {
    const page = pdf.addPage([w, h]);
    page.drawRectangle({ x: 0, y: 0, width: w, height: h, color: rgb(0.98, 0.985, 0.995) });
    page.drawRectangle({ x: 0, y: h - 10, width: w, height: 10, color: rgb(0.18, 0.36, 0.78) });
    page.drawText(asciiSafe(slide.title), {
      x: 56,
      y: h - 92,
      size: 28,
      font: bold,
      color: rgb(0.1, 0.13, 0.2),
    });

    let y = h - 150;
    for (const bullet of slide.bullets.slice(0, 8)) {
      page.drawCircle({ x: 64, y: y + 5, size: 3.5, color: rgb(0.18, 0.36, 0.78) });
      page.drawText(asciiSafe(bullet).slice(0, 84), {
        x: 80,
        y,
        size: 16,
        font: regular,
        color: rgb(0.2, 0.23, 0.28),
      });
      y -= 36;
    }

    page.drawText(`Slide ${idx + 1} / ${deck.slides.length}`, {
      x: w - 120,
      y: 24,
      size: 10,
      font: regular,
      color: rgb(0.45, 0.48, 0.54),
    });
  });

  return pdf.save();
}

export function createSyntheticPptxFixture(slideCount: number): Omit<PptxDeckModel, 'security'> {
  const slides: PptxSlide[] = [];
  for (let i = 1; i <= slideCount; i++) {
    slides.push({
      id: i,
      title: `Slide ${i}: Offline Office Architecture`,
      bullets: [
        `Evaluating deterministic slide ${i} parsing`,
        'Speaker notes preserved on round-trip save',
        'No Adobe assets or proprietary runtimes',
      ],
      notes: `Presenter note for slide ${i}`,
      imageRefs: i % 2 === 0 ? [`../media/chart${i}.png`] : [],
    });
  }
  return { title: 'PdfCraft Office Architecture Deck', slides };
}
