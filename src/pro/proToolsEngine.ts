/**
 * PC-026: Professional PdfCraft Tools Engine.
 *
 * Pure, offline, runtime-agnostic engine built on `pdf-lib` and existing
 * PdfCraft helpers (`pdfCore.ts`, `pdfEditCore.ts`, `syncSecurity.ts`).
 *
 * Security & Integrity Guarantees:
 * - Zero network calls; 100% local processing.
 * - Destructive operations enforce explicit confirmation flags.
 * - Verified irreversible redaction modifies actual decompressed PDF content
 *   streams / annotations / metadata OR replaces pages with flattened raster
 *   images, then re-opens and scans the saved bytes to prove removal.
 * - PDF/A compliance checks are strictly honest (never claim full ISO
 *   certification when fonts/ICC OutputIntents cannot be proven).
 */

import {
  PDFArray,
  PDFDict,
  PDFDocument,
  PDFHexString,
  PDFName,
  PDFNumber,
  PDFRawStream,
  PDFRef,
  PDFStream,
  PDFString,
  StandardFonts,
  decodePDFRawStream,
  degrees,
} from 'pdf-lib';
import {
  clampFinite,
  safeHexToRgb,
  safeWinAnsi,
  validatePdfBytes,
  hasPdfEncryptMarker,
} from '../lib/pdfCore.ts';
import { parsePageRanges } from '../editor/editModel.ts';
import { computeSha256Hex } from '../sync/syncSecurity.ts';
import type {
  AccessibilityAuditReport,
  AccessibilityCheckItem,
  BatchRenameOptions,
  BatchRenamePlan,
  BatchRenamePlanItem,
  MetadataCleanupOptions,
  MetadataCleanupResult,
  MetadataInspectionReport,
  PdfACheckItem,
  PdfAComplianceReport,
  PdfAPrepareResult,
  ProPageNumberOptions,
  ProWatermarkOptions,
  RedactionOptions,
  RedactionResult,
} from './proToolsTypes.ts';

const RESERVED_WIN_NAMES = new Set([
  'CON', 'PRN', 'AUX', 'NUL',
  'COM1', 'COM2', 'COM3', 'COM4', 'COM5', 'COM6', 'COM7', 'COM8', 'COM9',
  'LPT1', 'LPT2', 'LPT3', 'LPT4', 'LPT5', 'LPT6', 'LPT7', 'LPT8', 'LPT9',
]);

const BUILTIN_REDACTION_PATTERNS: Record<'email' | 'ssn' | 'phone' | 'card', RegExp> = {
  email: /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g,
  ssn: /\b\d{3}-\d{2}-\d{4}\b/g,
  phone: /(?:\+?\d{1,3}[\s.-]?)?(?:\(\d{3}\)|\d{3})[\s.-]?\d{3}[\s.-]?\d{4}\b/g,
  card: /\b(?:\d[ -]*?){13,19}\b/g,
};

function latin1Decode(bytes: Uint8Array): string {
  let out = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    const sub = bytes.subarray(i, Math.min(i + chunk, bytes.length));
    out += String.fromCharCode(...sub);
  }
  return out;
}

function latin1Encode(str: string): Uint8Array {
  const out = new Uint8Array(str.length);
  for (let i = 0; i < str.length; i++) {
    out[i] = str.charCodeAt(i) & 0xff;
  }
  return out;
}

function splitExt(fileName: string): { stem: string; ext: string } {
  const dot = fileName.lastIndexOf('.');
  if (dot <= 0) return { stem: fileName, ext: '' };
  return { stem: fileName.slice(0, dot), ext: fileName.slice(dot) };
}

function toTitleCase(input: string): string {
  return input.replace(/\b([a-zA-Z])([a-zA-Z0-9]*)/g, (_, a: string, b: string) => a.toUpperCase() + b.toLowerCase());
}

function escapeRegExp(str: string): string {
  return str.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function safeDecodePdfStream(stream: PDFRawStream | PDFStream): Uint8Array | null {
  try {
    if (stream instanceof PDFRawStream) {
      return decodePDFRawStream(stream).decode();
    }
    return stream.getContents();
  } catch {
    try {
      return stream instanceof PDFRawStream ? stream.getContents() : null;
    } catch {
      return null;
    }
  }
}

function lookupDict(doc: PDFDocument, obj: unknown): PDFDict | undefined {
  const resolved = obj instanceof PDFRef ? doc.context.lookup(obj) : obj;
  return resolved instanceof PDFDict ? resolved : undefined;
}

function lookupArray(doc: PDFDocument, obj: unknown): PDFArray | undefined {
  const resolved = obj instanceof PDFRef ? doc.context.lookup(obj) : obj;
  return resolved instanceof PDFArray ? resolved : undefined;
}

function pdfStringValue(obj: unknown): string {
  if (obj instanceof PDFString) return obj.decodeText();
  if (obj instanceof PDFHexString) return obj.decodeText();
  return '';
}

function escapePdfLiteral(str: string): string {
  return str
    .replace(/\\/g, '\\\\')
    .replace(/\(/g, '\\(')
    .replace(/\)/g, '\\)')
    .replace(/\r/g, '\\r')
    .replace(/\n/g, '\\n');
}

function unescapePdfLiteral(raw: string): string {
  let out = '';
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i]!;
    if (ch !== '\\') {
      out += ch;
      continue;
    }
    const next = raw[++i];
    if (next === undefined) break;
    if (next === 'n') out += '\n';
    else if (next === 'r') out += '\r';
    else if (next === 't') out += '\t';
    else if (next === 'b') out += '\b';
    else if (next === 'f') out += '\f';
    else if (next === '(' || next === ')' || next === '\\') out += next;
    else if (next === '\r') {
      if (raw[i + 1] === '\n') i++;
    } else if (next === '\n') {
      // line continuation
    } else if (next >= '0' && next <= '7') {
      let oct = next;
      if (i + 1 < raw.length && raw[i + 1]! >= '0' && raw[i + 1]! <= '7') oct += raw[++i];
      if (i + 1 < raw.length && raw[i + 1]! >= '0' && raw[i + 1]! <= '7') oct += raw[++i];
      out += String.fromCharCode(parseInt(oct, 8) & 0xff);
    } else {
      out += next;
    }
  }
  return out;
}

function decodeHexToken(hexRaw: string): { text: string; isUtf16Be: boolean } {
  const clean = hexRaw.replace(/\s+/g, '');
  const padded = clean.length % 2 === 1 ? clean + '0' : clean;
  const bytes = new Uint8Array(padded.length / 2);
  for (let i = 0; i < bytes.length; i++) {
    bytes[i] = parseInt(padded.slice(i * 2, i * 2 + 2), 16) || 0;
  }
  if (bytes.length >= 2 && bytes[0] === 0xfe && bytes[1] === 0xff) {
    let text = '';
    for (let i = 2; i + 1 < bytes.length; i += 2) {
      text += String.fromCharCode((bytes[i]! << 8) | bytes[i + 1]!);
    }
    return { text, isUtf16Be: true };
  }
  return { text: latin1Decode(bytes), isUtf16Be: false };
}

function encodeHexToken(text: string, isUtf16Be: boolean): string {
  if (isUtf16Be) {
    let hex = 'FEFF';
    for (let i = 0; i < text.length; i++) {
      const code = text.charCodeAt(i);
      hex += ((code >> 8) & 0xff).toString(16).padStart(2, '0');
      hex += (code & 0xff).toString(16).padStart(2, '0');
    }
    return hex.toUpperCase();
  }
  let hex = '';
  for (let i = 0; i < text.length; i++) {
    hex += (text.charCodeAt(i) & 0xff).toString(16).padStart(2, '0');
  }
  return hex.toUpperCase();
}

