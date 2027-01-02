/**
 * X.509 v3 certificate creation/parsing, Web Crypto Digital ID management,
 * non-exportable private key protection, PBKDF2+AES-256-GCM encrypted backup/restore,
 * and certificate-chain validation.
 */

import {
  ASN1_TAG,
  type DerNode,
  bytesToHex,
  concatBytes,
  decodeDerTime,
  decodeOid,
  derBitString,
  derBoolean,
  derContext,
  derInteger,
  derNull,
  derOctetString,
  derOid,
  derPrintableString,
  derSequence,
  derSet,
  derSmallInt,
  derTime,
  derTlv,
  derToPem,
  derUtf8String,
  parseDer,
  pemToDer,
} from './asn1Der.ts';

export const OIDS = {
  sha256: '2.16.840.1.101.3.4.2.1',
  rsaEncryption: '1.2.840.113549.1.1.1',
  sha256WithRSAEncryption: '1.2.840.113549.1.1.11',
  ecPublicKey: '1.2.840.10045.2.1',
  prime256v1: '1.2.840.10045.3.1.7',
  ecdsaWithSHA256: '1.2.840.10045.4.3.2',
  cn: '2.5.4.3',
  country: '2.5.4.6',
  org: '2.5.4.10',
  ou: '2.5.4.11',
  email: '1.2.840.113549.1.9.1',
  basicConstraints: '2.5.29.19',
  keyUsage: '2.5.29.15',
  // CMS / PKCS#7 / CAdES
  data: '1.2.840.113549.1.7.1',
  signedData: '1.2.840.113549.1.7.2',
  contentType: '1.2.840.113549.1.9.3',
  messageDigest: '1.2.840.113549.1.9.4',
  signingTime: '1.2.840.113549.1.9.5',
  signingCertificateV2: '1.2.840.113549.1.9.16.2.47',
} as const;

export type KeyAlgorithmKind = 'ECDSA-P256' | 'RSA-2048';

export interface CertNameInput {
  commonName: string;
  organization?: string;
  country?: string;
  email?: string;
}

export interface ParsedX509Certificate {
  der: Uint8Array;
  tbsBytes: Uint8Array;
  signatureAlgorithmOid: string;
  signatureBytes: Uint8Array;
  serialHex: string;
  subject: string;
  issuer: string;
  subjectCommonName: string;
  issuerCommonName: string;
  notBefore: Date;
  notAfter: Date;
  isCa: boolean;
  keyAlgorithmOid: string;
  spkiBytes: Uint8Array;
  fingerprintSha256Hex: string;
}

export interface DigitalIdRecord {
  id: string;
  label: string;
  algorithm: KeyAlgorithmKind;
  subject: string;
  issuer: string;
  serialHex: string;
  fingerprintSha256Hex: string;
  notBefore: number;
  notAfter: number;
  isCa: boolean;
  createdAt: number;
  certDerBase64: string;
  chainDerBase64: string[]; // optional intermediates/root
  extractable: boolean;
  // Private key stays inside IndexedDB as non-extractable CryptoKey whenever extractable=false.
  // Never serialized to localStorage or plain JSON logs.
  privateKey?: CryptoKey;
}

export interface EncryptedDigitalIdBundle {
  format: 'pdfcraft-digital-id-v1';
  label: string;
  algorithm: KeyAlgorithmKind;
  certPem: string;
  chainPems: string[];
  kdf: 'PBKDF2-SHA256';
  iterations: number;
  saltBase64: string;
  ivBase64: string;
  ciphertextBase64: string;
}

export interface ChainValidationResult {
  valid: boolean;
  trustedRoot: boolean;
  selfSigned: boolean;
  expired: boolean;
  notYetValid: boolean;
  chainLength: number;
  errors: string[];
  warnings: string[];
}

function getSubtle(): SubtleCrypto {
  const s = globalThis.crypto?.subtle;
  if (!s) throw new Error('Web Crypto API (crypto.subtle) is unavailable in this runtime.');
  return s;
}

function bytesToBase64(bytes: Uint8Array): string {
  let bin = '';
  for (let i = 0; i < bytes.byteLength; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin);
}

