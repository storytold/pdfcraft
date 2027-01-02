import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  ChevronLeft,
  ChevronRight,
  ImageOff,
  StickyNote,
  X,
} from 'lucide-react';
import {
  EMU_PER_PT,
  EMU_PER_PX,
  cssHex,
  getObjectPlainText,
  setObjectPlainText,
  type PptxMediaAsset,
  type PptxObject,
  type PptxPresentation,
  type PptxShapeObject,
  type PptxSlide,
  type PptxTextAlign,
} from '../pptx/pptxModel';
import { bytesToBase64 } from '../docx/opcZip';

export function buildMediaDataUrlMap(media: Map<string, PptxMediaAsset>): Map<string, string> {
  const out = new Map<string, string>();
  for (const [id, asset] of media.entries()) {
    try {
      out.set(id, `data:${asset.mimeType};base64,${bytesToBase64(asset.bytes)}`);
    } catch {
      // Skip invalid asset
    }
  }
  return out;
}

function alignToCss(align?: PptxTextAlign): React.CSSProperties['textAlign'] {
  if (align === 'ctr') return 'center';
  if (align === 'r') return 'right';
  if (align === 'just') return 'justify';
  return 'left';
}

function valignToJustify(valign?: 't' | 'ctr' | 'b'): string {
  if (valign === 'ctr') return 'justify-center';
  if (valign === 'b') return 'justify-end';
  return 'justify-start';
}

function ShapeSvg({ obj, scale }: { obj: PptxShapeObject; scale: number }) {
  const w = Math.max(2, (obj.wEmu / EMU_PER_PX) * scale);
  const h = Math.max(2, (obj.hEmu / EMU_PER_PX) * scale);
  const fill = obj.fillHex ? cssHex(obj.fillHex) : 'none';
  const stroke = obj.strokeHex ? cssHex(obj.strokeHex) : 'none';
  const strokeW = Math.max(
    obj.strokeHex ? 1 : 0,
    ((obj.strokeWidthPt ?? (obj.strokeHex ? 1 : 0)) * (EMU_PER_PT / EMU_PER_PX)) * scale
  );

  if (obj.preset === 'line') {
    const lineColor = obj.strokeHex ? cssHex(obj.strokeHex) : obj.fillHex ? cssHex(obj.fillHex) : '#94A3B8';
    return (
      <svg className="pointer-events-none h-full w-full" viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none">
        <line x1={0} y1={h / 2} x2={w} y2={h / 2} stroke={lineColor} strokeWidth={Math.max(1, strokeW || 1.5)} />
      </svg>
    );
  }
  if (obj.preset === 'ellipse') {
    return (
      <svg className="pointer-events-none h-full w-full" viewBox={`0 0 ${w} ${h}`}>
        <ellipse
          cx={w / 2}
          cy={h / 2}
          rx={Math.max(1, w / 2 - strokeW / 2)}
          ry={Math.max(1, h / 2 - strokeW / 2)}
          fill={fill}
          stroke={stroke}
          strokeWidth={strokeW}
        />
      </svg>
    );
  }
  if (obj.preset === 'triangle') {
    return (
      <svg className="pointer-events-none h-full w-full" viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none">
        <polygon points={`${w / 2},${strokeW} ${w - strokeW},${h - strokeW} ${strokeW},${h - strokeW}`} fill={fill} stroke={stroke} strokeWidth={strokeW} />
      </svg>
    );
  }
  if (obj.preset === 'diamond') {
    return (
      <svg className="pointer-events-none h-full w-full" viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none">
        <polygon points={`${w / 2},${strokeW} ${w - strokeW},${h / 2} ${w / 2},${h - strokeW} ${strokeW},${h / 2}`} fill={fill} stroke={stroke} strokeWidth={strokeW} />
      </svg>
    );
  }
  if (obj.preset === 'chevron') {
    const tip = Math.min(w * 0.16, h * 0.45);
    return (
      <svg className="pointer-events-none h-full w-full" viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none">
        <polygon points={`0,0 ${w - tip},0 ${w},${h / 2} ${w - tip},${h} 0,${h} ${tip},${h / 2}`} fill={fill} stroke={stroke} strokeWidth={strokeW} />
      </svg>
    );
  }
  if (obj.preset === 'rightArrow') {
    const headX = w * 0.62;
    return (
      <svg className="pointer-events-none h-full w-full" viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none">
        <polygon
          points={`0,${h * 0.28} ${headX},${h * 0.28} ${headX},0 ${w},${h / 2} ${headX},${h} ${headX},${h * 0.72} 0,${h * 0.72}`}
          fill={fill}
          stroke={stroke}
          strokeWidth={strokeW}
        />
      </svg>
    );
  }
  if (obj.preset === 'roundRect') {
    const r = Math.min(18 * scale, Math.min(w, h) * 0.22);
    return (
      <svg className="pointer-events-none h-full w-full" viewBox={`0 0 ${w} ${h}`}>
        <rect
          x={strokeW / 2}
          y={strokeW / 2}
          width={Math.max(1, w - strokeW)}
          height={Math.max(1, h - strokeW)}
          rx={r}
          ry={r}
          fill={fill}
          stroke={stroke}
          strokeWidth={strokeW}
        />
      </svg>
    );
  }
  return (
    <svg className="pointer-events-none h-full w-full" viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none">
      <rect
        x={strokeW / 2}
        y={strokeW / 2}
        width={Math.max(1, w - strokeW)}
        height={Math.max(1, h - strokeW)}
        fill={fill}
        stroke={stroke}
        strokeWidth={strokeW}
      />
    </svg>
  );
}

