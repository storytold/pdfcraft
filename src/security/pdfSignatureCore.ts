/**
 * Real CMS/PKCS#7 SignedData builder & parser (`adbe.pkcs7.detached` and
 * `ETSI.CAdES.detached` / PAdES-B-B with `signingCertificateV2`),
 * PDF incremental `/ByteRange` signer, and cryptographic signature verifier.
 *
 * IMPORTANT INTEROPERABILITY NOTE:
 * Cross-vendor interoperability testing (Acrobat Reader, Foxit, Preview, Poppler `pdfsig`,
 * EU DSS validator) has not been executed in this container. Do not claim certified
 * PKCS#7/PAdES standards compliance until external interoperability testing passes.
 */

import {
  ASN1_TAG,
  type DerNode,
  bytesToHex,
  concatBytes,
  decodeDerTime,
  decodeOid,
  derContext,
  derInteger,
  derNull,
  derOctetString,
  derOid,
  derSequence,
  derSet,
  derSmallInt,
  derTime,
  hexToBytes,
  parseDer,
} from './asn1Der.ts';
import {
  type ChainValidationResult,
  type DigitalIdRecord,
  OIDS,
  type ParsedX509Certificate,
  base64ToBytes,
  parseX509Certificate,
  sha256,
  signDigestInput,
  validateCertificateChain,
  verifyWithCertSpki,
} from './digitalIdStore.ts';

export type SignatureProfile = 'pkcs7-detached' | 'pades-b-b';

export interface SignPdfOptions {
  profile: SignatureProfile;
  digitalId: DigitalIdRecord;
  reason?: string;
  location?: string;
  contactInfo?: string;
  signerName?: string;
  signingTime?: Date;
}

export interface ParsedCmsSignedData {
  signerCertDer: Uint8Array;
  allCertDers: Uint8Array[];
  digestAlgorithmOid: string;
  signatureAlgorithmOid: string;
  signatureBytes: Uint8Array;
  messageDigest: Uint8Array;
  signedAttrsDerSet: Uint8Array; // tag 0x31 for signature verification
  signingTime?: Date;
  hasSigningCertV2: boolean;
  signingCertV2Hash?: Uint8Array;
}

export interface PdfSignatureVerification {
  index: number;
  subFilter: string;
  signerName?: string;
  reason?: string;
  location?: string;
  signingTime?: string;
  byteRange: [number, number, number, number];
  coversFullDocument: boolean;
  digestValid: boolean;
  signatureValid: boolean;
  hasSigningCertV2: boolean;
  certificate?: {
    subject: string;
    issuer: string;
    serialHex: string;
    fingerprintSha256Hex: string;
    notBefore: string;
    notAfter: string;
    isCa: boolean;
  };
  chain?: ChainValidationResult;
  status: 'valid_trusted' | 'valid_untrusted' | 'invalid' | 'parse_error';
  messages: string[];
}

export interface SignPdfResult {
  signedBytes: Uint8Array;
  byteRange: [number, number, number, number];
  subFilter: 'adbe.pkcs7.detached' | 'ETSI.CAdES.detached';
  cmsDer: Uint8Array;
  preservedOriginalPrefix: boolean;
}

export const SIGNATURE_RESERVE_BYTES = 8192; // 16384 hex chars reserved for CMS DER

export const INTEROPERABILITY_DISCLOSURE =
  'PDF signatures use real Web Crypto SHA-256 + RSA/ECDSA inside ASN.1 DER CMS SignedData and incremental ByteRange updates. External cross-vendor interoperability testing (e.g., Acrobat, Foxit, Poppler pdfsig, EU DSS) has not yet been performed in this build, so certified PKCS#7/PAdES compliance is not claimed.';

function extractCertSerialAndIssuer(certDer: Uint8Array): { issuerDer: Uint8Array; serialDer: Uint8Array } {
  const root = parseDer(certDer);
  const tbs = root.children[0];
  let idx = 0;
  if (tbs.children[idx]?.tag === 0xa0) idx++;
  const serialNode = tbs.children[idx++];
  idx++; // sigAlg
  const issuerNode = tbs.children[idx++];
  return { issuerDer: issuerNode.bytes, serialDer: serialNode.bytes };
}

/**
 * Builds a canonical DER CMS/PKCS#7 SignedData structure over `contentBytes`.
 * When `profile === 'pades-b-b'`, embeds RFC 5035 `id-aa-signingCertificateV2`.
 */