function base64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function randomBytes(len: number): Uint8Array {
  const buf = new Uint8Array(len);
  globalThis.crypto.getRandomValues(buf);
  return buf;
}

export async function sha256(bytes: Uint8Array): Promise<Uint8Array> {
  const copy = new Uint8Array(bytes);
  const digest = await getSubtle().digest('SHA-256', copy);
  return new Uint8Array(digest);
}

function buildRdnName(info: CertNameInput): Uint8Array {
  const rdns: Uint8Array[] = [];
  if (info.country?.trim()) {
    rdns.push(derSet(derSequence(derOid(OIDS.country), derPrintableString(info.country.trim().slice(0, 2).toUpperCase()))));
  }
  if (info.organization?.trim()) {
    rdns.push(derSet(derSequence(derOid(OIDS.org), derUtf8String(info.organization.trim().slice(0, 80)))));
  }
  rdns.push(derSet(derSequence(derOid(OIDS.cn), derUtf8String((info.commonName || 'PdfCraft User').trim().slice(0, 80)))));
  if (info.email?.trim()) {
    rdns.push(derSet(derSequence(derOid(OIDS.email), derTlvIa5(info.email.trim().slice(0, 100)))));
  }
  return derSequence(...rdns);
}

function derTlvIa5(str: string): Uint8Array {
  const bytes = new TextEncoder().encode(str.replace(/[^\x20-\x7e]/g, ''));
  return derTlv(ASN1_TAG.IA5_STRING, bytes);
}

function algIdentifier(oid: string, includeNull = false): Uint8Array {
  return includeNull ? derSequence(derOid(oid), derNull()) : derSequence(derOid(oid));
}

function parseDn(node: DerNode): { formatted: string; commonName: string } {
  const parts: string[] = [];
  let commonName = '';
  for (const rdn of node.children) {
    for (const atv of rdn.children) {
      if (atv.children.length < 2) continue;
      const oid = decodeOid(atv.children[0].content);
      const val = new TextDecoder().decode(atv.children[1].content);
      if (oid === OIDS.cn) {
        commonName = val;
        parts.push(`CN=${val}`);
      } else if (oid === OIDS.org) {
        parts.push(`O=${val}`);
      } else if (oid === OIDS.country) {
        parts.push(`C=${val}`);
      } else if (oid === OIDS.email) {
        parts.push(`E=${val}`);
      } else {
        parts.push(`${oid}=${val}`);
      }
    }
  }
  return { formatted: parts.join(', '), commonName: commonName || parts[0] || 'Unknown' };
}