interface DragState {
  objectId: string;
  mode: 'move' | 'nw' | 'n' | 'ne' | 'e' | 'se' | 's' | 'sw' | 'w';
  startClientX: number;
  startClientY: number;
  origX: number;
  origY: number;
  origW: number;
  origH: number;
}

export interface PptxSlideCanvasProps {
  slide: PptxSlide;
  slideWidthEmu: number;
  slideHeightEmu: number;
  mediaUrls: Map<string, string>;
  displayWidthPx: number;
  interactive?: boolean;
  selectedObjectId?: string | null;
  onSelectObject?: (objectId: string | null) => void;
  onUpdateObject?: (objectId: string, updater: (obj: PptxObject) => PptxObject, commitHistory?: boolean) => void;
  onUpdateTableCell?: (objectId: string, row: number, col: number, text: string) => void;
  className?: string;
}

export function PptxSlideCanvas({
  slide,
  slideWidthEmu,
  slideHeightEmu,
  mediaUrls,
  displayWidthPx,
  interactive = true,
  selectedObjectId = null,
  onSelectObject,
  onUpdateObject,
  onUpdateTableCell,
  className = '',
}: PptxSlideCanvasProps) {
  const naturalW = slideWidthEmu / EMU_PER_PX;
  const naturalH = slideHeightEmu / EMU_PER_PX;
  const scale = Math.max(0.08, displayWidthPx / naturalW);
  const displayHeightPx = naturalH * scale;

  const [editingTextId, setEditingTextId] = useState<string | null>(null);
  const [editingDraft, setEditingDraft] = useState('');
  const [editingCell, setEditingCell] = useState<{ objId: string; r: number; c: number; val: string } | null>(null);
  const [brokenMedia, setBrokenMedia] = useState<Set<string>>(new Set());
  const dragRef = useRef<DragState | null>(null);
  const [dragPreview, setDragPreview] = useState<{
    id: string;
    xEmu: number;
    yEmu: number;
    wEmu: number;
    hEmu: number;
  } | null>(null);

  useEffect(() => {
    setEditingTextId(null);
    setEditingCell(null);
  }, [slide.id]);

  const startTextEdit = (obj: PptxObject) => {
    if (!interactive || (obj.kind !== 'text' && obj.kind !== 'shape')) return;
    setEditingTextId(obj.id);
    setEditingDraft(getObjectPlainText(obj));
  };

  const commitTextEdit = () => {
    if (!editingTextId) return;
    const targetId = editingTextId;
    const draft = editingDraft;
    setEditingTextId(null);
    onUpdateObject?.(targetId, (o) => setObjectPlainText(o, draft), true);
  };

  const handlePointerDownObj = (e: React.PointerEvent, obj: PptxObject, mode: DragState['mode']) => {
    if (!interactive || editingTextId === obj.id) return;
    if (e.button !== 0) return;
    e.stopPropagation();
    onSelectObject?.(obj.id);
    if (!onUpdateObject) return;
    (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
    dragRef.current = {
      objectId: obj.id,
      mode,
      startClientX: e.clientX,
      startClientY: e.clientY,
      origX: obj.xEmu,
      origY: obj.yEmu,
      origW: obj.wEmu,
      origH: obj.hEmu,
    };
    setDragPreview({ id: obj.id, xEmu: obj.xEmu, yEmu: obj.yEmu, wEmu: obj.wEmu, hEmu: obj.hEmu });
  };

  const handlePointerMove = (e: React.PointerEvent) => {
    const d = dragRef.current;
    if (!d) return;
    const dxEmu = Math.round(((e.clientX - d.startClientX) / scale) * EMU_PER_PX);
    const dyEmu = Math.round(((e.clientY - d.startClientY) / scale) * EMU_PER_PX);
    let xEmu = d.origX;
    let yEmu = d.origY;
    let wEmu = d.origW;
    let hEmu = d.origH;
    const minW = EMU_PER_PT * 24;
    const minH = EMU_PER_PT * 10;

    if (d.mode === 'move') {
      xEmu = Math.max(-slideWidthEmu * 0.25, Math.min(slideWidthEmu * 0.95, d.origX + dxEmu));
      yEmu = Math.max(-slideHeightEmu * 0.25, Math.min(slideHeightEmu * 0.95, d.origY + dyEmu));
    } else {
      if (d.mode.includes('e')) wEmu = Math.max(minW, d.origW + dxEmu);
      if (d.mode.includes('s')) hEmu = Math.max(minH, d.origH + dyEmu);
      if (d.mode.includes('w')) {
        const nextW = Math.max(minW, d.origW - dxEmu);
        xEmu = d.origX + (d.origW - nextW);
        wEmu = nextW;
      }
      if (d.mode.includes('n')) {
        const nextH = Math.max(minH, d.origH - dyEmu);
        yEmu = d.origY + (d.origH - nextH);
        hEmu = nextH;
      }
    }
    setDragPreview({ id: d.objectId, xEmu, yEmu, wEmu, hEmu });
  };

  const handlePointerUp = () => {
    const d = dragRef.current;
    const prev = dragPreview;
    dragRef.current = null;
    setDragPreview(null);
    if (!d || !prev) return;
    if (prev.xEmu === d.origX && prev.yEmu === d.origY && prev.wEmu === d.origW && prev.hEmu === d.origH) {
      return;
    }
    onUpdateObject?.(
      d.objectId,
      (o) => ({ ...o, xEmu: prev.xEmu, yEmu: prev.yEmu, wEmu: prev.wEmu, hEmu: prev.hEmu }),
      true
    );
  };

  const resizeHandles: Array<{ mode: DragState['mode']; style: React.CSSProperties; cursor: string }> = [
    { mode: 'nw', style: { left: -5, top: -5 }, cursor: 'nwse-resize' },
    { mode: 'n', style: { left: '50%', top: -5, transform: 'translateX(-50%)' }, cursor: 'ns-resize' },
    { mode: 'ne', style: { right: -5, top: -5 }, cursor: 'nesw-resize' },
    { mode: 'e', style: { right: -5, top: '50%', transform: 'translateY(-50%)' }, cursor: 'ew-resize' },
    { mode: 'se', style: { right: -5, bottom: -5 }, cursor: 'nwse-resize' },
    { mode: 's', style: { left: '50%', bottom: -5, transform: 'translateX(-50%)' }, cursor: 'ns-resize' },
    { mode: 'sw', style: { left: -5, bottom: -5 }, cursor: 'nesw-resize' },
    { mode: 'w', style: { left: -5, top: '50%', transform: 'translateY(-50%)' }, cursor: 'ew-resize' },
  ];

  return (
    <div
      data-testid={interactive ? 'pptx-slide-stage' : `pptx-thumb-${slide.slideNumber}`}
      className={`relative select-none overflow-hidden ${className}`}
      style={{
        width: displayWidthPx,
        height: displayHeightPx,
        backgroundColor: cssHex(slide.backgroundHex, '#FFFFFF'),
      }}
      onPointerDown={() => {
        if (interactive) {
          if (editingTextId) commitTextEdit();
          setEditingCell(null);
          onSelectObject?.(null);
        }
      }}
      onPointerMove={interactive ? handlePointerMove : undefined}
      onPointerUp={interactive ? handlePointerUp : undefined}
    >
      {slide.objects.map((obj) => {
        const preview = dragPreview?.id === obj.id ? dragPreview : null;
        const left = ((preview?.xEmu ?? obj.xEmu) / EMU_PER_PX) * scale;
        const top = ((preview?.yEmu ?? obj.yEmu) / EMU_PER_PX) * scale;
        const width = ((preview?.wEmu ?? obj.wEmu) / EMU_PER_PX) * scale;
        const height = ((preview?.hEmu ?? obj.hEmu) / EMU_PER_PX) * scale;
        const isSelected = interactive && selectedObjectId === obj.id;
        const isEditing = editingTextId === obj.id;
        const rotation = obj.rotationDeg ? `rotate(${obj.rotationDeg}deg)` : undefined;

        return (
          <div
            key={obj.id}
            data-object-id={obj.id}
            role={interactive ? 'button' : undefined}
            tabIndex={interactive ? 0 : undefined}
            aria-label={interactive ? `${obj.name} (${obj.kind})` : undefined}
            style={{
              position: 'absolute',
              left,
              top,
              width: Math.max(2, width),
              height: Math.max(2, height),
              transform: rotation,
              opacity: obj.opacity ?? 1,
              cursor: interactive ? (isEditing ? 'text' : 'move') : 'default',
            }}
            className={`${isSelected ? 'ring-2 ring-[var(--pc-accent)] ring-offset-0' : interactive ? 'hover:ring-1 hover:ring-[var(--pc-accent)]/50' : ''}`}
            onPointerDown={(e) => handlePointerDownObj(e, obj, 'move')}
            onDoubleClick={(e) => {
              e.stopPropagation();
              startTextEdit(obj);
            }}
            onKeyDown={(e) => {
              if (interactive && e.key === 'Enter' && !isEditing) {
                e.preventDefault();
                startTextEdit(obj);
              }
            }}
          >
            {obj.kind === 'shape' && <ShapeSvg obj={obj} scale={scale} />}

            {obj.kind === 'text' && (obj.fillHex || obj.strokeHex) && (
              <div
                className="pointer-events-none absolute inset-0"
                style={{
                  backgroundColor: obj.fillHex ? cssHex(obj.fillHex) : undefined,
                  border: obj.strokeHex
                    ? `${Math.max(1, ((obj.strokeWidthPt ?? 1) * (EMU_PER_PT / EMU_PER_PX)) * scale)}px solid ${cssHex(obj.strokeHex)}`
                    : undefined,
                }}
              />
            )}

            {(obj.kind === 'text' || obj.kind === 'shape') &&
              (isEditing ? (
                <textarea
                  autoFocus
                  aria-label={`Edit ${obj.name}`}
                  value={editingDraft}
                  onChange={(e) => setEditingDraft(e.target.value)}
                  onBlur={commitTextEdit}
                  onPointerDown={(e) => e.stopPropagation()}
                  onKeyDown={(e) => {
                    if (e.key === 'Escape') {
                      e.stopPropagation();
                      commitTextEdit();
                    }
                  }}
                  className="relative z-10 h-full w-full resize-none bg-transparent p-1 outline-none"
                  style={{
                    fontSize: Math.max(
                      10,
                      ((obj.paragraphs[0]?.runs[0]?.fontSizePt ?? 16) * (EMU_PER_PT / EMU_PER_PX)) * scale
                    ),
                    fontWeight: obj.paragraphs[0]?.runs[0]?.bold ? 700 : 400,
                    fontStyle: obj.paragraphs[0]?.runs[0]?.italic ? 'italic' : 'normal',
                    color: cssHex(obj.paragraphs[0]?.runs[0]?.colorHex, '#0F172A'),
                    textAlign: alignToCss(obj.paragraphs[0]?.align),
                    fontFamily: obj.paragraphs[0]?.runs[0]?.fontFamily || 'inherit',
                  }}
                />
              ) : (
                obj.paragraphs.some((p) => p.runs.some((r) => r.text.length > 0)) && (
                  <div
                    className={`pointer-events-none absolute inset-0 flex flex-col overflow-hidden ${valignToJustify(obj.valign)}`}
                    style={{
                      padding: Math.max(
                        1,
                        ((obj.kind === 'text' ? obj.paddingPt ?? 4 : 6) * (EMU_PER_PT / EMU_PER_PX)) * scale
                      ),
                    }}
                  >
                    {obj.paragraphs.map((p, pi) => (
                      <div
                        key={pi}
                        style={{
                          textAlign: alignToCss(p.align),
                          marginBottom: p.spaceAfterPt
                            ? (p.spaceAfterPt * (EMU_PER_PT / EMU_PER_PX)) * scale
                            : 0,
                          lineHeight: 1.25,
                        }}
                      >
                        {p.bullet && (
                          <span
                            style={{
                              fontSize: Math.max(
                                3,
                                ((p.runs[0]?.fontSizePt ?? 14) * (EMU_PER_PT / EMU_PER_PX)) * scale
                              ),
                              color: cssHex(p.runs[0]?.colorHex, '#0F172A'),
                              marginRight: Math.max(2, 5 * scale),
                            }}
                          >
                            •
                          </span>
                        )}
                        {p.runs.map((r, ri) => (
                          <span
                            key={ri}
                            style={{
                              fontSize: Math.max(
                                3,
                                ((r.fontSizePt ?? 14) * (EMU_PER_PT / EMU_PER_PX)) * scale
                              ),
                              fontWeight: r.bold ? 700 : 400,
                              fontStyle: r.italic ? 'italic' : 'normal',
                              textDecoration: r.underline ? 'underline' : 'none',
                              color: cssHex(r.colorHex, '#0F172A'),
                              fontFamily: r.fontFamily || 'inherit',
                            }}
                          >
                            {r.text}
                          </span>
                        ))}
                      </div>
                    ))}
                  </div>
                )
              ))}

            {obj.kind === 'image' && (() => {
              const src = mediaUrls.get(obj.mediaId);
              if (!src || brokenMedia.has(obj.mediaId)) {
                return (
                  <div className="flex h-full w-full flex-col items-center justify-center border border-slate-300 bg-slate-100 text-slate-500">
                    <ImageOff size={Math.max(10, Math.min(24, width * 0.2))} />
                    {width > 60 && (
                      <span className="mt-1 truncate px-1 text-[10px]">{obj.altText || obj.name}</span>
                    )}
                  </div>
                );
              }
              return (
                <img
                  src={src}
                  alt={obj.altText || obj.name}
                  referrerPolicy="no-referrer"
                  draggable={false}
                  onError={() => setBrokenMedia((prev) => new Set(prev).add(obj.mediaId))}
                  className="pointer-events-none h-full w-full object-contain"
                  style={{
                    border: obj.strokeHex
                      ? `${Math.max(1, ((obj.strokeWidthPt ?? 1) * (EMU_PER_PT / EMU_PER_PX)) * scale)}px solid ${cssHex(obj.strokeHex)}`
                      : undefined,
                  }}
                />
              );
            })()}

            {obj.kind === 'table' && (
              <table
                className="h-full w-full table-fixed border-collapse"
                style={{
                  borderColor: cssHex(obj.borderHex, '#CBD5E1'),
                }}
              >
                <tbody>
                  {obj.rows.map((row, ri) => (
                    <tr key={ri}>
                      {row.map((cell, ci) => {
                        const isCellEditing =
                          editingCell?.objId === obj.id && editingCell.r === ri && editingCell.c === ci;
                        return (
                          <td
                            key={ci}
                            style={{
                              backgroundColor: cell.fillHex ? cssHex(cell.fillHex) : '#FFFFFF',
                              color: cssHex(cell.colorHex, '#0F172A'),
                              fontWeight: cell.bold ? 700 : 400,
                              fontStyle: cell.italic ? 'italic' : 'normal',
                              textAlign: alignToCss(cell.align),
                              fontSize: Math.max(
                                3,
                                ((cell.fontSizePt ?? 13) * (EMU_PER_PT / EMU_PER_PX)) * scale
                              ),
                              border: `${Math.max(0.5, scale * 0.9)}px solid ${cssHex(obj.borderHex, '#CBD5E1')}`,
                              padding: Math.max(1, 6 * scale),
                              verticalAlign: 'middle',
                            }}
                            className="overflow-hidden"
                            onDoubleClick={(e) => {
                              if (!interactive || !onUpdateTableCell) return;
                              e.stopPropagation();
                              onSelectObject?.(obj.id);
                              setEditingCell({ objId: obj.id, r: ri, c: ci, val: cell.text });
                            }}
                          >
                            {isCellEditing ? (
                              <input
                                autoFocus
                                aria-label={`Table cell row ${ri + 1} column ${ci + 1}`}
                                value={editingCell.val}
                                onPointerDown={(e) => e.stopPropagation()}
                                onChange={(e) => setEditingCell({ ...editingCell, val: e.target.value })}
                                onBlur={() => {
                                  onUpdateTableCell?.(obj.id, ri, ci, editingCell.val);
                                  setEditingCell(null);
                                }}
                                onKeyDown={(e) => {
                                  if (e.key === 'Enter') {
                                    onUpdateTableCell?.(obj.id, ri, ci, editingCell.val);
                                    setEditingCell(null);
                                  } else if (e.key === 'Escape') {
                                    setEditingCell(null);
                                  }
                                }}
                                className="w-full bg-transparent outline-none"
                                style={{ color: 'inherit', fontWeight: 'inherit', textAlign: 'inherit' }}
                              />
                            ) : (
                              <span className="block truncate">{cell.text}</span>
                            )}
                          </td>
                        );
                      })}
                    </tr>
                  ))}
                </tbody>
              </table>
            )}

            {obj.kind === 'unsupported' && (
              <div className="flex h-full w-full flex-col items-center justify-center border border-dashed border-amber-500/70 bg-amber-50/90 px-2 text-center text-amber-900">
                <span className="font-semibold" style={{ fontSize: Math.max(4, 12 * scale) }}>
                  {obj.label}
                </span>
                {width > 120 && (
                  <span className="mt-1 opacity-80" style={{ fontSize: Math.max(3, 10 * scale) }}>
                    {obj.reason}
                  </span>
                )}
              </div>
            )}

            {isSelected &&
              !isEditing &&
              resizeHandles.map((h) => (
                <div
                  key={h.mode}
                  onPointerDown={(e) => handlePointerDownObj(e, obj, h.mode)}
                  style={{
                    position: 'absolute',
                    width: 10,
                    height: 10,
                    cursor: h.cursor,
                    ...h.style,
                  }}
                  className="z-20 rounded-[2px] border border-[var(--pc-accent)] bg-white shadow-sm"
                />
              ))}
          </div>
        );
      })}
    </div>
  );
}

// --- Full-Screen Presentation Mode Overlay ---

interface PptxPresentOverlayProps {
  presentation: PptxPresentation;
  initialIndex: number;
  mediaUrls: Map<string, string>;
  onExit: () => void;
}

export function PptxPresentOverlay({
  presentation,
  initialIndex,
  mediaUrls,
  onExit,
}: PptxPresentOverlayProps) {
  const [index, setIndex] = useState(Math.max(0, Math.min(presentation.slides.length - 1, initialIndex)));
  const [showNotes, setShowNotes] = useState(false);
  const [viewport, setViewport] = useState(() => ({
    w: typeof window !== 'undefined' ? window.innerWidth : 1280,
    h: typeof window !== 'undefined' ? window.innerHeight : 720,
  }));

  useEffect(() => {
    const onResize = () => setViewport({ w: window.innerWidth, h: window.innerHeight });
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation?.();
        onExit();
      } else if (e.key === 'ArrowRight' || e.key === ' ' || e.key === 'PageDown') {
        e.preventDefault();
        e.stopPropagation();
        setIndex((i) => Math.min(presentation.slides.length - 1, i + 1));
      } else if (e.key === 'ArrowLeft' || e.key === 'PageUp') {
        e.preventDefault();
        e.stopPropagation();
        setIndex((i) => Math.max(0, i - 1));
      } else if (e.key.toLowerCase() === 'n') {
        e.stopPropagation();
        setShowNotes((v) => !v);
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [onExit, presentation.slides.length]);

  const slide = presentation.slides[index]!;
  const ratio = presentation.slideWidthEmu / presentation.slideHeightEmu;
  const maxW = Math.max(300, viewport.w - 48);
  const maxH = Math.max(220, viewport.h - (showNotes ? 180 : 96));
  const slideDisplayW = Math.min(maxW, maxH * ratio);

  const transitionStyle = useMemo<React.CSSProperties>(() => {
    const kind = slide.transition.kind;
    if (kind === 'cut' || kind === 'none') return {};
    return {
      transition: `opacity ${Math.min(700, slide.transition.durationMs)}ms ease`,
    };
  }, [slide.transition.durationMs, slide.transition.kind]);

  return (
    <div
      role="dialog"
      aria-label="Presentation slideshow"
      className="fixed inset-0 z-[80] flex flex-col items-center justify-center bg-[#090D16] text-white"
    >
      <div className="flex w-full max-w-[1440px] items-center justify-between px-4 py-3">
        <div className="text-[13px] text-slate-300 tabular-nums">
          <span>{presentation.metadata.title}</span>
          <span className="mx-2 text-slate-500">·</span>
          <span>
            Slide {index + 1} of {presentation.slides.length}
          </span>
        </div>
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() => setShowNotes((v) => !v)}
            aria-pressed={showNotes}
            className={`flex h-9 items-center gap-1.5 rounded-lg px-3 text-[12.5px] font-medium whitespace-nowrap ${
              showNotes ? 'bg-blue-600 text-white' : 'bg-white/10 text-slate-200 hover:bg-white/20'
            }`}
          >
            <StickyNote size={14} />
            <span>Notes</span>
          </button>
          <button
            type="button"
            onClick={onExit}
            aria-label="Exit presentation"
            className="flex h-9 items-center gap-1.5 rounded-lg bg-white/10 px-3 text-[12.5px] font-medium text-white hover:bg-white/20 whitespace-nowrap"
          >
            <X size={15} />
            <span>Exit</span>
          </button>
        </div>
      </div>

      <div className="flex flex-1 items-center justify-center px-6" style={transitionStyle}>
        <PptxSlideCanvas
          key={slide.id}
          slide={slide}
          slideWidthEmu={presentation.slideWidthEmu}
          slideHeightEmu={presentation.slideHeightEmu}
          mediaUrls={mediaUrls}
          displayWidthPx={slideDisplayW}
          interactive={false}
          className="shadow-2xl"
        />
      </div>

      {showNotes && (
        <div className="mx-6 mb-2 max-h-24 w-full max-w-3xl overflow-y-auto rounded-lg border border-white/15 bg-white/10 px-4 py-2.5 text-[13px] leading-relaxed text-slate-100">
          {slide.notes.trim() || 'No speaker notes for this slide.'}
        </div>
      )}

      <div className="flex items-center gap-3 pb-4">
        <button
          type="button"
          onClick={() => setIndex((i) => Math.max(0, i - 1))}
          disabled={index === 0}
          aria-label="Previous slide"
          className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-white hover:bg-white/20 disabled:opacity-35"
        >
          <ChevronLeft size={20} />
        </button>
        <span className="min-w-[68px] text-center text-[13px] font-medium text-slate-200 tabular-nums">
          {index + 1} / {presentation.slides.length}
        </span>
        <button
          type="button"
          onClick={() => setIndex((i) => Math.min(presentation.slides.length - 1, i + 1))}
          disabled={index >= presentation.slides.length - 1}
          aria-label="Next slide"
          className="flex h-10 w-10 items-center justify-center rounded-full bg-white/10 text-white hover:bg-white/20 disabled:opacity-35"
        >
          <ChevronRight size={20} />
        </button>
      </div>
    </div>
  );
}
