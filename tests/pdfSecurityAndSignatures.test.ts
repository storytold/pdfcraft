import { describe, expect, it } from 'bun:test';
import {
  derBitString,
  derInteger,
  derOid,
  derSequence,
  derToPem,
  parseDer,
  pemToDer,
  decodeOid,
} from '../src/security/asn1Der.ts';
import {
  base64ToBytes,
  bytesToBase64,
  createSelfSignedDigitalId,
  createX509Certificate,
  ecdsaDerToP1363,
  ecdsaP1363ToDer,
  exportEncryptedDigitalId,
  generateKeyPair,
  importEncryptedDigitalId,
  parseX509Certificate,
  validateCertificateChain,
} from '../src/security/digitalIdStore.ts';
import {
  buildCmsSignedData,
  getModificationWarningForSignedPdf,
  hasPdfDigitalSignatures,
  parseCmsSignedData,
  signPdfIncremental,
  verifyPdfSignatures,
} from '../src/security/pdfSignatureCore.ts';
import {
  DEFAULT_PDF_PERMISSIONS,
  decodePdfPermissions,
  decryptPdfWithPassword,
  encodePdfPermissions,
  encryptPdfWithPassword,
  evaluatePasswordStrength,
  inspectPdfEncryptionInfo,
  isEncryptedPdfEnvelopeBytes,
} from '../src/security/pdfCryptoCore.ts';
import { createPdfFromTextCore } from '../src/lib/pdfCore.ts';

describe('PC-011 ASN.1 DER & X.509 certificate core', () => {
  it('round-trips DER OID, INTEGER, SEQUENCE, BIT STRING, and PEM armor', () => {
    const oid = '2.16.840.1.101.3.4.2.1';
    const node = parseDer(derOid(oid));
    expect(decodeOid(node.content)).toBe(oid);

    const seq = derSequence(derInteger(new Uint8Array([0x01, 0x02])), derBitString(new Uint8Array([0xaa, 0xbb]), 0));
    const pem = derToPem(seq, 'TEST BLOCK');
    const unarmored = pemToDer(pem);
    expect(unarmored.label).toBe('TEST BLOCK');
    expect(Array.from(unarmored.der)).toEqual(Array.from(seq));
  });

  it('rejects malformed, truncated, indefinite-length, and deeply nested DER inputs', () => {
    expect(() => parseDer(new Uint8Array([0x30]))).toThrow(); // truncated
    expect(() => parseDer(new Uint8Array([0x30, 0x80, 0x00, 0x00]))).toThrow(); // indefinite length
    expect(() => parseDer(new Uint8Array([0x30, 0x81, 0x05, 1, 2, 3, 4, 5]))).toThrow(); // non-minimal length
    expect(() => parseDer(new Uint8Array([0x04, 0x10, 0x01, 0x02]))).toThrow(); // out-of-bounds length

    // Deep nesting > ASN1_MAX_DEPTH
    let nested = new Uint8Array([0x05, 0x00]);
    for (let i = 0; i < 40; i++) nested = derSequence(nested);
    expect(() => parseDer(nested)).toThrow();
  });

  it('round-trips ECDSA P1363 <-> DER signature encoding', () => {
    const p1363 = new Uint8Array(64);
    p1363[0] = 0x80; // forces leading 0x00 in DER INTEGER
    p1363[31] = 0x42;
    p1363[32] = 0x19;
    p1363[63] = 0x99;
    const der = ecdsaP1363ToDer(p1363);
    const back = ecdsaDerToP1363(der, 32);
    expect(Array.from(back)).toEqual(Array.from(p1363));
  });
});