export async function parseX509Certificate(der: Uint8Array): Promise<ParsedX509Certificate> {
  const root = parseDer(der);
  if (root.tag !== ASN1_TAG.SEQUENCE || root.children.length < 3) {
    throw new Error('Invalid X.509 certificate structure.');
  }
  const tbs = root.children[0];
  const sigAlgNode = root.children[1];
  const sigBitNode = root.children[2];
  if (tbs.tag !== ASN1_TAG.SEQUENCE || sigAlgNode.tag !== ASN1_TAG.SEQUENCE || sigBitNode.tag !== ASN1_TAG.BIT_STRING) {
    throw new Error('Malformed X.509 certificate fields.');
  }

  let idx = 0;
  // Optional explicit [0] version
  if (tbs.children[idx]?.tag === 0xa0) idx++;
  const serialNode = tbs.children[idx++];
  idx++; // signature alg inside TBS
  const issuerNode = tbs.children[idx++];
  const validityNode = tbs.children[idx++];
  const subjectNode = tbs.children[idx++];
  const spkiNode = tbs.children[idx++];
  if (!serialNode || !issuerNode || !validityNode || !subjectNode || !spkiNode) {
    throw new Error('Incomplete X.509 TBS certificate.');
  }
  if (validityNode.children.length < 2) {
    throw new Error('Invalid X.509 validity period.');
  }

  const issuer = parseDn(issuerNode);
  const subject = parseDn(subjectNode);
  const notBefore = decodeDerTime(validityNode.children[0]);
  const notAfter = decodeDerTime(validityNode.children[1]);
  const spkiAlgOidNode = spkiNode.children[0]?.children[0];
  const sigAlgOidNode = sigAlgNode.children[0];
  if (!spkiAlgOidNode || !sigAlgOidNode || sigBitNode.content.byteLength < 2) {
    throw new Error('Malformed X.509 algorithm identifier or signature bit string.');
  }
  const keyAlgorithmOid = decodeOid(spkiAlgOidNode.content);
  const sigAlgOid = decodeOid(sigAlgOidNode.content);
  const signatureBytes = sigBitNode.content.subarray(1); // skip unused-bits byte

  // Parse BasicConstraints extension for CA flag
  let isCa = false;
  for (let i = idx; i < tbs.children.length; i++) {
    const extWrap = tbs.children[i];
    if (extWrap.tag !== 0xa3 || extWrap.children.length === 0) continue;
    const extSeq = extWrap.children[0];
    for (const ext of extSeq.children) {
      if (ext.children.length < 2) continue;
      const extOid = decodeOid(ext.children[0].content);
      if (extOid === OIDS.basicConstraints) {
        const valOctet = ext.children[ext.children.length - 1];
        if (valOctet.tag === ASN1_TAG.OCTET_STRING) {
          try {
            const bcSeq = parseDer(valOctet.content);
            if (bcSeq.children[0]?.tag === ASN1_TAG.BOOLEAN && bcSeq.children[0].content[0] !== 0x00) {
              isCa = true;
            }
          } catch {
            // Keep false if malformed extension
          }
        }
      }
    }
  }

  const fp = await sha256(der);
  return {
    der,
    tbsBytes: tbs.bytes,
    signatureAlgorithmOid: sigAlgOid,
    signatureBytes,
    serialHex: bytesToHex(serialNode.content, true),
    subject: subject.formatted,
    issuer: issuer.formatted,
    subjectCommonName: subject.commonName,
    issuerCommonName: issuer.commonName,
    notBefore,
    notAfter,
    isCa,
    keyAlgorithmOid,
    spkiBytes: spkiNode.bytes,
    fingerprintSha256Hex: bytesToHex(fp, true),
  };
}

/**
 * Converts a Web Crypto IEEE P1363 ECDSA signature (r||s, 64 bytes for P-256)
 * into canonical ASN.1 DER Ecdsa-Sig-Value (`SEQUENCE { r INTEGER, s INTEGER }`).
 */
export function ecdsaP1363ToDer(sig: Uint8Array): Uint8Array {
  if (sig.byteLength % 2 !== 0 || sig.byteLength < 64) {
    throw new Error(`Invalid ECDSA P1363 signature length: ${sig.byteLength}`);
  }
  const half = sig.byteLength / 2;
  return derSequence(derInteger(sig.subarray(0, half)), derInteger(sig.subarray(half)));
}

export function ecdsaDerToP1363(derSig: Uint8Array, halfLen = 32): Uint8Array {
  const seq = parseDer(derSig);
  if (seq.tag !== ASN1_TAG.SEQUENCE || seq.children.length !== 2) {
    throw new Error('Invalid DER ECDSA signature.');
  }
  const out = new Uint8Array(halfLen * 2);
  const copyPadded = (src: Uint8Array, targetOffset: number) => {
    let s = src;
    while (s.byteLength > halfLen && s[0] === 0) s = s.subarray(1);
    if (s.byteLength > halfLen) throw new Error('ECDSA integer exceeds curve size.');
    out.set(s, targetOffset + (halfLen - s.byteLength));
  };
  copyPadded(seq.children[0].content, 0);
  copyPadded(seq.children[1].content, halfLen);
  return out;
}

export async function generateKeyPair(
  algorithm: KeyAlgorithmKind,
  extractable: boolean
): Promise<CryptoKeyPair> {
  const subtle = getSubtle();
  if (algorithm === 'ECDSA-P256') {
    return subtle.generateKey(
      { name: 'ECDSA', namedCurve: 'P-256' },
      extractable,
      ['sign', 'verify']
    );
  }
  return subtle.generateKey(
    {
      name: 'RSASSA-PKCS1-v1_5',
      modulusLength: 2048,
      publicExponent: new Uint8Array([0x01, 0x00, 0x01]),
      hash: 'SHA-256',
    },
    extractable,
    ['sign', 'verify']
  );
}