export async function buildCmsSignedData(
  contentBytes: Uint8Array,
  digitalId: DigitalIdRecord,
  profile: SignatureProfile,
  signingTime: Date = new Date()
): Promise<Uint8Array> {
  if (!digitalId.privateKey) {
    throw new Error('Selected Digital ID has no active private key for signing.');
  }
  const certDer = base64ToBytes(digitalId.certDerBase64);
  const chainDers = (digitalId.chainDerBase64 ?? []).map((b) => base64ToBytes(b));
  const { issuerDer, serialDer } = extractCertSerialAndIssuer(certDer);

  const digest = await sha256(contentBytes);
  const certHash = await sha256(certDer);

  const signedAttrItems: Uint8Array[] = [
    derSequence(derOid(OIDS.contentType), derSet(derOid(OIDS.data))),
    derSequence(derOid(OIDS.signingTime), derSet(derTime(signingTime))),
    derSequence(derOid(OIDS.messageDigest), derSet(derOctetString(digest))),
  ];

  if (profile === 'pades-b-b') {
    // ESSCertIDv2 ::= SEQUENCE { hashAlgorithm AlgorithmIdentifier DEFAULT sha256, certHash Hash, issuerSerial IssuerSerial OPTIONAL }
    const essCertIdV2 = derSequence(derOctetString(certHash));
    const signingCertV2 = derSequence(derSequence(essCertIdV2));
    signedAttrItems.push(derSequence(derOid(OIDS.signingCertificateV2), derSet(signingCertV2)));
  }

  // RFC 5652 §5.4: For signature calculation, signedAttrs MUST be tagged as SET OF (0x31).
  const signedAttrsAsSet = derSet(...signedAttrItems);
  // Inside SignerInfo, signedAttrs uses IMPLICIT [0] constructed tag (0xA0) over the same sorted contents.
  const signedAttrsContent = parseDer(signedAttrsAsSet).content;
  const signedAttrsImplicit = derContext(0, signedAttrsContent, true);

  const { signatureBytes, signatureAlgOid } = await signDigestInput(
    digitalId.privateKey,
    signedAttrsAsSet,
    digitalId.algorithm
  );

  const digestAlgDer = derSequence(derOid(OIDS.sha256), derNull());
  const sigAlgDer =
    signatureAlgOid === OIDS.ecdsaWithSHA256
      ? derSequence(derOid(OIDS.ecdsaWithSHA256))
      : derSequence(derOid(OIDS.sha256WithRSAEncryption), derNull());

  const signerInfo = derSequence(
    derSmallInt(1), // CMSVersion v1
    derSequence(issuerDer, serialDer), // IssuerAndSerialNumber
    digestAlgDer,
    signedAttrsImplicit,
    sigAlgDer,
    derOctetString(signatureBytes)
  );

  const certsImplicit = derContext(0, concatBytes(certDer, ...chainDers), true);

  const signedData = derSequence(
    derSmallInt(1), // version
    derSet(digestAlgDer), // digestAlgorithms
    derSequence(derOid(OIDS.data)), // detached encapContentInfo
    certsImplicit,
    derSet(signerInfo)
  );

  return derSequence(derOid(OIDS.signedData), derContext(0, signedData, true));
}

/**
 * Parses a CMS/PKCS#7 SignedData DER blob with strict bounds checking.
 */
