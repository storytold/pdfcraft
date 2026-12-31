import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  Download,
  FileKey2,
  KeyRound,
  Lock,
  Plus,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  Unlock,
  Upload,
  X,
} from 'lucide-react';
import {
  type DigitalIdRecord,
  type EncryptedDigitalIdBundle,
  type KeyAlgorithmKind,
  base64ToBytes,
  bytesToBase64,
  createSelfSignedDigitalId,
  exportEncryptedDigitalId,
  importEncryptedDigitalId,
  parseX509Certificate,
} from '../security/digitalIdStore';
import {
  DEFAULT_PDF_PERMISSIONS,
  type PdfPermissions,
  decryptPdfWithPassword,
  encryptPdfWithPassword,
  evaluatePasswordStrength,
  inspectPdfEncryptionInfo,
  isEncryptedPdfEnvelopeBytes,
} from '../security/pdfCryptoCore';
import {
  INTEROPERABILITY_DISCLOSURE,
  type PdfSignatureVerification,
  type SignatureProfile,
  getModificationWarningForSignedPdf,
  signPdfIncremental,
  verifyPdfSignatures,
} from '../security/pdfSignatureCore';
import {
  type TrustedRootEntry,
  deleteDigitalId,
  deleteTrustedRoot,
  listDigitalIds,
  listTrustedRoots,
  saveDigitalId,
  saveTrustedRoot,
} from '../security/securityStorage';
import { downloadBytes } from '../lib/pdfEngine';
import { createId } from '../lib/storage';
import { pemToDer } from '../security/asn1Der';

type SecurityTab = 'sign' | 'verify' | 'ids' | 'protect' | 'audit';

interface SecurityAndSignaturesPanelProps {
  docName: string;
  rawBytes: Uint8Array | null;
  initialTab?: SecurityTab;
  onOpenSignedCopy?: (bytes: Uint8Array, name: string) => Promise<void> | void;
  onShowToast: (msg: string) => void;
  onClose: () => void;
}