export async function signDigestInput(
  privateKey: CryptoKey,
  data: Uint8Array,
  algorithm: KeyAlgorithmKind
): Promise<{ signatureBytes: Uint8Array; signatureAlgOid: string }> {
  const subtle = getSubtle();
  const payload = new Uint8Array(data);
  if (algorithm === 'ECDSA-P256') {
    const rawSig = new Uint8Array(await subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, privateKey, payload));
    return { signatureBytes: ecdsaP1363ToDer(rawSig), signatureAlgOid: OIDS.ecdsaWithSHA256 };
  }
  const rawSig = new Uint8Array(await subtle.sign({ name: 'RSASSA-PKCS1-v1_5' }, privateKey, payload));
  return { signatureBytes: rawSig, signatureAlgOid: OIDS.sha256WithRSAEncryption };
}

export async function verifyWithCertSpki(
  cert: ParsedX509Certificate,
  data: Uint8Array,
  signatureBytes: Uint8Array,
  signatureAlgOid?: string
): Promise<boolean> {
  const subtle = getSubtle();
  const algOid = signatureAlgOid || cert.signatureAlgorithmOid;
  const spkiCopy = new Uint8Array(cert.spkiBytes);
  const dataCopy = new Uint8Array(data);
  if (algOid === OIDS.ecdsaWithSHA256 || cert.keyAlgorithmOid === OIDS.ecPublicKey) {
    const pubKey = await subtle.importKey(
      'spki',
      spkiCopy,
      { name: 'ECDSA', namedCurve: 'P-256' },
      false,
      ['verify']
    );
    let p1363: Uint8Array;
    try {
      p1363 = ecdsaDerToP1363(signatureBytes, 32);
    } catch {
      return false;
    }
    return subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, pubKey, new Uint8Array(p1363), dataCopy);
  }
  if (algOid === OIDS.sha256WithRSAEncryption || cert.keyAlgorithmOid === OIDS.rsaEncryption) {
    const pubKey = await subtle.importKey(
      'spki',
      spkiCopy,
      { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' },
      false,
      ['verify']
    );
    return subtle.verify({ name: 'RSASSA-PKCS1-v1_5' }, pubKey, new Uint8Array(signatureBytes), dataCopy);
  }
  return false;
}

export interface CreateCertificateOptions {
  subject: CertNameInput;
  publicKey: CryptoKey;
  issuerPrivateKey: CryptoKey;
  issuerAlgorithm: KeyAlgorithmKind;
  issuerName?: CertNameInput;
  validityDays?: number;
  isCa?: boolean;
}

/**
 * Issues a real X.509 v3 DER certificate signed with Web Crypto.
 */
export async function createX509Certificate(opts: CreateCertificateOptions): Promise<Uint8Array> {
  const subtle = getSubtle();
  const spki = new Uint8Array(await subtle.exportKey('spki', opts.publicKey));
  const serial = randomBytes(12);
  serial[0] &= 0x7f; // Ensure positive INTEGER
  if (serial[0] === 0) serial[0] = 1;

  const now = new Date();
  const notBefore = new Date(now.getTime() - 60_000);
  const notAfter = new Date(now.getTime() + Math.max(1, opts.validityDays ?? 365) * 86_400_000);
  const sigAlgDer =
    opts.issuerAlgorithm === 'ECDSA-P256'
      ? algIdentifier(OIDS.ecdsaWithSHA256, false)
      : algIdentifier(OIDS.sha256WithRSAEncryption, true);

  const subjectDer = buildRdnName(opts.subject);
  const issuerDer = opts.issuerName ? buildRdnName(opts.issuerName) : subjectDer;

  const bcValue = opts.isCa ? derSequence(derBoolean(true)) : derSequence(derBoolean(false));
  const bcExt = derSequence(derOid(OIDS.basicConstraints), derBoolean(true), derOctetString(bcValue));
  const kuByte = opts.isCa ? 0x06 : 0xc0; // keyCertSign+cRLSign OR digitalSignature+nonRepudiation
  const kuExt = derSequence(
    derOid(OIDS.keyUsage),
    derBoolean(true),
    derOctetString(derBitString(new Uint8Array([kuByte]), opts.isCa ? 1 : 6))
  );

  const tbs = derSequence(
    derContext(0, derSmallInt(2)), // X.509 v3
    derInteger(serial),
    sigAlgDer,
    issuerDer,
    derSequence(derTime(notBefore), derTime(notAfter)),
    subjectDer,
    spki,
    derContext(3, derSequence(bcExt, kuExt))
  );

  const { signatureBytes } = await signDigestInput(opts.issuerPrivateKey, tbs, opts.issuerAlgorithm);
  return derSequence(tbs, sigAlgDer, derBitString(signatureBytes, 0));
}