export function parseCmsSignedData(cmsDer: Uint8Array): ParsedCmsSignedData {
  // Trim trailing zero padding commonly present inside PDF /Contents hex placeholders
  let end = cmsDer.byteLength;
  const outer = parseDer(cmsDer, 0, 0);
  if (outer.contentEnd < end) end = outer.contentEnd;
  const contentInfo = outer.tag === ASN1_TAG.SEQUENCE ? outer : parseDer(cmsDer.subarray(0, end));

  if (contentInfo.children.length < 2) throw new Error('Invalid CMS ContentInfo.');
  const contentType = decodeOid(contentInfo.children[0].content);
  if (contentType !== OIDS.signedData) {
    throw new Error(`Unsupported CMS content type: ${contentType}`);
  }
  const signedData = contentInfo.children[1].children[0];
  if (!signedData || signedData.tag !== ASN1_TAG.SEQUENCE || signedData.children.length < 4) {
    throw new Error('Malformed CMS SignedData.');
  }

  let idx = 3;
  const allCertDers: Uint8Array[] = [];
  if (signedData.children[idx]?.tag === 0xa0) {
    for (const certNode of signedData.children[idx].children) {
      if (certNode.tag === ASN1_TAG.SEQUENCE) {
        allCertDers.push(certNode.bytes);
      }
    }
    idx++;
  }
  if (signedData.children[idx]?.tag === 0xa1) idx++; // optional CRLs
  const signerInfosNode = signedData.children[idx];
  if (!signerInfosNode || signerInfosNode.tag !== ASN1_TAG.SET || signerInfosNode.children.length === 0) {
    throw new Error('CMS SignedData contains no SignerInfo.');
  }
  if (allCertDers.length === 0) {
    throw new Error('CMS SignedData contains no embedded signing certificate.');
  }

  const si = signerInfosNode.children[0];
  if (si.children.length < 5) throw new Error('Malformed CMS SignerInfo.');

  // Match SignerInfo.sid (IssuerAndSerialNumber) against embedded certs instead of assuming index 0
  let signerCertDer = allCertDers[0];
  let orderedCertDers = allCertDers;
  const sidNode = si.children[1];
  if (sidNode?.tag === ASN1_TAG.SEQUENCE && sidNode.children.length >= 2) {
    const sidIssuerBytes = sidNode.children[0].bytes;
    const sidSerialBytes = sidNode.children[1].bytes;
    const bytesEqual = (a: Uint8Array, b: Uint8Array) =>
      a.byteLength === b.byteLength && a.every((v, i) => v === b[i]);
    const matchIdx = allCertDers.findIndex((cDer) => {
      try {
        const { issuerDer, serialDer } = extractCertSerialAndIssuer(cDer);
        return bytesEqual(issuerDer, sidIssuerBytes) && bytesEqual(serialDer, sidSerialBytes);
      } catch {
        return false;
      }
    });
    if (matchIdx < 0) {
      throw new Error('CMS SignerInfo IssuerAndSerialNumber does not match any embedded certificate.');
    }
    signerCertDer = allCertDers[matchIdx];
    orderedCertDers = [signerCertDer, ...allCertDers.filter((_, i) => i !== matchIdx)];
  }

  let sIdx = 2; // skip version, sid
  const digestAlgNode = si.children[sIdx++];
  if (!digestAlgNode?.children[0]) throw new Error('CMS SignerInfo lacks digestAlgorithm OID.');
  const digestAlgOid = decodeOid(digestAlgNode.children[0].content);

  let signedAttrsNode: DerNode | undefined;
  if (si.children[sIdx]?.tag === 0xa0) {
    signedAttrsNode = si.children[sIdx++];
  }
  if (!signedAttrsNode) {
    throw new Error('CMS SignerInfo lacks signedAttrs required for verification.');
  }

  const sigAlgNode = si.children[sIdx++];
  if (!sigAlgNode?.children[0]) throw new Error('CMS SignerInfo lacks signatureAlgorithm OID.');
  const sigAlgOid = decodeOid(sigAlgNode.children[0].content);
  const sigValueNode = si.children[sIdx];
  if (!sigValueNode || sigValueNode.tag !== ASN1_TAG.OCTET_STRING) {
    throw new Error('CMS SignerInfo lacks signature OCTET STRING.');
  }

  let messageDigest: Uint8Array | undefined;
  let signingTime: Date | undefined;
  let hasSigningCertV2 = false;
  let signingCertV2Hash: Uint8Array | undefined;
  for (const attr of signedAttrsNode.children) {
    if (attr.children.length < 2) continue;
    const oid = decodeOid(attr.children[0].content);
    const valSet = attr.children[1];
    const firstVal = valSet.children[0];
    if (oid === OIDS.messageDigest && firstVal?.tag === ASN1_TAG.OCTET_STRING) {
      messageDigest = firstVal.content;
    } else if (oid === OIDS.signingTime && firstVal) {
      try {
        signingTime = decodeDerTime(firstVal);
      } catch {
        // Ignore unparseable signingTime
      }
    } else if (oid === OIDS.signingCertificateV2 && firstVal?.tag === ASN1_TAG.SEQUENCE) {
      hasSigningCertV2 = true;
      // SigningCertificateV2 ::= SEQUENCE { certs SEQUENCE OF ESSCertIDv2 }
      const essCert = firstVal.children[0]?.children[0];
      if (essCert?.tag === ASN1_TAG.SEQUENCE) {
        const hashNode = essCert.children.find((ch) => ch.tag === ASN1_TAG.OCTET_STRING);
        if (hashNode) signingCertV2Hash = hashNode.content;
      }
    }
  }
  if (!messageDigest) throw new Error('CMS signedAttrs lacks messageDigest.');

  // Re-tag IMPLICIT [0] signedAttrs as canonical SET OF (0x31) for verification
  const signedAttrsDerSet = derSet(...signedAttrsNode.children.map((c) => c.bytes));

  return {
    signerCertDer,
    allCertDers: orderedCertDers,
    digestAlgorithmOid: digestAlgOid,
    signatureAlgorithmOid: sigAlgOid,
    signatureBytes: sigValueNode.content,
    messageDigest,
    signedAttrsDerSet,
    signingTime,
    hasSigningCertV2,
    signingCertV2Hash,
  };
}