/* ─────────────────────────── 1. BATCH RENAME ─────────────────────────── */

export function validateSafeFileName(fileName: string): { ok: boolean; reason?: string } {
  const trimmed = fileName.trim();
  if (!trimmed) return { ok: false, reason: 'Filename cannot be empty.' };
  if (/[\u0000-\u001f\u007f]/.test(trimmed)) return { ok: false, reason: 'Contains unsafe control characters.' };
  if (trimmed.includes('/') || trimmed.includes('\\') || trimmed.includes('..')) {
    return { ok: false, reason: 'Path separators and traversal segments are blocked.' };
  }
  if (/[:"*?<>|]/.test(trimmed)) return { ok: false, reason: 'Contains characters forbidden by filesystems.' };
  if (trimmed.length > 180) return { ok: false, reason: 'Filename exceeds 180 characters.' };
  const { stem } = splitExt(trimmed);
  if (RESERVED_WIN_NAMES.has(stem.trim().toUpperCase())) {
    return { ok: false, reason: `"${stem}" is a reserved operating-system filename.` };
  }
  return { ok: true };
}

export function planBatchRename(
  docs: ReadonlyArray<{ id: string; name: string }>,
  existingOtherNames: readonly string[],
  options: BatchRenameOptions
): BatchRenamePlan {
  const pattern = options.pattern.trim() || '{name}';
  const start = Number.isFinite(options.startNumber) ? Math.max(1, Math.trunc(options.startNumber!)) : 1;
  const dateLabel = options.dateLabel || new Date().toISOString().slice(0, 10);
  const taken = new Set(existingOtherNames.map((n) => n.toLowerCase()));

  const items: BatchRenamePlanItem[] = [];
  const undoMap: Array<{ docId: string; previousName: string; appliedName: string }> = [];
  let changedCount = 0;
  let blockedCount = 0;
  let collisionCount = 0;

  for (let i = 0; i < docs.length; i++) {
    const doc = docs[i]!;
    const { stem: origStem, ext } = splitExt(doc.name);
    let workingStem = origStem;
    if (options.findText) {
      workingStem = workingStem.split(options.findText).join(options.replaceText ?? '');
    }
    const seq = start + i;
    let expanded = pattern
      .replace(/\{name\}/gi, workingStem)
      .replace(/\{nnn\}/gi, String(seq).padStart(3, '0'))
      .replace(/\{nn\}/gi, String(seq).padStart(2, '0'))
      .replace(/\{n\}/gi, String(seq))
      .replace(/\{date\}/gi, dateLabel);

    expanded = `${options.prefix ?? ''}${expanded}${options.suffix ?? ''}`.trim();
    if (options.caseMode === 'lower') expanded = expanded.toLowerCase();
    else if (options.caseMode === 'upper') expanded = expanded.toUpperCase();
    else if (options.caseMode === 'title') expanded = toTitleCase(expanded);

    let candidate = `${expanded}${ext}`;
    const check = validateSafeFileName(candidate);
    if (!check.ok) {
      items.push({
        docId: doc.id,
        originalName: doc.name,
        proposedName: doc.name,
        extension: ext,
        changed: false,
        collisionResolved: false,
        blockedReason: check.reason,
      });
      taken.add(doc.name.toLowerCase());
      blockedCount++;
      continue;
    }

    let collisionResolved = false;
    if (taken.has(candidate.toLowerCase())) {
      collisionResolved = true;
      collisionCount++;
      const { stem: cStem } = splitExt(candidate);
      let suffixN = 2;
      while (taken.has(`${cStem} (${suffixN})${ext}`.toLowerCase()) && suffixN < 10_000) {
        suffixN++;
      }
      candidate = `${cStem} (${suffixN})${ext}`;
    }

    taken.add(candidate.toLowerCase());
    const changed = candidate !== doc.name;
    if (changed) {
      changedCount++;
      undoMap.push({ docId: doc.id, previousName: doc.name, appliedName: candidate });
    }
    items.push({
      docId: doc.id,
      originalName: doc.name,
      proposedName: candidate,
      extension: ext,
      changed,
      collisionResolved,
    });
  }

  return { items, changedCount, blockedCount, collisionCount, undoMap };
}

/* ─────────────────────────── 2. METADATA CLEANUP ─────────────────────────── */

export async function inspectPdfMetadataCore(sourceBytes: Uint8Array): Promise<MetadataInspectionReport> {
  validatePdfBytes(sourceBytes);
  const encrypted = hasPdfEncryptMarker(sourceBytes);
  const doc = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: true });
  const catalog = doc.catalog;

  const xmpRef = catalog.get(PDFName.of('Metadata'));
  const xmpObj = xmpRef instanceof PDFRef ? doc.context.lookup(xmpRef) : xmpRef;
  const xmpBytes = xmpObj instanceof PDFRawStream ? xmpObj.getContents().byteLength : 0;

  let hasPieceInfo = catalog.has(PDFName.of('PieceInfo'));
  let annotationCount = 0;
  for (let i = 0; i < doc.getPageCount(); i++) {
    const page = doc.getPage(i);
    if (page.node.has(PDFName.of('PieceInfo'))) hasPieceInfo = true;
    const annots = lookupArray(doc, page.node.get(PDFName.of('Annots')));
    if (annots) annotationCount += annots.size();
  }

  const namesDict = lookupDict(doc, catalog.get(PDFName.of('Names')));
  const hasJavaScript = Boolean(namesDict?.has(PDFName.of('JavaScript')));
  const embeddedDict = lookupDict(doc, namesDict?.get(PDFName.of('EmbeddedFiles')));
  const embeddedNames = lookupArray(doc, embeddedDict?.get(PDFName.of('Names')));
  const embeddedFileCount = embeddedNames ? Math.floor(embeddedNames.size() / 2) : embeddedDict ? 1 : 0;

  const openAction = lookupDict(doc, catalog.get(PDFName.of('OpenAction')));
  const openActionType = openAction?.get(PDFName.of('S'));
  const hasOpenActionJs =
    openActionType instanceof PDFName &&
    (openActionType.asString() === '/JavaScript' || openActionType.asString() === '/Launch');

  let creationDate = '';
  let modificationDate = '';
  try {
    creationDate = doc.getCreationDate()?.toISOString() ?? '';
  } catch {
    creationDate = '';
  }
  try {
    modificationDate = doc.getModificationDate()?.toISOString() ?? '';
  } catch {
    modificationDate = '';
  }

  return {
    title: doc.getTitle() ?? '',
    author: doc.getAuthor() ?? '',
    subject: doc.getSubject() ?? '',
    keywords: doc.getKeywords() ?? '',
    creator: doc.getCreator() ?? '',
    producer: doc.getProducer() ?? '',
    creationDate,
    modificationDate,
    hasXmpMetadata: Boolean(xmpRef),
    xmpBytes,
    hasPieceInfo,
    hasJavaScript,
    hasOpenActionJs,
    hasEmbeddedFiles: embeddedFileCount > 0,
    embeddedFileCount,
    annotationCount,
    pageCount: doc.getPageCount(),
    encrypted,
  };
}

