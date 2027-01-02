import { useMemo, useState } from 'react';
import { ArchiveRestore, Cpu, FolderSync, Keyboard, Moon, ShieldCheck, Sun, Monitor, Trash2 } from 'lucide-react';
import type { AppPreferences, StoredDocMeta, ThemeChoice } from '../types';
import { formatBytes } from '../theme';

interface SettingsViewProps {
  prefs: AppPreferences;
  docs: StoredDocMeta[];
  onUpdate: (patch: Partial<AppPreferences>) => void;
  onClearLibrary: () => void;
  onOpenModelHub?: () => void;
  onOpenSync?: () => void;
  onOpenBackup?: () => void;
}

const THEME_OPTIONS: Array<{ id: ThemeChoice; label: string; Icon: typeof Sun }> = [
  { id: 'system', label: 'System', Icon: Monitor },
  { id: 'light', label: 'Light', Icon: Sun },
  { id: 'dark', label: 'Dark', Icon: Moon },
];

const SHORTCUTS = [
  { keys: '1 – 5', desc: 'Switch between Home, Documents, Create, Tools, and Settings' },
  { keys: '/', desc: 'Jump to document library search' },
  { keys: 'N', desc: 'Create a new PDF document' },
  { keys: 'Ctrl / Cmd + O', desc: 'Import a PDF from device storage' },
  { keys: 'Esc', desc: 'Close active viewer or open dialog' },
];