export function SecurityAndSignaturesPanel({
  docName,
  rawBytes,
  initialTab = 'verify',
  onOpenSignedCopy,
  onShowToast,
  onClose,
}: SecurityAndSignaturesPanelProps) {
  const [tab, setTab] = useState<SecurityTab>(initialTab);
  const [ids, setIds] = useState<DigitalIdRecord[]>([]);
  const [roots, setRoots] = useState<TrustedRootEntry[]>([]);
  const [verifications, setVerifications] = useState<PdfSignatureVerification[]>([]);
  const [verifying, setVerifying] = useState(false);

  // Sign tab state
  const [selectedId, setSelectedId] = useState<string>('');
  const [profile, setProfile] = useState<SignatureProfile>('pades-b-b');
  const [reason, setReason] = useState('Approved and reviewed');
  const [location, setLocation] = useState('');
  const [signing, setSigning] = useState(false);

  // Create Digital ID state
  const [newLabel, setNewLabel] = useState('');
  const [newCn, setNewCn] = useState('');
  const [newOrg, setNewOrg] = useState('');
  const [newCountry, setNewCountry] = useState('US');
  const [newAlgo, setNewAlgo] = useState<KeyAlgorithmKind>('ECDSA-P256');
  const [newExtractable, setNewExtractable] = useState(false);
  const [creatingId, setCreatingId] = useState(false);
  const [backupPassById, setBackupPassById] = useState<Record<string, string>>({});
  const [importPass, setImportPass] = useState('');

  // Protect / Permissions tab state
  const [protectPassword, setProtectPassword] = useState('');
  const [protectConfirm, setProtectConfirm] = useState('');
  const [perms, setPerms] = useState<PdfPermissions>(DEFAULT_PDF_PERMISSIONS);
  const [encryptBusy, setEncryptBusy] = useState(false);
  const [unlockPass, setUnlockPass] = useState('');
  const [unlockBusy, setUnlockBusy] = useState(false);

  const encInfo = useMemo(() => (rawBytes ? inspectPdfEncryptionInfo(rawBytes) : null), [rawBytes]);
  const modWarning = useMemo(() => (rawBytes ? getModificationWarningForSignedPdf(rawBytes) : null), [rawBytes]);
  const strength = useMemo(() => evaluatePasswordStrength(protectPassword), [protectPassword]);

  const reloadStore = useCallback(async () => {
    try {
      const [idList, rootList] = await Promise.all([listDigitalIds(), listTrustedRoots()]);
      setIds(idList);
      setRoots(rootList);
      if (idList.length > 0 && !selectedId) setSelectedId(idList[0].id);
    } catch {
      // IndexedDB unavailable in restricted environments
    }
  }, [selectedId]);

  const runVerification = useCallback(async (rootEntries?: TrustedRootEntry[]) => {
    if (!rawBytes) return;
    setVerifying(true);
    try {
      const trust = (rootEntries ?? roots).map((r) => base64ToBytes(r.certDerBase64));
      const res = await verifyPdfSignatures(rawBytes, trust);
      setVerifications(res);
    } catch {
      setVerifications([]);
    } finally {
      setVerifying(false);
    }
  }, [rawBytes, roots]);

  useEffect(() => {
    (async () => {
      try {
        const [idList, rootList] = await Promise.all([listDigitalIds(), listTrustedRoots()]);
        setIds(idList);
        setRoots(rootList);
        if (idList.length > 0) setSelectedId(idList[0].id);
        await runVerification(rootList);
      } catch {
        await runVerification([]);
      }
    })();
  }, [rawBytes]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [onClose]);

  const handleCreateId = async () => {
    if (!newCn.trim()) {
      onShowToast('Enter a Common Name (CN) for the certificate.');
      return;
    }
    setCreatingId(true);
    try {
      const { record } = await createSelfSignedDigitalId({
        id: createId(),
        label: newLabel.trim() || newCn.trim(),
        commonName: newCn.trim(),
        organization: newOrg.trim() || undefined,
        country: newCountry.trim() || undefined,
        algorithm: newAlgo,
        validityDays: 365,
        extractable: newExtractable,
      });
      await saveDigitalId(record);
      await reloadStore();
      setSelectedId(record.id);
      setNewLabel('');
      setNewCn('');
      setNewOrg('');
      onShowToast(
        newExtractable
          ? 'Digital ID created (exportable backup enabled).'
          : 'Digital ID created with non-exportable private key.'
      );
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Failed to create Digital ID.');
    } finally {
      setCreatingId(false);
    }
  };

  const handleTrustCert = async (record: DigitalIdRecord) => {
    try {
      const entry: TrustedRootEntry = {
        id: record.fingerprintSha256Hex,
        label: record.label,
        subject: record.subject,
        fingerprintSha256Hex: record.fingerprintSha256Hex,
        certDerBase64: record.certDerBase64,
        addedAt: Date.now(),
      };
      await saveTrustedRoot(entry);
      const updated = await listTrustedRoots();
      setRoots(updated);
      await runVerification(updated);
      onShowToast(`Pinned "${record.label}" in local trust store.`);
    } catch {
      onShowToast('Could not pin trusted certificate.');
    }
  };

  const handleExportBackup = async (record: DigitalIdRecord) => {
    const pass = backupPassById[record.id] ?? '';
    if (!pass || pass.length < 8) {
      onShowToast('Enter a backup passphrase (8+ characters) first.');
      return;
    }
    try {
      const bundle = await exportEncryptedDigitalId(record, pass);
      const bytes = new TextEncoder().encode(JSON.stringify(bundle, null, 2));
      downloadBytes(bytes, `${record.label.replace(/\s+/g, '_')}-digital-id.json`, 'application/json');
      setBackupPassById((prev) => ({ ...prev, [record.id]: '' }));
      onShowToast('Encrypted Digital ID backup downloaded.');
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Could not export Digital ID.');
    }
  };

  const handleImportBackup = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    if (!importPass) {
      onShowToast('Enter the passphrase to unlock the Digital ID backup.');
      return;
    }
    try {
      const bundle = JSON.parse(await file.text()) as EncryptedDigitalIdBundle;
      const record = await importEncryptedDigitalId(bundle, importPass, createId(), false);
      await saveDigitalId(record);
      await reloadStore();
      setImportPass('');
      onShowToast(`Imported Digital ID "${record.label}" (non-exportable key).`);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Failed to import Digital ID backup.');
    }
  };

  const handleImportTrustedPem = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    try {
      const { der } = pemToDer(await file.text());
      const parsed = await parseX509Certificate(der);
      const entry: TrustedRootEntry = {
        id: parsed.fingerprintSha256Hex,
        label: parsed.subjectCommonName,
        subject: parsed.subject,
        fingerprintSha256Hex: parsed.fingerprintSha256Hex,
        certDerBase64: bytesToBase64(der),
        addedAt: Date.now(),
      };
      await saveTrustedRoot(entry);
      const updated = await listTrustedRoots();
      setRoots(updated);
      await runVerification(updated);
      onShowToast(`Added trusted root "${parsed.subjectCommonName}".`);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Invalid PEM certificate file.');
    }
  };

  const handleSignPdf = async () => {
    if (!rawBytes) return;
    const digitalId = ids.find((d) => d.id === selectedId);
    if (!digitalId) {
      onShowToast('Create or select a Digital ID first.');
      setTab('ids');
      return;
    }
    setSigning(true);
    try {
      const res = await signPdfIncremental(rawBytes, {
        profile,
        digitalId,
        reason: reason.trim() || undefined,
        location: location.trim() || undefined,
      });
      const base = docName.replace(/\.pdf$/i, '');
      const signedName = `${base}-signed.pdf`;
      if (onOpenSignedCopy) {
        await onOpenSignedCopy(res.signedBytes, signedName);
        onShowToast(`Created signed copy "${signedName}" (original preserved).`);
      } else {
        downloadBytes(res.signedBytes, signedName);
        onShowToast(`Downloaded signed copy "${signedName}".`);
      }
      setTab('verify');
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'PDF signing failed.');
    } finally {
      setSigning(false);
    }
  };

  const handleEncryptDownload = async () => {
    if (!rawBytes) return;
    if (protectPassword.length < 6) {
      onShowToast('Use a password of at least 6 characters.');
      return;
    }
    if (protectPassword !== protectConfirm) {
      onShowToast('Passwords do not match.');
      return;
    }
    setEncryptBusy(true);
    try {
      const { vaultBytes } = await encryptPdfWithPassword(rawBytes, protectPassword, {
        originalName: docName,
        permissions: perms,
      });
      const base = docName.replace(/\.pdf$/i, '');
      downloadBytes(vaultBytes, `${base}.pcvault`, 'application/octet-stream');
      setProtectPassword('');
      setProtectConfirm('');
      onShowToast('Downloaded AES-256-GCM encrypted copy (.pcvault). Original unchanged.');
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Encryption failed.');
    } finally {
      setEncryptBusy(false);
    }
  };

  const handleDecryptVaultFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    if (!unlockPass) {
      onShowToast('Enter the vault password first.');
      return;
    }
    setUnlockBusy(true);
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      if (!isEncryptedPdfEnvelopeBytes(bytes)) {
        onShowToast('Selected file is not a PdfCraft .pcvault envelope.');
        return;
      }
      const res = await decryptPdfWithPassword(bytes, unlockPass);
      setUnlockPass('');
      if (onOpenSignedCopy) {
        await onOpenSignedCopy(res.pdfBytes, res.originalName);
        onShowToast(`Decrypted & opened "${res.originalName}".`);
      } else {
        downloadBytes(res.pdfBytes, res.originalName);
        onShowToast(`Decrypted "${res.originalName}".`);
      }
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Decryption failed.');
    } finally {
      setUnlockBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex justify-end bg-[var(--pc-scrim)]" onClick={onClose}>
      <aside
        role="dialog"
        aria-label="Digital Signatures & PDF Security"
        className="flex h-full w-full max-w-lg flex-col bg-[var(--pc-surface)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex h-14 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-4">
          <div className="flex min-w-0 items-center gap-2">
            <ShieldCheck size={19} className="shrink-0 text-[var(--pc-accent)]" />
            <div className="min-w-0">
              <h2 className="truncate text-[16px] font-semibold text-[var(--pc-text)]">
                Signatures & Security
              </h2>
              <p className="truncate text-[11px] text-[var(--pc-text-secondary)]">
                {docName}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close security panel"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
          >
            <X size={19} />
          </button>
        </div>

        {/* Tabs */}
        <div className="flex shrink-0 overflow-x-auto border-b border-[var(--pc-divider)] px-3 pt-1">
          {(
            [
              ['verify', 'Verify'],
              ['sign', 'Sign'],
              ['ids', 'Digital IDs'],
              ['protect', 'Protect'],
              ['audit', 'Limits'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              onClick={() => setTab(id)}
              className={`mr-1 shrink-0 border-b-2 px-3 py-2 text-[12.5px] font-medium transition-colors ${
                tab === id
                  ? 'border-[var(--pc-accent)] text-[var(--pc-accent)]'
                  : 'border-transparent text-[var(--pc-text-secondary)] hover:text-[var(--pc-text)]'
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        {/* Body */}
        <div className="flex-1 overflow-y-auto p-4 space-y-4">
          {modWarning && (
            <div
              role="alert"
              className="flex gap-2 rounded-[10px] border border-amber-500/40 bg-amber-500/10 p-3 text-[12px] text-[var(--pc-text)]"
            >
              <AlertTriangle size={16} className="mt-0.5 shrink-0 text-amber-600" />
              <span>{modWarning}</span>
            </div>
          )}

          {tab === 'verify' && (
            <div className="space-y-3">
              <div className="flex items-center justify-between">
                <span className="text-[13px] font-semibold text-[var(--pc-text)]">
                  Signature Verification
                </span>
                <button
                  type="button"
                  onClick={() => runVerification()}
                  className="rounded-full border border-[var(--pc-divider)] px-3 py-1 text-[11.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                >
                  Re-verify
                </button>
              </div>

              {verifying ? (
                <p className="py-8 text-center text-[13px] text-[var(--pc-text-secondary)]">
                  Verifying ByteRange digests & CMS signatures…
                </p>
              ) : verifications.length === 0 ? (
                <div className="rounded-[12px] border border-dashed border-[var(--pc-divider)] p-5 text-center">
                  <ShieldAlert size={26} className="mx-auto text-[var(--pc-text-tertiary)]" />
                  <p className="mt-2 text-[13px] font-medium text-[var(--pc-text)]">
                    No cryptographic signatures found
                  </p>
                  <p className="mt-1 text-[12px] text-[var(--pc-text-secondary)]">
                    Use the Sign tab to append a PKCS#7 or PAdES-B-B incremental signature copy.
                  </p>
                </div>
              ) : (
                verifications.map((sig) => (
                  <div
                    key={sig.index}
                    className={`rounded-[12px] border p-3.5 text-[12px] ${
                      sig.status === 'valid_trusted'
                        ? 'border-emerald-500/40 bg-emerald-500/10'
                        : sig.status === 'valid_untrusted'
                          ? 'border-amber-500/40 bg-amber-500/10'
                          : 'border-red-500/40 bg-red-500/10'
                    }`}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 font-semibold text-[var(--pc-text)]">
                          {sig.status === 'valid_trusted' ? (
                            <CheckCircle2 size={16} className="shrink-0 text-emerald-600" />
                          ) : sig.status === 'valid_untrusted' ? (
                            <AlertTriangle size={16} className="shrink-0 text-amber-600" />
                          ) : (
                            <ShieldAlert size={16} className="shrink-0 text-[var(--pc-red)]" />
                          )}
                          <span className="truncate">{sig.signerName || `Signature #${sig.index + 1}`}</span>
                        </div>
                        <div className="mt-0.5 text-[11px] font-medium text-[var(--pc-text-secondary)]">
                          {sig.status === 'valid_trusted'
                            ? 'Valid & trusted'
                            : sig.status === 'valid_untrusted'
                              ? 'Valid — untrusted signer'
                              : 'Invalid or modified'}
                        </div>
                      </div>
                      <span className="shrink-0 rounded bg-black/10 px-1.5 py-0.5 font-mono text-[10px] text-[var(--pc-text)]">
                        {sig.subFilter}
                      </span>
                    </div>

                    <div className="mt-2 grid grid-cols-2 gap-1.5 text-[11px] text-[var(--pc-text-secondary)]">
                      <span>Digest: {sig.digestValid ? 'Valid' : 'Invalid'}</span>
                      <span>Signature: {sig.signatureValid ? 'Valid' : 'Invalid'}</span>
                      <span>Full range: {sig.coversFullDocument ? 'Yes' : 'Modified after sign'}</span>
                      <span>SigningCertV2: {sig.hasSigningCertV2 ? 'Present' : 'No'}</span>
                    </div>

                    {sig.certificate && (
                      <div className="mt-2 space-y-0.5 rounded bg-[var(--pc-surface)]/80 p-2 font-mono text-[10.5px] text-[var(--pc-text-secondary)]">
                        <div className="truncate">Subject: {sig.certificate.subject}</div>
                        <div className="truncate">Issuer: {sig.certificate.issuer}</div>
                        <div className="truncate">SHA-256: {sig.certificate.fingerprintSha256Hex.slice(0, 24)}…</div>
                        <div>Expires: {sig.certificate.notAfter.slice(0, 10)}</div>
                      </div>
                    )}

                    {sig.messages.length > 0 && (
                      <ul className="mt-2 list-disc pl-4 text-[11px] text-[var(--pc-text)]">
                        {sig.messages.map((m, i) => (
                          <li key={i}>{m}</li>
                        ))}
                      </ul>
                    )}
                  </div>
                ))
              )}

              {encInfo && (
                <div className="rounded-[10px] border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3 text-[12px]">
                  <div className="font-semibold text-[var(--pc-text)]">Document Encryption Status</div>
                  <div className="mt-0.5 text-[var(--pc-text-secondary)]">
                    {encInfo.schemeLabel}
                    {encInfo.keyLengthBits ? ` • ${encInfo.keyLengthBits}-bit` : ''}
                  </div>
                  {encInfo.permissions && (
                    <div className="mt-2 grid grid-cols-2 gap-1 text-[11px] text-[var(--pc-text-secondary)]">
                      <span>Print: {encInfo.permissions.printHighRes || encInfo.permissions.printLowRes ? 'Allowed' : 'Restricted'}</span>
                      <span>Copy: {encInfo.permissions.copyTextAndGraphics ? 'Allowed' : 'Restricted'}</span>
                      <span>Edit: {encInfo.permissions.modifyContent ? 'Allowed' : 'Restricted'}</span>
                      <span>Forms: {encInfo.permissions.fillFormFields ? 'Allowed' : 'Restricted'}</span>
                    </div>
                  )}
                </div>
              )}
            </div>
          )}

          {tab === 'sign' && (
            <div className="space-y-3.5">
              <p className="text-[12px] text-[var(--pc-text-secondary)]">
                Appends an incremental update with a <code className="font-mono">/Type /Sig</code> dictionary and detached CMS signature. Always preserves the original source PDF untouched.
              </p>

              <label className="block space-y-1">
                <span className="text-[12px] font-medium text-[var(--pc-text)]">Digital ID</span>
                {ids.length === 0 ? (
                  <button
                    type="button"
                    onClick={() => setTab('ids')}
                    className="flex w-full items-center justify-center gap-1.5 rounded-[8px] border border-dashed border-[var(--pc-accent)] py-2.5 text-[12.5px] font-medium text-[var(--pc-accent)]"
                  >
                    <Plus size={15} />
                    <span>Create a Digital ID first</span>
                  </button>
                ) : (
                  <select
                    value={selectedId}
                    onChange={(e) => setSelectedId(e.target.value)}
                    className="h-9 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[13px] text-[var(--pc-text)]"
                  >
                    {ids.map((d) => (
                      <option key={d.id} value={d.id}>
                        {d.label} ({d.algorithm}{d.extractable ? '' : ', protected'})
                      </option>
                    ))}
                  </select>
                )}
              </label>

              <div className="space-y-1">
                <span className="text-[12px] font-medium text-[var(--pc-text)]">Signature Profile</span>
                <div className="grid grid-cols-2 gap-2">
                  {(
                    [
                      ['pades-b-b', 'PAdES-B-B', 'ETSI.CAdES.detached'],
                      ['pkcs7-detached', 'PKCS#7', 'adbe.pkcs7.detached'],
                    ] as const
                  ).map(([val, title, sub]) => (
                    <button
                      key={val}
                      type="button"
                      onClick={() => setProfile(val)}
                      className={`rounded-[10px] border p-2.5 text-left ${
                        profile === val
                          ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)]'
                          : 'border-[var(--pc-divider)] bg-[var(--pc-surface)]'
                      }`}
                    >
                      <div className="text-[12.5px] font-semibold text-[var(--pc-text)]">{title}</div>
                      <div className="font-mono text-[10px] text-[var(--pc-text-secondary)]">{sub}</div>
                    </button>
                  ))}
                </div>
              </div>

              <label className="block space-y-1">
                <span className="text-[12px] font-medium text-[var(--pc-text)]">Reason</span>
                <input
                  type="text"
                  value={reason}
                  onChange={(e) => setReason(e.target.value)}
                  className="h-9 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px] text-[var(--pc-text)]"
                />
              </label>

              <label className="block space-y-1">
                <span className="text-[12px] font-medium text-[var(--pc-text)]">Location (optional)</span>
                <input
                  type="text"
                  value={location}
                  onChange={(e) => setLocation(e.target.value)}
                  placeholder="City, Country"
                  className="h-9 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px] text-[var(--pc-text)]"
                />
              </label>

              <button
                type="button"
                disabled={signing || !rawBytes || ids.length === 0}
                onClick={handleSignPdf}
                className="flex w-full items-center justify-center gap-1.5 rounded-full bg-[var(--pc-button)] px-4 py-2.5 text-[13px] font-semibold text-white disabled:opacity-50"
              >
                <FileKey2 size={15} />
                <span>{signing ? 'Signing copy…' : 'Sign & Save Copy'}</span>
              </button>
            </div>
          )}

          {tab === 'ids' && (
            <div className="space-y-4">
              {/* Create Digital ID */}
              <div className="space-y-2.5 rounded-[12px] border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
                <div className="flex items-center gap-1.5 text-[13px] font-semibold text-[var(--pc-text)]">
                  <KeyRound size={15} className="text-[var(--pc-accent)]" />
                  <span>Create Local Digital ID</span>
                </div>
                <input
                  type="text"
                  placeholder="Common Name (e.g. Ada Lovelace)"
                  value={newCn}
                  onChange={(e) => setNewCn(e.target.value)}
                  className="h-9 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] text-[var(--pc-text)]"
                />
                <div className="grid grid-cols-2 gap-2">
                  <input
                    type="text"
                    placeholder="Organization"
                    value={newOrg}
                    onChange={(e) => setNewOrg(e.target.value)}
                    className="h-9 rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[12.5px] text-[var(--pc-text)]"
                  />
                  <select
                    value={newAlgo}
                    onChange={(e) => setNewAlgo(e.target.value as KeyAlgorithmKind)}
                    className="h-9 rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12px] text-[var(--pc-text)]"
                  >
                    <option value="ECDSA-P256">ECDSA P-256</option>
                    <option value="RSA-2048">RSA-2048</option>
                  </select>
                </div>
                <div className="grid grid-cols-2 gap-2">
                  <input
                    type="text"
                    placeholder="Label (optional)"
                    value={newLabel}
                    onChange={(e) => setNewLabel(e.target.value)}
                    className="h-9 rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[12.5px] text-[var(--pc-text)]"
                  />
                  <input
                    type="text"
                    placeholder="Country (US)"
                    maxLength={2}
                    value={newCountry}
                    onChange={(e) => setNewCountry(e.target.value.toUpperCase())}
                    className="h-9 rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[12.5px] text-[var(--pc-text)]"
                  />
                </div>
                <label className="flex items-center gap-2 text-[11.5px] text-[var(--pc-text-secondary)]">
                  <input
                    type="checkbox"
                    checked={newExtractable}
                    onChange={(e) => setNewExtractable(e.target.checked)}
                    className="accent-[#0265dc]"
                  />
                  <span>Allow encrypted backup export (off = non-exportable private key)</span>
                </label>
                <button
                  type="button"
                  disabled={creatingId}
                  onClick={handleCreateId}
                  className="w-full rounded-full bg-[var(--pc-button)] py-2 text-[12.5px] font-semibold text-white disabled:opacity-50"
                >
                  {creatingId ? 'Generating key pair…' : 'Generate Digital ID'}
                </button>
              </div>

              {/* Stored Digital IDs */}
              <div className="space-y-2">
                <div className="text-[12.5px] font-semibold text-[var(--pc-text)]">
                  Stored Digital IDs ({ids.length})
                </div>
                {ids.length === 0 ? (
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">
                    No local Digital IDs created yet. Private keys stay isolated inside IndexedDB.
                  </p>
                ) : (
                  ids.map((record) => {
                    const pinned = roots.some((r) => r.fingerprintSha256Hex === record.fingerprintSha256Hex);
                    return (
                      <div key={record.id} className="space-y-2 rounded-[10px] border border-[var(--pc-divider)] p-3 text-[12px]">
                        <div className="flex items-start justify-between gap-2">
                          <div className="min-w-0">
                            <div className="truncate font-semibold text-[var(--pc-text)]">{record.label}</div>
                            <div className="truncate text-[11px] text-[var(--pc-text-secondary)]">
                              {record.algorithm} • {record.extractable ? 'Exportable' : 'Non-exportable key'}
                            </div>
                            <div className="truncate font-mono text-[10px] text-[var(--pc-text-tertiary)]">
                              {record.fingerprintSha256Hex.slice(0, 28)}…
                            </div>
                          </div>
                          <button
                            type="button"
                            aria-label={`Delete Digital ID ${record.label}`}
                            onClick={async () => {
                              await deleteDigitalId(record.id);
                              await reloadStore();
                            }}
                            className="rounded p-1 text-[var(--pc-red)] hover:bg-[var(--pc-surface-raised)]"
                          >
                            <Trash2 size={14} />
                          </button>
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {!pinned && (
                            <button
                              type="button"
                              onClick={() => handleTrustCert(record)}
                              className="rounded-full border border-[var(--pc-divider)] px-2.5 py-1 text-[11px] font-medium text-[var(--pc-text)]"
                            >
                              Pin to Trust Store
                            </button>
                          )}
                          {record.extractable && (
                            <>
                              <input
                                type="password"
                                placeholder="Backup passphrase"
                                value={backupPassById[record.id] ?? ''}
                                onChange={(e) =>
                                  setBackupPassById((prev) => ({ ...prev, [record.id]: e.target.value }))
                                }
                                className="h-7 w-32 rounded border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[11px]"
                              />
                              <button
                                type="button"
                                onClick={() => handleExportBackup(record)}
                                className="inline-flex items-center gap-1 rounded-full border border-[var(--pc-divider)] px-2.5 py-1 text-[11px] font-medium text-[var(--pc-text)]"
                              >
                                <Download size={11} />
                                Backup
                              </button>
                            </>
                          )}
                        </div>
                      </div>
                    );
                  })
                )}
              </div>

              {/* Import Encrypted Backup & Trusted Roots */}
              <div className="space-y-2 rounded-[10px] border border-[var(--pc-divider)] p-3 text-[12px]">
                <div className="font-semibold text-[var(--pc-text)]">Import Encrypted Digital ID</div>
                <div className="flex gap-2">
                  <input
                    type="password"
                    placeholder="Backup passphrase"
                    value={importPass}
                    onChange={(e) => setImportPass(e.target.value)}
                    className="h-8 flex-1 rounded border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12px]"
                  />
                  <label className="inline-flex h-8 cursor-pointer items-center gap-1 rounded-full border border-[var(--pc-divider)] px-3 text-[11.5px] font-medium text-[var(--pc-text)]">
                    <Upload size={12} />
                    Import
                    <input type="file" accept=".json,application/json" onChange={handleImportBackup} className="hidden" />
                  </label>
                </div>
              </div>

              <div className="space-y-2 rounded-[10px] border border-[var(--pc-divider)] p-3 text-[12px]">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-[var(--pc-text)]">Trusted Roots ({roots.length})</span>
                  <label className="cursor-pointer rounded-full border border-[var(--pc-divider)] px-2.5 py-1 text-[11px] font-medium text-[var(--pc-text)]">
                    Import PEM
                    <input type="file" accept=".pem,.crt,.cer" onChange={handleImportTrustedPem} className="hidden" />
                  </label>
                </div>
                {roots.map((r) => (
                  <div key={r.id} className="flex items-center justify-between rounded bg-[var(--pc-surface-raised)] px-2 py-1.5 text-[11px]">
                    <span className="truncate text-[var(--pc-text)]">{r.label}</span>
                    <button
                      type="button"
                      onClick={async () => {
                        await deleteTrustedRoot(r.id);
                        const updated = await listTrustedRoots();
                        setRoots(updated);
                        await runVerification(updated);
                      }}
                      className="text-[var(--pc-red)]"
                      aria-label={`Remove trusted root ${r.label}`}
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {tab === 'protect' && (
            <div className="space-y-4">
              <div className="space-y-2.5 rounded-[12px] border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3.5">
                <div className="flex items-center gap-1.5 text-[13px] font-semibold text-[var(--pc-text)]">
                  <Lock size={15} className="text-[var(--pc-accent)]" />
                  <span>Encrypt Copy (AES-256-GCM)</span>
                </div>
                <p className="text-[11.5px] text-[var(--pc-text-secondary)]">
                  Saves a tamper-evident password-protected <code>.pcvault</code> copy using PBKDF2-SHA256 (200k iterations) + AES-256-GCM with authenticated permissions metadata. Your password is never stored.
                </p>
                <input
                  type="password"
                  placeholder="New password (6+ chars)"
                  value={protectPassword}
                  onChange={(e) => setProtectPassword(e.target.value)}
                  className="h-9 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px] text-[var(--pc-text)]"
                />
                {protectPassword && (
                  <div className="flex items-center justify-between text-[11px]">
                    <span className="text-[var(--pc-text-secondary)]">Strength: {strength.label}</span>
                    <div className="flex gap-1">
                      {[1, 2, 3, 4].map((lvl) => (
                        <span
                          key={lvl}
                          className="h-1.5 w-6 rounded-full"
                          style={{
                            backgroundColor:
                              strength.score >= lvl
                                ? strength.score >= 3
                                  ? '#18864B'
                                  : '#F2A93B'
                                : 'var(--pc-divider)',
                          }}
                        />
                      ))}
                    </div>
                  </div>
                )}
                <input
                  type="password"
                  placeholder="Confirm password"
                  value={protectConfirm}
                  onChange={(e) => setProtectConfirm(e.target.value)}
                  className="h-9 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px] text-[var(--pc-text)]"
                />

                <div className="grid grid-cols-2 gap-1.5 pt-1 text-[11.5px] text-[var(--pc-text)]">
                  {(
                    [
                      ['printHighRes', 'Allow printing'],
                      ['copyTextAndGraphics', 'Allow copying text'],
                      ['modifyContent', 'Allow editing content'],
                      ['modifyAnnotationsAndForms', 'Allow annotations'],
                      ['fillFormFields', 'Allow filling forms'],
                      ['assembleDocument', 'Allow assembling pages'],
                    ] as const
                  ).map(([key, lbl]) => (
                    <label key={key} className="flex items-center gap-1.5">
                      <input
                        type="checkbox"
                        checked={key === 'printHighRes' ? perms.printHighRes || perms.printLowRes : perms[key]}
                        onChange={(e) => {
                          const checked = e.target.checked;
                          setPerms((p) =>
                            key === 'printHighRes'
                              ? { ...p, printHighRes: checked, printLowRes: checked }
                              : { ...p, [key]: checked }
                          );
                        }}
                        className="accent-[#0265dc]"
                      />
                      <span>{lbl}</span>
                    </label>
                  ))}
                </div>

                <button
                  type="button"
                  disabled={encryptBusy || !rawBytes}
                  onClick={handleEncryptDownload}
                  className="w-full rounded-full bg-[var(--pc-button)] py-2 text-[13px] font-semibold text-white disabled:opacity-50"
                >
                  {encryptBusy ? 'Encrypting…' : 'Export Encrypted Vault (.pcvault)'}
                </button>
              </div>

              <div className="space-y-2.5 rounded-[12px] border border-[var(--pc-divider)] p-3.5">
                <div className="flex items-center gap-1.5 text-[13px] font-semibold text-[var(--pc-text)]">
                  <Unlock size={15} className="text-[var(--pc-accent)]" />
                  <span>Decrypt Vault File</span>
                </div>
                <input
                  type="password"
                  placeholder="Vault password"
                  value={unlockPass}
                  onChange={(e) => setUnlockPass(e.target.value)}
                  className="h-9 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px] text-[var(--pc-text)]"
                />
                <label className="inline-flex w-full cursor-pointer items-center justify-center gap-1.5 rounded-full border border-[var(--pc-divider)] py-2 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]">
                  <Upload size={14} />
                  <span>{unlockBusy ? 'Decrypting…' : 'Open & Decrypt .pcvault File'}</span>
                  <input type="file" accept=".pcvault" onChange={handleDecryptVaultFile} className="hidden" />
                </label>
              </div>
            </div>
          )}

          {tab === 'audit' && (
            <div className="space-y-2.5 text-[12px] text-[var(--pc-text)]">
              <div className="rounded-[10px] border border-amber-500/35 bg-amber-500/10 p-3">
                <p className="font-semibold">Standards & Interoperability Disclosure</p>
                <p className="mt-1 text-[var(--pc-text-secondary)]">{INTEROPERABILITY_DISCLOSURE}</p>
              </div>
              <div className="rounded-[10px] border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
                <p className="font-semibold">ISO 32000-2 Encryption Note</p>
                <p className="mt-1 text-[var(--pc-text-secondary)]">
                  Standard password-protected PDFs (RC4/AES-128/AES-256) are unlocked and inspected locally via pdf.js. Browser-side password encryption saves a tamper-evident AES-256-GCM <code>.pcvault</code> envelope; universal ISO 32000-2 <code>/V 5 /R 6</code> per-object PDF writing requires the native Rust engine (<code>crates/*</code>).
                </p>
              </div>
              <div className="rounded-[10px] border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
                <p className="font-semibold">Key Protection</p>
                <p className="mt-1 text-[var(--pc-text-secondary)]">
                  Web Digital IDs default to non-exportable Web Crypto <code>CryptoKey</code> handles stored in IndexedDB (never <code>localStorage</code>). On Android, hardware-backed Android Keystore / StrongBox parity is defined in <code>feature/security/PdfSecurityKeystorePolicy.kt</code>.
                </p>
              </div>
            </div>
          )}
        </div>
      </aside>
    </div>
  );
}
