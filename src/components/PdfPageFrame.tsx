import React, { useEffect, useRef, useState } from 'react';
import { Check, Circle, MessageSquare, Paperclip, Volume2, X } from 'lucide-react';
import { Util, type PDFDocumentProxy } from 'pdfjs-dist';
import type {
  CommentNote,
  DocAnnotations,
  HighlightMark,
  InkStroke,
  SelectedAnnotationRef,
  ShapeAnnotation,
  ShapeKind,
  ViewerTool,
} from '../types';
import { clampCanvasDimensions } from '../lib/pdfCore';
import { createId } from '../lib/storage';

interface TextSpanItem {
  str: string;
  left: number;
  top: number;
  fontSize: number;
  width: number;
  angleDeg: number;
}

interface PdfLinkBox {
  id: string;
  left: number;
  top: number;
  width: number;
  height: number;
  url?: string;
  dest?: string | unknown[];
  title: string;
}

export interface PdfPageFrameProps {
  pdfDoc: PDFDocumentProxy;
  pageIndex: number;
  zoom: number;
  rotation: number;
  spreadMode: boolean;
  viewportWidth: number;
  shouldRender: boolean;
  nightMode: boolean;
  tool: ViewerTool;
  shapeKind: ShapeKind;
  drawColor: string;
  drawWidth: number;
  highlightColor: string;
  fillSignKind: 'text' | 'check' | 'cross' | 'dot' | 'signature';
  savedSignature: string | null;
  annotations: DocAnnotations;
  selectedAnnotation: SelectedAnnotationRef | null;
  onSelectAnnotation: (ref: SelectedAnnotationRef | null) => void;
  onAddInk: (stroke: InkStroke) => void;
  onAddMarkup: (mark: HighlightMark) => void;
  onAddShape: (shape: ShapeAnnotation) => void;
  onTapPage: (page: number, x: number, y: number) => void;
  onSelectComment: (c: CommentNote) => void;
  onDeleteItem: (kind: 'ink' | 'markup' | 'text' | 'fillSign' | 'shape' | 'attachment' | 'audio', id: string) => void;
  onVisible: (pageIndex: number) => void;
  onInternalLink: (dest: string | unknown[]) => void;
  onExternalLink: (url: string) => void;
}

function buildSquigglyPath(xPct: number, yBottomPct: number, wPct: number): string {
  const step = 1.4;
  const amp = 0.45;
  const count = Math.max(2, Math.min(80, Math.floor(wPct / step)));
  const dx = wPct / count;
  let d = `M ${xPct.toFixed(2)} ${yBottomPct.toFixed(2)}`;
  for (let i = 0; i < count; i++) {
    const midX = xPct + (i + 0.5) * dx;
    const endX = xPct + (i + 1) * dx;
    const dir = i % 2 === 0 ? -amp : amp;
    d += ` Q ${midX.toFixed(2)} ${(yBottomPct + dir).toFixed(2)} ${endX.toFixed(2)} ${yBottomPct.toFixed(2)}`;
  }
  return d;
}

