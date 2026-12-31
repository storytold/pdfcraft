import React, { useEffect, useRef, useState } from 'react';
import { Trash2 } from 'lucide-react';
import type { PDFDocumentProxy } from 'pdfjs-dist';
import { clampCanvasDimensions } from '../lib/pdfCore';
import {
  clampObjectRect,
  expandTemplateTokens,
  formatPageNumberLabel,
  type EditObject,
  type EditWorkspaceState,
} from '../editor/editModel';

interface EditWorkspaceObjectsCanvasProps {
  pdfDoc: PDFDocumentProxy | null;
  state: EditWorkspaceState;
  activePageIndex: number;
  selectedObjectId: string | null;
  onSelectObject: (id: string | null) => void;
  onUpdateObject: (id: string, patch: Partial<EditObject>) => void;
  onDeleteObject: (id: string) => void;
}

type DragMode =
  | { kind: 'move'; id: string; startX: number; startY: number; origX: number; origY: number; origW: number; origH: number }
  | { kind: 'resize'; id: string; startX: number; startY: number; origX: number; origY: number; origW: number; origH: number };

export function EditWorkspaceObjectsCanvas({
  pdfDoc,
  state,
  activePageIndex,
  selectedObjectId,
  onSelectObject,
  onUpdateObject,
  onDeleteObject,
}: EditWorkspaceObjectsCanvasProps) {
  const stageRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [boxSize, setBoxSize] = useState<{ w: number; h: number }>({ w: 420, h: 544 });
  const dragRef = useRef<DragMode | null>(null);

  const planItem = state.plan[activePageIndex];
  const pageCount = state.plan.length;
  const pageObjects = state.objects.filter((o) => o.pageIndex === activePageIndex);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    if (!planItem || planItem.kind === 'blank' || !pdfDoc) {
      const ctx = canvas.getContext('2d');
      canvas.width = 420;
      canvas.height = 544;
      setBoxSize({ w: 420, h: 544 });
      if (ctx) {
        ctx.fillStyle = '#ffffff';
        ctx.fillRect(0, 0, canvas.width, canvas.height);
      }
      return;
    }

    let cancelled = false;
    let renderTask: { cancel: () => void; promise: Promise<void> } | null = null;
    (async () => {
      try {
        const page = await pdfDoc.getPage(planItem.sourceIndex + 1);
        if (cancelled) return;
        const rot = (((page.rotate + planItem.rotateDelta) % 360) + 360) % 360;
        const baseVp = page.getViewport({ scale: 1, rotation: rot });
        const maxW = Math.min(540, Math.max(260, window.innerWidth < 768 ? window.innerWidth - 48 : 520));
        const fitScale = maxW / Math.max(1, baseVp.width);
        const dispVp = page.getViewport({ scale: fitScale, rotation: rot });
        const dpr = Math.min(window.devicePixelRatio || 1, 2);
        const dims = clampCanvasDimensions(dispVp.width * dpr, dispVp.height * dpr, 2048, 2048 * 2048);
        const renderVp = page.getViewport({
          scale: fitScale * dpr * dims.clampedScaleFactor,
          rotation: rot,
        });
        canvas.width = dims.width;
        canvas.height = dims.height;
        setBoxSize({ w: Math.round(dispVp.width), h: Math.round(dispVp.height) });
        const ctx = canvas.getContext('2d');
        if (ctx) {
          ctx.fillStyle = '#ffffff';
          ctx.fillRect(0, 0, canvas.width, canvas.height);
          renderTask = page.render({ canvasContext: ctx, viewport: renderVp });
          await renderTask.promise;
        }
        page.cleanup();
      } catch {
        // Render cancelled
      }
    })();

    return () => {
      cancelled = true;
      try {
        renderTask?.cancel();
      } catch {
        // ignore
      }
    };
  }, [pdfDoc, planItem?.kind, planItem?.kind === 'source' ? planItem.sourceIndex : -1, planItem?.rotateDelta]);

  useEffect(() => {
    return () => {
      if (canvasRef.current) {
        canvasRef.current.width = 0;
        canvasRef.current.height = 0;
      }
    };
  }, []);

  const handlePointerMove = (e: React.PointerEvent) => {
    const drag = dragRef.current;
    const stage = stageRef.current;
    if (!drag || !stage) return;
    const rect = stage.getBoundingClientRect();
    const dx = (e.clientX - drag.startX) / Math.max(1, rect.width);
    const dy = (e.clientY - drag.startY) / Math.max(1, rect.height);
    if (drag.kind === 'move') {
      const clamped = clampObjectRect(drag.origX + dx, drag.origY + dy, drag.origW, drag.origH);
      onUpdateObject(drag.id, clamped);
    } else {
      const clamped = clampObjectRect(drag.origX, drag.origY, drag.origW + dx, drag.origH + dy);
      onUpdateObject(drag.id, clamped);
    }
  };

  const handlePointerUp = () => {
    dragRef.current = null;
  };

  const beginDrag = (e: React.PointerEvent, obj: EditObject, kind: 'move' | 'resize') => {
    e.stopPropagation();
    onSelectObject(obj.id);
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    dragRef.current = {
      kind,
      id: obj.id,
      startX: e.clientX,
      startY: e.clientY,
      origX: obj.x,
      origY: obj.y,
      origW: obj.w,
      origH: obj.h,
    };
  };

  const hasCrop =
    state.cropAll.top > 0 ||
    state.cropAll.right > 0 ||
    state.cropAll.bottom > 0 ||
    state.cropAll.left > 0;

  const wmApplies =
    state.watermark.enabled &&
    state.watermark.text.trim().length > 0 &&
    (state.watermark.scope === 'all' || activePageIndex === activePageIndex);

  const hf = state.headerFooter;
  const hfApplies = hf.enabled && !(hf.skipFirstPage && activePageIndex === 0);
  const pn = state.pageNumbers;
  const pnApplies = pn.enabled && !(pn.skipFirstPage && activePageIndex === 0);
  const todayStr = new Date().toISOString().slice(0, 10);

  return (
    <div className="flex flex-col items-center">
      <div
        ref={stageRef}
        data-testid="edit-preview-stage"
        className="relative select-none overflow-hidden rounded-[6px] bg-white shadow-lg ring-1 ring-black/10"
        style={{ width: `${boxSize.w}px`, height: `${boxSize.h}px`, touchAction: 'none' }}
        onPointerDown={() => onSelectObject(null)}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerUp}
      >
        <canvas
          ref={canvasRef}
          className="block h-full w-full"
          aria-label={`Edit preview page ${activePageIndex + 1}`}
        />

        {/* Crop preview overlay */}
        {hasCrop && (
          <div
            className="pointer-events-none absolute border-2 border-dashed border-[#0265dc] bg-[#0265dc]/10"
            style={{
              top: `${state.cropAll.top}%`,
              right: `${state.cropAll.right}%`,
              bottom: `${state.cropAll.bottom}%`,
              left: `${state.cropAll.left}%`,
            }}
          />
        )}

        {/* Watermark live preview */}
        {wmApplies && (
          <div className="pointer-events-none absolute inset-0 flex items-center justify-center overflow-hidden">
            <span
              className="whitespace-nowrap font-bold tracking-wide"
              style={{
                color: state.watermark.color,
                opacity: state.watermark.opacity,
                fontSize: `${Math.max(12, Math.round(state.watermark.fontSize * (boxSize.w / 612)))}px`,
                transform: `rotate(${-state.watermark.rotationDeg}deg)`,
              }}
            >
              {state.watermark.text}
            </span>
          </div>
        )}

        {/* Header & Footer live preview */}
        {hfApplies && (
          <>
            <div
              className="pointer-events-none absolute right-4 left-4 flex justify-between text-[10px]"
              style={{
                top: `${Math.round((hf.marginPt / 792) * boxSize.h)}px`,
                color: hf.color,
              }}
            >
              <span>{expandTemplateTokens(hf.headerLeft, activePageIndex + 1, pageCount, todayStr)}</span>
              <span>{expandTemplateTokens(hf.headerCenter, activePageIndex + 1, pageCount, todayStr)}</span>
              <span>{expandTemplateTokens(hf.headerRight, activePageIndex + 1, pageCount, todayStr)}</span>
            </div>
            <div
              className="pointer-events-none absolute right-4 left-4 flex justify-between text-[10px]"
              style={{
                bottom: `${Math.round((hf.marginPt / 792) * boxSize.h)}px`,
                color: hf.color,
              }}
            >
              <span>{expandTemplateTokens(hf.footerLeft, activePageIndex + 1, pageCount, todayStr)}</span>
              <span>{expandTemplateTokens(hf.footerCenter, activePageIndex + 1, pageCount, todayStr)}</span>
              <span>{expandTemplateTokens(hf.footerRight, activePageIndex + 1, pageCount, todayStr)}</span>
            </div>
          </>
        )}

        {/* Page number live preview */}
        {pnApplies && (
          <div
            className={`pointer-events-none absolute flex px-4 text-[10px] ${
              pn.position.startsWith('top') ? 'top-2' : 'bottom-2'
            } ${
              pn.position.includes('left')
                ? 'left-0 justify-start'
                : pn.position.includes('right')
                  ? 'right-0 justify-end'
                  : 'right-0 left-0 justify-center'
            }`}
            style={{ color: pn.color }}
          >
            {formatPageNumberLabel(pn, pn.startNumber + activePageIndex, pn.startNumber + pageCount - 1)}
          </div>
        )}

        {/* Interactive objects (text, text_patch, image) */}
        {pageObjects.map((obj) => {
          const isSelected = obj.id === selectedObjectId;
          return (
            <div
              key={obj.id}
              data-testid={`edit-object-${obj.id}`}
              onPointerDown={(e) => beginDrag(e, obj, 'move')}
              className={`absolute cursor-move ${
                isSelected
                  ? 'ring-2 ring-[var(--pc-accent)] ring-offset-1'
                  : 'hover:ring-1 hover:ring-[var(--pc-accent)]/70'
              }`}
              style={{
                left: `${obj.x * 100}%`,
                top: `${obj.y * 100}%`,
                width: `${obj.w * 100}%`,
                height: `${obj.h * 100}%`,
                opacity: obj.opacity,
              }}
            >
              {obj.kind === 'image' ? (
                obj.dataUrl ? (
                  <img
                    src={obj.dataUrl}
                    alt={obj.label || 'Inserted image'}
                    draggable={false}
                    className="h-full w-full object-fill"
                  />
                ) : (
                  <div className="flex h-full w-full items-center justify-center border border-dashed border-neutral-400 bg-neutral-100 text-[10px] text-neutral-500">
                    Image dropped
                  </div>
                )
              ) : (
                <div
                  className="h-full w-full overflow-hidden whitespace-pre-wrap break-words leading-tight"
                  style={{
                    backgroundColor: obj.kind === 'text_patch' ? obj.backgroundColor : 'transparent',
                    color: obj.color,
                    fontWeight: obj.bold ? 700 : 400,
                    fontSize: `${Math.max(8, Math.round(obj.fontSize * (boxSize.w / 612)))}px`,
                    padding: obj.kind === 'text_patch' ? '2px 3px' : '0',
                  }}
                >
                  {obj.text || (obj.kind === 'text_patch' ? 'Replacement text' : 'New text')}
                </div>
              )}

              {isSelected && (
                <>
                  <button
                    type="button"
                    aria-label="Delete selected object"
                    onPointerDown={(e) => e.stopPropagation()}
                    onClick={(e) => {
                      e.stopPropagation();
                      onDeleteObject(obj.id);
                    }}
                    className="absolute -top-3 -right-3 flex h-6 w-6 items-center justify-center rounded-full bg-[var(--pc-red)] text-white shadow"
                  >
                    <Trash2 size={12} />
                  </button>
                  <div
                    role="slider"
                    aria-label="Resize object"
                    aria-valuenow={Math.round(obj.w * 100)}
                    onPointerDown={(e) => beginDrag(e, obj, 'resize')}
                    className="absolute -right-2 -bottom-2 h-4 w-4 cursor-nwse-resize rounded-sm border border-white bg-[var(--pc-accent)] shadow"
                  />
                </>
              )}
            </div>
          );
        })}
      </div>
      <p className="mt-2 text-[11.5px] text-[var(--pc-text-secondary)]">
        Page {activePageIndex + 1} of {pageCount} · Drag objects to position or pull the corner handle to resize
      </p>
    </div>
  );
}