export async function createSelfSignedDigitalId(params: {
  id: string;
  label: string;
  commonName: string;
  organization?: string;
  country?: string;
  email?: string;
  algorithm?: KeyAlgorithmKind;
  validityDays?: number;
  extractable?: boolean;
  isCa?: boolean;
}): Promise<{ record: DigitalIdRecord; keyPair: CryptoKeyPair; cert: ParsedX509Certificate }> {
  const algorithm = params.algorithm ?? 'ECDSA-P256';
  const extractable = params.extractable ?? false;
  const keyPair = await generateKeyPair(algorithm, extractable);
  const certDer = await createX509Certificate({
    subject: {
      commonName: params.commonName,
      organization: params.organization,
      country: params.country,
      email: params.email,
    },
    publicKey: keyPair.publicKey,
    issuerPrivateKey: keyPair.privateKey,
    issuerAlgorithm: algorithm,
    validityDays: params.validityDays ?? 365,
    isCa: params.isCa ?? false,
  });
  const parsed = await parseX509Certificate(certDer);
  const record: DigitalIdRecord = {
    id: params.id,
    label: params.label.trim() || params.commonName,
    algorithm,
    subject: parsed.subject,
    issuer: parsed.issuer,
    serialHex: parsed.serialHex,
    fingerprintSha256Hex: parsed.fingerprintSha256Hex,
    notBefore: parsed.notBefore.getTime(),
    notAfter: parsed.notAfter.getTime(),
    isCa: parsed.isCa,
    createdAt: Date.now(),
    certDerBase64: bytesToBase64(certDer),
    chainDerBase64: [],
    extractable,
    privateKey: keyPair.privateKey,
  };
  return { record, keyPair, cert: parsed };
}

/**
 * Validates an X.509 certificate chain against an optional local trust store of trusted root DER certs.
 */