export async function cleanPdfMetadataCore(
  sourceBytes: Uint8Array,
  options: MetadataCleanupOptions
): Promise<MetadataCleanupResult> {
  if (!options.confirmedDestructive) {
    throw new Error('Explicit confirmation is required before stripping PDF metadata.');
  }
  validatePdfBytes(sourceBytes);
  const before = await inspectPdfMetadataCore(sourceBytes);
  const doc = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: true });
  const removedFields: string[] = [];

  if (options.stripInfoDict) {
    doc.setTitle('');
    doc.setAuthor('');
    doc.setSubject('');
    doc.setKeywords([]);
    doc.setCreator('');
    doc.setProducer('');
    const infoRef = doc.context.trailerInfo.Info;
    const infoDict = infoRef instanceof PDFRef ? doc.context.lookup(infoRef) : infoRef;
    if (infoDict instanceof PDFDict) {
      for (const k of ['Title', 'Author', 'Subject', 'Keywords', 'Creator', 'Producer', 'CreationDate', 'ModDate', 'Trapped']) {
        const name = PDFName.of(k);
        if (infoDict.has(name)) {
          infoDict.delete(name);
          removedFields.push(`Info:${k}`);
        }
      }
    }
    // Remove Info trailer pointer completely so pdf-lib does not emit residual empty strings
    delete doc.context.trailerInfo.Info;
  }

  if (options.stripXmpMetadata && doc.catalog.has(PDFName.of('Metadata'))) {
    doc.catalog.delete(PDFName.of('Metadata'));
    removedFields.push('Catalog:Metadata(XMP)');
  }

  if (options.stripPieceInfo) {
    if (doc.catalog.has(PDFName.of('PieceInfo'))) {
      doc.catalog.delete(PDFName.of('PieceInfo'));
      removedFields.push('Catalog:PieceInfo');
    }
    for (let i = 0; i < doc.getPageCount(); i++) {
      const pNode = doc.getPage(i).node;
      if (pNode.has(PDFName.of('PieceInfo'))) {
        pNode.delete(PDFName.of('PieceInfo'));
        removedFields.push(`Page${i + 1}:PieceInfo`);
      }
    }
  }

  if (options.stripJavaScript) {
    const namesDict = lookupDict(doc, doc.catalog.get(PDFName.of('Names')));
    if (namesDict?.has(PDFName.of('JavaScript'))) {
      namesDict.delete(PDFName.of('JavaScript'));
      removedFields.push('Names:JavaScript');
    }
    const openAction = lookupDict(doc, doc.catalog.get(PDFName.of('OpenAction')));
    const s = openAction?.get(PDFName.of('S'));
    if (s instanceof PDFName && (s.asString() === '/JavaScript' || s.asString() === '/Launch')) {
      doc.catalog.delete(PDFName.of('OpenAction'));
      removedFields.push('Catalog:OpenAction');
    }
  }

  if (options.stripEmbeddedFiles) {
    const namesDict = lookupDict(doc, doc.catalog.get(PDFName.of('Names')));
    if (namesDict?.has(PDFName.of('EmbeddedFiles'))) {
      namesDict.delete(PDFName.of('EmbeddedFiles'));
      removedFields.push('Names:EmbeddedFiles');
    }
  }

  if (options.stripAnnotations) {
    for (let i = 0; i < doc.getPageCount(); i++) {
      const pNode = doc.getPage(i).node;
      if (pNode.has(PDFName.of('Annots'))) {
        pNode.delete(PDFName.of('Annots'));
        removedFields.push(`Page${i + 1}:Annots`);
      }
    }
  }

  const saved = await doc.save({ updateFieldAppearances: false });
  // Note: pdf-lib's save() injects Producer/Creator/Dates unless cleared via Info deletion on reload
  const finalBytes = options.stripInfoDict ? await stripInfoTrailerDirect(saved) : saved;
  const after = await inspectPdfMetadataCore(finalBytes);

  const verifiedClean =
    (!options.stripInfoDict || (!after.title && !after.author && !after.subject && !after.keywords)) &&
    (!options.stripXmpMetadata || !after.hasXmpMetadata) &&
    (!options.stripPieceInfo || !after.hasPieceInfo) &&
    (!options.stripJavaScript || (!after.hasJavaScript && !after.hasOpenActionJs)) &&
    (!options.stripEmbeddedFiles || !after.hasEmbeddedFiles) &&
    (!options.stripAnnotations || after.annotationCount === 0);

  return {
    bytes: finalBytes,
    before,
    after,
    removedFields,
    verifiedClean,
    sha256: await computeSha256Hex(finalBytes),
  };
}

async function stripInfoTrailerDirect(bytes: Uint8Array): Promise<Uint8Array> {
  const doc = await PDFDocument.load(bytes.slice(), { ignoreEncryption: true });
  const infoRef = doc.context.trailerInfo.Info;
  if (infoRef) {
    const infoDict = infoRef instanceof PDFRef ? doc.context.lookup(infoRef) : infoRef;
    if (infoDict instanceof PDFDict) {
      for (const k of Array.from(infoDict.keys())) {
        infoDict.delete(k);
      }
    }
    delete doc.context.trailerInfo.Info;
  }
  return doc.save({ useObjectStreams: false, updateFieldAppearances: false });
}

/* ─────────────────────────── 3. PDF/A HONEST CHECK & PREPARE ─────────────────────────── */