function formatPdfDate(d: Date): string {
  const p = (n: number) => String(n).padStart(2, '0');
  return `D:${d.getUTCFullYear()}${p(d.getUTCMonth() + 1)}${p(d.getUTCDate())}${p(d.getUTCHours())}${p(d.getUTCMinutes())}${p(d.getUTCSeconds())}Z`;
}

function escapePdfLiteralString(s: string): string {
  return (s || '').replace(/[^\x20-\x7e]/g, '?').replace(/\\/g, '\\\\').replace(/\(/g, '\\(').replace(/\)/g, '\\)');
}

function findNextFreeObjectNumber(latin1: string): number {
  let maxObj = 1;
  const re = /(\d+)\s+0\s+obj\b/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(latin1)) !== null) {
    const n = Number(m[1]);
    if (Number.isInteger(n) && n > maxObj && n < 1_000_000) maxObj = n;
  }
  return maxObj + 1;
}

function findPreviousStartXref(latin1: string): number {
  const matches = [...latin1.matchAll(/startxref\s+(\d+)/g)];
  if (matches.length === 0) return 0;
  return Number(matches[matches.length - 1][1]) || 0;
}

function findLastTrailerSection(latin1: string): string {
  const idx = latin1.lastIndexOf('trailer');
  return idx >= 0 ? latin1.slice(idx) : latin1;
}

function findTrailerRootRef(latin1: string): string | null {
  const scoped = findLastTrailerSection(latin1);
  const m = [...scoped.matchAll(/\/Root\s+(\d+\s+\d+\s+R)/g)];
  if (m.length > 0) return m[m.length - 1][1];
  const fallback = [...latin1.matchAll(/\/Root\s+(\d+\s+\d+\s+R)/g)];
  return fallback.length > 0 ? fallback[fallback.length - 1][1] : null;
}

function findTrailerSize(latin1: string): number {
  const scoped = findLastTrailerSection(latin1);
  const m = [...scoped.matchAll(/\/Size\s+(\d+)/g)];
  const trailerSize = m.length > 0 ? Number(m[m.length - 1][1]) || 0 : 0;
  return Math.max(trailerSize, findNextFreeObjectNumber(latin1));
}

function pad10(n: number): string {
  return String(n).padStart(10, '0');
}

function bytesToLatin1(bytes: Uint8Array): string {
  const chunks: string[] = [];
  const step = 0x8000;
  for (let i = 0; i < bytes.byteLength; i += step) {
    const slice = bytes.subarray(i, Math.min(i + step, bytes.byteLength));
    chunks.push(String.fromCharCode.apply(null, slice as unknown as number[]));
  }
  return chunks.join('');
}

function latin1ToBytes(str: string): Uint8Array {
  const out = new Uint8Array(str.length);
  for (let i = 0; i < str.length; i++) out[i] = str.charCodeAt(i) & 0xff;
  return out;
}

/**
 * Signs a PDF by appending a genuine **incremental update** containing a `/Type /Sig`
 * dictionary with `/ByteRange` and detached CMS/PKCS#7 or PAdES-B-B `/Contents`.
 *
 * Original document bytes `0..source.byteLength-1` are preserved verbatim.
 */