export async function validateCertificateChain(
  certChainDers: Uint8Array[],
  trustedRootsDers: Uint8Array[] = [],
  nowMs: number = Date.now()
): Promise<ChainValidationResult> {
  const errors: string[] = [];
  const warnings: string[] = [];
  if (certChainDers.length === 0) {
    return {
      valid: false,
      trustedRoot: false,
      selfSigned: false,
      expired: false,
      notYetValid: false,
      chainLength: 0,
      errors: ['No certificate provided for chain validation.'],
      warnings,
    };
  }

  let parsedChain: ParsedX509Certificate[];
  try {
    parsedChain = await Promise.all(certChainDers.map((d) => parseX509Certificate(d)));
  } catch (err) {
    return {
      valid: false,
      trustedRoot: false,
      selfSigned: false,
      expired: false,
      notYetValid: false,
      chainLength: 0,
      errors: [err instanceof Error ? err.message : 'Failed to parse certificate in chain.'],
      warnings,
    };
  }

  const parsedRoots: ParsedX509Certificate[] = [];
  for (const r of trustedRootsDers) {
    try {
      parsedRoots.push(await parseX509Certificate(r));
    } catch {
      warnings.push('Ignored malformed certificate in local trust store.');
    }
  }
  const rootFingerprints = new Set(parsedRoots.map((r) => r.fingerprintSha256Hex));

  let expired = false;
  let notYetValid = false;
  for (let i = 0; i < parsedChain.length; i++) {
    const c = parsedChain[i];
    if (nowMs > c.notAfter.getTime()) {
      expired = true;
      errors.push(`Certificate "${c.subjectCommonName}" expired on ${c.notAfter.toISOString().slice(0, 10)}.`);
    }
    if (nowMs < c.notBefore.getTime()) {
      notYetValid = true;
      errors.push(`Certificate "${c.subjectCommonName}" is not valid until ${c.notBefore.toISOString().slice(0, 10)}.`);
    }
    if (i > 0 && !c.isCa) {
      errors.push(`Intermediate/issuer certificate "${c.subjectCommonName}" lacks BasicConstraints cA=true.`);
    }
    if (i < parsedChain.length - 1) {
      const issuer = parsedChain[i + 1];
      if (c.issuer !== issuer.subject) {
        errors.push(`Issuer mismatch: "${c.subjectCommonName}" expects "${c.issuer}", found "${issuer.subject}".`);
      }
      const sigOk = await verifyWithCertSpki(issuer, c.tbsBytes, c.signatureBytes, c.signatureAlgorithmOid);
      if (!sigOk) {
        errors.push(`Invalid issuer signature on "${c.subjectCommonName}".`);
      }
    }
  }

  const leaf = parsedChain[0];
  const top = parsedChain[parsedChain.length - 1];
  const selfSigned = top.subject === top.issuer;
  let trustedRoot = parsedChain.some((c) => rootFingerprints.has(c.fingerprintSha256Hex));

  if (selfSigned) {
    const selfOk = await verifyWithCertSpki(top, top.tbsBytes, top.signatureBytes, top.signatureAlgorithmOid);
    if (!selfOk) {
      errors.push(`Self-signature verification failed on "${top.subjectCommonName}".`);
    }
  } else if (!trustedRoot) {
    // Check if any trusted root directly issued `top`
    for (const rootCert of parsedRoots) {
      if (rootCert.subject === top.issuer) {
        const ok = await verifyWithCertSpki(rootCert, top.tbsBytes, top.signatureBytes, top.signatureAlgorithmOid);
        if (ok) {
          trustedRoot = true;
          break;
        }
      }
    }
  }

  if (!trustedRoot) {
    warnings.push(
      selfSigned && parsedChain.length === 1
        ? `Certificate "${leaf.subjectCommonName}" is self-signed and not pinned in the local trust store.`
        : `Certificate chain for "${leaf.subjectCommonName}" does not terminate in a trusted root.`
    );
  }

  return {
    valid: errors.length === 0,
    trustedRoot,
    selfSigned,
    expired,
    notYetValid,
    chainLength: parsedChain.length,
    errors,
    warnings,
  };
}

/**
 * Exports a Digital ID private key + certificate into a password-encrypted PBKDF2 + AES-256-GCM bundle.
 * Requires the key to have been generated with `extractable = true`.
 */
export async function exportEncryptedDigitalId(
  record: DigitalIdRecord,
  passphrase: string
): Promise<EncryptedDigitalIdBundle> {
  if (!passphrase || passphrase.length < 8) {
    throw new Error('Passphrase must be at least 8 characters to protect the private key backup.');
  }
  if (!record.privateKey || !record.privateKey.extractable) {
    throw new Error('This Digital ID private key is hardware/non-exportable protected and cannot be exported.');
  }
  const subtle = getSubtle();
  const pkcs8 = new Uint8Array(await subtle.exportKey('pkcs8', record.privateKey));
  try {
    const salt = randomBytes(16);
    const iv = randomBytes(12);
    const iterations = 150_000;

    const baseKey = await subtle.importKey('raw', new TextEncoder().encode(passphrase), 'PBKDF2', false, ['deriveKey']);
    const wrapKey = await subtle.deriveKey(
      { name: 'PBKDF2', salt: new Uint8Array(salt), iterations, hash: 'SHA-256' },
      baseKey,
      { name: 'AES-GCM', length: 256 },
      false,
      ['encrypt']
    );
    const ciphertext = new Uint8Array(await subtle.encrypt({ name: 'AES-GCM', iv: new Uint8Array(iv) }, wrapKey, pkcs8));

    return {
      format: 'pdfcraft-digital-id-v1',
      label: record.label,
      algorithm: record.algorithm,
      certPem: derToPem(base64ToBytes(record.certDerBase64), 'CERTIFICATE'),
      chainPems: record.chainDerBase64.map((c) => derToPem(base64ToBytes(c), 'CERTIFICATE')),
      kdf: 'PBKDF2-SHA256',
      iterations,
      saltBase64: bytesToBase64(salt),
      ivBase64: bytesToBase64(iv),
      ciphertextBase64: bytesToBase64(ciphertext),
    };
  } finally {
    pkcs8.fill(0); // Best-effort zeroize plaintext PKCS#8 private key material
  }
}