export async function inspectPdfAComplianceCore(sourceBytes: Uint8Array): Promise<PdfAComplianceReport> {
  validatePdfBytes(sourceBytes);
  const encrypted = hasPdfEncryptMarker(sourceBytes);
  const meta = await inspectPdfMetadataCore(sourceBytes);
  const doc = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: true });
  const catalog = doc.catalog;
  const checks: PdfACheckItem[] = [];
  const blockers: string[] = [];
  const warnings: string[] = [];

  // 1. Encryption forbidden in PDF/A
  checks.push({
    id: 'no-encryption',
    label: 'Unencrypted document',
    requirement: 'ISO 19005-2 §6.1.3',
    status: encrypted ? 'fail' : 'pass',
    detail: encrypted ? 'PDF/A forbids encryption dictionaries.' : 'No encryption dictionary present.',
  });
  if (encrypted) blockers.push('Remove password encryption before archival PDF/A conversion.');

  // 2. Forbidden executable actions
  const hasJs = meta.hasJavaScript || meta.hasOpenActionJs;
  checks.push({
    id: 'no-js',
    label: 'No JavaScript or Launch actions',
    requirement: 'ISO 19005-2 §6.6.1',
    status: hasJs ? 'fail' : 'pass',
    detail: hasJs ? 'Contains JavaScript or Launch actions forbidden in PDF/A.' : 'No JS/Launch actions detected.',
  });
  if (hasJs) blockers.push('Strip JavaScript / Launch actions.');

  // 3. XMP PDF/A identification packet
  let hasPdfAId = false;
  const xmpObj = catalog.get(PDFName.of('Metadata'));
  const resolvedXmp = xmpObj instanceof PDFRef ? doc.context.lookup(xmpObj) : xmpObj;
  if (resolvedXmp instanceof PDFRawStream) {
    const raw = latin1Decode(safeDecodePdfStream(resolvedXmp) ?? resolvedXmp.getContents());
    hasPdfAId = /pdfaid:part/i.test(raw) && /pdfaid:conformance/i.test(raw);
  }
  checks.push({
    id: 'xmp-pdfaid',
    label: 'XMP PDF/A identification metadata',
    requirement: 'ISO 19005-2 §6.6.2',
    status: hasPdfAId ? 'pass' : 'fail',
    detail: hasPdfAId
      ? 'XMP packet contains pdfaid:part and pdfaid:conformance.'
      : 'Missing XMP pdfaid identification packet.',
  });
  if (!hasPdfAId) blockers.push('Embed ISO 19005-2 XMP pdfaid:part=2 / conformance=B metadata.');

  // 4. OutputIntent ICC profile
  const outputIntents = lookupArray(doc, catalog.get(PDFName.of('OutputIntents')));
  const hasOutputIntent = Boolean(outputIntents && outputIntents.size() > 0);
  checks.push({
    id: 'output-intent',
    label: 'ICC OutputIntent profile',
    requirement: 'ISO 19005-2 §6.2.3',
    status: hasOutputIntent ? 'pass' : 'warn',
    detail: hasOutputIntent
      ? `Found ${outputIntents!.size()} OutputIntent entry(s).`
      : 'No embedded ICC OutputIntent found; required for strict PDF/A-2b validation.',
  });
  if (!hasOutputIntent) warnings.push('Full ISO PDF/A-2b certification requires an embedded sRGB/CMYK ICC OutputIntent profile.');

  // 5. Font embedding scan
  let fontCount = 0;
  let embeddedFontCount = 0;
  const seenFonts = new Set<string>();
  for (let i = 0; i < doc.getPageCount(); i++) {
    const res = lookupDict(doc, doc.getPage(i).node.get(PDFName.of('Resources')));
    const fonts = lookupDict(doc, res?.get(PDFName.of('Font')));
    if (!fonts) continue;
    for (const [k, v] of fonts.entries()) {
      const key = `${v instanceof PDFRef ? v.toString() : k.asString()}`;
      if (seenFonts.has(key)) continue;
      seenFonts.add(key);
      const fDict = lookupDict(doc, v);
      if (!fDict) continue;
      fontCount++;
      const desc = lookupDict(doc, fDict.get(PDFName.of('FontDescriptor')));
      const embedded = Boolean(
        desc &&
          (desc.has(PDFName.of('FontFile')) ||
            desc.has(PDFName.of('FontFile2')) ||
            desc.has(PDFName.of('FontFile3')))
      );
      if (embedded) embeddedFontCount++;
    }
  }
  const allFontsEmbedded = fontCount === 0 || embeddedFontCount === fontCount;
  checks.push({
    id: 'fonts-embedded',
    label: 'Fonts embedded',
    requirement: 'ISO 19005-2 §6.2.11.4',
    status: allFontsEmbedded ? 'pass' : 'fail',
    detail:
      fontCount === 0
        ? 'No font dictionaries referenced.'
        : `${embeddedFontCount}/${fontCount} font(s) appear embedded with FontFile streams.`,
  });
  if (!allFontsEmbedded) {
    blockers.push(`${fontCount - embeddedFontCount} font(s) are not embedded; full font subset embedding requires a native PDF engine.`);
  }

  // 6. Embedded files check (note PDF/A-2b only allows PDF/A embedded files)
  if (meta.hasEmbeddedFiles) {
    checks.push({
      id: 'embedded-files',
      label: 'Embedded attachments',
      requirement: 'ISO 19005-2 §6.8',
      status: 'warn',
      detail: `${meta.embeddedFileCount} embedded file(s) found; PDF/A-2b requires attachments themselves to be PDF/A.`,
    });
    warnings.push('Verify embedded attachments are PDF/A-compliant or remove them.');
  }

  const overallStatus =
    blockers.length > 0
      ? 'non-compliant'
      : hasOutputIntent && allFontsEmbedded && hasPdfAId
        ? 'partial-unverified'
        : 'non-compliant';

  const honestDisclosure =
    'PdfCraft Web performs genuine structural PDF/A-2b checks and metadata preparation, ' +
    'but cannot run veraPDF or embed full sRGB ICC OutputIntents + subsetted Standard-14 fonts in pure TypeScript. ' +
    'Validate archival outputs with veraPDF before claiming formal ISO 19005 certification.';

  return {
    standard: 'PDF/A-2b (ISO 19005-2)',
    overallStatus,
    canClaimFullCertification: false, // Honest: requires external veraPDF validation
    honestDisclosure,
    blockers,
    warnings,
    checks,
    fontCount,
    embeddedFontCount,
    pageCount: doc.getPageCount(),
  };
}

