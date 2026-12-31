/**
 * Minimal, bounds-checked, zero-dependency ASN.1 DER encoder and parser.
 *
 * Security invariants:
 * - Never trusts length fields blindly; checks every slice against buffer bounds.
 * - Rejects indefinite lengths, non-minimal lengths, and excessive nesting depth.
 * - Produces canonical DER output suitable for X.509 v3 and CMS/PKCS#7 SignedData.
 */

export const ASN1_MAX_DEPTH = 32;
export const ASN1_MAX_BYTES = 8 * 1024 * 1024; // 8 MiB hard cap

export const ASN1_TAG = {
  BOOLEAN: 0x01,
  INTEGER: 0x02,
  BIT_STRING: 0x03,
  OCTET_STRING: 0x04,
  NULL: 0x05,
  OID: 0x06,
  UTF8_STRING: 0x0c,
  PRINTABLE_STRING: 0x13,
  IA5_STRING: 0x16,
  UTC_TIME: 0x17,
  GENERALIZED_TIME: 0x18,
  SEQUENCE: 0x30,
  SET: 0x31,
} as const;

export interface DerNode {
  tag: number;
  headerStart: number;
  contentStart: number;
  contentEnd: number;
  constructed: boolean;
  bytes: Uint8Array; // full TLV bytes
  content: Uint8Array; // value bytes
  children: DerNode[];
}

export function concatBytes(...parts: Uint8Array[]): Uint8Array {
  let total = 0;
  for (const p of parts) total += p.byteLength;
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.byteLength;
  }
  return out;
}

export function encodeDerLength(len: number): Uint8Array {
  if (!Number.isInteger(len) || len < 0 || len > ASN1_MAX_BYTES) {
    throw new Error(`Invalid DER length: ${len}`);
  }
  if (len < 0x80) return new Uint8Array([len]);
  const bytes: number[] = [];
  let n = len;
  while (n > 0) {
    bytes.unshift(n & 0xff);
    n = Math.floor(n / 256);
  }
  return new Uint8Array([0x80 | bytes.length, ...bytes]);
}

export function derTlv(tag: number, content: Uint8Array): Uint8Array {
  return concatBytes(new Uint8Array([tag]), encodeDerLength(content.byteLength), content);
}

export function derSequence(...items: Uint8Array[]): Uint8Array {
  return derTlv(ASN1_TAG.SEQUENCE, concatBytes(...items));
}

export function derSet(...items: Uint8Array[]): Uint8Array {
  // Canonical DER sorts SET OF elements lexicographically by full TLV encoding
  const sorted = [...items].sort((a, b) => {
    const min = Math.min(a.byteLength, b.byteLength);
    for (let i = 0; i < min; i++) {
      if (a[i] !== b[i]) return a[i] - b[i];
    }
    return a.byteLength - b.byteLength;
  });
  return derTlv(ASN1_TAG.SET, concatBytes(...sorted));
}

export function derContext(tagNumber: number, content: Uint8Array, constructed = true): Uint8Array {
  if (tagNumber < 0 || tagNumber > 30) throw new Error(`Unsupported context tag: ${tagNumber}`);
  const tag = 0x80 | (constructed ? 0x20 : 0x00) | tagNumber;
  return derTlv(tag, content);
}

export function derNull(): Uint8Array {
  return new Uint8Array([ASN1_TAG.NULL, 0x00]);
}

export function derBoolean(value: boolean): Uint8Array {
  return new Uint8Array([ASN1_TAG.BOOLEAN, 0x01, value ? 0xff : 0x00]);
}

export function derInteger(raw: Uint8Array): Uint8Array {
  let i = 0;
  while (i < raw.byteLength - 1 && raw[i] === 0x00 && (raw[i + 1] & 0x80) === 0) {
    i++;
  }
  let body = raw.subarray(i);
  if (body.byteLength === 0) {
    body = new Uint8Array([0x00]);
  } else if ((body[0] & 0x80) !== 0) {
    body = concatBytes(new Uint8Array([0x00]), body);
  }
  return derTlv(ASN1_TAG.INTEGER, body);
}