/**
 * Restores a password-encrypted Digital ID bundle back into a non-extractable CryptoKey by default.
 */
export async function importEncryptedDigitalId(
  bundle: EncryptedDigitalIdBundle,
  passphrase: string,
  id: string,
  keepExtractable = false
): Promise<DigitalIdRecord> {
  if (bundle.format !== 'pdfcraft-digital-id-v1') {
    throw new Error('Unsupported Digital ID backup format.');
  }
  if (
    typeof bundle.iterations !== 'number' ||
    !Number.isInteger(bundle.iterations) ||
    bundle.iterations < 10_000 ||
    bundle.iterations > 600_000
  ) {
    throw new Error('Encrypted Digital ID backup has invalid KDF iteration count.');
  }
  const subtle = getSubtle();
  let salt: Uint8Array;
  let iv: Uint8Array;
  let ciphertext: Uint8Array;
  try {
    salt = base64ToBytes(bundle.saltBase64);
    iv = base64ToBytes(bundle.ivBase64);
    ciphertext = base64ToBytes(bundle.ciphertextBase64);
  } catch {
    throw new Error('Encrypted Digital ID backup contains malformed base64 fields.');
  }
  if (salt.byteLength < 16 || iv.byteLength !== 12 || ciphertext.byteLength < 16) {
    throw new Error('Encrypted Digital ID backup has invalid salt, IV, or ciphertext length.');
  }

  const baseKey = await subtle.importKey('raw', new TextEncoder().encode(passphrase), 'PBKDF2', false, ['deriveKey']);
  const wrapKey = await subtle.deriveKey(
    { name: 'PBKDF2', salt: new Uint8Array(salt), iterations: bundle.iterations, hash: 'SHA-256' },
    baseKey,
    { name: 'AES-GCM', length: 256 },
    false,
    ['decrypt']
  );

  let pkcs8: Uint8Array;
  try {
    pkcs8 = new Uint8Array(await subtle.decrypt({ name: 'AES-GCM', iv: new Uint8Array(iv) }, wrapKey, new Uint8Array(ciphertext)));
  } catch {
    throw new Error('Incorrect passphrase or corrupted Digital ID backup.');
  }

  const keyAlg =
    bundle.algorithm === 'ECDSA-P256'
      ? { name: 'ECDSA', namedCurve: 'P-256' }
      : { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' };
  const privateKey = await subtle.importKey('pkcs8', new Uint8Array(pkcs8), keyAlg, keepExtractable, ['sign']);
  pkcs8.fill(0); // Best-effort zeroize plaintext PKCS#8 buffer

  const { der: certDer } = pemToDer(bundle.certPem);
  const parsed = await parseX509Certificate(certDer);
  const chainDers = (bundle.chainPems ?? []).map((p) => bytesToBase64(pemToDer(p).der));

  return {
    id,
    label: bundle.label,
    algorithm: bundle.algorithm,
    subject: parsed.subject,
    issuer: parsed.issuer,
    serialHex: parsed.serialHex,
    fingerprintSha256Hex: parsed.fingerprintSha256Hex,
    notBefore: parsed.notBefore.getTime(),
    notAfter: parsed.notAfter.getTime(),
    isCa: parsed.isCa,
    createdAt: Date.now(),
    certDerBase64: bytesToBase64(certDer),
    chainDerBase64: chainDers,
    extractable: keepExtractable,
    privateKey,
  };
}

export { bytesToBase64, base64ToBytes };