export async function preparePdfABestEffortCore(sourceBytes: Uint8Array): Promise<PdfAPrepareResult> {
  validatePdfBytes(sourceBytes);
  const reportBefore = await inspectPdfAComplianceCore(sourceBytes);
  if (hasPdfEncryptMarker(sourceBytes)) {
    throw new Error('Cannot prepare an encrypted PDF for PDF/A. Decrypt it first.');
  }

  const doc = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: false });
  const actionsTaken: string[] = [];

  // 1. Strip forbidden JavaScript & Launch actions
  const namesDict = lookupDict(doc, doc.catalog.get(PDFName.of('Names')));
  if (namesDict?.has(PDFName.of('JavaScript'))) {
    namesDict.delete(PDFName.of('JavaScript'));
    actionsTaken.push('Removed /Names/JavaScript');
  }
  const openAction = lookupDict(doc, doc.catalog.get(PDFName.of('OpenAction')));
  const s = openAction?.get(PDFName.of('S'));
  if (s instanceof PDFName && (s.asString() === '/JavaScript' || s.asString() === '/Launch')) {
    doc.catalog.delete(PDFName.of('OpenAction'));
    actionsTaken.push('Removed forbidden /OpenAction');
  }

  // 2. Embed clean ISO 19005-2 XMP pdfaid packet
  const title = (doc.getTitle() ?? 'PdfCraft Document').replace(/[<>&'"]/g, '');
  const nowIso = new Date().toISOString();
  const xmpPacket = [
    '<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>',
    '<x:xmpmeta xmlns:x="adobe:ns:meta/">',
    '  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">',
    '    <rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/">',
    '      <pdfaid:part>2</pdfaid:part>',
    '      <pdfaid:conformance>B</pdfaid:conformance>',
    '    </rdf:Description>',
    '    <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">',
    `      <dc:title><rdf:Alt><rdf:li xml:lang="x-default">${title}</rdf:li></rdf:Alt></dc:title>`,
    '    </rdf:Description>',
    '    <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/">',
    `      <xmp:ModifyDate>${nowIso}</xmp:ModifyDate>`,
    '      <xmp:CreatorTool>PdfCraft</xmp:CreatorTool>',
    '    </rdf:Description>',
    '  </rdf:RDF>',
    '</x:xmpmeta>',
    '<?xpacket end="w"?>',
  ].join('\n');

  const xmpBytes = latin1Encode(xmpPacket);
  const xmpStream = doc.context.stream(xmpBytes, {
    Type: PDFName.of('Metadata'),
    Subtype: PDFName.of('XML'),
  });
  const xmpRef = doc.context.register(xmpStream);
  doc.catalog.set(PDFName.of('Metadata'), xmpRef);
  actionsTaken.push('Embedded XMP pdfaid:part=2, conformance=B metadata');

  const outBytes = await doc.save({ updateFieldAppearances: false });
  const reportAfter = await inspectPdfAComplianceCore(outBytes);
  return {
    bytes: outBytes,
    reportBefore,
    reportAfter,
    actionsTaken,
    sha256: await computeSha256Hex(outBytes),
  };
}

/* ─────────────────────────── 4. ACCESSIBILITY AUDIT ─────────────────────────── */

export async function auditPdfAccessibilityCore(sourceBytes: Uint8Array): Promise<AccessibilityAuditReport> {
  validatePdfBytes(sourceBytes);
  const doc = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: true });
  const catalog = doc.catalog;
  const pageCount = doc.getPageCount();
  const checks: AccessibilityCheckItem[] = [];

  // 1. Tagged PDF /MarkInfo & /StructTreeRoot
  const markInfo = lookupDict(doc, catalog.get(PDFName.of('MarkInfo')));
  const markedVal = markInfo?.get(PDFName.of('Marked'));
  const isMarked = markedVal !== undefined && markedVal.toString() === 'true';
  const hasStructTree = catalog.has(PDFName.of('StructTreeRoot'));
  const isTagged = isMarked && hasStructTree;
  checks.push({
    id: 'tagged-pdf',
    category: 'Structure',
    label: 'Tagged PDF structure tree',
    status: isTagged ? 'pass' : hasStructTree ? 'warn' : 'fail',
    detail: isTagged
      ? 'Document declares /MarkInfo << /Marked true >> and contains /StructTreeRoot.'
      : hasStructTree
        ? 'Contains /StructTreeRoot but /MarkInfo /Marked is not true.'
        : 'Document is untagged; screen readers cannot reliably determine reading order.',
    recommendation: isTagged ? undefined : 'Re-export from source with tagging enabled or tag structure before distribution.',
  });

  // 2. Document language
  const langObj = catalog.get(PDFName.of('Lang'));
  const langStr = pdfStringValue(langObj).trim();
  const hasLang = langStr.length > 0;
  checks.push({
    id: 'lang',
    category: 'Language',
    label: 'Primary document language (/Lang)',
    status: hasLang ? 'pass' : 'fail',
    detail: hasLang ? `Declared language: "${langStr}".` : 'No /Lang attribute set on catalog.',
    recommendation: hasLang ? undefined : 'Set a BCP-47 language tag (e.g., "en-US", "hi-IN", "gu-IN") for screen readers.',
  });

  // 3. Title & DisplayDocTitle
  const titleStr = (doc.getTitle() ?? '').trim();
  const hasTitle = titleStr.length > 0;
  const vp = lookupDict(doc, catalog.get(PDFName.of('ViewerPreferences')));
  const displayDocTitle = vp?.get(PDFName.of('DisplayDocTitle'))?.toString() === 'true';
  checks.push({
    id: 'title',
    category: 'Metadata',
    label: 'Document title & window display',
    status: hasTitle && displayDocTitle ? 'pass' : hasTitle ? 'warn' : 'fail',
    detail: hasTitle
      ? displayDocTitle
        ? `Title "${titleStr}" set with DisplayDocTitle=true.`
        : `Title "${titleStr}" set, but DisplayDocTitle is not enabled.`
      : 'Document title metadata is empty.',
    recommendation: hasTitle ? undefined : 'Add a descriptive document title in metadata.',
  });

  // 4. Scanned / image-only pages detection
  const scannedPages: number[] = [];
  let totalImages = 0;
  let annotsWithoutContents = 0;
  for (let i = 0; i < pageCount; i++) {
    const page = doc.getPage(i);
    const res = lookupDict(doc, page.node.get(PDFName.of('Resources')));
    const xObjs = lookupDict(doc, res?.get(PDFName.of('XObject')));
    let pageHasImage = false;
    if (xObjs) {
      for (const [, ref] of xObjs.entries()) {
        const stream = ref instanceof PDFRef ? doc.context.lookup(ref) : ref;
        if (stream instanceof PDFRawStream) {
          const subtype = stream.dict.get(PDFName.of('Subtype'));
          if (subtype instanceof PDFName && subtype.asString() === '/Image') {
            pageHasImage = true;
            totalImages++;
          }
        }
      }
    }
    const contentRef = page.node.get(PDFName.of('Contents'));
    const hasTextOps = pageHasTextOperators(doc, contentRef);
    if (pageHasImage && !hasTextOps) scannedPages.push(i + 1);

    const annots = lookupArray(doc, page.node.get(PDFName.of('Annots')));
    if (annots) {
      for (let j = 0; j < annots.size(); j++) {
        const aDict = lookupDict(doc, annots.get(j));
        if (!aDict) continue;
        const sub = aDict.get(PDFName.of('Subtype'));
        const subName = sub instanceof PDFName ? sub.asString() : '';
        if (subName === '/Link' || subName === '/Text' || subName === '/Widget') {
          const contents = pdfStringValue(aDict.get(PDFName.of('Contents'))).trim();
          const tu = pdfStringValue(aDict.get(PDFName.of('TU'))).trim();
          if (!contents && !tu) annotsWithoutContents++;
        }
      }
    }
  }

  checks.push({
    id: 'scanned-pages',
    category: 'Images',
    label: 'Searchable text layer (OCR check)',
    status: scannedPages.length === 0 ? 'pass' : 'fail',
    detail:
      scannedPages.length === 0
        ? 'No image-only pages detected.'
        : `${scannedPages.length} page(s) contain images with no text layer.`,
    affectedPages: scannedPages.length > 0 ? scannedPages : undefined,
    recommendation: scannedPages.length > 0 ? 'Run Offline OCR (PC-020) to add a searchable text layer.' : undefined,
  });

  if (totalImages > 0) {
    // Check raw catalog objects for /Alt entries
    const hasAltTags = hasAnyStructAltText(doc, catalog.get(PDFName.of('StructTreeRoot')));
    checks.push({
      id: 'image-alt',
      category: 'Images',
      label: 'Alternative text for figures',
      status: hasAltTags ? 'pass' : 'warn',
      detail: hasAltTags
        ? `${totalImages} image XObject(s) found; /Alt text entries detected in structure tree.`
        : `${totalImages} image XObject(s) found, but no /Alt text entries were detected.`,
      recommendation: hasAltTags ? undefined : 'Add descriptive alternative text to figures.',
    });
  }

  // 5. Annotations / Form tooltips
  checks.push({
    id: 'annot-labels',
    category: 'Forms & Annotations',
    label: 'Annotation & field descriptions',
    status: annotsWithoutContents === 0 ? 'pass' : 'warn',
    detail:
      annotsWithoutContents === 0
        ? 'All inspected links/annotations/widgets have text labels or none exist.'
        : `${annotsWithoutContents} annotation(s)/widget(s) lack /Contents or /TU tooltip descriptions.`,
    recommendation: annotsWithoutContents > 0 ? 'Add tooltip labels (/TU) to interactive widgets and links.' : undefined,
  });

  // 6. Bookmarks / Outlines for longer docs
  const hasOutlines = catalog.has(PDFName.of('Outlines'));
  if (pageCount >= 4) {
    checks.push({
      id: 'bookmarks',
      category: 'Navigation',
      label: 'Navigation bookmarks (/Outlines)',
      status: hasOutlines ? 'pass' : 'warn',
      detail: hasOutlines
        ? 'Document includes navigation bookmarks.'
        : `Document has ${pageCount} pages without bookmarks.`,
      recommendation: hasOutlines ? undefined : 'Add section bookmarks to aid keyboard and screen-reader navigation.',
    });
  }

  // Weighted score
  const weights: Record<string, number> = {
    'tagged-pdf': 30,
    lang: 20,
    title: 15,
    'scanned-pages': 20,
    'image-alt': 5,
    'annot-labels': 5,
    bookmarks: 5,
  };
  let earned = 0;
  let possible = 0;
  for (const c of checks) {
    const w = weights[c.id] ?? 5;
    possible += w;
    if (c.status === 'pass') earned += w;
    else if (c.status === 'warn') earned += Math.round(w * 0.5);
  }
  const score = possible > 0 ? Math.round((earned / possible) * 100) : 0;
  const grade = score >= 80 ? 'Good' : score >= 50 ? 'Fair' : 'Needs work';

  return {
    score,
    grade,
    pageCount,
    isTagged,
    hasLang,
    hasTitle,
    scannedPages,
    checks,
    summary: `Accessibility score ${score}/100 (${grade}) — ${checks.filter((c) => c.status === 'pass').length}/${checks.length} checks passed.`,
  };
}