describe('PC-011 Certificate-chain validation & Digital ID protection', () => {
  it('validates a real CA -> leaf certificate chain and rejects untrusted, expired, or non-CA issuers', async () => {
    const rootCa = await createSelfSignedDigitalId({
      id: 'ca-1',
      label: 'PdfCraft Test Root CA',
      commonName: 'PdfCraft Test Root CA',
      organization: 'PdfCraft',
      algorithm: 'ECDSA-P256',
      isCa: true,
      validityDays: 365,
    });
    const rootCertDer = base64ToBytes(rootCa.record.certDerBase64);

    // Issue leaf cert signed by root CA
    const leafKeys = await generateKeyPair('ECDSA-P256', false);
    const leafDer = await createX509Certificate({
      subject: { commonName: 'Alice Signer', organization: 'PdfCraft' },
      publicKey: leafKeys.publicKey,
      issuerPrivateKey: rootCa.keyPair.privateKey,
      issuerAlgorithm: 'ECDSA-P256',
      issuerName: { commonName: 'PdfCraft Test Root CA', organization: 'PdfCraft' },
      validityDays: 30,
      isCa: false,
    });

    // Valid chain with trusted root
    const validRes = await validateCertificateChain([leafDer, rootCertDer], [rootCertDer]);
    expect(validRes.valid).toBe(true);
    expect(validRes.trustedRoot).toBe(true);
    expect(validRes.chainLength).toBe(2);

    // Valid chain WITHOUT pinned root -> untrusted warning
    const untrustedRes = await validateCertificateChain([leafDer, rootCertDer], []);
    expect(untrustedRes.valid).toBe(true);
    expect(untrustedRes.trustedRoot).toBe(false);
    expect(untrustedRes.warnings.length).toBeGreaterThan(0);

    // Expired check (simulate 10 years in future)
    const futureMs = Date.now() + 10 * 365 * 86_400_000;
    const expiredRes = await validateCertificateChain([leafDer, rootCertDer], [rootCertDer], futureMs);
    expect(expiredRes.valid).toBe(false);
    expect(expiredRes.expired).toBe(true);

    // Tampered leaf cert fails issuer signature check
    const tamperedLeaf = leafDer.slice();
    tamperedLeaf[tamperedLeaf.byteLength - 5] ^= 0xff;
    const tamperedRes = await validateCertificateChain([tamperedLeaf, rootCertDer], [rootCertDer]);
    expect(tamperedRes.valid).toBe(false);

    // Non-CA issuer rejected
    const nonCa = await createSelfSignedDigitalId({
      id: 'non-ca',
      label: 'Not A CA',
      commonName: 'Not A CA',
      isCa: false,
    });
    const fakeLeafDer = await createX509Certificate({
      subject: { commonName: 'Bob' },
      publicKey: leafKeys.publicKey,
      issuerPrivateKey: nonCa.keyPair.privateKey,
      issuerAlgorithm: 'ECDSA-P256',
      issuerName: { commonName: 'Not A CA' },
      isCa: false,
    });
    const nonCaChain = await validateCertificateChain(
      [fakeLeafDer, base64ToBytes(nonCa.record.certDerBase64)],
      [base64ToBytes(nonCa.record.certDerBase64)]
    );
    expect(nonCaChain.valid).toBe(false);
    expect(nonCaChain.errors.some((e) => e.includes('cA=true'))).toBe(true);
  });

  it('protects non-exportable keys and encrypts/restores exportable Digital IDs with PBKDF2+AES-GCM', async () => {
    const protectedId = await createSelfSignedDigitalId({
      id: 'non-exp',
      label: 'Protected ID',
      commonName: 'Protected User',
      extractable: false,
    });
    await expect(exportEncryptedDigitalId(protectedId.record, 'StrongPass1!')).rejects.toThrow(/non-exportable/i);

    const exportableId = await createSelfSignedDigitalId({
      id: 'exp',
      label: 'Backup ID',
      commonName: 'Backup User',
      algorithm: 'ECDSA-P256',
      extractable: true,
    });
    const bundle = await exportEncryptedDigitalId(exportableId.record, 'CorrectHorse99!');
    expect(bundle.cipher).toBeUndefined(); // stored via kdf/ciphertextBase64
    expect(bundle.kdf).toBe('PBKDF2-SHA256');

    // Wrong passphrase rejected
    await expect(importEncryptedDigitalId(bundle, 'WrongPass123!', 'imp-1')).rejects.toThrow(/Incorrect passphrase/i);

    // Correct passphrase restores into a non-extractable key by default
    const restored = await importEncryptedDigitalId(bundle, 'CorrectHorse99!', 'imp-2', false);
    expect(restored.fingerprintSha256Hex).toBe(exportableId.record.fingerprintSha256Hex);
    expect(restored.extractable).toBe(false);
    expect(restored.privateKey?.extractable).toBe(false);
  });
});

