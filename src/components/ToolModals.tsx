import React, { useEffect, useRef, useState } from 'react';
import {
  Camera,
  Check,
  Combine,
  Copy,
  Download,
  FileArchive,
  FileOutput,
  FileText,
  Image as ImageIcon,
  Info,
  Pencil,
  Printer,
  Star,
  Trash2,
  Upload,
  X,
} from 'lucide-react';
import type { AppPreferences, StoredDocMeta, ThemeChoice } from '../types';
import { formatBytes } from '../theme';
import {
  combinePdfs,
  compressPdfBytes,
  createPdfFromImages,
  createPdfFromText,
  downloadBytes,
  downloadDataUrl,
  extractPdfTexts,
  renderPageToDataUrl,
} from '../lib/pdfEngine';
import { loadDocBytes } from '../lib/storage';
import { SecurityAndSignaturesPanel } from './SecurityAndSignaturesPanel';
import { inferFormatFromFileName } from '../document/workspaceRouter';

interface ModalShellProps {
  title: string;
  onClose: () => void;
  children: React.ReactNode;
  maxWidth?: string;
}

export function ModalShell({ title, onClose, children, maxWidth = 'max-w-lg' }: ModalShellProps) {
  return (
    <div
      className="fixed inset-0 z-50 flex items-end justify-center bg-[var(--pc-scrim)] sm:items-center sm:p-4"
      onClick={onClose}
    >
      <div
        className={`flex max-h-[90vh] w-full ${maxWidth} flex-col overflow-hidden rounded-t-[20px] bg-[var(--pc-surface)] shadow-2xl sm:rounded-[16px]`}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex h-14 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-5">
          <h2 className="text-[18px] font-semibold text-[var(--pc-text)]">{title}</h2>
          <button
            type="button"
            onClick={onClose}
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
            aria-label="Close"
          >
            <X size={20} />
          </button>
        </div>
        <div className="flex-1 overflow-y-auto p-5">{children}</div>
      </div>
    </div>
  );
}