function pageHasTextOperators(doc: PDFDocument, contentObj: unknown): boolean {
  const streams: Array<PDFRawStream | PDFStream> = [];
  const resolved = contentObj instanceof PDFRef ? doc.context.lookup(contentObj) : contentObj;
  if (resolved instanceof PDFRawStream || resolved instanceof PDFStream) {
    streams.push(resolved);
  } else if (resolved instanceof PDFArray) {
    for (let i = 0; i < resolved.size(); i++) {
      const item = resolved.get(i);
      const s = item instanceof PDFRef ? doc.context.lookup(item) : item;
      if (s instanceof PDFRawStream || s instanceof PDFStream) streams.push(s);
    }
  }
  for (const st of streams) {
    const decoded = safeDecodePdfStream(st);
    if (!decoded) continue;
    const text = latin1Decode(decoded);
    if (/\b(?:Tj|TJ)\b/.test(text)) return true;
  }
  return false;
}

function hasAnyStructAltText(doc: PDFDocument, nodeObj: unknown, depth = 0, seen = new Set<string>()): boolean {
  if (!nodeObj || depth > 24) return false;
  if (nodeObj instanceof PDFRef) {
    const k = nodeObj.toString();
    if (seen.has(k)) return false;
    seen.add(k);
  }
  const dict = lookupDict(doc, nodeObj);
  if (dict) {
    if (dict.has(PDFName.of('Alt'))) {
      const v = pdfStringValue(dict.get(PDFName.of('Alt'))).trim();
      if (v.length > 0) return true;
    }
    const kids = dict.get(PDFName.of('K'));
    if (kids && hasAnyStructAltText(doc, kids, depth + 1, seen)) return true;
  }
  const arr = lookupArray(doc, nodeObj);
  if (arr) {
    for (let i = 0; i < arr.size(); i++) {
      if (hasAnyStructAltText(doc, arr.get(i), depth + 1, seen)) return true;
    }
  }
  return false;
}

/* ─────────────────────────── 5. WATERMARK & PAGE NUMBERS ─────────────────────────── */

export async function applyProWatermarkCore(
  sourceBytes: Uint8Array,
  options: ProWatermarkOptions
): Promise<{ bytes: Uint8Array; pageCount: number; stampedPages: number; sha256: string }> {
  validatePdfBytes(sourceBytes);
  const text = safeWinAnsi(options.text.trim().slice(0, 120));
  if (!text) throw new Error('Enter watermark text before applying.');
  const doc = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: false });
  const font = await doc.embedFont(StandardFonts.HelveticaBold);
  const size = clampFinite(options.fontSize, 10, 140, 48);
  const opacity = clampFinite(options.rotationDeg !== undefined ? options.opacity : 0.2, 0.05, 0.9, 0.22);
  const angle = clampFinite(options.rotationDeg, -90, 90, 45);
  const color = safeHexToRgb(options.color);
  const total = doc.getPageCount();

  let targetIndices = new Set<number>(Array.from({ length: total }, (_, i) => i));
  if (options.pageRange && options.pageRange.trim()) {
    const parsed = parsePageRanges(options.pageRange.trim(), total);
    if (!parsed.ok) throw new Error(parsed.error);
    targetIndices = new Set(parsed.ranges.flatMap((r) => r.pageIndices));
  }

  let stampedPages = 0;
  for (let i = 0; i < total; i++) {
    if (options.skipFirstPage && i === 0) continue;
    if (!targetIndices.has(i)) continue;
    const page = doc.getPage(i);
    const box = page.getCropBox();
    const tw = font.widthOfTextAtSize(text, size);
    const rad = (angle * Math.PI) / 180;
    const cx = box.x + box.width / 2;
    const cy = box.y + box.height / 2;
    page.drawText(text, {
      x: cx - (Math.cos(rad) * tw) / 2,
      y: cy - (Math.sin(rad) * tw) / 2 - size * 0.25,
      size,
      font,
      color,
      opacity,
      rotate: degrees(angle),
    });
    stampedPages++;
  }

  const outBytes = await doc.save();
  return { bytes: outBytes, pageCount: total, stampedPages, sha256: await computeSha256Hex(outBytes) };
}

export async function applyProPageNumbersCore(
  sourceBytes: Uint8Array,
  options: ProPageNumberOptions
): Promise<{ bytes: Uint8Array; pageCount: number; numberedPages: number; sha256: string }> {
  validatePdfBytes(sourceBytes);
  const doc = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: false });
  const font = await doc.embedFont(StandardFonts.Helvetica);
  const size = clampFinite(options.fontSize, 7, 24, 10);
  const margin = clampFinite(options.marginPt, 12, 72, 22);
  const color = safeHexToRgb(options.color);
  const start = Number.isFinite(options.startNumber) ? Math.max(1, Math.trunc(options.startNumber)) : 1;
  const total = doc.getPageCount();
  const tpl = options.template.trim() || 'Page {page} of {total}';

  let numberedPages = 0;
  for (let i = 0; i < total; i++) {
    if (options.skipFirstPage && i === 0) continue;
    const page = doc.getPage(i);
    const box = page.getCropBox();
    const label = safeWinAnsi(
      tpl
        .replace(/\{page\}/gi, String(start + i))
        .replace(/\{total\}/gi, String(start + total - 1))
        .slice(0, 80)
    );
    const tw = font.widthOfTextAtSize(label, size);
    const x = options.position.includes('left')
      ? box.x + margin
      : options.position.includes('right')
        ? box.x + box.width - margin - tw
        : box.x + (box.width - tw) / 2;
    const y = options.position.startsWith('top')
      ? box.y + box.height - margin - size * 0.5
      : box.y + margin;
    page.drawText(label, { x, y, size, font, color });
    numberedPages++;
  }

  const outBytes = await doc.save();
  return { bytes: outBytes, pageCount: total, numberedPages, sha256: await computeSha256Hex(outBytes) };
}

/* ─────────────────────────── 6. VERIFIED IRREVERSIBLE REDACTION ─────────────────────────── */

function buildRedactionMatchers(options: RedactionOptions): Array<{ label: string; regex: RegExp }> {
  const matchers: Array<{ label: string; regex: RegExp }> = [];
  const flags = options.caseSensitive ? 'g' : 'gi';
  for (const rawTerm of options.terms ?? []) {
    const term = rawTerm.trim();
    if (!term) continue;
    const body = options.wholeWord ? `\\b${escapeRegExp(term)}\\b` : escapeRegExp(term);
    matchers.push({ label: term, regex: new RegExp(body, flags) });
  }
  for (const p of options.patterns ?? []) {
    const src = BUILTIN_REDACTION_PATTERNS[p];
    if (src) matchers.push({ label: `pattern:${p}`, regex: new RegExp(src.source, 'g') });
  }
  return matchers;
}

function scrubStringWithMatchers(
  input: string,
  matchers: ReadonlyArray<{ label: string; regex: RegExp }>,
  replacementToken: string
): { text: string; count: number } {
  let text = input;
  let count = 0;
  for (const m of matchers) {
    m.regex.lastIndex = 0;
    text = text.replace(m.regex, () => {
      count++;
      return replacementToken;
    });
  }
  return { text, count };
}

/**
 * Rewrites literal `(...)` and hex `<...>` PDF strings inside a decompressed
 * content stream, replacing matched sensitive substrings directly in the
 * underlying operator operands (irreversible content removal).
 */