describe('PC-011 PKCS#7 / PAdES CMS SignedData & PDF incremental signing integrity', () => {
  it('signs and verifies both ECDSA PAdES-B-B and RSA-2048 PKCS#7 PDFs while preserving original bytes', async () => {
    const basePdf = await createPdfFromTextCore('Signed Contract', 'Original contract body for PC-011');

    // 1. ECDSA P-256 PAdES-B-B (with signingCertificateV2)
    const ecId = await createSelfSignedDigitalId({
      id: 'ec-1',
      label: 'EC Signer',
      commonName: 'EC Signer',
      algorithm: 'ECDSA-P256',
      isCa: true,
    });
    const ecSigned = await signPdfIncremental(basePdf, {
      profile: 'pades-b-b',
      digitalId: ecId.record,
      reason: 'Final approval',
      location: 'Local',
    });
    expect(ecSigned.subFilter).toBe('ETSI.CAdES.detached');
    expect(ecSigned.preservedOriginalPrefix).toBe(true);
    expect(hasPdfDigitalSignatures(ecSigned.signedBytes)).toBe(true);
    expect(getModificationWarningForSignedPdf(ecSigned.signedBytes)).not.toBeNull();
    expect(hasPdfDigitalSignatures(basePdf)).toBe(false);

    // Verify trusted (pinned) & untrusted
    const ecUntrusted = await verifyPdfSignatures(ecSigned.signedBytes, []);
    expect(ecUntrusted.length).toBe(1);
    expect(ecUntrusted[0].digestValid).toBe(true);
    expect(ecUntrusted[0].signatureValid).toBe(true);
    expect(ecUntrusted[0].hasSigningCertV2).toBe(true);
    expect(ecUntrusted[0].coversFullDocument).toBe(true);
    expect(ecUntrusted[0].status).toBe('valid_untrusted');

    const ecTrusted = await verifyPdfSignatures(ecSigned.signedBytes, [base64ToBytes(ecId.record.certDerBase64)]);
    expect(ecTrusted[0].status).toBe('valid_trusted');

    // Tamper 1 byte in original signed PDF body -> MUST invalidate signature!
    const tampered = ecSigned.signedBytes.slice();
    tampered[20] ^= 0x01;
    const tamperedRes = await verifyPdfSignatures(tampered, [base64ToBytes(ecId.record.certDerBase64)]);
    expect(tamperedRes[0].digestValid).toBe(false);
    expect(tamperedRes[0].status).toBe('invalid');

    // Appending bytes outside ByteRange -> coversFullDocument becomes false
    const appended = new Uint8Array(ecSigned.signedBytes.byteLength + 12);
    appended.set(ecSigned.signedBytes, 0);
    appended.set(new TextEncoder().encode('% extra edit'), ecSigned.signedBytes.byteLength);
    const appendedRes = await verifyPdfSignatures(appended, [base64ToBytes(ecId.record.certDerBase64)]);
    expect(appendedRes[0].coversFullDocument).toBe(false);

    // 2. RSA-2048 PKCS#7 detached
    const rsaId = await createSelfSignedDigitalId({
      id: 'rsa-1',
      label: 'RSA Signer',
      commonName: 'RSA Signer',
      algorithm: 'RSA-2048',
      isCa: false,
    });
    const rsaSigned = await signPdfIncremental(basePdf, {
      profile: 'pkcs7-detached',
      digitalId: rsaId.record,
      reason: 'Legal review',
    });
    expect(rsaSigned.subFilter).toBe('adbe.pkcs7.detached');
    const rsaVerify = await verifyPdfSignatures(rsaSigned.signedBytes, [base64ToBytes(rsaId.record.certDerBase64)]);
    expect(rsaVerify[0].digestValid).toBe(true);
    expect(rsaVerify[0].signatureValid).toBe(true);
    expect(rsaVerify[0].hasSigningCertV2).toBe(false);
    expect(rsaVerify[0].status).toBe('valid_trusted');

    // CMS build/parse direct round-trip check
    const rawCms = await buildCmsSignedData(new Uint8Array([1, 2, 3, 4]), ecId.record, 'pades-b-b');
    const parsedCms = parseCmsSignedData(rawCms);
    expect(parsedCms.hasSigningCertV2).toBe(true);
    expect(parsedCms.messageDigest.byteLength).toBe(32);
  });

  it('handles malformed signature dictionaries and corrupt CMS blobs without crashing', async () => {
    const fakeSigPdf = new TextEncoder().encode(
      '%PDF-1.7\n5 0 obj << /Type /Sig /ByteRange [0 99999 0 10] /Contents <DEADBEEF> >> endobj\n'
    );
    const res1 = await verifyPdfSignatures(fakeSigPdf);
    expect(res1.length).toBe(1);
    expect(res1[0].status).toBe('invalid');

    const badCmsPdf = new TextEncoder().encode(
      '%PDF-1.7\n5 0 obj << /Type /Sig /ByteRange [0 10 20 5] /Contents <3002FFFF> >> endobj\n'
    );
    const res2 = await verifyPdfSignatures(badCmsPdf);
    expect(res2.length).toBe(1);
    expect(res2[0].status).toBe('parse_error');

    expect(() => parseCmsSignedData(new Uint8Array([0x00, 0x01]))).toThrow();
    expect(bytesToBase64(new Uint8Array([65, 66, 67]))).toBe('QUJD');
  });
});