/* ---------------- Create PDF Modal ---------------- */
export function CreatePdfModal({
  onClose,
  onCreated,
}: {
  onClose: () => void;
  onCreated: (name: string, bytes: Uint8Array) => Promise<void>;
}) {
  const [mode, setMode] = useState<'text' | 'images'>('text');
  const [title, setTitle] = useState('');
  const [fileName, setFileName] = useState('Untitled.pdf');
  const [body, setBody] = useState('');
  const [images, setImages] = useState<Array<{ name: string; dataUrl: string }>>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  const handleImages = (files: FileList | null) => {
    if (!files) return;
    Array.from(files).forEach((f) => {
      if (!f.type.startsWith('image/')) return;
      const reader = new FileReader();
      reader.onload = () => {
        if (typeof reader.result === 'string') {
          setImages((prev) => [...prev, { name: f.name, dataUrl: reader.result as string }]);
        }
      };
      reader.readAsDataURL(f);
    });
  };

  const handleCreate = async () => {
    setError(null);
    setBusy(true);
    try {
      const safeName = (fileName.trim() || 'Untitled').replace(/\.pdf$/i, '') + '.pdf';
      if (mode === 'text') {
        const bytes = await createPdfFromText(title, body || ' ');
        await onCreated(safeName, bytes);
      } else {
        if (images.length === 0) {
          setError('Add at least one image.');
          setBusy(false);
          return;
        }
        const bytes = await createPdfFromImages(images.map((i) => i.dataUrl));
        await onCreated(safeName, bytes);
      }
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to create PDF.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalShell title="Create PDF" onClose={onClose}>
      <div className="mb-4 flex gap-2 rounded-[10px] bg-[var(--pc-surface-raised)] p-1">
        {(
          [
            ['text', 'From text', FileText],
            ['images', 'From images', ImageIcon],
          ] as const
        ).map(([k, label, Icon]) => (
          <button
            key={k}
            type="button"
            onClick={() => setMode(k)}
            className="flex flex-1 items-center justify-center gap-2 rounded-[8px] py-2 text-[14px] font-medium transition-colors"
            style={{
              backgroundColor: mode === k ? 'var(--pc-surface)' : 'transparent',
              color: mode === k ? 'var(--pc-text)' : 'var(--pc-text-secondary)',
            }}
          >
            <Icon size={16} />
            {label}
          </button>
        ))}
      </div>

      <label className="block text-[13px] font-medium text-[var(--pc-text-secondary)]">
        File name
      </label>
      <input
        type="text"
        value={fileName}
        onChange={(e) => setFileName(e.target.value)}
        className="mt-1 mb-4 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[15px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
      />

      {mode === 'text' ? (
        <>
          <label className="block text-[13px] font-medium text-[var(--pc-text-secondary)]">
            Heading (optional)
          </label>
          <input
            type="text"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder="Document title"
            className="mt-1 mb-3 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[15px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
          />
          <label className="block text-[13px] font-medium text-[var(--pc-text-secondary)]">
            Content
          </label>
          <textarea
            value={body}
            onChange={(e) => setBody(e.target.value)}
            rows={7}
            placeholder="Type or paste text to turn into a PDF..."
            className="mt-1 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[14px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
          />
        </>
      ) : (
        <div>
          <input
            ref={fileRef}
            type="file"
            accept="image/png,image/jpeg,image/webp"
            multiple
            className="hidden"
            onChange={(e) => handleImages(e.target.files)}
          />
          <button
            type="button"
            onClick={() => fileRef.current?.click()}
            className="flex w-full items-center justify-center gap-2 rounded-[10px] border border-dashed border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] py-6 text-[14px] font-medium text-[var(--pc-text)] hover:border-[var(--pc-accent)]"
          >
            <Upload size={18} />
            Choose PNG or JPEG images
          </button>
          {images.length > 0 && (
            <div className="mt-3 grid grid-cols-3 gap-2">
              {images.map((img, i) => (
                <div key={`${img.name}-${i}`} className="relative overflow-hidden rounded-[6px] border border-[var(--pc-divider)]">
                  <img src={img.dataUrl} alt={img.name} className="aspect-square w-full object-cover" />
                  <button
                    type="button"
                    onClick={() => setImages((prev) => prev.filter((_, idx) => idx !== i))}
                    className="absolute top-1 right-1 flex h-6 w-6 items-center justify-center rounded-full bg-black/70 text-white"
                    aria-label="Remove image"
                  >
                    <X size={13} />
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {error && <p className="mt-3 text-[13px] text-[var(--pc-red)]">{error}</p>}

      <div className="mt-5 flex justify-end gap-2">
        <button
          type="button"
          onClick={onClose}
          className="rounded-full px-4 py-2 text-[14px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
        >
          Cancel
        </button>
        <button
          type="button"
          disabled={busy}
          onClick={handleCreate}
          className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white disabled:opacity-50"
        >
          {busy ? 'Creating…' : 'Create'}
        </button>
      </div>
    </ModalShell>
  );
}

/* ---------------- Scan Modal (Camera + Upload) ---------------- */
export function ScanModal({
  onClose,
  onCreated,
}: {
  onClose: () => void;
  onCreated: (name: string, bytes: Uint8Array) => Promise<void>;
}) {
  const videoRef = useRef<HTMLVideoElement>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const uploadRef = useRef<HTMLInputElement>(null);
  const [pages, setPages] = useState<string[]>([]);
  const [cameraError, setCameraError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    navigator.mediaDevices
      ?.getUserMedia({ video: { facingMode: 'environment' } })
      .then((stream) => {
        if (!active) {
          stream.getTracks().forEach((t) => t.stop());
          return;
        }
        streamRef.current = stream;
        if (videoRef.current) videoRef.current.srcObject = stream;
      })
      .catch(() => {
        if (active) setCameraError('Camera access unavailable. You can upload photos of pages instead.');
      });
    return () => {
      active = false;
      streamRef.current?.getTracks().forEach((t) => t.stop());
    };
  }, []);

  const capture = () => {
    const v = videoRef.current;
    if (!v || !v.videoWidth) return;
    const c = document.createElement('canvas');
    c.width = v.videoWidth;
    c.height = v.videoHeight;
    const ctx = c.getContext('2d');
    if (ctx) {
      ctx.drawImage(v, 0, 0);
      setPages((prev) => [...prev, c.toDataURL('image/jpeg', 0.88)]);
    }
  };

  const handleUpload = (files: FileList | null) => {
    if (!files) return;
    Array.from(files).forEach((f) => {
      if (!f.type.startsWith('image/')) return;
      const reader = new FileReader();
      reader.onload = () => {
        if (typeof reader.result === 'string') setPages((prev) => [...prev, reader.result as string]);
      };
      reader.readAsDataURL(f);
    });
  };

  const saveScan = async () => {
    if (pages.length === 0) return;
    setBusy(true);
    try {
      const bytes = await createPdfFromImages(pages);
      const stamp = new Date().toISOString().slice(0, 10);
      await onCreated(`Scan ${stamp}.pdf`, bytes);
      onClose();
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalShell title="New scan" onClose={onClose}>
      <div className="overflow-hidden rounded-[12px] bg-black">
        {cameraError ? (
          <div className="flex flex-col items-center justify-center gap-3 px-6 py-12 text-center text-white/80">
            <Camera size={32} />
            <p className="text-[14px]">{cameraError}</p>
          </div>
        ) : (
          <video ref={videoRef} autoPlay playsInline muted className="aspect-[4/3] w-full object-cover" />
        )}
      </div>

      <div className="mt-3 flex flex-wrap items-center justify-center gap-3">
        {!cameraError && (
          <button
            type="button"
            onClick={capture}
            className="flex items-center gap-2 rounded-full bg-[var(--pc-button)] px-5 py-2.5 text-[14px] font-semibold text-white"
          >
            <Camera size={18} />
            Capture page
          </button>
        )}
        <input
          ref={uploadRef}
          type="file"
          accept="image/*"
          multiple
          className="hidden"
          onChange={(e) => handleUpload(e.target.files)}
        />
        <button
          type="button"
          onClick={() => uploadRef.current?.click()}
          className="flex items-center gap-2 rounded-full border border-[var(--pc-divider)] px-4 py-2 text-[14px] font-medium text-[var(--pc-text)]"
        >
          <Upload size={16} />
          Add photo
        </button>
      </div>

      {pages.length > 0 && (
        <div className="mt-4">
          <p className="mb-2 text-[13px] font-medium text-[var(--pc-text-secondary)]">
            {pages.length} {pages.length === 1 ? 'page' : 'pages'} captured
          </p>
          <div className="flex gap-2 overflow-x-auto pb-1">
            {pages.map((p, i) => (
              <div key={i} className="relative h-20 w-16 shrink-0 overflow-hidden rounded-[6px] border border-[var(--pc-divider)]">
                <img src={p} alt={`Page ${i + 1}`} className="h-full w-full object-cover" />
                <button
                  type="button"
                  onClick={() => setPages((prev) => prev.filter((_, idx) => idx !== i))}
                  className="absolute top-0.5 right-0.5 flex h-5 w-5 items-center justify-center rounded-full bg-black/70 text-white"
                  aria-label="Remove page"
                >
                  <X size={11} />
                </button>
              </div>
            ))}
          </div>
        </div>
      )}

      <div className="mt-5 flex justify-end gap-2">
        <button
          type="button"
          onClick={onClose}
          className="rounded-full px-4 py-2 text-[14px] font-medium text-[var(--pc-text)]"
        >
          Cancel
        </button>
        <button
          type="button"
          disabled={pages.length === 0 || busy}
          onClick={saveScan}
          className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white disabled:opacity-50"
        >
          {busy ? 'Saving…' : 'Save PDF'}
        </button>
      </div>
    </ModalShell>
  );
}

/* ---------------- Combine PDFs Modal ---------------- */
export function CombineModal({
  docs,
  initialSelectedIds,
  onClose,
  onCombined,
}: {
  docs: StoredDocMeta[];
  initialSelectedIds?: string[];
  onClose: () => void;
  onCombined: (name: string, bytes: Uint8Array) => Promise<void>;
}) {
  const [selected, setSelected] = useState<string[]>(initialSelectedIds ?? []);
  const [uploaded, setUploaded] = useState<Array<{ id: string; name: string; bytes: Uint8Array }>>([]);
  const [outputName, setOutputName] = useState('Combined.pdf');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  const toggle = (id: string) => {
    setSelected((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const handleUpload = async (files: FileList | null) => {
    if (!files) return;
    const added: Array<{ id: string; name: string; bytes: Uint8Array }> = [];
    for (const f of Array.from(files)) {
      if (f.type === 'application/pdf' || f.name.toLowerCase().endsWith('.pdf')) {
        const buf = await f.arrayBuffer();
        const id = `upload:${Date.now()}-${Math.random()}`;
        added.push({ id, name: f.name, bytes: new Uint8Array(buf) });
      }
    }
    if (added.length > 0) {
      setUploaded((prev) => [...prev, ...added]);
      setSelected((prev) => [...prev, ...added.map((a) => a.id)]);
    }
  };

  const runCombine = async () => {
    if (selected.length < 2) {
      setError('Choose at least 2 PDF files to combine.');
      return;
    }
    setError(null);
    setBusy(true);
    try {
      const byteList: Uint8Array[] = [];
      for (const id of selected) {
        if (id.startsWith('upload:')) {
          const item = uploaded.find((u) => u.id === id);
          if (item) byteList.push(item.bytes);
        } else {
          const b = await loadDocBytes(id);
          if (b) byteList.push(b);
        }
      }
      if (byteList.length < 2) throw new Error('Could not load selected PDFs.');
      const merged = await combinePdfs(byteList);
      const safeName = (outputName.trim() || 'Combined').replace(/\.pdf$/i, '') + '.pdf';
      await onCombined(safeName, merged);
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to combine PDFs.');
    } finally {
      setBusy(false);
    }
  };

  const allItems = [
    ...docs.map((d) => ({ id: d.id, name: d.name, size: d.size })),
    ...uploaded.map((u) => ({ id: u.id, name: u.name, size: u.bytes.byteLength })),
  ];

  return (
    <ModalShell title="Combine files" onClose={onClose}>
      <label className="block text-[13px] font-medium text-[var(--pc-text-secondary)]">
        Output file name
      </label>
      <input
        type="text"
        value={outputName}
        onChange={(e) => setOutputName(e.target.value)}
        className="mt-1 mb-4 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[15px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
      />

      <input
        ref={inputRef}
        type="file"
        accept="application/pdf,.pdf"
        multiple
        className="hidden"
        onChange={(e) => handleUpload(e.target.files)}
      />
      <button
        type="button"
        onClick={() => inputRef.current?.click()}
        className="mb-3 flex w-full items-center justify-center gap-2 rounded-[10px] border border-dashed border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] py-3 text-[14px] font-medium text-[var(--pc-text)] hover:border-[var(--pc-accent)]"
      >
        <Upload size={16} />
        Add PDFs from computer
      </button>

      <div className="max-h-60 divide-y divide-[var(--pc-divider)]/50 overflow-y-auto rounded-[10px] border border-[var(--pc-divider)]">
        {allItems.length === 0 ? (
          <div className="p-6 text-center text-[14px] text-[var(--pc-text-secondary)]">
            Add two or more PDF files to merge them.
          </div>
        ) : (
          allItems.map((item) => {
            const idx = selected.indexOf(item.id);
            const active = idx !== -1;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => toggle(item.id)}
                className="flex w-full items-center gap-3 px-3 py-2.5 text-left hover:bg-[var(--pc-surface-raised)]"
              >
                <span
                  className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full border-2 text-[12px] font-semibold"
                  style={{
                    borderColor: active ? 'var(--pc-tool-accent)' : 'var(--pc-text-secondary)',
                    backgroundColor: active ? 'var(--pc-tool-accent)' : 'transparent',
                    color: active ? '#fff' : 'transparent',
                  }}
                >
                  {active ? idx + 1 : ''}
                </span>
                <span className="flex-1 truncate text-[14px] text-[var(--pc-text)]">{item.name}</span>
                <span className="text-[12px] text-[var(--pc-text-tertiary)]">
                  {formatBytes(item.size)}
                </span>
              </button>
            );
          })
        )}
      </div>

      {error && <p className="mt-3 text-[13px] text-[var(--pc-red)]">{error}</p>}
      <div className="mt-5 flex justify-end gap-2">
        <button type="button" onClick={onClose} className="rounded-full px-4 py-2 text-[14px] font-medium text-[var(--pc-text)]">
          Cancel
        </button>
        <button
          type="button"
          disabled={busy || selected.length < 2}
          onClick={runCombine}
          className="flex items-center gap-1.5 rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white disabled:opacity-50"
        >
          <Combine size={16} />
          {busy ? 'Combining…' : 'Combine'}
        </button>
      </div>
    </ModalShell>
  );
}

/* ---------------- Compress PDF Modal ---------------- */
export function CompressModal({
  doc,
  onClose,
  onCreated,
}: {
  doc: StoredDocMeta;
  onClose: () => void;
  onCreated: (name: string, bytes: Uint8Array) => Promise<void>;
}) {
  const [level, setLevel] = useState<'low' | 'medium' | 'high'>('medium');
  const [busy, setBusy] = useState(false);
  const [resultMsg, setResultMsg] = useState<string | null>(null);

  const run = async () => {
    setBusy(true);
    setResultMsg(null);
    try {
      const src = await loadDocBytes(doc.id);
      if (!src) throw new Error('File not found.');
      const out = await compressPdfBytes(src, level);
      const outName = doc.name.replace(/\.pdf$/i, '') + ' (compressed).pdf';
      await onCreated(outName, out);
      const savedPct = Math.max(0, Math.round((1 - out.byteLength / Math.max(1, src.byteLength)) * 100));
      setResultMsg(
        `Saved ${formatBytes(out.byteLength)} (${savedPct > 0 ? `${savedPct}% smaller` : 'optimized'}).`
      );
      setTimeout(onClose, 900);
    } catch (e) {
      setResultMsg(e instanceof Error ? e.message : 'Compression failed.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalShell title="Compress PDF" onClose={onClose} maxWidth="max-w-md">
      <p className="text-[14px] text-[var(--pc-text-secondary)]">
        {doc.name} • {formatBytes(doc.size)}
      </p>
      <div className="mt-4 space-y-2">
        {(
          [
            ['low', 'Low compression', 'Keeps sharp text and vector graphics'],
            ['medium', 'Medium compression', 'Balances quality and smaller size'],
            ['high', 'High compression', 'Smallest file size for quick sharing'],
          ] as const
        ).map(([k, title, sub]) => (
          <button
            key={k}
            type="button"
            onClick={() => setLevel(k)}
            className="flex w-full items-center gap-3 rounded-[10px] border p-3 text-left transition-colors"
            style={{
              borderColor: level === k ? 'var(--pc-tool-accent)' : 'var(--pc-divider)',
              backgroundColor:
                level === k
                  ? 'color-mix(in srgb, var(--pc-tool-accent) 10%, transparent)'
                  : 'transparent',
            }}
          >
            <FileArchive
              size={20}
              style={{ color: level === k ? 'var(--pc-tool-accent)' : 'var(--pc-text-secondary)' }}
            />
            <div className="flex-1">
              <div className="text-[14px] font-semibold text-[var(--pc-text)]">{title}</div>
              <div className="text-[12px] text-[var(--pc-text-secondary)]">{sub}</div>
            </div>
            {level === k && <Check size={18} style={{ color: 'var(--pc-tool-accent)' }} />}
          </button>
        ))}
      </div>
      {resultMsg && <p className="mt-3 text-[13px] font-medium text-[var(--pc-accent)]">{resultMsg}</p>}
      <div className="mt-5 flex justify-end gap-2">
        <button type="button" onClick={onClose} className="rounded-full px-4 py-2 text-[14px] font-medium text-[var(--pc-text)]">
          Cancel
        </button>
        <button
          type="button"
          disabled={busy}
          onClick={run}
          className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white disabled:opacity-50"
        >
          {busy ? 'Compressing…' : 'Compress'}
        </button>
      </div>
    </ModalShell>
  );
}

/* ---------------- Export PDF Modal ---------------- */
export function ExportModal({
  doc,
  onClose,
}: {
  doc: StoredDocMeta;
  onClose: () => void;
}) {
  const [format, setFormat] = useState<'png' | 'jpeg' | 'txt' | 'html'>('png');
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string | null>(null);

  const runExport = async () => {
    setBusy(true);
    setStatus(null);
    try {
      const bytes = await loadDocBytes(doc.id);
      if (!bytes) throw new Error('File not found.');
      const base = doc.name.replace(/\.pdf$/i, '');

      if (format === 'txt' || format === 'html') {
        const texts = await extractPdfTexts(bytes);
        if (format === 'txt') {
          const joined = texts.map((t, i) => `--- Page ${i + 1} ---\n\n${t}`).join('\n\n');
          downloadBytes(new TextEncoder().encode(joined), `${base}.txt`, 'text/plain;charset=utf-8');
        } else {
          const esc = (s: string) =>
            s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
          const html = `<!doctype html><html><head><meta charset="utf-8"><title>${esc(base)}</title></head><body>${texts
            .map((t, i) => `<section><h2>Page ${i + 1}</h2><pre style="white-space:pre-wrap;font-family:inherit">${esc(t)}</pre></section>`)
            .join('<hr/>')}</body></html>`;
          downloadBytes(new TextEncoder().encode(html), `${base}.html`, 'text/html;charset=utf-8');
        }
        setStatus(`Exported ${base}.${format}`);
      } else {
        const count = Math.min(doc.pageCount || 1, 20);
        for (let i = 0; i < count; i++) {
          const url = await renderPageToDataUrl(
            bytes,
            i,
            2,
            format === 'png' ? 'image/png' : 'image/jpeg'
          );
          downloadDataUrl(url, `${base}-page-${i + 1}.${format}`);
        }
        setStatus(`Downloaded ${count} ${format.toUpperCase()} ${count === 1 ? 'image' : 'images'}.`);
      }
      setTimeout(onClose, 800);
    } catch (e) {
      setStatus(e instanceof Error ? e.message : 'Export failed.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalShell title="Export PDF" onClose={onClose} maxWidth="max-w-md">
      <p className="text-[14px] text-[var(--pc-text-secondary)]">
        Choose a format for <strong>{doc.name}</strong>
      </p>
      <div className="mt-4 space-y-2">
        {(
          [
            ['png', 'PNG images', 'Lossless image for each page'],
            ['jpeg', 'JPEG images', 'Compact image for each page'],
            ['txt', 'Plain text (.txt)', 'Extracted text from all pages'],
            ['html', 'Web page (.html)', 'Structured text formatted for browsers'],
          ] as const
        ).map(([k, title, sub]) => (
          <button
            key={k}
            type="button"
            onClick={() => setFormat(k)}
            className="flex w-full items-center gap-3 rounded-[10px] border p-3 text-left"
            style={{
              borderColor: format === k ? 'var(--pc-tool-accent)' : 'var(--pc-divider)',
              backgroundColor:
                format === k
                  ? 'color-mix(in srgb, var(--pc-tool-accent) 10%, transparent)'
                  : 'transparent',
            }}
          >
            <FileOutput
              size={20}
              style={{ color: format === k ? 'var(--pc-tool-accent)' : 'var(--pc-text-secondary)' }}
            />
            <div className="flex-1">
              <div className="text-[14px] font-semibold text-[var(--pc-text)]">{title}</div>
              <div className="text-[12px] text-[var(--pc-text-secondary)]">{sub}</div>
            </div>
            {format === k && <Check size={18} style={{ color: 'var(--pc-tool-accent)' }} />}
          </button>
        ))}
      </div>
      {status && <p className="mt-3 text-[13px] font-medium text-[var(--pc-accent)]">{status}</p>}
      <div className="mt-5 flex justify-end gap-2">
        <button type="button" onClick={onClose} className="rounded-full px-4 py-2 text-[14px] font-medium text-[var(--pc-text)]">
          Cancel
        </button>
        <button
          type="button"
          disabled={busy}
          onClick={runExport}
          className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white disabled:opacity-50"
        >
          {busy ? 'Exporting…' : 'Export'}
        </button>
      </div>
    </ModalShell>
  );
}

/* ---------------- Protect & Signatures Modal ---------------- */
export function ProtectInfoModal({
  doc,
  onClose,
}: {
  doc: StoredDocMeta;
  onClose: () => void;
}) {
  const [rawBytes, setRawBytes] = useState<Uint8Array | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    loadDocBytes(doc.id)
      .then((b) => {
        if (active) setRawBytes(b);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [doc.id]);

  useEffect(() => {
    if (!notice) return;
    const t = setTimeout(() => setNotice(null), 4000);
    return () => clearTimeout(t);
  }, [notice]);

  return (
    <>
      <SecurityAndSignaturesPanel
        docName={doc.name}
        rawBytes={rawBytes}
        initialTab="protect"
        onShowToast={(msg) => setNotice(msg)}
        onClose={onClose}
      />
      {notice && (
        <div
          role="status"
          className="fixed bottom-5 left-1/2 z-[60] -translate-x-1/2 rounded-full bg-neutral-900 px-4 py-2 text-[12.5px] text-white shadow-lg"
        >
          {notice}
        </div>
      )}
    </>
  );
}

/* ---------------- File Options Sheet ---------------- */
export function FileOptionsSheet({
  doc,
  onClose,
  onOpen,
  onToggleStar,
  onDuplicate,
  onRename,
  onExport,
  onConvertToPdf,
  onCompare,
  onDownload,
  onPrint,
  onDelete,
}: {
  doc: StoredDocMeta;
  onClose: () => void;
  onOpen: () => void;
  onToggleStar: () => void;
  onDuplicate: () => void;
  onRename: (newName: string) => void;
  onExport: () => void;
  onConvertToPdf?: () => void;
  onCompare?: () => void;
  onDownload: () => void;
  onPrint: () => void;
  onDelete: () => void;
}) {
  const dotIdx = doc.name.lastIndexOf('.');
  const rawExt = dotIdx > 0 ? doc.name.slice(dotIdx + 1).toLowerCase() : '';
  const inferredFmt = doc.format || inferFormatFromFileName(doc.name);
  const ext = rawExt || (inferredFmt === 'markdown' ? 'md' : inferredFmt);
  const isNonPdf = inferredFmt !== 'pdf';
  const unitLabel =
    inferredFmt === 'xlsx' || inferredFmt === 'ods'
      ? doc.pageCount === 1
        ? 'sheet'
        : 'sheets'
      : inferredFmt === 'pptx' || inferredFmt === 'odp'
        ? doc.pageCount === 1
          ? 'slide'
          : 'slides'
        : inferredFmt === 'epub'
          ? doc.pageCount === 1
            ? 'chapter'
            : 'chapters'
          : doc.pageCount === 1
            ? 'page'
            : 'pages';

  const extRegex = new RegExp(`\\.${ext.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`, 'i');
  const [renaming, setRenaming] = useState(false);
  const [nameInput, setNameInput] = useState(doc.name.replace(extRegex, ''));

  if (renaming) {
    return (
      <ModalShell title="Rename" onClose={onClose} maxWidth="max-w-sm">
        <input
          type="text"
          value={nameInput}
          onChange={(e) => setNameInput(e.target.value)}
          autoFocus
          className="w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[15px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
        />
        <div className="mt-5 flex justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="rounded-full px-4 py-2 text-[14px] font-medium text-[var(--pc-text)]"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={() => {
              const trimmed = nameInput.trim();
              if (trimmed) {
                onRename(extRegex.test(trimmed) ? trimmed : `${trimmed}.${ext}`);
              }
              onClose();
            }}
            className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white"
          >
            Save
          </button>
        </div>
      </ModalShell>
    );
  }

  const actions = [
    { label: 'Open', Icon: FileText, onClick: () => { onClose(); onOpen(); } },
    { label: doc.starred ? 'Unstar' : 'Star', Icon: Star, onClick: () => { onToggleStar(); onClose(); } },
    ...(isNonPdf && onConvertToPdf
      ? [{ label: 'Convert to PDF (background)', Icon: FileOutput, onClick: () => { onClose(); onConvertToPdf(); } }]
      : [{ label: 'Export as...', Icon: FileOutput, onClick: () => { onClose(); onExport(); } }]),
    ...(onCompare
      ? [{ label: 'Compare with…', Icon: Copy, onClick: () => { onClose(); onCompare(); } }]
      : []),
    { label: isNonPdf ? `Download ${ext.toUpperCase()}` : 'Download PDF', Icon: Download, onClick: () => { onDownload(); onClose(); } },
    { label: 'Print', Icon: Printer, onClick: () => { onClose(); onPrint(); } },
    { label: 'Rename', Icon: Pencil, onClick: () => setRenaming(true) },
    { label: 'Duplicate', Icon: Copy, onClick: () => { onDuplicate(); onClose(); } },
  ];

  return (
    <div
      className="fixed inset-0 z-50 flex items-end justify-center bg-[var(--pc-scrim)]"
      onClick={onClose}
    >
      <div
        className="w-full max-w-lg rounded-t-[20px] bg-[var(--pc-surface)] pb-5 pt-2 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="mx-auto mb-2 h-1 w-9 rounded-full bg-[var(--pc-handle)]" />
        <div className="border-b border-[var(--pc-divider)] px-5 pb-3">
          <div className="truncate text-[16px] font-semibold text-[var(--pc-text)]">{doc.name}</div>
          <div className="text-[12px] text-[var(--pc-text-tertiary)]">
            {ext.toUpperCase()} • {doc.pageCount} {unitLabel} • {formatBytes(doc.size)}
          </div>
        </div>
        {actions.map(({ label, Icon, onClick }) => (
          <button
            key={label}
            type="button"
            onClick={onClick}
            className="flex w-full items-center gap-4 px-5 py-3 text-[15px] text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            <Icon size={20} className="text-[var(--pc-icon)]" />
            <span>{label}</span>
          </button>
        ))}
        <div className="my-1 border-t border-[var(--pc-divider)]" />
        <button
          type="button"
          onClick={() => {
            onDelete();
            onClose();
          }}
          className="flex w-full items-center gap-4 px-5 py-3 text-[15px] text-[var(--pc-red)] hover:bg-[var(--pc-surface-raised)]"
        >
          <Trash2 size={20} />
          <span>Delete</span>
        </button>
      </div>
    </div>
  );
}

/* ---------------- Settings Modal ---------------- */
export function SettingsModal({
  prefs,
  onUpdate,
  onClose,
}: {
  prefs: AppPreferences;
  onUpdate: (patch: Partial<AppPreferences>) => void;
  onClose: () => void;
}) {
  return (
    <ModalShell title="Settings" onClose={onClose} maxWidth="max-w-md">
      <div className="space-y-6">
        <section>
          <h3 className="text-[13px] font-semibold tracking-wide text-[var(--pc-text-secondary)] uppercase">
            Theme
          </h3>
          <div className="mt-2 flex gap-2">
            {(
              [
                ['system', 'System'],
                ['light', 'Light'],
                ['dark', 'Dark'],
              ] as Array<[ThemeChoice, string]>
            ).map(([k, label]) => (
              <button
                key={k}
                type="button"
                onClick={() => onUpdate({ theme: k })}
                className="flex-1 rounded-[8px] border py-2 text-[14px] font-medium"
                style={{
                  borderColor: prefs.theme === k ? 'var(--pc-tool-accent)' : 'var(--pc-divider)',
                  backgroundColor:
                    prefs.theme === k
                      ? 'color-mix(in srgb, var(--pc-tool-accent) 12%, transparent)'
                      : 'transparent',
                  color: prefs.theme === k ? 'var(--pc-tool-accent)' : 'var(--pc-text)',
                }}
              >
                {label}
              </button>
            ))}
          </div>
        </section>

        <section>
          <label className="block text-[13px] font-semibold tracking-wide text-[var(--pc-text-secondary)] uppercase">
            Your name on comments
          </label>
          <input
            type="text"
            value={prefs.author}
            onChange={(e) => onUpdate({ author: e.target.value })}
            placeholder="Your name"
            className="mt-2 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[15px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
          />
        </section>

        <section className="space-y-3">
          <h3 className="text-[13px] font-semibold tracking-wide text-[var(--pc-text-secondary)] uppercase">
            Viewer
          </h3>
          <label className="flex cursor-pointer items-center justify-between">
            <span className="text-[15px] text-[var(--pc-text)]">Continuous scrolling</span>
            <input
              type="checkbox"
              checked={prefs.continuousScroll}
              onChange={(e) => onUpdate({ continuousScroll: e.target.checked })}
              className="h-4 w-4 accent-[#0265dc]"
            />
          </label>
          <label className="flex cursor-pointer items-center justify-between">
            <span className="text-[15px] text-[var(--pc-text)]">Night mode on pages</span>
            <input
              type="checkbox"
              checked={prefs.nightModePdf}
              onChange={(e) => onUpdate({ nightModePdf: e.target.checked })}
              className="h-4 w-4 accent-[#0265dc]"
            />
          </label>
          <label className="flex cursor-pointer items-center justify-between">
            <span className="text-[15px] text-[var(--pc-text)]">Show search hit count</span>
            <input
              type="checkbox"
              checked={prefs.showHitCount}
              onChange={(e) => onUpdate({ showHitCount: e.target.checked })}
              className="h-4 w-4 accent-[#0265dc]"
            />
          </label>
        </section>

        <section className="border-t border-[var(--pc-divider)] pt-4">
          <div className="flex items-center gap-3">
            <img src="/pdfcraft-icon.png" alt="" className="h-10 w-10 rounded-[8px]" />
            <div>
              <div className="text-[15px] font-semibold text-[var(--pc-text)]">PdfCraft</div>
              <div className="text-[12px] text-[var(--pc-text-secondary)]">
                Version 0.18.0 • Offline-first browser PDF reader &amp; editor
              </div>
            </div>
          </div>
          <p className="mt-3 text-[12px] leading-[18px] text-[var(--pc-text-tertiary)]">
            Documents are stored locally in your browser&apos;s IndexedDB and never leave your device.
            Uses open-source Inter &amp; Dancing Script fonts (OFL-1.1), Lucide icons (ISC), pdfjs-dist,
            and pdf-lib.
          </p>
        </section>
      </div>
    </ModalShell>
  );
}