export function derSmallInt(n: number): Uint8Array {
  if (!Number.isInteger(n) || n < 0) throw new Error(`Expected non-negative integer, got ${n}`);
  if (n === 0) return derInteger(new Uint8Array([0]));
  const out: number[] = [];
  let v = n;
  while (v > 0) {
    out.unshift(v & 0xff);
    v = Math.floor(v / 256);
  }
  return derInteger(new Uint8Array(out));
}

export function derBitString(bytes: Uint8Array, unusedBits = 0): Uint8Array {
  return derTlv(ASN1_TAG.BIT_STRING, concatBytes(new Uint8Array([unusedBits & 0x07]), bytes));
}

export function derOctetString(bytes: Uint8Array): Uint8Array {
  return derTlv(ASN1_TAG.OCTET_STRING, bytes);
}

export function derUtf8String(str: string): Uint8Array {
  return derTlv(ASN1_TAG.UTF8_STRING, new TextEncoder().encode(str));
}

export function derPrintableString(str: string): Uint8Array {
  const safe = str.replace(/[^\x20-\x7e]/g, '?');
  return derTlv(ASN1_TAG.PRINTABLE_STRING, new TextEncoder().encode(safe));
}

export function derOid(oid: string): Uint8Array {
  const parts = oid.split('.').map((p) => {
    const n = Number(p);
    if (!Number.isInteger(n) || n < 0) throw new Error(`Invalid OID segment "${p}" in ${oid}`);
    return n;
  });
  if (parts.length < 2) throw new Error(`Invalid OID: ${oid}`);
  const out: number[] = [parts[0] * 40 + parts[1]];
  for (let i = 2; i < parts.length; i++) {
    let v = parts[i];
    if (v === 0) {
      out.push(0);
      continue;
    }
    const enc: number[] = [v & 0x7f];
    v = Math.floor(v / 128);
    while (v > 0) {
      enc.unshift(0x80 | (v & 0x7f));
      v = Math.floor(v / 128);
    }
    out.push(...enc);
  }
  return derTlv(ASN1_TAG.OID, new Uint8Array(out));
}

export function decodeOid(bytes: Uint8Array): string {
  if (bytes.byteLength === 0) throw new Error('Empty OID');
  const first = bytes[0];
  const parts: number[] = first < 40 ? [0, first] : first < 80 ? [1, first - 40] : [2, first - 80];
  let i = 1;
  while (i < bytes.byteLength) {
    let val = 0;
    let count = 0;
    while (i < bytes.byteLength) {
      const b = bytes[i++];
      count++;
      if (count > 7) throw new Error('OID arc overflow');
      val = val * 128 + (b & 0x7f);
      if ((b & 0x80) === 0) break;
    }
    parts.push(val);
  }
  return parts.join('.');
}

function pad2(n: number): string {
  return String(n).padStart(2, '0');
}

export function derUtcTime(date: Date): Uint8Array {
  const yr = date.getUTCFullYear() % 100;
  const s = `${pad2(yr)}${pad2(date.getUTCMonth() + 1)}${pad2(date.getUTCDate())}${pad2(date.getUTCHours())}${pad2(date.getUTCMinutes())}${pad2(date.getUTCSeconds())}Z`;
  return derTlv(ASN1_TAG.UTC_TIME, new TextEncoder().encode(s));
}

export function derGeneralizedTime(date: Date): Uint8Array {
  const s = `${date.getUTCFullYear()}${pad2(date.getUTCMonth() + 1)}${pad2(date.getUTCDate())}${pad2(date.getUTCHours())}${pad2(date.getUTCMinutes())}${pad2(date.getUTCSeconds())}Z`;
  return derTlv(ASN1_TAG.GENERALIZED_TIME, new TextEncoder().encode(s));
}

export function derTime(date: Date): Uint8Array {
  const yr = date.getUTCFullYear();
  return yr >= 1950 && yr <= 2049 ? derUtcTime(date) : derGeneralizedTime(date);
}