describe('PC-011 PDF permissions, encryption inspection & AES-256-GCM vault', () => {
  it('encodes and decodes ISO 32000-2 /P permissions bitmask accurately', () => {
    const encoded = encodePdfPermissions(DEFAULT_PDF_PERMISSIONS);
    const decoded = decodePdfPermissions(encoded);
    expect(decoded.printLowRes).toBe(true);
    expect(decoded.printHighRes).toBe(true);
    expect(decoded.modifyContent).toBe(false);
    expect(decoded.copyTextAndGraphics).toBe(true);
    expect(decoded.fillFormFields).toBe(true);
    expect(decoded.assembleDocument).toBe(false);
  });

  it('inspects /Encrypt dictionary metadata safely across R=4/R=6 and malformed bytes', () => {
    const r6Sample = new TextEncoder().encode(
      '%PDF-1.7\n1 0 obj << /Filter /Standard /V 5 /R 6 /Length 256 /P -1028 /Encrypt 2 0 R >> endobj'
    );
    const info = inspectPdfEncryptionInfo(r6Sample);
    expect(info.encrypted).toBe(true);
    expect(info.version).toBe(5);
    expect(info.revision).toBe(6);
    expect(info.keyLengthBits).toBe(256);
    expect(info.schemeLabel).toContain('AES-256');

    expect(inspectPdfEncryptionInfo(new Uint8Array([1, 2, 3])).encrypted).toBe(false);
  });

  it('encrypts, detects tampering in AAD/ciphertext, rejects wrong password, and decrypts cleanly', async () => {
    const pdfBytes = await createPdfFromTextCore('Secret', 'Confidential board minutes');
    const { vaultBytes } = await encryptPdfWithPassword(pdfBytes, 'VaultPass#2026', {
      originalName: 'board-minutes.pdf',
      permissions: { ...DEFAULT_PDF_PERMISSIONS, printHighRes: false, copyTextAndGraphics: false },
      iterations: 100_000,
    });
    expect(isEncryptedPdfEnvelopeBytes(vaultBytes)).toBe(true);
    expect(evaluatePasswordStrength('VaultPass#2026').score).toBe(4);

    // Wrong password rejected
    await expect(decryptPdfWithPassword(vaultBytes, 'WrongPass!')).rejects.toThrow(/Incorrect password/i);

    // Correct password restores exact original bytes & permissions
    const decrypted = await decryptPdfWithPassword(vaultBytes, 'VaultPass#2026');
    expect(decrypted.originalName).toBe('board-minutes.pdf');
    expect(decrypted.permissions.copyTextAndGraphics).toBe(false);
    expect(Array.from(decrypted.pdfBytes)).toEqual(Array.from(pdfBytes));

    // Tampering with permissions metadata fails AAD check
    const rawStr = new TextDecoder().decode(vaultBytes);
    const tamperedMeta = new TextEncoder().encode(rawStr.replace('"permissionsRaw":', '"permissionsRaw": '));
    // Actually alter the numeric value
    const tamperedVal = new TextEncoder().encode(
      rawStr.replace(/"permissionsRaw":-?\d+/, '"permissionsRaw":-1')
    );
    expect(tamperedMeta.byteLength).toBeGreaterThan(0);
    await expect(decryptPdfWithPassword(tamperedVal, 'VaultPass#2026')).rejects.toThrow(/integrity/i);

    // Rejects NaN / out-of-range KDF iterations cleanly
    const badIter = new TextEncoder().encode(rawStr.replace(/"iterations":\d+/, '"iterations":500'));
    await expect(decryptPdfWithPassword(badIter, 'VaultPass#2026')).rejects.toThrow(/iteration/i);

    // Sanitizes path-traversal originalName on decryption
    const { vaultBytes: travVault } = await encryptPdfWithPassword(pdfBytes, 'VaultPass#2026', {
      originalName: '../../secret/evil.pdf',
      iterations: 100_000,
    });
    const travOut = await decryptPdfWithPassword(travVault, 'VaultPass#2026');
    expect(travOut.originalName).toBe('evil.pdf');

    // Rejects invalid IV length even if metadata hash matches
    const parsedEnv = JSON.parse(rawStr.slice('PDFCRAFT_ENC_V1\n'.length));
    parsedEnv.ivBase64 = 'AQID'; // 3 bytes != 12 bytes
    const badIvBytes = new TextEncoder().encode('PDFCRAFT_ENC_V1\n' + JSON.stringify(parsedEnv));
    await expect(decryptPdfWithPassword(badIvBytes, 'VaultPass#2026')).rejects.toThrow(/length/i);
  });
});