export function SettingsView({ prefs, docs, onUpdate, onClearLibrary, onOpenModelHub, onOpenSync, onOpenBackup }: SettingsViewProps) {
  const [confirmClear, setConfirmClear] = useState(false);
  const totalBytes = useMemo(() => docs.reduce((s, d) => s + (d.size || 0), 0), [docs]);

  return (
    <div className="flex h-full w-full flex-col bg-[var(--pc-home)]">
      <header className="flex h-16 shrink-0 items-center border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 sm:px-6">
        <h1 className="text-[20px] font-semibold tracking-tight text-[var(--pc-label)]">
          Settings
        </h1>
      </header>

      <div className="flex-1 overflow-y-auto pb-24 md:pb-10">
        <div className="mx-auto w-full max-w-3xl space-y-6 px-4 py-6 sm:px-6 lg:py-8">
          {/* Appearance */}
          <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5">
            <h2 className="text-[15.5px] font-semibold text-[var(--pc-label)]">Appearance</h2>
            <p className="mt-1 text-[13px] text-[var(--pc-text-secondary)]">
              Choose how PdfCraft adapts to your device theme.
            </p>
            <div className="mt-4 grid grid-cols-3 gap-2">
              {THEME_OPTIONS.map(({ id, label, Icon }) => {
                const active = prefs.theme === id;
                return (
                  <button
                    key={id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => onUpdate({ theme: id })}
                    className={`flex min-h-[48px] items-center justify-center gap-2 rounded-xl border text-[13.5px] font-medium transition-colors ${
                      active
                        ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                        : 'border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]'
                    }`}
                  >
                    <Icon size={16} />
                    <span>{label}</span>
                  </button>
                );
              })}
            </div>
          </section>

          {/* Reading & Authoring */}
          <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5 space-y-4">
            <h2 className="text-[15.5px] font-semibold text-[var(--pc-label)]">
              Reading &amp; authoring
            </h2>

            <div className="space-y-1.5">
              <label
                htmlFor="settings-author"
                className="block text-[13.5px] font-medium text-[var(--pc-text)]"
              >
                Author name for comments
              </label>
              <input
                id="settings-author"
                type="text"
                value={prefs.author}
                onChange={(e) => onUpdate({ author: e.target.value })}
                placeholder="Your name"
                className="h-11 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3.5 text-[14px] text-[var(--pc-text)] placeholder:text-[var(--pc-text-tertiary)] focus:border-[var(--pc-accent)] focus:bg-[var(--pc-surface)] focus:outline-none"
              />
            </div>

            <div className="divide-y divide-[var(--pc-divider)]">
              {(
                [
                  {
                    key: 'continuousScroll',
                    label: 'Continuous scrolling',
                    desc: 'Scroll vertically through every page instead of stepping page by page.',
                    checked: prefs.continuousScroll,
                  },
                  {
                    key: 'nightModePdf',
                    label: 'Night mode on PDF pages',
                    desc: 'Invert bright paper backgrounds when reading in dark environments.',
                    checked: prefs.nightModePdf,
                  },
                  {
                    key: 'showHitCount',
                    label: 'Show search hit count',
                    desc: 'Display the number of matching results inside the viewer search bar.',
                    checked: prefs.showHitCount,
                  },
                  {
                    key: 'gridView',
                    label: 'Default to grid layout',
                    desc: 'Show thumbnail cards instead of compact rows in Home and Documents.',
                    checked: prefs.gridView,
                  },
                ] as const
              ).map(({ key, label, desc, checked }) => (
                <label
                  key={key}
                  className="flex min-h-[56px] cursor-pointer items-center justify-between gap-4 py-3"
                >
                  <span className="min-w-0">
                    <span className="block text-[14px] font-medium text-[var(--pc-text)]">
                      {label}
                    </span>
                    <span className="block text-[12.5px] text-[var(--pc-text-secondary)]">
                      {desc}
                    </span>
                  </span>
                  <input
                    type="checkbox"
                    checked={checked}
                    onChange={(e) => onUpdate({ [key]: e.target.checked })}
                    className="h-5 w-5 shrink-0 accent-[var(--pc-accent)]"
                  />
                </label>
              ))}
            </div>
          </section>

          {/* Local Storage */}
          <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5">
            <h2 className="text-[15.5px] font-semibold text-[var(--pc-label)]">Local storage</h2>
            <p className="mt-1 tabular-nums text-[13.5px] text-[var(--pc-text-secondary)]">
              {docs.length} {docs.length === 1 ? 'document' : 'documents'} stored on this device
              {totalBytes > 0 ? ` · ${formatBytes(totalBytes)}` : ''}
            </p>
            {docs.length > 0 && (
              <button
                type="button"
                onClick={() => setConfirmClear(true)}
                className="mt-4 flex min-h-[42px] items-center gap-2 rounded-full bg-[var(--pc-red-soft)] px-4 text-[13.5px] font-semibold text-[var(--pc-red)] hover:opacity-90"
              >
                <Trash2 size={16} />
                <span>Clear local library</span>
              </button>
            )}
          </section>

          {/* Keyboard Shortcuts */}
          <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5">
            <h2 className="flex items-center gap-2 text-[15.5px] font-semibold text-[var(--pc-label)]">
              <Keyboard size={17} className="text-[var(--pc-accent)]" />
              <span>Keyboard shortcuts</span>
            </h2>
            <div className="mt-3 divide-y divide-[var(--pc-divider)]">
              {SHORTCUTS.map(({ keys, desc }) => (
                <div key={keys} className="flex items-center justify-between gap-4 py-2.5">
                  <span className="text-[13.5px] text-[var(--pc-text)]">{desc}</span>
                  <kbd className="shrink-0 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1 text-[12px] font-semibold text-[var(--pc-text)]">
                    {keys}
                  </kbd>
                </div>
              ))}
            </div>
          </section>

          {/* Privacy & Offline AI */}
          <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5">
            <div className="flex items-start gap-3">
              <ShieldCheck size={20} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
              <div>
                <h2 className="text-[15.5px] font-semibold text-[var(--pc-label)]">
                  Offline privacy &amp; local AI
                </h2>
                <p className="mt-1 text-[13.5px] leading-relaxed text-[var(--pc-text-secondary)]">
                  Documents stay inside local device storage. PdfCraft contains zero cloud AI
                  dependencies, zero analytics, and never downloads language models automatically.
                </p>
              </div>
            </div>
          </section>

          {onOpenModelHub && (
            <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5">
              <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
                <div className="flex items-start gap-3">
                  <Cpu size={20} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
                  <div>
                    <h2 className="text-[15.5px] font-semibold text-[var(--pc-label)]">
                      Local AI Model Hub
                    </h2>
                    <p className="mt-1 text-[13px] leading-relaxed text-[var(--pc-text-secondary)]">
                      Import, inspect, verify SHA-256, activate, or remove offline GGUF models. Discovery downloads remain off by default.
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={onOpenModelHub}
                  className="min-h-[42px] shrink-0 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 text-[13px] font-semibold text-[var(--pc-accent)] hover:bg-[var(--pc-accent-soft)]"
                >
                  Manage models
                </button>
              </div>
            </section>
          )}

          {onOpenSync && (
            <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5">
              <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
                <div className="flex items-start gap-3">
                  <FolderSync size={20} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
                  <div>
                    <h2 className="text-[15.5px] font-semibold text-[var(--pc-label)]">
                      User-managed document sync
                    </h2>
                    <p className="mt-1 text-[13.5px] leading-relaxed text-[var(--pc-text-secondary)]">
                      Disabled by default (local-only). Optionally connect a local folder (SAF / Syncthing) or your own HTTPS WebDAV / Nextcloud server. AI models are never synced.
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={onOpenSync}
                  className="min-h-[42px] shrink-0 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 text-[13px] font-semibold text-[var(--pc-accent)] hover:bg-[var(--pc-accent-soft)]"
                >
                  Manage sync
                </button>
              </div>
            </section>
          )}

          {onOpenBackup && (
            <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5">
              <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
                <div className="flex items-start gap-3">
                  <ArchiveRestore size={20} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
                  <div>
                    <h2 className="text-[15.5px] font-semibold text-[var(--pc-label)]">
                      Backup &amp; recovery
                    </h2>
                    <p className="mt-1 text-[13.5px] leading-relaxed text-[var(--pc-text-secondary)]">
                      Create encrypted local backups (.pcbak), verify SHA-256 integrity, preview contents, and selectively restore without silently overwriting current documents.
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={onOpenBackup}
                  className="min-h-[42px] shrink-0 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 text-[13px] font-semibold text-[var(--pc-accent)] hover:bg-[var(--pc-accent-soft)]"
                >
                  Manage backups
                </button>
              </div>
            </section>
          )}
        </div>
      </div>

      {confirmClear && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
          onClick={() => setConfirmClear(false)}
        >
          <div
            className="w-full max-w-sm rounded-3xl bg-[var(--pc-surface)] p-6 shadow-xl"
            onClick={(e) => e.stopPropagation()}
          >
            <h3 className="text-[18px] font-semibold text-[var(--pc-label)]">
              Clear local library?
            </h3>
            <p className="mt-2 text-[14px] text-[var(--pc-text-secondary)]">
              This moves all active documents to Recently deleted so you can recover or permanently
              remove them later.
            </p>
            <div className="mt-6 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setConfirmClear(false)}
                className="min-h-[44px] rounded-full px-4 text-[14px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => {
                  setConfirmClear(false);
                  onClearLibrary();
                }}
                className="min-h-[44px] rounded-full bg-[var(--pc-red-soft)] px-5 text-[14px] font-semibold text-[var(--pc-red)] hover:opacity-90"
              >
                Clear library
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