export async function signPdfIncremental(
  sourceBytes: Uint8Array,
  options: SignPdfOptions
): Promise<SignPdfResult> {
  if (!(sourceBytes instanceof Uint8Array) || sourceBytes.byteLength < 10) {
    throw new Error('Cannot sign an empty or invalid PDF buffer.');
  }
  const srcText = bytesToLatin1(sourceBytes);
  if (!srcText.slice(0, 1024).includes('%PDF-')) {
    throw new Error('Input does not contain a valid %PDF- header.');
  }

  const signingTime = options.signingTime ?? new Date();
  const subFilter: 'adbe.pkcs7.detached' | 'ETSI.CAdES.detached' =
    options.profile === 'pades-b-b' ? 'ETSI.CAdES.detached' : 'adbe.pkcs7.detached';
  const sigObjNum = Math.max(findNextFreeObjectNumber(srcText), findTrailerSize(srcText));
  const prevXref = findPreviousStartXref(srcText);
  const rootRef = findTrailerRootRef(srcText);

  const hexPlaceholder = '0'.repeat(SIGNATURE_RESERVE_BYTES * 2);
  const brPlaceholder = '[0000000000 0000000000 0000000000 0000000000]';

  const signerName = options.signerName || options.digitalId.label;
  const reasonLine = options.reason?.trim() ? `/Reason (${escapePdfLiteralString(options.reason.trim())})\n` : '';
  const locationLine = options.location?.trim() ? `/Location (${escapePdfLiteralString(options.location.trim())})\n` : '';
  const contactLine = options.contactInfo?.trim()
    ? `/ContactInfo (${escapePdfLiteralString(options.contactInfo.trim())})\n`
    : '';

  // Append an incremental update starting at exact sourceBytes.byteLength
  const sep = srcText.endsWith('\n') ? '' : '\n';
  const objPrefix =
    `${sep}% PdfCraft Incremental Signature\n` +
    `${sigObjNum} 0 obj\n` +
    `<< /Type /Sig\n` +
    `/Filter /Adobe.PPKLite\n` +
    `/SubFilter /${subFilter}\n` +
    `/Name (${escapePdfLiteralString(signerName)})\n` +
    reasonLine +
    locationLine +
    contactLine +
    `/M (${formatPdfDate(signingTime)})\n` +
    `/ByteRange ${brPlaceholder}\n` +
    `/Contents <`;

  const sigObjOffset = sourceBytes.byteLength + sep.length + '% PdfCraft Incremental Signature\n'.length;
  const contentsHexStart = sourceBytes.byteLength + objPrefix.length;
  const contentsHexEnd = contentsHexStart + hexPlaceholder.length;
  const objSuffix = `>\n>>\nendobj\n`;

  const xrefOffset = contentsHexEnd + objSuffix.length;
  const trailerRoot = rootRef ? `/Root ${rootRef} ` : '';
  const xrefBlock =
    `xref\n` +
    `0 1\n` +
    `0000000000 65535 f \n` +
    `${sigObjNum} 1\n` +
    `${pad10(sigObjOffset)} 00000 n \n` +
    `trailer\n` +
    `<< /Size ${sigObjNum + 1} ${trailerRoot}${prevXref > 0 ? `/Prev ${prevXref} ` : ''}>>\n` +
    `startxref\n` +
    `${xrefOffset}\n` +
    `%%EOF\n`;

  const appended = latin1ToBytes(objPrefix + hexPlaceholder + objSuffix + xrefBlock);
  const full = concatBytes(sourceBytes, appended);

  // Patch exact /ByteRange (excluding the `<...>` hex delimiters themselves)
  const br0 = 0;
  const br1 = contentsHexStart - 1; // up to '<'
  const br2 = contentsHexEnd + 1; // right after '>'
  const br3 = full.byteLength - br2;
  const realBr = `[${pad10(br0)} ${pad10(br1)} ${pad10(br2)} ${pad10(br3)}]`;
  if (realBr.length !== brPlaceholder.length) {
    throw new Error('Internal ByteRange placeholder width mismatch.');
  }
  const brMarkerPos = objPrefix.indexOf(brPlaceholder);
  full.set(latin1ToBytes(realBr), sourceBytes.byteLength + brMarkerPos);

  // Compute CMS signature over exact ByteRange bytes
  const signedPayload = concatBytes(full.subarray(br0, br1), full.subarray(br2, br2 + br3));
  const cmsDer = await buildCmsSignedData(signedPayload, options.digitalId, options.profile, signingTime);
  if (cmsDer.byteLength > SIGNATURE_RESERVE_BYTES) {
    throw new Error(
      `CMS signature (${cmsDer.byteLength} bytes) exceeds reserved slot (${SIGNATURE_RESERVE_BYTES} bytes).`
    );
  }
  const cmsHex = bytesToHex(cmsDer, true).padEnd(hexPlaceholder.length, '0');
  full.set(latin1ToBytes(cmsHex), contentsHexStart);

  // Sanity check that original prefix bytes are completely preserved
  let preserved = true;
  for (let i = 0; i < sourceBytes.byteLength; i++) {
    if (full[i] !== sourceBytes[i]) {
      preserved = false;
      break;
    }
  }

  return {
    signedBytes: full,
    byteRange: [br0, br1, br2, br3],
    subFilter,
    cmsDer,
    preservedOriginalPrefix: preserved,
  };
}