describe('PC-011 Verification regression checks', () => {
  it('matches SignerInfo.sid even when embedded certs are ordered CA-first, and rejects bad ESSCertIDv2 hash', async () => {
    const rootCa = await createSelfSignedDigitalId({
      id: 'ca-order',
      label: 'Order Root CA',
      commonName: 'Order Root CA',
      algorithm: 'ECDSA-P256',
      isCa: true,
    });
    const rootDer = base64ToBytes(rootCa.record.certDerBase64);
    const leafKeys = await generateKeyPair('ECDSA-P256', false);
    const leafDer = await createX509Certificate({
      subject: { commonName: 'Leaf Signer' },
      publicKey: leafKeys.publicKey,
      issuerPrivateKey: rootCa.keyPair.privateKey,
      issuerAlgorithm: 'ECDSA-P256',
      issuerName: { commonName: 'Order Root CA' },
      isCa: false,
    });
    const leafParsed = await parseX509Certificate(leafDer);
    const leafRecord = {
      id: 'leaf-order',
      label: 'Leaf Signer',
      algorithm: 'ECDSA-P256' as const,
      subject: leafParsed.subject,
      issuer: leafParsed.issuer,
      serialHex: leafParsed.serialHex,
      fingerprintSha256Hex: leafParsed.fingerprintSha256Hex,
      notBefore: leafParsed.notBefore.getTime(),
      notAfter: leafParsed.notAfter.getTime(),
      isCa: false,
      createdAt: Date.now(),
      certDerBase64: bytesToBase64(leafDer),
      chainDerBase64: [bytesToBase64(rootDer)],
      extractable: false,
      privateKey: leafKeys.privateKey,
    };

    const basePdf = await createPdfFromTextCore('Chain Order', 'Testing CA-issued leaf chain');
    const signed = await signPdfIncremental(basePdf, {
      profile: 'pades-b-b',
      digitalId: leafRecord,
    });
    const verified = await verifyPdfSignatures(signed.signedBytes, [rootDer]);
    expect(verified[0].status).toBe('valid_trusted');
    expect(verified[0].hasSigningCertV2).toBe(true);
    expect(verified[0].certificate?.subject).toContain('Leaf Signer');

    // Direct check: parseCmsSignedData extracts signingCertV2Hash (32 bytes SHA-256)
    const parsedCms = parseCmsSignedData(signed.cmsDer);
    expect(parsedCms.signingCertV2Hash?.byteLength).toBe(32);

    // Swap cert ordering to CA-first inside SignedData (byte-preserving ISO-8859-1, NOT TextDecoder('latin1')/win1252)
    const leafHex = Array.from(leafDer).map((b) => b.toString(16).padStart(2, '0')).join('').toUpperCase();
    const rootHex = Array.from(rootDer).map((b) => b.toString(16).padStart(2, '0')).join('').toUpperCase();
    let pdfLatin = '';
    for (let i = 0; i < signed.signedBytes.byteLength; i++) pdfLatin += String.fromCharCode(signed.signedBytes[i]);
    const swappedLatin = pdfLatin.replace(leafHex + rootHex, rootHex + leafHex);
    const swappedBytes = new Uint8Array(swappedLatin.length);
    for (let i = 0; i < swappedLatin.length; i++) swappedBytes[i] = swappedLatin.charCodeAt(i);
    const swappedVerified = await verifyPdfSignatures(swappedBytes, [rootDer]);
    expect(swappedVerified[0].status).toBe('valid_trusted');
    expect(swappedVerified[0].certificate?.subject).toContain('Leaf Signer');

    // Tamper 1 byte of the ESSCertIDv2 hash inside the CMS -> must fail as invalid
    const essHashHex = Array.from(parsedCms.signingCertV2Hash!).map((b) => b.toString(16).padStart(2, '0')).join('').toUpperCase();
    const badByte = (parsedCms.signingCertV2Hash![0] ^ 0xff).toString(16).padStart(2, '0').toUpperCase();
    const badEssLatin = pdfLatin.replace(essHashHex, badByte + essHashHex.slice(2));
    const badEssBytes = new Uint8Array(badEssLatin.length);
    for (let i = 0; i < badEssLatin.length; i++) badEssBytes[i] = badEssLatin.charCodeAt(i);
    const badEssVerified = await verifyPdfSignatures(badEssBytes, [rootDer]);
    expect(badEssVerified[0].status).toBe('invalid');
    expect(badEssVerified[0].messages.some((m) => m.includes('SigningCertificateV2'))).toBe(true);
  });
});