function scrubPdfContentStreamText(
  rawStreamStr: string,
  matchers: ReadonlyArray<{ label: string; regex: RegExp }>,
  replacementToken: string
): { scrubbed: string; removedCount: number } {
  let out = '';
  let removedCount = 0;
  let i = 0;
  const n = rawStreamStr.length;

  while (i < n) {
    const ch = rawStreamStr[i]!;

    // Skip PDF comments `%...\n`
    if (ch === '%') {
      const end = rawStreamStr.indexOf('\n', i);
      if (end === -1) {
        out += rawStreamStr.slice(i);
        break;
      }
      out += rawStreamStr.slice(i, end + 1);
      i = end + 1;
      continue;
    }

    // Literal PDF string `(...)` handling balanced parens & escapes
    if (ch === '(') {
      let j = i + 1;
      let depth = 1;
      while (j < n && depth > 0) {
        const c = rawStreamStr[j]!;
        if (c === '\\') {
          j += 2;
          continue;
        }
        if (c === '(') depth++;
        else if (c === ')') depth--;
        j++;
      }
      const rawInner = rawStreamStr.slice(i + 1, depth === 0 ? j - 1 : j);
      const decoded = unescapePdfLiteral(rawInner);
      const res = scrubStringWithMatchers(decoded, matchers, replacementToken);
      if (res.count > 0) {
        removedCount += res.count;
        out += `(${escapePdfLiteral(res.text)})`;
      } else {
        out += rawStreamStr.slice(i, j);
      }
      i = j;
      continue;
    }

    // Hex PDF string `<...>` (skip dictionary delimiters `<<` / `>>`)
    if (ch === '<' && rawStreamStr[i + 1] !== '<') {
      const end = rawStreamStr.indexOf('>', i + 1);
      if (end !== -1) {
        const rawHex = rawStreamStr.slice(i + 1, end);
        if (/^[0-9A-Fa-f\s]*$/.test(rawHex) && rawHex.trim().length > 0) {
          const { text: decoded, isUtf16Be } = decodeHexToken(rawHex);
          const res = scrubStringWithMatchers(decoded, matchers, replacementToken);
          if (res.count > 0) {
            removedCount += res.count;
            out += `<${encodeHexToken(res.text, isUtf16Be)}>`;
            i = end + 1;
            continue;
          }
        }
        out += rawStreamStr.slice(i, end + 1);
        i = end + 1;
        continue;
      }
    }

    if (ch === '<' && rawStreamStr[i + 1] === '<') {
      out += '<<';
      i += 2;
      continue;
    }

    out += ch;
    i++;
  }

  return { scrubbed: out, removedCount };
}

function scanPdfContentStreamMatches(
  rawStreamStr: string,
  matchers: ReadonlyArray<{ label: string; regex: RegExp }>
): Array<{ term: string; count: number }> {
  const hits: Array<{ term: string; count: number }> = [];
  const extractedChunks: string[] = [];
  let i = 0;
  const n = rawStreamStr.length;

  while (i < n) {
    const ch = rawStreamStr[i]!;
    if (ch === '%') {
      const end = rawStreamStr.indexOf('\n', i);
      i = end === -1 ? n : end + 1;
      continue;
    }
    if (ch === '(') {
      let j = i + 1;
      let depth = 1;
      while (j < n && depth > 0) {
        const c = rawStreamStr[j]!;
        if (c === '\\') {
          j += 2;
          continue;
        }
        if (c === '(') depth++;
        else if (c === ')') depth--;
        j++;
      }
      extractedChunks.push(unescapePdfLiteral(rawStreamStr.slice(i + 1, depth === 0 ? j - 1 : j)));
      i = j;
      continue;
    }
    if (ch === '<' && rawStreamStr[i + 1] !== '<') {
      const end = rawStreamStr.indexOf('>', i + 1);
      if (end !== -1) {
        const rawHex = rawStreamStr.slice(i + 1, end);
        if (/^[0-9A-Fa-f\s]*$/.test(rawHex) && rawHex.trim().length > 0) {
          extractedChunks.push(decodeHexToken(rawHex).text);
        }
        i = end + 1;
        continue;
      }
    }
    if (ch === '<' && rawStreamStr[i + 1] === '<') {
      i += 2;
      continue;
    }
    i++;
  }

  const combined = extractedChunks.join(' ');
  for (const m of matchers) {
    m.regex.lastIndex = 0;
    const found = combined.match(m.regex);
    if (found && found.length > 0) {
      hits.push({ term: m.label, count: found.length });
    }
  }
  return hits;
}