export function decodeDerTime(node: DerNode): Date {
  const s = new TextDecoder().decode(node.content).trim();
  if (node.tag === ASN1_TAG.UTC_TIME) {
    const m = /^(\d{2})(\d{2})(\d{2})(\d{2})(\d{2})(\d{2})?Z$/.exec(s);
    if (!m) throw new Error(`Invalid UTCTime: ${s}`);
    const yy = Number(m[1]);
    const year = yy >= 50 ? 1900 + yy : 2000 + yy;
    return new Date(Date.UTC(year, Number(m[2]) - 1, Number(m[3]), Number(m[4]), Number(m[5]), Number(m[6] || '0')));
  }
  if (node.tag === ASN1_TAG.GENERALIZED_TIME) {
    const m = /^(\d{4})(\d{2})(\d{2})(\d{2})(\d{2})(\d{2})?Z$/.exec(s);
    if (!m) throw new Error(`Invalid GeneralizedTime: ${s}`);
    return new Date(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]), Number(m[4]), Number(m[5]), Number(m[6] || '0')));
  }
  throw new Error(`Unexpected time tag: 0x${node.tag.toString(16)}`);
}

export function parseDer(input: Uint8Array, offset = 0, depth = 0): DerNode {
  if (!(input instanceof Uint8Array)) throw new Error('DER input must be Uint8Array');
  if (input.byteLength > ASN1_MAX_BYTES) throw new Error('DER input exceeds maximum allowed size');
  if (depth > ASN1_MAX_DEPTH) throw new Error('DER nesting depth exceeded');
  if (offset < 0 || offset + 2 > input.byteLength) {
    throw new Error(`Truncated DER TLV header at offset ${offset}`);
  }

  const tag = input[offset];
  const constructed = (tag & 0x20) !== 0;
  let pos = offset + 1;
  const lenByte = input[pos++];
  let length = 0;

  if (lenByte === 0x80) {
    throw new Error('Indefinite DER length is not allowed');
  }
  if ((lenByte & 0x80) === 0) {
    length = lenByte;
  } else {
    const numOctets = lenByte & 0x7f;
    if (numOctets === 0 || numOctets > 4 || pos + numOctets > input.byteLength) {
      throw new Error(`Invalid DER long-form length at offset ${offset}`);
    }
    for (let i = 0; i < numOctets; i++) {
      length = length * 256 + input[pos++];
    }
    if (length < 0x80) {
      throw new Error('Non-minimal DER length encoding rejected');
    }
  }

  const contentStart = pos;
  const contentEnd = contentStart + length;
  if (contentEnd > input.byteLength || contentEnd < contentStart) {
    throw new Error(`DER TLV length ${length} exceeds buffer bounds (${input.byteLength})`);
  }

  const children: DerNode[] = [];
  if (constructed) {
    let cursor = contentStart;
    while (cursor < contentEnd) {
      const child = parseDer(input, cursor, depth + 1);
      children.push(child);
      cursor = child.contentEnd;
    }
  }

  return {
    tag,
    headerStart: offset,
    contentStart,
    contentEnd,
    constructed,
    bytes: input.subarray(offset, contentEnd),
    content: input.subarray(contentStart, contentEnd),
    children,
  };
}

export function bytesToHex(bytes: Uint8Array, upper = false): string {
  let out = '';
  for (let i = 0; i < bytes.byteLength; i++) {
    const h = bytes[i].toString(16).padStart(2, '0');
    out += upper ? h.toUpperCase() : h;
  }
  return out;
}

export function hexToBytes(hex: string): Uint8Array {
  const clean = hex.replace(/\s+/g, '');
  if (clean.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(clean)) {
    throw new Error('Invalid hexadecimal string');
  }
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.byteLength; i++) {
    out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

export function pemToDer(pem: string): { label: string; der: Uint8Array } {
  const m = /-----BEGIN ([A-Z0-9 ]+)-----([\s\S]+?)-----END \1-----/.exec(pem.trim());
  if (!m) throw new Error('Invalid PEM armor');
  const b64 = m[2].replace(/\s+/g, '');
  const bin = atob(b64);
  const der = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) der[i] = bin.charCodeAt(i);
  return { label: m[1], der };
}

export function derToPem(der: Uint8Array, label: string): string {
  let bin = '';
  for (let i = 0; i < der.byteLength; i++) bin += String.fromCharCode(der[i]);
  const b64 = btoa(bin);
  const lines = b64.match(/.{1,64}/g) ?? [];
  return `-----BEGIN ${label}-----\n${lines.join('\n')}\n-----END ${label}-----`;
}
