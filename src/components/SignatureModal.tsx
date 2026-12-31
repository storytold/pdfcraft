import React, { useRef, useState } from 'react';
import { Eraser, PenLine, Type } from 'lucide-react';
import { ModalShell } from './ToolModals';

interface SignatureModalProps {
  onClose: () => void;
  onSave: (dataUrl: string) => void;
}

const INK_COLORS = ['#111111', '#0265DC', '#C9302C'];

export function SignatureModal({ onClose, onSave }: SignatureModalProps) {
  const [mode, setMode] = useState<'draw' | 'type'>('draw');
  const [typed, setTyped] = useState('');
  const [color, setColor] = useState(INK_COLORS[0]);
  const [hasStroke, setHasStroke] = useState(false);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const drawingRef = useRef(false);

  const getPos = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    return {
      x: ((e.clientX - rect.left) / rect.width) * e.currentTarget.width,
      y: ((e.clientY - rect.top) / rect.height) * e.currentTarget.height,
    };
  };

  const clear = () => {
    const c = canvasRef.current;
    if (!c) return;
    const ctx = c.getContext('2d');
    ctx?.clearRect(0, 0, c.width, c.height);
    setHasStroke(false);
  };

  const handleSave = () => {
    if (mode === 'draw') {
      const c = canvasRef.current;
      if (!c || !hasStroke) return;
      onSave(c.toDataURL('image/png'));
      onClose();
      return;
    }
    const text = typed.trim();
    if (!text) return;
    const c = document.createElement('canvas');
    c.width = 520;
    c.height = 160;
    const ctx = c.getContext('2d');
    if (ctx) {
      ctx.font = 'italic 76px "Dancing Script", cursive';
      ctx.fillStyle = color;
      ctx.textBaseline = 'middle';
      ctx.fillText(text, 20, 82);
    }
    onSave(c.toDataURL('image/png'));
    onClose();
  };

  return (
    <ModalShell title="Create signature" onClose={onClose} maxWidth="max-w-md">
      <div className="mb-3 flex gap-2 rounded-[10px] bg-[var(--pc-surface-raised)] p-1">
        <button
          type="button"
          onClick={() => setMode('draw')}
          className="flex flex-1 items-center justify-center gap-1.5 rounded-[8px] py-2 text-[14px] font-medium"
          style={{
            backgroundColor: mode === 'draw' ? 'var(--pc-surface)' : 'transparent',
            color: mode === 'draw' ? 'var(--pc-text)' : 'var(--pc-text-secondary)',
          }}
        >
          <PenLine size={16} />
          Draw
        </button>
        <button
          type="button"
          onClick={() => setMode('type')}
          className="flex flex-1 items-center justify-center gap-1.5 rounded-[8px] py-2 text-[14px] font-medium"
          style={{
            backgroundColor: mode === 'type' ? 'var(--pc-surface)' : 'transparent',
            color: mode === 'type' ? 'var(--pc-text)' : 'var(--pc-text-secondary)',
          }}
        >
          <Type size={16} />
          Type
        </button>
      </div>

      {mode === 'draw' ? (
        <div className="relative rounded-[10px] border border-[var(--pc-divider)] bg-white">
          <canvas
            ref={canvasRef}
            width={520}
            height={180}
            className="h-44 w-full cursor-crosshair touch-none"
            onPointerDown={(e) => {
              const ctx = e.currentTarget.getContext('2d');
              if (!ctx) return;
              const p = getPos(e);
              drawingRef.current = true;
              e.currentTarget.setPointerCapture(e.pointerId);
              ctx.strokeStyle = color;
              ctx.lineWidth = 4;
              ctx.lineCap = 'round';
              ctx.lineJoin = 'round';
              ctx.beginPath();
              ctx.moveTo(p.x, p.y);
            }}
            onPointerMove={(e) => {
              if (!drawingRef.current) return;
              const ctx = e.currentTarget.getContext('2d');
              if (!ctx) return;
              const p = getPos(e);
              ctx.lineTo(p.x, p.y);
              ctx.stroke();
              setHasStroke(true);
            }}
            onPointerUp={() => {
              drawingRef.current = false;
            }}
          />
          <button
            type="button"
            onClick={clear}
            className="absolute top-2 right-2 flex items-center gap-1 rounded-full bg-neutral-100 px-2.5 py-1 text-[12px] font-medium text-neutral-700 hover:bg-neutral-200"
          >
            <Eraser size={13} />
            Clear
          </button>
        </div>
      ) : (
        <div className="rounded-[10px] border border-[var(--pc-divider)] bg-white p-4">
          <input
            type="text"
            value={typed}
            onChange={(e) => setTyped(e.target.value)}
            placeholder="Your signature"
            autoFocus
            className="font-signature w-full bg-transparent text-center text-[42px] focus:outline-none"
            style={{ color }}
          />
        </div>
      )}

      <div className="mt-4 flex items-center justify-between">
        <div className="flex items-center gap-2">
          {INK_COLORS.map((c) => (
            <button
              key={c}
              type="button"
              onClick={() => setColor(c)}
              className="h-7 w-7 rounded-full border-2"
              style={{
                backgroundColor: c,
                borderColor: color === c ? 'var(--pc-tool-accent)' : 'transparent',
              }}
              aria-label={`Signature color ${c}`}
            />
          ))}
        </div>
        <div className="flex gap-2">
          <button type="button" onClick={onClose} className="rounded-full px-4 py-2 text-[14px] font-medium text-[var(--pc-text)]">
            Cancel
          </button>
          <button
            type="button"
            disabled={mode === 'draw' ? !hasStroke : !typed.trim()}
            onClick={handleSave}
            className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white disabled:opacity-50"
          >
            Use signature
          </button>
        </div>
      </div>
    </ModalShell>
  );
}
