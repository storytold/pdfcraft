import React from 'react';
import { Download, Trash2, X } from 'lucide-react';
import type { DocAnnotations, SelectedAnnotationRef } from '../types';

const PALETTE = ['#147AF3', '#D7373F', '#18864B', '#F2A93B', '#FFE066', '#8CE99A', '#74C0FC', '#111111'];

interface AnnotationInspectorProps {
  selected: SelectedAnnotationRef;
  annotations: DocAnnotations;
  onUpdate: (updater: (prev: DocAnnotations) => DocAnnotations) => void;
  onDelete: (ref: SelectedAnnotationRef) => void;
  onClose: () => void;
  onDownloadAttachment?: (id: string) => void;
}

export function AnnotationInspector({
  selected,
  annotations,
  onUpdate,
  onDelete,
  onClose,
  onDownloadAttachment,
}: AnnotationInspectorProps) {
  let label = 'Annotation';
  let currentColor: string | undefined;
  let currentOpacity: number | undefined;
  let currentWidth: number | undefined;
  let currentText: string | undefined;

  if (selected.kind === 'markup') {
    const item = annotations.markups.find((m) => m.id === selected.id);
    if (!item) return null;
    label = item.kind === 'squiggly' ? 'Squiggly' : item.kind[0].toUpperCase() + item.kind.slice(1);
    currentColor = item.color;
    currentOpacity = item.opacity;
  } else if (selected.kind === 'ink') {
    const item = annotations.inks.find((i) => i.id === selected.id);
    if (!item) return null;
    label = 'Ink stroke';
    currentColor = item.color;
    currentOpacity = item.opacity;
    currentWidth = item.width;
  } else if (selected.kind === 'shape') {
    const item = (annotations.shapes ?? []).find((s) => s.id === selected.id);
    if (!item) return null;
    label = item.kind === 'rect' ? 'Rectangle' : item.kind[0].toUpperCase() + item.kind.slice(1);
    currentColor = item.color;
    currentOpacity = item.opacity;
    currentWidth = item.strokeWidth;
  } else if (selected.kind === 'text') {
    const item = annotations.texts.find((t) => t.id === selected.id);
    if (!item) return null;
    label = 'Free text';
    currentColor = item.color;
    currentText = item.text;
  } else if (selected.kind === 'attachment') {
    const item = (annotations.attachments ?? []).find((a) => a.id === selected.id);
    if (!item) return null;
    label = item.name;
  } else if (selected.kind === 'audio') {
    const item = (annotations.audioNotes ?? []).find((a) => a.id === selected.id);
    if (!item) return null;
    label = 'Audio note';
    currentText = item.label;
  } else if (selected.kind === 'fillSign') {
    const item = annotations.fillSigns.find((f) => f.id === selected.id);
    if (!item) return null;
    label = item.kind === 'signature' ? 'Signature' : 'Fill & Sign';
    currentColor = item.kind !== 'signature' ? item.color : undefined;
  } else if (selected.kind === 'comment') {
    const item = annotations.comments.find((c) => c.id === selected.id);
    if (!item) return null;
    label = 'Sticky note';
    currentText = item.text;
  }

  const updateColor = (color: string) => {
    onUpdate((p) => {
      if (selected.kind === 'markup') {
        return { ...p, markups: p.markups.map((m) => (m.id === selected.id ? { ...m, color } : m)) };
      }
      if (selected.kind === 'ink') {
        return { ...p, inks: p.inks.map((i) => (i.id === selected.id ? { ...i, color } : i)) };
      }
      if (selected.kind === 'shape') {
        return { ...p, shapes: (p.shapes ?? []).map((s) => (s.id === selected.id ? { ...s, color } : s)) };
      }
      if (selected.kind === 'text') {
        return { ...p, texts: p.texts.map((t) => (t.id === selected.id ? { ...t, color } : t)) };
      }
      if (selected.kind === 'fillSign') {
        return { ...p, fillSigns: p.fillSigns.map((f) => (f.id === selected.id ? { ...f, color } : f)) };
      }
      return p;
    });
  };

  const updateOpacity = (opacity: number) => {
    onUpdate((p) => {
      if (selected.kind === 'markup') {
        return { ...p, markups: p.markups.map((m) => (m.id === selected.id ? { ...m, opacity } : m)) };
      }
      if (selected.kind === 'ink') {
        return { ...p, inks: p.inks.map((i) => (i.id === selected.id ? { ...i, opacity } : i)) };
      }
      if (selected.kind === 'shape') {
        return { ...p, shapes: (p.shapes ?? []).map((s) => (s.id === selected.id ? { ...s, opacity } : s)) };
      }
      return p;
    });
  };

  const updateWidth = (w: number) => {
    onUpdate((p) => {
      if (selected.kind === 'ink') {
        return { ...p, inks: p.inks.map((i) => (i.id === selected.id ? { ...i, width: w } : i)) };
      }
      if (selected.kind === 'shape') {
        return { ...p, shapes: (p.shapes ?? []).map((s) => (s.id === selected.id ? { ...s, strokeWidth: w } : s)) };
      }
      return p;
    });
  };

  const updateText = (next: string) => {
    onUpdate((p) => {
      if (selected.kind === 'text') {
        return { ...p, texts: p.texts.map((t) => (t.id === selected.id ? { ...t, text: next } : t)) };
      }
      if (selected.kind === 'audio') {
        return {
          ...p,
          audioNotes: (p.audioNotes ?? []).map((a) => (a.id === selected.id ? { ...a, label: next } : a)),
        };
      }
      if (selected.kind === 'comment') {
        return { ...p, comments: p.comments.map((c) => (c.id === selected.id ? { ...c, text: next } : c)) };
      }
      return p;
    });
  };

  return (
    <div
      role="region"
      aria-label="Selected annotation inspector"
      className="no-print flex flex-wrap items-center gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 py-2 text-[12px]"
    >
      <span className="max-w-[140px] truncate font-semibold text-[var(--pc-text)]">{label}</span>

      {currentColor && (
        <div className="flex items-center gap-1">
          {PALETTE.map((c) => (
            <button
              key={c}
              type="button"
              aria-label={`Set color ${c}`}
              onClick={() => updateColor(c)}
              className="h-5 w-5 rounded-full border-2"
              style={{
                backgroundColor: c,
                borderColor: currentColor.toLowerCase() === c.toLowerCase() ? 'var(--pc-tool-accent)' : 'transparent',
              }}
            />
          ))}
        </div>
      )}

      {currentWidth !== undefined && (
        <label className="flex items-center gap-1.5 text-[var(--pc-text-secondary)]">
          <span>Width</span>
          <input
            type="range"
            min={1}
            max={12}
            step={0.5}
            value={currentWidth}
            onChange={(e) => updateWidth(Number(e.target.value))}
            className="w-20 accent-[#0265dc]"
          />
        </label>
      )}

      {currentOpacity !== undefined && (
        <label className="flex items-center gap-1.5 text-[var(--pc-text-secondary)]">
          <span>Opacity</span>
          <input
            type="range"
            min={0.15}
            max={1}
            step={0.05}
            value={currentOpacity}
            onChange={(e) => updateOpacity(Number(e.target.value))}
            className="w-20 accent-[#0265dc]"
          />
        </label>
      )}

      {currentText !== undefined && (
        <input
          type="text"
          value={currentText}
          aria-label="Edit annotation text"
          onChange={(e) => updateText(e.target.value)}
          className="h-7 min-w-[120px] flex-1 rounded-[6px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none sm:max-w-[240px]"
        />
      )}

      <div className="ml-auto flex items-center gap-1">
        {selected.kind === 'attachment' && onDownloadAttachment && (
          <button
            type="button"
            onClick={() => onDownloadAttachment(selected.id)}
            className="flex h-7 items-center gap-1 rounded-[6px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
          >
            <Download size={13} />
            <span>Save</span>
          </button>
        )}
        <button
          type="button"
          onClick={() => onDelete(selected)}
          aria-label="Delete selected annotation"
          className="flex h-7 items-center gap-1 rounded-[6px] bg-red-600/10 px-2 text-[12px] font-medium text-[var(--pc-red)] hover:bg-red-600/20"
        >
          <Trash2 size={13} />
          <span>Delete</span>
        </button>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close inspector"
          className="flex h-7 w-7 items-center justify-center rounded-[6px] text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
        >
          <X size={15} />
        </button>
      </div>
    </div>
  );
}
