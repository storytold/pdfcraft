import React, { useState } from 'react';
import { ExternalLink, Eye, EyeOff, Lock, ShieldAlert, X } from 'lucide-react';
import type { LinkSafetyResult } from '../reader/readerModel';

interface PasswordUnlockDialogProps {
  docName: string;
  errorMessage?: string | null;
  onUnlock: (password: string) => void;
  onCancel: () => void;
}

export function PasswordUnlockDialog({
  docName,
  errorMessage,
  onUnlock,
  onCancel,
}: PasswordUnlockDialogProps) {
  const [password, setPassword] = useState('');
  const [show, setShow] = useState(false);

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!password) return;
    onUnlock(password);
  };

  return (
    <div className="flex h-full w-full items-center justify-center bg-[var(--pc-desk)] p-4">
      <form
        onSubmit={handleSubmit}
        className="w-full max-w-sm rounded-[20px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-xl"
      >
        <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]">
          <Lock size={22} />
        </div>
        <h2 className="mt-4 text-[18px] font-semibold text-[var(--pc-label)]">Password required</h2>
        <p className="mt-1 truncate text-[13.5px] text-[var(--pc-text-secondary)]">{docName}</p>
        <p className="mt-2 text-[13px] text-[var(--pc-text-secondary)]">
          This PDF is encrypted. Enter its password to open it locally. Your password is never stored.
        </p>

        <div className="relative mt-4">
          <input
            type={show ? 'text' : 'password'}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder="Enter password"
            aria-label="PDF password"
            autoFocus
            className="h-11 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] pr-11 pl-3.5 text-[14.5px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:bg-[var(--pc-surface)] focus:outline-none"
          />
          <button
            type="button"
            onClick={() => setShow((v) => !v)}
            aria-label={show ? 'Hide password' : 'Show password'}
            className="absolute top-1.5 right-1.5 flex h-8 w-8 items-center justify-center rounded-lg text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
          >
            {show ? <EyeOff size={16} /> : <Eye size={16} />}
          </button>
        </div>

        {errorMessage && (
          <p role="alert" className="mt-2 text-[12.5px] font-medium text-[var(--pc-red)]">
            {errorMessage}
          </p>
        )}

        <div className="mt-5 flex justify-end gap-2">
          <button
            type="button"
            onClick={onCancel}
            className="min-h-[40px] rounded-full px-4 text-[14px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={!password}
            className="min-h-[40px] rounded-full bg-[var(--pc-button)] px-5 text-[14px] font-semibold text-white disabled:opacity-40"
          >
            Unlock
          </button>
        </div>
      </form>
    </div>
  );
}

interface ExternalLinkDialogProps {
  link: LinkSafetyResult;
  onConfirm: (url: string) => void;
  onClose: () => void;
}

export function ExternalLinkDialog({ link, onConfirm, onClose }: ExternalLinkDialogProps) {
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
      onClick={onClose}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={link.allowed ? 'Open external link' : 'Blocked link'}
        className="w-full max-w-md rounded-[20px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <div
              className={`flex h-10 w-10 items-center justify-center rounded-xl ${
                link.allowed
                  ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                  : 'bg-[#fef2f2] text-[var(--pc-red)]'
              }`}
            >
              {link.allowed ? <ExternalLink size={18} /> : <ShieldAlert size={18} />}
            </div>
            <h3 className="text-[16.5px] font-semibold text-[var(--pc-label)]">
              {link.allowed ? 'Open external link?' : 'Unsafe link blocked'}
            </h3>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close"
            className="flex h-8 w-8 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={18} />
          </button>
        </div>

        <p className="mt-3 break-all rounded-xl bg-[var(--pc-surface-raised)] p-3 font-mono text-[12px] text-[var(--pc-text)]">
          {link.normalizedUrl}
        </p>

        {link.allowed ? (
          <p className="mt-2.5 text-[13px] text-[var(--pc-text-secondary)]">
            This link opens outside PdfCraft. Continue only if you trust the destination.
          </p>
        ) : (
          <p className="mt-2.5 text-[13px] font-medium text-[var(--pc-red)]">
            {link.reason}
          </p>
        )}

        <div className="mt-5 flex justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="min-h-[40px] rounded-full px-4 text-[14px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            {link.allowed ? 'Cancel' : 'Dismiss'}
          </button>
          {link.allowed && (
            <button
              type="button"
              onClick={() => onConfirm(link.normalizedUrl)}
              className="min-h-[40px] rounded-full bg-[var(--pc-button)] px-5 text-[14px] font-semibold text-white"
            >
              Open link
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