/**
 * Fast check detecting whether a PDF contains any `/Type /Sig` or `/ByteRange` signature dictionaries.
 * Used to warn users before modifying signed documents.
 */
export function hasPdfDigitalSignatures(bytes: Uint8Array): boolean {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength < 10) return false;
  const text = bytesToLatin1(bytes);
  return text.includes('/Type /Sig') || (text.includes('/ByteRange') && text.includes('/Contents <'));
}

export function getModificationWarningForSignedPdf(bytes: Uint8Array): string | null {
  if (!hasPdfDigitalSignatures(bytes)) return null;
  return 'This PDF contains one or more digital signatures. Editing pages, annotations, metadata, or rewriting the file may invalidate existing signatures. Always save edits to a copy to preserve the original signed document.';
}

/**
 * Parses and cryptographically verifies all `/Type /Sig` dictionaries in a PDF.
 */
export async function verifyPdfSignatures(
  bytes: Uint8Array,
  trustedRootsDers: Uint8Array[] = []
): Promise<PdfSignatureVerification[]> {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength < 10) return [];
  const text = bytesToLatin1(bytes);
  const sigRegex = /\/Type\s*\/Sig\b([\s\S]*?)endobj/g;
  const results: PdfSignatureVerification[] = [];
  let idx = 0;
  let match: RegExpExecArray | null;

  while ((match = sigRegex.exec(text)) !== null) {
    const body = match[1];
    const brMatch = /\/ByteRange\s*\[\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*\]/.exec(body);
    const subMatch = /\/SubFilter\s*\/([A-Za-z0-9._-]+)/.exec(body);
    const nameMatch = /\/Name\s*\(([^)]*)\)/.exec(body);
    const reasonMatch = /\/Reason\s*\(([^)]*)\)/.exec(body);
    const locMatch = /\/Location\s*\(([^)]*)\)/.exec(body);
    const dateMatch = /\/M\s*\(([^)]*)\)/.exec(body);
    const contentsMatch = /\/Contents\s*<([0-9A-Fa-f\s]+)>/.exec(body);

    if (!brMatch || !contentsMatch) {
      results.push({
        index: idx++,
        subFilter: subMatch?.[1] ?? 'unknown',
        signerName: nameMatch?.[1],
        reason: reasonMatch?.[1],
        location: locMatch?.[1],
        signingTime: dateMatch?.[1],
        byteRange: [0, 0, 0, 0],
        coversFullDocument: false,
        digestValid: false,
        signatureValid: false,
        hasSigningCertV2: false,
        status: 'parse_error',
        messages: ['Signature dictionary is missing a valid /ByteRange or /Contents field.'],
      });
      continue;
    }

    const br: [number, number, number, number] = [
      Number(brMatch[1]),
      Number(brMatch[2]),
      Number(brMatch[3]),
      Number(brMatch[4]),
    ];
    const messages: string[] = [];

    if (
      br.some((n) => !Number.isInteger(n) || n < 0) ||
      br[0] + br[1] > bytes.byteLength ||
      br[2] + br[3] > bytes.byteLength ||
      br[2] < br[0] + br[1]
    ) {
      results.push({
        index: idx++,
        subFilter: subMatch?.[1] ?? 'unknown',
        signerName: nameMatch?.[1],
        byteRange: br,
        coversFullDocument: false,
        digestValid: false,
        signatureValid: false,
        hasSigningCertV2: false,
        status: 'invalid',
        messages: ['Signature /ByteRange is out of bounds or malformed.'],
      });
      continue;
    }

    const coversFullDocument = br[0] === 0 && br[2] + br[3] === bytes.byteLength;
    if (!coversFullDocument) {
      messages.push('Document bytes exist outside the signed /ByteRange (incremental changes after signing).');
    }

    let cms: ParsedCmsSignedData;
    let leafCert: ParsedX509Certificate;
    try {
      const cmsRaw = hexToBytes(contentsMatch[1]);
      cms = parseCmsSignedData(cmsRaw);
      leafCert = await parseX509Certificate(cms.signerCertDer);
    } catch (err) {
      results.push({
        index: idx++,
        subFilter: subMatch?.[1] ?? 'unknown',
        signerName: nameMatch?.[1],
        byteRange: br,
        coversFullDocument,
        digestValid: false,
        signatureValid: false,
        hasSigningCertV2: false,
        status: 'parse_error',
        messages: [`Failed to parse CMS/X.509 payload: ${err instanceof Error ? err.message : 'invalid structure'}`],
      });
      continue;
    }

    // 1. Check SHA-256 digest algorithm & ByteRange digest
    const digestAlgSupported = cms.digestAlgorithmOid === OIDS.sha256;
    if (!digestAlgSupported) {
      messages.push(`Unsupported CMS digest algorithm OID: ${cms.digestAlgorithmOid} (SHA-256 required).`);
    }
    const signedDataBytes = concatBytes(
      bytes.subarray(br[0], br[0] + br[1]),
      bytes.subarray(br[2], br[2] + br[3])
    );
    const computedDigest = await sha256(signedDataBytes);
    const digestValid =
      digestAlgSupported &&
      computedDigest.byteLength === cms.messageDigest.byteLength &&
      computedDigest.every((b, i) => b === cms.messageDigest[i]);
    if (digestAlgSupported && !digestValid) {
      messages.push('Document digest mismatch — signed bytes have been modified or tampered with.');
    }

    // 1b. If PAdES-B-B signingCertificateV2 is present, verify ESSCertIDv2 hash matches signer cert
    let certHashValid = true;
    if (cms.hasSigningCertV2 && cms.signingCertV2Hash) {
      const actualCertHash = await sha256(cms.signerCertDer);
      certHashValid =
        actualCertHash.byteLength === cms.signingCertV2Hash.byteLength &&
        actualCertHash.every((b, i) => b === cms.signingCertV2Hash![i]);
      if (!certHashValid) {
        messages.push('PAdES SigningCertificateV2 hash does not match the embedded signing certificate.');
      }
    }

    // 2. Verify cryptographic signature over canonical signedAttrs SET
    let signatureValid = false;
    try {
      signatureValid = await verifyWithCertSpki(
        leafCert,
        cms.signedAttrsDerSet,
        cms.signatureBytes,
        cms.signatureAlgorithmOid
      );
    } catch {
      signatureValid = false;
    }
    if (!signatureValid) {
      messages.push('Cryptographic signature verification failed.');
    }

    // 3. Validate X.509 certificate chain against local trust store
    const chain = await validateCertificateChain(cms.allCertDers, trustedRootsDers);
    messages.push(...chain.errors, ...chain.warnings);

    let status: PdfSignatureVerification['status'];
    if (!digestValid || !signatureValid || !certHashValid || !chain.valid) {
      status = 'invalid';
    } else if (chain.trustedRoot) {
      status = 'valid_trusted';
    } else {
      status = 'valid_untrusted';
    }

    results.push({
      index: idx++,
      subFilter: subMatch?.[1] ?? 'unknown',
      signerName: nameMatch?.[1] || leafCert.subjectCommonName,
      reason: reasonMatch?.[1],
      location: locMatch?.[1],
      signingTime: cms.signingTime?.toISOString() ?? dateMatch?.[1],
      byteRange: br,
      coversFullDocument,
      digestValid,
      signatureValid,
      hasSigningCertV2: cms.hasSigningCertV2,
      certificate: {
        subject: leafCert.subject,
        issuer: leafCert.issuer,
        serialHex: leafCert.serialHex,
        fingerprintSha256Hex: leafCert.fingerprintSha256Hex,
        notBefore: leafCert.notBefore.toISOString(),
        notAfter: leafCert.notAfter.toISOString(),
        isCa: leafCert.isCa,
      },
      chain,
      status,
      messages,
    });
  }

  return results;
}