export function PdfPageFrame({
  pdfDoc,
  pageIndex,
  zoom,
  rotation,
  spreadMode,
  viewportWidth,
  shouldRender,
  nightMode,
  tool,
  shapeKind,
  drawColor,
  drawWidth,
  highlightColor,
  annotations,
  selectedAnnotation,
  onSelectAnnotation,
  onAddInk,
  onAddMarkup,
  onAddShape,
  onTapPage,
  onSelectComment,
  onDeleteItem,
  onVisible,
  onInternalLink,
  onExternalLink,
}: PdfPageFrameProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [size, setSize] = useState<{ w: number; h: number }>({
    w: Math.round(612 * Math.min(1, (typeof window !== 'undefined' ? window.innerWidth - 32 : 820) / 612) * zoom),
    h: Math.round(792 * Math.min(1, (typeof window !== 'undefined' ? window.innerWidth - 32 : 820) / 612) * zoom),
  });
  const [textSpans, setTextSpans] = useState<TextSpanItem[]>([]);
  const [links, setLinks] = useState<PdfLinkBox[]>([]);
  const [draftPoints, setDraftPoints] = useState<Array<{ x: number; y: number }>>([]);
  const [draftRect, setDraftRect] = useState<{ x0: number; y0: number; x1: number; y1: number } | null>(null);
  const [openAudioId, setOpenAudioId] = useState<string | null>(null);
  const activePointerRef = useRef<number | null>(null);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const obs = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting && e.intersectionRatio >= 0.25)) {
          onVisible(pageIndex);
        }
      },
      { threshold: [0.25, 0.55] }
    );
    obs.observe(el);
    return () => obs.disconnect();
  }, [pageIndex, onVisible]);

  // Render canvas, selectable text layer, and link annotations when inside render window
  useEffect(() => {
    if (!shouldRender) {
      const canvas = canvasRef.current;
      if (canvas) {
        canvas.width = 0;
        canvas.height = 0;
      }
      setTextSpans([]);
      setLinks([]);
      return;
    }

    let cancelled = false;
    let renderTask: { cancel: () => void; promise: Promise<void> } | null = null;

    (async () => {
      try {
        const page = await pdfDoc.getPage(pageIndex + 1);
        if (cancelled) return;
        const rot = (((page.rotate + rotation) % 360) + 360) % 360;
        const baseViewport = page.getViewport({ scale: 1, rotation: rot });
        const sideBySide = spreadMode && viewportWidth >= 1024;
        const availW = Math.max(240, viewportWidth - (sideBySide ? 64 : 24));
        const maxDisplayW = sideBySide
          ? Math.min(availW / 2, 620)
          : Math.min(availW, 860);
        const fitScale = maxDisplayW / Math.max(1, baseViewport.width);
        const displayScale = fitScale * zoom;
        const vp = page.getViewport({ scale: displayScale, rotation: rot });
        const dpr = Math.min(window.devicePixelRatio || 1, 2);

        setSize({ w: vp.width, h: vp.height });

        const canvas = canvasRef.current;
        if (!canvas) return;
        const dims = clampCanvasDimensions(vp.width * dpr, vp.height * dpr);
        canvas.width = dims.width;
        canvas.height = dims.height;
        const ctx = canvas.getContext('2d');
        if (!ctx) return;
        const sx = dims.width / Math.max(1, vp.width);
        const sy = dims.height / Math.max(1, vp.height);
        ctx.setTransform(sx, 0, 0, sy, 0, 0);
        ctx.fillStyle = '#ffffff';
        ctx.fillRect(0, 0, vp.width, vp.height);

        renderTask = page.render({ canvasContext: ctx, viewport: vp });
        await renderTask.promise;
        if (cancelled) return;

        // Extract selectable text overlay positions
        const tc = await page.getTextContent();
        if (cancelled) return;
        const spans: TextSpanItem[] = [];
        for (const item of tc.items) {
          if (!('str' in item) || !item.str) continue;
          const tx = Util.transform(vp.transform, item.transform);
          const fontHeight = Math.hypot(tx[2], tx[3]);
          const fontSize = Math.max(6, fontHeight);
          const angleDeg = (Math.atan2(tx[1], tx[0]) * 180) / Math.PI;
          spans.push({
            str: item.str,
            left: tx[4],
            top: tx[5] - fontSize,
            fontSize,
            width: Math.max(0, (item.width || 0) * displayScale),
            angleDeg,
          });
        }
        setTextSpans(spans);

        // Extract clickable internal/external links
        const rawAnnots = await page.getAnnotations({ intent: 'display' });
        if (cancelled) return;
        const linkBoxes: PdfLinkBox[] = [];
        for (let i = 0; i < rawAnnots.length; i++) {
          const a = rawAnnots[i] as {
            subtype?: string;
            rect?: number[];
            url?: string;
            unsafeUrl?: string;
            dest?: string | unknown[];
            title?: string;
          };
          if (a.subtype !== 'Link' || !Array.isArray(a.rect) || a.rect.length !== 4) continue;
          const r = vp.convertToViewportRectangle(a.rect);
          const left = Math.min(r[0], r[2]);
          const top = Math.min(r[1], r[3]);
          const width = Math.abs(r[2] - r[0]);
          const height = Math.abs(r[3] - r[1]);
          if (width < 4 || height < 4) continue;
          const url = typeof a.url === 'string' ? a.url : typeof a.unsafeUrl === 'string' ? a.unsafeUrl : undefined;
          if (!url && !a.dest) continue;
          linkBoxes.push({
            id: `lnk-${pageIndex}-${i}`,
            left,
            top,
            width,
            height,
            url,
            dest: a.dest,
            title: a.title || url || 'Jump to linked section',
          });
        }
        setLinks(linkBoxes);
      } catch {
        // Render cancelled during zoom/rotation/scroll eviction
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
  }, [pdfDoc, pageIndex, zoom, rotation, spreadMode, viewportWidth, shouldRender]);

  // Free backing store immediately on unmount
  useEffect(() => {
    return () => {
      const canvas = canvasRef.current;
      if (canvas) {
        canvas.width = 0;
        canvas.height = 0;
      }
    };
  }, []);

  const toNorm = (e: React.PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    return {
      x: Math.max(0, Math.min(1, (e.clientX - rect.left) / Math.max(1, rect.width))),
      y: Math.max(0, Math.min(1, (e.clientY - rect.top) / Math.max(1, rect.height))),
    };
  };

  const pageInks = annotations.inks.filter((i) => i.page === pageIndex);
  const pageMarkups = annotations.markups.filter((m) => m.page === pageIndex);
  const pageComments = annotations.comments.filter((c) => c.page === pageIndex);
  const pageTexts = annotations.texts.filter((t) => t.page === pageIndex);
  const pageFillSigns = annotations.fillSigns.filter((f) => f.page === pageIndex);
  const pageShapes = (annotations.shapes ?? []).filter((s) => s.page === pageIndex);
  const pageAttachments = (annotations.attachments ?? []).filter((a) => a.page === pageIndex);
  const pageAudioNotes = (annotations.audioNotes ?? []).filter((a) => a.page === pageIndex);

  const isDrawing = tool === 'draw';
  const isMarkup = tool === 'highlight' || tool === 'underline' || tool === 'strike' || tool === 'squiggly';
  const isShapeTool = tool === 'shape' || tool === 'arrow' || tool === 'line';
  const isTapTool = tool === 'comment' || tool === 'text' || tool === 'fillSign' || tool === 'attach' || tool === 'audio';
  const toolActive = isDrawing || isMarkup || isShapeTool || isTapTool;
  const activeShapeKind: ShapeKind = tool === 'arrow' ? 'arrow' : tool === 'line' ? 'line' : shapeKind;
  const isSelected = (kind: SelectedAnnotationRef['kind'], id: string) =>
    selectedAnnotation?.kind === kind && selectedAnnotation?.id === id;

  return (
    <div
      ref={containerRef}
      data-page-index={pageIndex}
      className="relative mx-auto my-3 shrink-0 bg-white shadow-md"
      style={{
        width: size.w,
        height: size.h,
        border: '1px solid var(--pc-page-edge)',
      }}
    >
      {shouldRender ? (
        <canvas
          ref={canvasRef}
          className="block h-full w-full"
          style={nightMode ? { filter: 'invert(0.9) hue-rotate(180deg)' } : undefined}
        />
      ) : (
        <div className="flex h-full w-full items-center justify-center bg-[var(--pc-surface-raised)] text-[12px] text-[var(--pc-text-tertiary)]">
          Page {pageIndex + 1}
        </div>
      )}

      {/* Selectable Transparent Text Layer (active in reading mode when no annotation tool is selected) */}
      {shouldRender && !toolActive && textSpans.length > 0 && (
        <div
          aria-label={`Page ${pageIndex + 1} selectable text`}
          className="absolute inset-0 z-[2] select-text overflow-hidden"
        >
          {textSpans.map((sp, i) => (
            <span
              key={i}
              style={{
                position: 'absolute',
                left: sp.left,
                top: sp.top,
                fontSize: sp.fontSize,
                lineHeight: 1,
                color: 'transparent',
                whiteSpace: 'pre',
                transformOrigin: '0 0',
                transform: Math.abs(sp.angleDeg) > 0.5 ? `rotate(${sp.angleDeg}deg)` : undefined,
                minWidth: sp.width > 0 ? sp.width : undefined,
                cursor: 'text',
              }}
            >
              {sp.str}
            </span>
          ))}
        </div>
      )}

      {/* Clickable Internal & External PDF Links */}
      {shouldRender && !toolActive && links.length > 0 && (
        <div className="pointer-events-none absolute inset-0 z-[3]">
          {links.map((lnk) => (
            <button
              key={lnk.id}
              type="button"
              title={lnk.title}
              aria-label={lnk.url ? `Link to ${lnk.url}` : `Jump to linked page`}
              onClick={() => {
                if (lnk.dest) {
                  onInternalLink(lnk.dest);
                } else if (lnk.url) {
                  onExternalLink(lnk.url);
                }
              }}
              className="pointer-events-auto absolute rounded-[2px] border border-transparent transition-colors hover:border-[#147AF3]/60 hover:bg-[#147AF3]/15 focus:outline-none focus:ring-2 focus:ring-[#147AF3]"
              style={{
                left: lnk.left,
                top: lnk.top,
                width: lnk.width,
                height: lnk.height,
              }}
            />
          ))}
        </div>
      )}

      {/* Rendered Markups */}
      <div className="pointer-events-none absolute inset-0 z-[4] overflow-hidden">
        {pageMarkups.map((m) => (
          <div
            key={m.id}
            onClick={(e) => {
              if (toolActive) return;
              e.stopPropagation();
              onSelectAnnotation({ kind: 'markup', id: m.id });
            }}
            style={{
              position: 'absolute',
              left: `${m.x * 100}%`,
              top: `${m.y * 100}%`,
              width: `${m.w * 100}%`,
              height: `${m.h * 100}%`,
              backgroundColor: m.kind === 'highlight' ? m.color : 'transparent',
              opacity: m.opacity,
              borderBottom: m.kind === 'underline' ? `2.5px solid ${m.color}` : undefined,
              outline: isSelected('markup', m.id) ? '2px dashed #0265dc' : undefined,
              pointerEvents: toolActive ? 'none' : 'auto',
              cursor: toolActive ? undefined : 'pointer',
            }}
          >
            {m.kind === 'strike' && (
              <div
                className="w-full"
                style={{
                  position: 'absolute',
                  top: '50%',
                  height: 2.5,
                  backgroundColor: m.color,
                }}
              />
            )}
          </div>
        ))}
      </div>

      {/* Rendered Ink, Squiggly & Shape SVG */}
      <svg
        viewBox="0 0 100 100"
        preserveAspectRatio="none"
        className="pointer-events-none absolute inset-0 z-[4] h-full w-full"
      >
        <defs>
          {pageShapes
            .filter((s) => s.kind === 'arrow')
            .map((s) => (
              <marker
                key={`mk-${s.id}`}
                id={`arrow-${pageIndex}-${s.id}`}
                markerWidth="5"
                markerHeight="5"
                refX="4"
                refY="2.5"
                orient="auto"
              >
                <path d="M0,0 L5,2.5 L0,5 Z" fill={s.color} fillOpacity={s.opacity} />
              </marker>
            ))}
          <marker id={`arrow-draft-${pageIndex}`} markerWidth="5" markerHeight="5" refX="4" refY="2.5" orient="auto">
            <path d="M0,0 L5,2.5 L0,5 Z" fill={drawColor} fillOpacity={0.85} />
          </marker>
        </defs>

        {pageMarkups
          .filter((m) => m.kind === 'squiggly')
          .map((m) => (
            <path
              key={`sq-${m.id}`}
              d={buildSquigglyPath(m.x * 100, (m.y + m.h) * 100, m.w * 100)}
              fill="none"
              stroke={m.color}
              strokeOpacity={m.opacity}
              strokeWidth={0.35}
            />
          ))}

        {pageShapes.map((s) => {
          const strokeW = Math.max(0.25, s.strokeWidth * 0.16);
          const sel = isSelected('shape', s.id);
          const clickProps = {
            style: { pointerEvents: toolActive ? ('none' as const) : ('stroke' as const), cursor: 'pointer' },
            onClick: (e: React.MouseEvent) => {
              if (toolActive) return;
              e.stopPropagation();
              onSelectAnnotation({ kind: 'shape', id: s.id });
            },
          };
          if (s.kind === 'rect') {
            return (
              <rect
                key={s.id}
                x={Math.min(s.x0, s.x1) * 100}
                y={Math.min(s.y0, s.y1) * 100}
                width={Math.max(0.5, Math.abs(s.x1 - s.x0) * 100)}
                height={Math.max(0.5, Math.abs(s.y1 - s.y0) * 100)}
                fill={s.fillColor || 'none'}
                fillOpacity={s.fillColor ? Math.min(0.25, s.opacity) : 0}
                stroke={s.color}
                strokeOpacity={s.opacity}
                strokeWidth={sel ? strokeW + 0.35 : strokeW}
                strokeDasharray={sel ? '1.2 0.8' : undefined}
                {...clickProps}
                style={{ pointerEvents: toolActive ? 'none' : 'all', cursor: 'pointer' }}
              />
            );
          }
          if (s.kind === 'ellipse') {
            return (
              <ellipse
                key={s.id}
                cx={((s.x0 + s.x1) / 2) * 100}
                cy={((s.y0 + s.y1) / 2) * 100}
                rx={Math.max(0.4, (Math.abs(s.x1 - s.x0) / 2) * 100)}
                ry={Math.max(0.4, (Math.abs(s.y1 - s.y0) / 2) * 100)}
                fill={s.fillColor || 'none'}
                fillOpacity={s.fillColor ? Math.min(0.25, s.opacity) : 0}
                stroke={s.color}
                strokeOpacity={s.opacity}
                strokeWidth={sel ? strokeW + 0.35 : strokeW}
                strokeDasharray={sel ? '1.2 0.8' : undefined}
                {...clickProps}
                style={{ pointerEvents: toolActive ? 'none' : 'all', cursor: 'pointer' }}
              />
            );
          }
          return (
            <line
              key={s.id}
              x1={s.x0 * 100}
              y1={s.y0 * 100}
              x2={s.x1 * 100}
              y2={s.y1 * 100}
              stroke={s.color}
              strokeOpacity={s.opacity}
              strokeWidth={sel ? strokeW + 0.35 : strokeW}
              strokeLinecap="round"
              markerEnd={s.kind === 'arrow' ? `url(#arrow-${pageIndex}-${s.id})` : undefined}
              {...clickProps}
            />
          );
        })}

        {pageInks.map((ink) => (
          <polyline
            key={ink.id}
            fill="none"
            stroke={ink.color}
            strokeOpacity={ink.opacity}
            strokeWidth={Math.max(0.25, ink.width * 0.16)}
            strokeLinecap="round"
            strokeLinejoin="round"
            strokeDasharray={isSelected('ink', ink.id) ? '1.2 0.8' : undefined}
            points={ink.points.map((p) => `${p.x * 100},${p.y * 100}`).join(' ')}
            style={{ pointerEvents: toolActive ? 'none' : 'stroke', cursor: 'pointer' }}
            onClick={(e) => {
              if (toolActive) return;
              e.stopPropagation();
              onSelectAnnotation({ kind: 'ink', id: ink.id });
            }}
          />
        ))}
        {draftPoints.length > 1 && (
          <polyline
            fill="none"
            stroke={drawColor}
            strokeOpacity={0.85}
            strokeWidth={Math.max(0.25, drawWidth * 0.16)}
            strokeLinecap="round"
            strokeLinejoin="round"
            points={draftPoints.map((p) => `${p.x * 100},${p.y * 100}`).join(' ')}
          />
        )}
        {draftRect && isShapeTool && (
          activeShapeKind === 'rect' ? (
            <rect
              x={Math.min(draftRect.x0, draftRect.x1) * 100}
              y={Math.min(draftRect.y0, draftRect.y1) * 100}
              width={Math.abs(draftRect.x1 - draftRect.x0) * 100}
              height={Math.abs(draftRect.y1 - draftRect.y0) * 100}
              fill="none"
              stroke={drawColor}
              strokeOpacity={0.85}
              strokeWidth={Math.max(0.25, drawWidth * 0.16)}
            />
          ) : activeShapeKind === 'ellipse' ? (
            <ellipse
              cx={((draftRect.x0 + draftRect.x1) / 2) * 100}
              cy={((draftRect.y0 + draftRect.y1) / 2) * 100}
              rx={(Math.abs(draftRect.x1 - draftRect.x0) / 2) * 100}
              ry={(Math.abs(draftRect.y1 - draftRect.y0) / 2) * 100}
              fill="none"
              stroke={drawColor}
              strokeOpacity={0.85}
              strokeWidth={Math.max(0.25, drawWidth * 0.16)}
            />
          ) : (
            <line
              x1={draftRect.x0 * 100}
              y1={draftRect.y0 * 100}
              x2={draftRect.x1 * 100}
              y2={draftRect.y1 * 100}
              stroke={drawColor}
              strokeOpacity={0.85}
              strokeWidth={Math.max(0.25, drawWidth * 0.16)}
              strokeLinecap="round"
              markerEnd={activeShapeKind === 'arrow' ? `url(#arrow-draft-${pageIndex})` : undefined}
            />
          )
        )}
      </svg>

      {/* Draft markup preview */}
      {draftRect && isMarkup && (
        <div
          className="pointer-events-none absolute z-[4]"
          style={{
            left: `${Math.min(draftRect.x0, draftRect.x1) * 100}%`,
            top: `${Math.min(draftRect.y0, draftRect.y1) * 100}%`,
            width: `${Math.abs(draftRect.x1 - draftRect.x0) * 100}%`,
            height: `${Math.abs(draftRect.y1 - draftRect.y0) * 100}%`,
            backgroundColor: tool === 'highlight' ? highlightColor : 'transparent',
            opacity: tool === 'highlight' ? 0.38 : 1,
            borderBottom:
              tool === 'underline'
                ? `2.5px solid ${highlightColor}`
                : tool === 'squiggly'
                  ? `2.5px wavy ${highlightColor}`
                  : undefined,
            borderTop: tool === 'strike' ? `2.5px solid ${highlightColor}` : undefined,
          }}
        />
      )}

      {/* Text annotations */}
      {pageTexts.map((t) => (
        <div
          key={t.id}
          onClick={(e) => {
            if (toolActive) return;
            e.stopPropagation();
            onSelectAnnotation({ kind: 'text', id: t.id });
          }}
          className={`group absolute z-[5] cursor-pointer leading-tight whitespace-pre-wrap rounded ${
            isSelected('text', t.id) ? 'outline-2 outline-dashed outline-[#0265dc]' : ''
          }`}
          style={{
            left: `${t.x * 100}%`,
            top: `${t.y * 100}%`,
            color: t.color,
            fontSize: Math.max(10, t.fontSize * (size.w / 612)),
          }}
        >
          {t.text}
          {tool === 'text' && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onDeleteItem('text', t.id);
              }}
              className="ml-1 inline-flex h-4 w-4 items-center justify-center rounded-full bg-red-600 text-[10px] text-white opacity-0 group-hover:opacity-100"
              aria-label="Delete text"
            >
              ×
            </button>
          )}
        </div>
      ))}

      {/* Fill & Sign items */}
      {pageFillSigns.map((fs) => (
        <div
          key={fs.id}
          className="group absolute z-[5]"
          style={{
            left: `${fs.x * 100}%`,
            top: `${fs.y * 100}%`,
            width: fs.kind === 'signature' ? `${(fs.width ?? 0.24) * 100}%` : undefined,
          }}
        >
          {fs.kind === 'signature' ? (
            <img src={fs.value} alt="Signature" className="w-full select-none" />
          ) : fs.kind === 'check' ? (
            <Check size={Math.max(14, size.w * 0.032)} color={fs.color} strokeWidth={3} />
          ) : fs.kind === 'cross' ? (
            <X size={Math.max(14, size.w * 0.03)} color={fs.color} strokeWidth={3} />
          ) : fs.kind === 'dot' ? (
            <Circle size={Math.max(10, size.w * 0.02)} fill={fs.color} color={fs.color} />
          ) : (
            <span
              className="whitespace-nowrap"
              style={{
                color: fs.color,
                fontSize: Math.max(10, (fs.fontSize ?? 13) * (size.w / 612)),
              }}
            >
              {fs.value}
            </span>
          )}
          {tool === 'fillSign' && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onDeleteItem('fillSign', fs.id);
              }}
              className="absolute -top-2 -right-2 flex h-4 w-4 items-center justify-center rounded-full bg-red-600 text-[10px] text-white opacity-0 group-hover:opacity-100"
              aria-label="Remove item"
            >
              ×
            </button>
          )}
        </div>
      ))}

      {/* File attachment pins */}
      {pageAttachments.map((att) => (
        <button
          key={att.id}
          type="button"
          title={`Attachment: ${att.name}`}
          aria-label={`Attachment ${att.name}`}
          onClick={(e) => {
            e.stopPropagation();
            onSelectAnnotation({ kind: 'attachment', id: att.id });
          }}
          className={`absolute z-10 flex h-7 w-7 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-md border bg-[#EBF3FF] text-[#1D4ED8] shadow transition-transform hover:scale-110 ${
            isSelected('attachment', att.id) ? 'border-[#0265dc] ring-2 ring-[#0265dc]/40' : 'border-blue-700/30'
          }`}
          style={{ left: `${att.x * 100}%`, top: `${att.y * 100}%` }}
        >
          <Paperclip size={14} />
        </button>
      ))}

      {/* Audio note pins with inline playback */}
      {pageAudioNotes.map((au) => (
        <div
          key={au.id}
          className="absolute z-10 -translate-x-1/2 -translate-y-1/2"
          style={{ left: `${au.x * 100}%`, top: `${au.y * 100}%` }}
        >
          <button
            type="button"
            title={`Audio note: ${au.label}`}
            aria-label={`Audio note ${au.label}`}
            onClick={(e) => {
              e.stopPropagation();
              onSelectAnnotation({ kind: 'audio', id: au.id });
              setOpenAudioId((cur) => (cur === au.id ? null : au.id));
            }}
            className={`flex h-7 w-7 items-center justify-center rounded-full border bg-[#F3E8FF] text-[#6B21A8] shadow transition-transform hover:scale-110 ${
              isSelected('audio', au.id) ? 'border-[#0265dc] ring-2 ring-[#0265dc]/40' : 'border-purple-700/30'
            }`}
          >
            <Volume2 size={14} />
          </button>
          {openAudioId === au.id && (
            <div
              onClick={(e) => e.stopPropagation()}
              className="absolute top-8 left-0 z-20 w-56 rounded-[10px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-2 shadow-xl"
            >
              <div className="mb-1 flex items-center justify-between text-[11px] font-medium text-[var(--pc-text)]">
                <span className="truncate">{au.label}</span>
                <button
                  type="button"
                  onClick={() => setOpenAudioId(null)}
                  className="text-[var(--pc-text-secondary)]"
                  aria-label="Close audio player"
                >
                  ×
                </button>
              </div>
              {au.dataBase64 ? (
                <audio
                  controls
                  className="h-8 w-full"
                  src={`data:${au.mime || 'audio/webm'};base64,${au.dataBase64}`}
                />
              ) : (
                <p className="text-[11px] text-[var(--pc-text-secondary)]">
                  No audio clip attached.
                </p>
              )}
            </div>
          )}
        </div>
      ))}

      {/* Comment pins */}
      {pageComments.map((c) => (
        <button
          key={c.id}
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            onSelectAnnotation({ kind: 'comment', id: c.id });
            onSelectComment(c);
          }}
          className={`absolute z-10 flex h-7 w-7 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full border bg-[#F2A93B] text-amber-950 shadow transition-transform hover:scale-110 ${
            isSelected('comment', c.id) ? 'border-[#0265dc] ring-2 ring-[#0265dc]/40' : 'border-amber-700/40'
          }`}
          style={{ left: `${c.x * 100}%`, top: `${c.y * 100}%` }}
          aria-label="Open comment"
        >
          <MessageSquare size={14} className="fill-current" />
        </button>
      ))}

      {/* Interactive gesture layer when tool active */}
      {toolActive && (
        <div
          className="absolute inset-0 z-[6] touch-none"
          style={{ cursor: isDrawing || isMarkup || isShapeTool ? 'crosshair' : 'copy' }}
          onPointerDown={(e) => {
            const p = toNorm(e);
            activePointerRef.current = e.pointerId;
            e.currentTarget.setPointerCapture(e.pointerId);
            if (isDrawing) {
              setDraftPoints([p]);
            } else if (isMarkup || isShapeTool) {
              setDraftRect({ x0: p.x, y0: p.y, x1: p.x, y1: p.y });
            } else if (isTapTool) {
              onTapPage(pageIndex, p.x, p.y);
            }
          }}
          onPointerMove={(e) => {
            if (activePointerRef.current !== e.pointerId) return;
            const p = toNorm(e);
            if (isDrawing) {
              setDraftPoints((prev) => [...prev, p]);
            } else if (isMarkup || isShapeTool) {
              setDraftRect((prev) => (prev ? { ...prev, x1: p.x, y1: p.y } : null));
            }
          }}
          onPointerUp={(e) => {
            if (activePointerRef.current !== e.pointerId) return;
            activePointerRef.current = null;
            if (isDrawing && draftPoints.length >= 2) {
              onAddInk({
                id: createId(),
                page: pageIndex,
                points: draftPoints,
                color: drawColor,
                width: drawWidth,
                opacity: 0.9,
              });
            } else if (isMarkup && draftRect) {
              const x = Math.min(draftRect.x0, draftRect.x1);
              const y = Math.min(draftRect.y0, draftRect.y1);
              const w = Math.abs(draftRect.x1 - draftRect.x0);
              const h = Math.max(0.015, Math.abs(draftRect.y1 - draftRect.y0));
              if (w > 0.01) {
                onAddMarkup({
                  id: createId(),
                  page: pageIndex,
                  kind: tool as 'highlight' | 'underline' | 'strike' | 'squiggly',
                  x,
                  y,
                  w,
                  h,
                  color: highlightColor,
                  opacity: tool === 'highlight' ? 0.38 : 0.95,
                });
              }
            } else if (isShapeTool && draftRect) {
              const dist = Math.hypot(draftRect.x1 - draftRect.x0, draftRect.y1 - draftRect.y0);
              if (dist > 0.015) {
                onAddShape({
                  id: createId(),
                  page: pageIndex,
                  kind: activeShapeKind,
                  x0: draftRect.x0,
                  y0: draftRect.y0,
                  x1: draftRect.x1,
                  y1: draftRect.y1,
                  color: drawColor,
                  strokeWidth: drawWidth,
                  opacity: 0.95,
                });
              }
            }
            setDraftPoints([]);
            setDraftRect(null);
          }}
          onPointerCancel={() => {
            activePointerRef.current = null;
            setDraftPoints([]);
            setDraftRect(null);
          }}
        />
      )}

      {/* Subtle page number pill */}
      <div className="pointer-events-none absolute right-2 bottom-2 z-[7] rounded bg-black/45 px-1.5 py-0.5 tabular-nums text-[10px] font-medium text-white">
        {pageIndex + 1}
      </div>
    </div>
  );
}