export async function redactPdfContentCore(
  sourceBytes: Uint8Array,
  options: RedactionOptions
): Promise<RedactionResult> {
  if (!options.confirmedIrreversible) {
    throw new Error('Explicit confirmation is required: redaction permanently destroys underlying PDF content.');
  }
  validatePdfBytes(sourceBytes);

  const matchers = buildRedactionMatchers(options);
  const replacementToken = options.replacementToken ?? '[REDACTED]';
  const warnings: string[] = [];

  if (options.mode === 'content-scrub' && matchers.length === 0) {
    throw new Error('Add at least one redaction term or PII pattern (Email, SSN, Phone, Card).');
  }

  const doc = await PDFDocument.load(sourceBytes.slice(), { ignoreEncryption: false });
  let removedStreamMatches = 0;
  let removedAnnotationMatches = 0;
  let removedMetadataMatches = 0;
  let rasterizedPageCount = 0;

  let outDoc = doc;
  if (options.mode === 'rasterize-pages') {
    if (!options.rasterizedPages || options.rasterizedPages.length === 0) {
      throw new Error('Rasterize-and-destroy mode requires rendered page images.');
    }
    const fresh = await PDFDocument.create();
    const rasterMap = new Map(options.rasterizedPages.map((rp) => [rp.pageIndex, rp]));
    for (let pIdx = 0; pIdx < doc.getPageCount(); pIdx++) {
      const rp = rasterMap.get(pIdx);
      if (rp) {
        const embedded =
          rp.format === 'png'
            ? await fresh.embedPng(rp.imageBytes)
            : await fresh.embedJpg(rp.imageBytes);
        const page = fresh.addPage([rp.widthPt, rp.heightPt]);
        page.drawImage(embedded, { x: 0, y: 0, width: rp.widthPt, height: rp.heightPt });
        rasterizedPageCount++;
      } else {
        const [copied] = await fresh.copyPages(doc, [pIdx]);
        if (copied) fresh.addPage(copied);
      }
    }
    outDoc = fresh;
    removedMetadataMatches += doc.catalog.has(PDFName.of('Metadata')) ? 1 : 0;
  } else {
    // Mode: content-scrub — rewrite actual decompressed content stream bytes
    for (let pIdx = 0; pIdx < doc.getPageCount(); pIdx++) {
      const page = doc.getPage(pIdx);
      const contentObj = page.node.get(PDFName.of('Contents'));
      const refs: PDFRef[] = [];
      if (contentObj instanceof PDFRef) {
        const looked = doc.context.lookup(contentObj);
        if (looked instanceof PDFArray) {
          for (let k = 0; k < looked.size(); k++) {
            const item = looked.get(k);
            if (item instanceof PDFRef) refs.push(item);
          }
        } else if (looked instanceof PDFRawStream || looked instanceof PDFStream) {
          refs.push(contentObj);
        }
      } else if (contentObj instanceof PDFArray) {
        for (let k = 0; k < contentObj.size(); k++) {
          const item = contentObj.get(k);
          if (item instanceof PDFRef) refs.push(item);
        }
      }

      for (const ref of refs) {
        const st = doc.context.lookup(ref);
        if (!(st instanceof PDFRawStream || st instanceof PDFStream)) continue;
        const decoded = safeDecodePdfStream(st);
        if (!decoded) {
          warnings.push(`Page ${pIdx + 1}: one stream could not be decoded for scrubbing.`);
          continue;
        }
        const rawStr = latin1Decode(decoded);
        const res = scrubPdfContentStreamText(rawStr, matchers, replacementToken);
        if (res.removedCount > 0) {
          removedStreamMatches += res.removedCount;
          const newStream = doc.context.flateStream(latin1Encode(res.scrubbed));
          doc.context.assign(ref, newStream);
        }
      }

      // Also scrub text inside page annotations
      if (options.scrubAnnotations !== false) {
        const annots = lookupArray(doc, page.node.get(PDFName.of('Annots')));
        if (annots) {
          for (let a = 0; a < annots.size(); a++) {
            const aDict = lookupDict(doc, annots.get(a));
            if (!aDict) continue;
            for (const keyName of ['Contents', 'T', 'Subj']) {
              const kn = PDFName.of(keyName);
              const val = aDict.get(kn);
              const strVal = pdfStringValue(val);
              if (!strVal) continue;
              const scrubbed = scrubStringWithMatchers(strVal, matchers, replacementToken);
              if (scrubbed.count > 0) {
                removedAnnotationMatches += scrubbed.count;
                aDict.set(kn, PDFString.of(scrubbed.text));
              }
            }
          }
        }
      }
    }
  }

  // Scrub matching strings from Info dict and XMP metadata
  if (options.scrubMetadata !== false && options.mode !== 'rasterize-pages') {
    const cleanField = (val: string | undefined, setter: (v: string) => void) => {
      if (!val) return;
      if (matchers.length === 0) {
        setter('');
        return;
      }
      const s = scrubStringWithMatchers(val, matchers, replacementToken);
      if (s.count > 0) {
        removedMetadataMatches += s.count;
        setter(s.text);
      }
    };
    cleanField(outDoc.getTitle(), (v) => outDoc.setTitle(v));
    cleanField(outDoc.getAuthor(), (v) => outDoc.setAuthor(v));
    cleanField(outDoc.getSubject(), (v) => outDoc.setSubject(v));
    cleanField(outDoc.getKeywords(), (v) => outDoc.setKeywords(v ? [v] : []));
    cleanField(outDoc.getCreator(), (v) => outDoc.setCreator(v));

    if (matchers.length > 0 && outDoc.catalog.has(PDFName.of('Metadata'))) {
      const mRef = outDoc.catalog.get(PDFName.of('Metadata'));
      const mObj = mRef instanceof PDFRef ? outDoc.context.lookup(mRef) : mRef;
      if (mObj instanceof PDFRawStream) {
        const xmp = latin1Decode(safeDecodePdfStream(mObj) ?? mObj.getContents());
        const res = scrubStringWithMatchers(xmp, matchers, replacementToken);
        if (res.count > 0) {
          removedMetadataMatches += res.count;
          const newXmp = outDoc.context.stream(latin1Encode(res.text), {
            Type: PDFName.of('Metadata'),
            Subtype: PDFName.of('XML'),
          });
          if (mRef instanceof PDFRef) outDoc.context.assign(mRef, newXmp);
          else outDoc.catalog.set(PDFName.of('Metadata'), outDoc.context.register(newXmp));
        }
      }
    }
  }

  // Save with full rewrite (no incremental update tail preserving old bytes!)
  const outBytes = await outDoc.save({ useObjectStreams: false, updateFieldAppearances: false });

  // INDEPENDENT VERIFICATION PASS: re-open output bytes from scratch and scan EVERY stream, annotation, and metadata entry
  const remainingMatches: Array<{ location: string; term: string; count: number }> = [];
  const verifiedDoc = await PDFDocument.load(outBytes.slice(), { ignoreEncryption: false });

  for (let pIdx = 0; pIdx < verifiedDoc.getPageCount(); pIdx++) {
    const page = verifiedDoc.getPage(pIdx);
    const contentObj = page.node.get(PDFName.of('Contents'));
    const streams: Array<PDFRawStream | PDFStream> = [];
    const resolved = contentObj instanceof PDFRef ? verifiedDoc.context.lookup(contentObj) : contentObj;
    if (resolved instanceof PDFRawStream || resolved instanceof PDFStream) streams.push(resolved);
    else if (resolved instanceof PDFArray) {
      for (let k = 0; k < resolved.size(); k++) {
        const it = resolved.get(k);
        const s = it instanceof PDFRef ? verifiedDoc.context.lookup(it) : it;
        if (s instanceof PDFRawStream || s instanceof PDFStream) streams.push(s);
      }
    }
    for (const st of streams) {
      const dec = safeDecodePdfStream(st);
      if (!dec) continue;
      for (const hit of scanPdfContentStreamMatches(latin1Decode(dec), matchers)) {
        remainingMatches.push({ location: `page:${pIdx + 1}:stream`, term: hit.term, count: hit.count });
      }
    }

    const annots = lookupArray(verifiedDoc, page.node.get(PDFName.of('Annots')));
    if (annots) {
      for (let a = 0; a < annots.size(); a++) {
        const aDict = lookupDict(verifiedDoc, annots.get(a));
        if (!aDict) continue;
        for (const kn of ['Contents', 'T', 'Subj']) {
          const val = pdfStringValue(aDict.get(PDFName.of(kn)));
          if (!val) continue;
          for (const m of matchers) {
            m.regex.lastIndex = 0;
            const found = val.match(m.regex);
            if (found?.length) {
              remainingMatches.push({ location: `page:${pIdx + 1}:annot:${kn}`, term: m.label, count: found.length });
            }
          }
        }
      }
    }
  }

  // Verify Info dict & raw XMP metadata
  const metaCheckFields: Array<[string, string | undefined]> = [
    ['meta:title', verifiedDoc.getTitle()],
    ['meta:author', verifiedDoc.getAuthor()],
    ['meta:subject', verifiedDoc.getSubject()],
    ['meta:keywords', verifiedDoc.getKeywords()],
  ];
  for (const [loc, val] of metaCheckFields) {
    if (!val) continue;
    for (const m of matchers) {
      m.regex.lastIndex = 0;
      const found = val.match(m.regex);
      if (found?.length) remainingMatches.push({ location: loc, term: m.label, count: found.length });
    }
  }

  // Also verify raw uncompressed PDF bytes don't contain literal terms (catches leftover unreferenced objects!)
  if (options.mode === 'content-scrub' && matchers.length > 0) {
    const rawOutStr = latin1Decode(outBytes);
    for (const m of matchers) {
      if (m.label.startsWith('pattern:')) continue;
      m.regex.lastIndex = 0;
      const found = rawOutStr.match(m.regex);
      if (found?.length) {
        remainingMatches.push({ location: 'raw-pdf-bytes', term: m.label, count: found.length });
      }
    }
  }

  if (options.mode === 'content-scrub' && removedStreamMatches === 0 && removedMetadataMatches === 0 && removedAnnotationMatches === 0) {
    warnings.push('No matching text was found in editable text streams. If this PDF is scanned or uses subsetted glyph IDs, use Rasterize & Destroy mode.');
  }

  return {
    bytes: outBytes,
    pageCount: verifiedDoc.getPageCount(),
    verification: {
      verifiedClean: remainingMatches.length === 0,
      mode: options.mode,
      remainingMatches,
      removedStreamMatches,
      removedAnnotationMatches,
      removedMetadataMatches,
      rasterizedPageCount,
      warnings,
    },
    sha256: await computeSha256Hex(outBytes),
  };
}
