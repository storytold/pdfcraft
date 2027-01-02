/**
 * Pure TypeScript PresentationML (PPTX) data model & operations (PC-015).
 *
 * Units:
 * - Coordinates & dimensions inside the OOXML model are stored in EMUs
 *   (English Metric Units: 1 inch = 914400 EMU, 1 point = 12700 EMU, 1 px at 96 dpi = 9525 EMU).
 * - Standard Widescreen 16:9 slide: 12192000 × 6858000 EMU (13.333" × 7.5", 960 × 540 pt, 1280 × 720 px).
 * - Standard 4:3 slide: 9144000 × 6858000 EMU (10" × 7.5", 720 × 540 pt, 960 × 720 px).
 *
 * Preserves slide masters, layouts, relationships, media, and raw transition/animation XML
 * so round-trips never silently drop PowerPoint parts.
 */

export const EMU_PER_INCH = 914_400;
export const EMU_PER_PT = 12_700;
export const EMU_PER_PX = 9_525; // 96 dpi

export const SLIDE_SIZE_16_9 = { widthEmu: 12_192_000, heightEmu: 6_858_000, label: 'Widescreen 16:9' } as const;
export const SLIDE_SIZE_4_3 = { widthEmu: 9_144_000, heightEmu: 6_858_000, label: 'Standard 4:3' } as const;
export const SLIDE_SIZE_A4_LANDSCAPE = { widthEmu: 10_692_000, heightEmu: 7_560_000, label: 'A4 Landscape' } as const;

export function emuToPx(emu: number): number {
  return emu / EMU_PER_PX;
}

export function pxToEmu(px: number): number {
  return Math.round(px * EMU_PER_PX);
}

export function emuToPt(emu: number): number {
  return emu / EMU_PER_PT;
}

export function ptToEmu(pt: number): number {
  return Math.round(pt * EMU_PER_PT);
}

export function emuToInches(emu: number): number {
  return Number((emu / EMU_PER_INCH).toFixed(2));
}

export function inchesToEmu(inches: number): number {
  return Math.round(inches * EMU_PER_INCH);
}

export type PptxLayoutKind =
  | 'title'
  | 'titleContent'
  | 'sectionHeader'
  | 'twoColumn'
  | 'blank';

export const PPTX_LAYOUT_LABELS: Record<PptxLayoutKind, string> = {
  title: 'Title slide',
  titleContent: 'Title & content',
  sectionHeader: 'Section header',
  twoColumn: 'Two column',
  blank: 'Blank',
};

export type PptxShapePreset =
  | 'rect'
  | 'roundRect'
  | 'ellipse'
  | 'triangle'
  | 'diamond'
  | 'rightArrow'
  | 'line'
  | 'chevron';

export const PPTX_SHAPE_LABELS: Record<PptxShapePreset, string> = {
  rect: 'Rectangle',
  roundRect: 'Rounded rect',
  ellipse: 'Oval',
  triangle: 'Triangle',
  diamond: 'Diamond',
  rightArrow: 'Arrow',
  line: 'Line',
  chevron: 'Chevron',
};

export type PptxTextAlign = 'l' | 'ctr' | 'r' | 'just';
export type PptxVerticalAlign = 't' | 'ctr' | 'b';

export type PptxTransitionKind = 'none' | 'fade' | 'push' | 'wipe' | 'cut';

export const PPTX_TRANSITION_LABELS: Record<PptxTransitionKind, string> = {
  none: 'None',
  fade: 'Fade',
  push: 'Push',
  wipe: 'Wipe',
  cut: 'Cut',
};

export interface PptxTransition {
  kind: PptxTransitionKind;
  durationMs: number;
  rawXml?: string;
}

export interface PptxAnimationSummary {
  effectCount: number;
  supportedCount: number;
  unsupportedCount: number;
  labels: string[];
  rawTimingXml?: string;
}

export interface PptxTextRun {
  text: string;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  colorHex?: string; // 6-digit uppercase RGB without '#'
  fontSizePt?: number;
  fontFamily?: string;
}

export interface PptxParagraph {
  align?: PptxTextAlign;
  bullet?: boolean;
  spaceAfterPt?: number;
  runs: PptxTextRun[];
}

export interface PptxObjectBase {
  id: string;
  name: string;
  xEmu: number;
  yEmu: number;
  wEmu: number;
  hEmu: number;
  rotationDeg?: number;
  zIndex?: number; // Implicitly matches array order when serialized
  opacity?: number; // 0..1
  placeholderType?: string; // e.g. 'title', 'ctrTitle', 'subTitle', 'body'
}

export interface PptxTextObject extends PptxObjectBase {
  kind: 'text';
  fillHex?: string;
  strokeHex?: string;
  strokeWidthPt?: number;
  valign?: PptxVerticalAlign;
  paddingPt?: number;
  paragraphs: PptxParagraph[];
}

export interface PptxShapeObject extends PptxObjectBase {
  kind: 'shape';
  preset: PptxShapePreset;
  fillHex?: string;
  strokeHex?: string;
  strokeWidthPt?: number;
  valign?: PptxVerticalAlign;
  paragraphs: PptxParagraph[];
  rawGeomXml?: string;
}

export interface PptxImageObject extends PptxObjectBase {
  kind: 'image';
  mediaId: string; // key into presentation.media
  altText?: string;
  strokeHex?: string;
  strokeWidthPt?: number;
}

export interface PptxTableCell {
  text: string;
  bold?: boolean;
  italic?: boolean;
  colorHex?: string;
  fillHex?: string;
  fontSizePt?: number;
  align?: PptxTextAlign;
}

export interface PptxTableObject extends PptxObjectBase {
  kind: 'table';
  rows: PptxTableCell[][];
  borderHex?: string;
  headerRow?: boolean;
  colWidthsRatio?: number[];
}

export interface PptxUnsupportedFrameObject extends PptxObjectBase {
  kind: 'unsupported';
  label: string;
  reason: string;
  rawXml?: string;
}

export type PptxObject =
  | PptxTextObject
  | PptxShapeObject
  | PptxImageObject
  | PptxTableObject
  | PptxUnsupportedFrameObject;

export interface PptxMediaAsset {
  id: string;
  partName: string; // e.g. 'ppt/media/image1.png'
  mimeType: string;
  ext: string; // 'png' | 'jpeg' | 'jpg' | 'webp' | 'gif' | 'svg'
  bytes: Uint8Array;
}

export interface PptxSlideRel {
  id: string;
  type: string;
  target: string;
  targetMode?: string;
}

export interface PptxSlide {
  id: string;
  slideNumber: number; // 1-based when serialized
  layout: PptxLayoutKind;
  layoutRelTarget?: string; // e.g. '../slideLayouts/slideLayout1.xml'
  backgroundHex: string;
  backgroundRawXml?: string;
  objects: PptxObject[];
  notes: string;
  transition: PptxTransition;
  animations?: PptxAnimationSummary;
  extraRels?: PptxSlideRel[];
}

export type PptxWarningCode =
  | 'SMARTART_PRESERVED'
  | 'CHART_PRESERVED'
  | 'EMBEDDED_MEDIA_PRESERVED'
  | 'OLE_OBJECT_PRESERVED'
  | 'COMPLEX_ANIMATION_PRESERVED'
  | 'COMMENT_NOTES_PRESERVED'
  | 'CUSTOM_GEOMETRY_SIMPLIFIED'
  | 'GRADIENT_BACKGROUND_SIMPLIFIED'
  | 'GROUP_SHAPE_FLATTENED'
  | 'MACRO_STRIPPED'
  | 'EXTERNAL_LINK_DETECTED'
  | 'THEME_FALLBACK'
  | 'IMAGE_UNSUPPORTED_PDF';

export interface PptxCompatibilityWarning {
  code: PptxWarningCode;
  severity: 'info' | 'warning';
  message: string;
  slideNumber?: number;
}

export interface PptxMetadata {
  title: string;
  author: string;
  subject: string;
  createdIso: string;
  modifiedIso: string;
}

export interface PptxThemePalette {
  name: string;
  dk1: string;
  lt1: string;
  dk2: string;
  lt2: string;
  accent1: string;
  accent2: string;
  accent3: string;
  accent4: string;
  accent5: string;
  accent6: string;
}

export const DEFAULT_PPTX_THEME: PptxThemePalette = {
  name: 'PdfCraft Slate',
  dk1: '0F172A',
  lt1: 'FFFFFF',
  dk2: '1E293B',
  lt2: 'F1F5F9',
  accent1: '2563EB',
  accent2: '0F766E',
  accent3: 'D97706',
  accent4: '475569',
  accent5: 'DC2626',
  accent6: '0891B2',
};

export interface PptxPresentation {
  metadata: PptxMetadata;
  slideWidthEmu: number;
  slideHeightEmu: number;
  theme: PptxThemePalette;
  slides: PptxSlide[];
  media: Map<string, PptxMediaAsset>;
  /** Untouched OOXML parts preserved byte-for-byte on re-save (masters, layouts, theme, charts, etc.). */
  preservedParts: Map<string, Uint8Array>;
  warnings: PptxCompatibilityWarning[];
  masterCount: number;
  layoutCount: number;
}

export type PptxTemplateKind = 'pitch' | 'proposal' | 'minimal' | 'blank';

let idCounter = 1;
export function nextPptxId(prefix = 'obj'): string {
  idCounter += 1;
  return `${prefix}-${Date.now().toString(36)}-${idCounter.toString(36)}`;
}

export function normalizeHex(raw: string | undefined, fallback = '1E293B'): string {
  if (!raw) return fallback;
  const cleaned = raw.replace(/[^0-9a-fA-F]/g, '').toUpperCase();
  if (cleaned.length === 3) {
    return `${cleaned[0]}${cleaned[0]}${cleaned[1]}${cleaned[1]}${cleaned[2]}${cleaned[2]}`;
  }
  if (cleaned.length >= 6) return cleaned.slice(0, 6);
  return fallback;
}

export function cssHex(hex: string | undefined, fallback = '#1E293B'): string {
  if (!hex) return fallback;
  return `#${normalizeHex(hex, fallback.replace('#', ''))}`;
}

export function makeTextParagraph(
  text: string,
  opts: Partial<Omit<PptxTextRun, 'text'>> & { align?: PptxTextAlign; bullet?: boolean; spaceAfterPt?: number } = {}
): PptxParagraph {
  return {
    align: opts.align ?? 'l',
    bullet: opts.bullet,
    spaceAfterPt: opts.spaceAfterPt,
    runs: [
      {
        text,
        bold: opts.bold,
        italic: opts.italic,
        underline: opts.underline,
        colorHex: opts.colorHex ? normalizeHex(opts.colorHex) : undefined,
        fontSizePt: opts.fontSizePt,
        fontFamily: opts.fontFamily,
      },
    ],
  };
}

export function getObjectPlainText(obj: PptxObject): string {
  if (obj.kind === 'text' || obj.kind === 'shape') {
    return obj.paragraphs.map((p) => p.runs.map((r) => r.text).join('')).join('\n');
  }
  if (obj.kind === 'table') {
    return obj.rows.map((r) => r.map((c) => c.text).join(' | ')).join('\n');
  }
  if (obj.kind === 'image') {
    return obj.altText ?? '';
  }
  return obj.label;
}

export function setObjectPlainText(obj: PptxObject, text: string): PptxObject {
  if (obj.kind !== 'text' && obj.kind !== 'shape') return obj;
  const firstPara = obj.paragraphs[0];
  const firstRun = firstPara?.runs[0];
  const lines = text.split('\n');
  const nextParagraphs: PptxParagraph[] = lines.map((line) => ({
    align: firstPara?.align ?? 'l',
    bullet: firstPara?.bullet,
    spaceAfterPt: firstPara?.spaceAfterPt,
    runs: [
      {
        text: line,
        bold: firstRun?.bold,
        italic: firstRun?.italic,
        underline: firstRun?.underline,
        colorHex: firstRun?.colorHex,
        fontSizePt: firstRun?.fontSizePt,
        fontFamily: firstRun?.fontFamily,
      },
    ],
  }));
  return { ...obj, paragraphs: nextParagraphs };
}

export function buildLayoutObjects(
  layout: PptxLayoutKind,
  slideW: number,
  slideH: number,
  theme: PptxThemePalette = DEFAULT_PPTX_THEME
): PptxObject[] {
  const mx = Math.round(slideW * 0.075);
  const contentW = slideW - mx * 2;
  const isDark = layout === 'sectionHeader';
  const titleColor = isDark ? theme.lt1 : theme.dk1;
  const bodyColor = isDark ? 'CBD5E1' : '334155';

  if (layout === 'blank') return [];

  if (layout === 'title') {
    return [
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'Accent Bar',
        preset: 'rect',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.28),
        wEmu: Math.round(slideW * 0.065),
        hEmu: Math.round(slideH * 0.012),
        fillHex: theme.accent1,
        paragraphs: [],
      },
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Title',
        placeholderType: 'ctrTitle',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.32),
        wEmu: contentW,
        hEmu: Math.round(slideH * 0.2),
        valign: 'b',
        paragraphs: [
          makeTextParagraph('Presentation Title', {
            bold: true,
            fontSizePt: 40,
            colorHex: titleColor,
            fontFamily: 'Plus Jakarta Sans',
          }),
        ],
      },
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Subtitle',
        placeholderType: 'subTitle',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.54),
        wEmu: Math.round(contentW * 0.78),
        hEmu: Math.round(slideH * 0.14),
        valign: 't',
        paragraphs: [
          makeTextParagraph('Subtitle, author, or date', {
            fontSizePt: 18,
            colorHex: '64748B',
            fontFamily: 'DM Sans',
          }),
        ],
      },
    ];
  }

  if (layout === 'sectionHeader') {
    return [
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Section Kicker',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.34),
        wEmu: contentW,
        hEmu: Math.round(slideH * 0.07),
        valign: 'b',
        paragraphs: [
          makeTextParagraph('Section 01', {
            bold: true,
            fontSizePt: 14,
            colorHex: '93C5FD',
            fontFamily: 'DM Sans',
          }),
        ],
      },
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Section Title',
        placeholderType: 'title',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.42),
        wEmu: contentW,
        hEmu: Math.round(slideH * 0.18),
        valign: 't',
        paragraphs: [
          makeTextParagraph('Section Title', {
            bold: true,
            fontSizePt: 36,
            colorHex: titleColor,
            fontFamily: 'Plus Jakarta Sans',
          }),
        ],
      },
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Section Summary',
        placeholderType: 'body',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.6),
        wEmu: Math.round(contentW * 0.7),
        hEmu: Math.round(slideH * 0.12),
        valign: 't',
        paragraphs: [
          makeTextParagraph('Brief overview of the key points covered in this section.', {
            fontSizePt: 16,
            colorHex: bodyColor,
            fontFamily: 'DM Sans',
          }),
        ],
      },
    ];
  }

  if (layout === 'twoColumn') {
    const colGap = Math.round(slideW * 0.04);
    const colW = Math.round((contentW - colGap) / 2);
    return [
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Title',
        placeholderType: 'title',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.08),
        wEmu: contentW,
        hEmu: Math.round(slideH * 0.13),
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('Comparison Title', {
            bold: true,
            fontSizePt: 26,
            colorHex: titleColor,
            fontFamily: 'Plus Jakarta Sans',
          }),
        ],
      },
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Left Column',
        placeholderType: 'body',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.25),
        wEmu: colW,
        hEmu: Math.round(slideH * 0.62),
        fillHex: 'F8FAFC',
        strokeHex: 'E2E8F0',
        strokeWidthPt: 1,
        paddingPt: 14,
        valign: 't',
        paragraphs: [
          makeTextParagraph('Column One', { bold: true, fontSizePt: 17, colorHex: titleColor, spaceAfterPt: 8 }),
          makeTextParagraph('Add supporting insight or key metric', { bullet: true, fontSizePt: 14, colorHex: bodyColor, spaceAfterPt: 6 }),
          makeTextParagraph('Second point with concise detail', { bullet: true, fontSizePt: 14, colorHex: bodyColor }),
        ],
      },
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Right Column',
        placeholderType: 'body',
        xEmu: mx + colW + colGap,
        yEmu: Math.round(slideH * 0.25),
        wEmu: colW,
        hEmu: Math.round(slideH * 0.62),
        fillHex: 'F8FAFC',
        strokeHex: 'E2E8F0',
        strokeWidthPt: 1,
        paddingPt: 14,
        valign: 't',
        paragraphs: [
          makeTextParagraph('Column Two', { bold: true, fontSizePt: 17, colorHex: titleColor, spaceAfterPt: 8 }),
          makeTextParagraph('Compare options or next steps', { bullet: true, fontSizePt: 14, colorHex: bodyColor, spaceAfterPt: 6 }),
          makeTextParagraph('Keep each point clear and scannable', { bullet: true, fontSizePt: 14, colorHex: bodyColor }),
        ],
      },
    ];
  }

  // titleContent
  return [
    {
      id: nextPptxId('txt'),
      kind: 'text',
      name: 'Title',
      placeholderType: 'title',
      xEmu: mx,
      yEmu: Math.round(slideH * 0.08),
      wEmu: contentW,
      hEmu: Math.round(slideH * 0.13),
      valign: 'ctr',
      paragraphs: [
        makeTextParagraph('Slide Title', {
          bold: true,
          fontSizePt: 26,
          colorHex: titleColor,
          fontFamily: 'Plus Jakarta Sans',
        }),
      ],
    },
    {
      id: nextPptxId('shape'),
      kind: 'shape',
      name: 'Divider Line',
      preset: 'line',
      xEmu: mx,
      yEmu: Math.round(slideH * 0.22),
      wEmu: contentW,
      hEmu: ptToEmu(2),
      strokeHex: 'E2E8F0',
      strokeWidthPt: 1.5,
      paragraphs: [],
    },
    {
      id: nextPptxId('txt'),
      kind: 'text',
      name: 'Content',
      placeholderType: 'body',
      xEmu: mx,
      yEmu: Math.round(slideH * 0.27),
      wEmu: contentW,
      hEmu: Math.round(slideH * 0.58),
      valign: 't',
      paragraphs: [
        makeTextParagraph('First key point for this slide', { bullet: true, fontSizePt: 18, colorHex: bodyColor, spaceAfterPt: 10 }),
        makeTextParagraph('Second supporting point or evidence', { bullet: true, fontSizePt: 18, colorHex: bodyColor, spaceAfterPt: 10 }),
        makeTextParagraph('Third action item or takeaway', { bullet: true, fontSizePt: 18, colorHex: bodyColor }),
      ],
    },
  ];
}

export function createSlide(
  layout: PptxLayoutKind,
  slideNumber: number,
  slideW: number,
  slideH: number,
  theme: PptxThemePalette = DEFAULT_PPTX_THEME
): PptxSlide {
  return {
    id: nextPptxId('slide'),
    slideNumber,
    layout,
    backgroundHex: layout === 'sectionHeader' ? theme.dk1 : 'FFFFFF',
    objects: buildLayoutObjects(layout, slideW, slideH, theme),
    notes: '',
    transition: { kind: 'none', durationMs: 350 },
  };
}

export function createStarterPresentation(
  template: PptxTemplateKind = 'pitch',
  title = 'Untitled Presentation'
): PptxPresentation {
  const now = new Date().toISOString();
  const slideW = SLIDE_SIZE_16_9.widthEmu;
  const slideH = SLIDE_SIZE_16_9.heightEmu;
  const theme: PptxThemePalette = { ...DEFAULT_PPTX_THEME };

  const base: PptxPresentation = {
    metadata: {
      title: title.trim() || 'Untitled Presentation',
      author: 'PdfCraft User',
      subject: '',
      createdIso: now,
      modifiedIso: now,
    },
    slideWidthEmu: slideW,
    slideHeightEmu: slideH,
    theme,
    slides: [],
    media: new Map(),
    preservedParts: new Map(),
    warnings: [],
    masterCount: 1,
    layoutCount: 5,
  };

  if (template === 'blank') {
    base.slides = [createSlide('blank', 1, slideW, slideH, theme)];
    return base;
  }

  if (template === 'minimal') {
    const s1 = createSlide('title', 1, slideW, slideH, theme);
    s1.objects = s1.objects.map((o) =>
      o.placeholderType === 'ctrTitle'
        ? setObjectPlainText(o, base.metadata.title)
        : o.placeholderType === 'subTitle'
          ? setObjectPlainText(o, 'Minimal Offline Deck · Built in PdfCraft')
          : o
    );
    const s2 = createSlide('titleContent', 2, slideW, slideH, theme);
    s2.objects = s2.objects.map((o) =>
      o.placeholderType === 'title' ? setObjectPlainText(o, 'Agenda') : o
    );
    s2.notes = 'Outline the key discussion points before diving into details.';
    base.slides = [s1, s2];
    return base;
  }

  if (template === 'proposal') {
    const mx = Math.round(slideW * 0.075);
    const cw = slideW - mx * 2;
    const s1: PptxSlide = {
      id: nextPptxId('slide'),
      slideNumber: 1,
      layout: 'sectionHeader',
      backgroundHex: '0F172A',
      notes: 'Introduce the project objective, scope, and timeline.',
      transition: { kind: 'fade', durationMs: 400 },
      objects: [
        {
          id: nextPptxId('shape'),
          kind: 'shape',
          name: 'Top Rule',
          preset: 'rect',
          xEmu: mx,
          yEmu: Math.round(slideH * 0.27),
          wEmu: Math.round(slideW * 0.08),
          hEmu: Math.round(slideH * 0.012),
          fillHex: '38BDF8',
          paragraphs: [],
        },
        {
          id: nextPptxId('txt'),
          kind: 'text',
          name: 'Title',
          placeholderType: 'ctrTitle',
          xEmu: mx,
          yEmu: Math.round(slideH * 0.32),
          wEmu: cw,
          hEmu: Math.round(slideH * 0.2),
          valign: 'b',
          paragraphs: [
            makeTextParagraph('Project Proposal', { bold: true, fontSizePt: 42, colorHex: 'FFFFFF', fontFamily: 'Plus Jakarta Sans' }),
          ],
        },
        {
          id: nextPptxId('txt'),
          kind: 'text',
          name: 'Subtitle',
          placeholderType: 'subTitle',
          xEmu: mx,
          yEmu: Math.round(slideH * 0.54),
          wEmu: Math.round(cw * 0.72),
          hEmu: Math.round(slideH * 0.12),
          valign: 't',
          paragraphs: [
            makeTextParagraph('Scope, milestones, and deliverables for Q2 launch', { fontSizePt: 18, colorHex: '94A3B8', fontFamily: 'DM Sans' }),
          ],
        },
      ],
    };

    const s2: PptxSlide = {
      id: nextPptxId('slide'),
      slideNumber: 2,
      layout: 'twoColumn',
      backgroundHex: 'FFFFFF',
      notes: 'Clarify what is in scope vs out of scope.',
      transition: { kind: 'fade', durationMs: 350 },
      objects: buildLayoutObjects('twoColumn', slideW, slideH, theme).map((o) => {
        if (o.name === 'Title') return setObjectPlainText(o, 'Scope & Objectives');
        if (o.name === 'Left Column' && o.kind === 'text') {
          return {
            ...o,
            paragraphs: [
              makeTextParagraph('In Scope', { bold: true, fontSizePt: 17, colorHex: '0F172A', spaceAfterPt: 8 }),
              makeTextParagraph('Offline presentation authoring & export', { bullet: true, fontSizePt: 14, colorHex: '334155', spaceAfterPt: 6 }),
              makeTextParagraph('Slide layouts, shapes, images, and tables', { bullet: true, fontSizePt: 14, colorHex: '334155', spaceAfterPt: 6 }),
              makeTextParagraph('Safe round-trip of slide masters & notes', { bullet: true, fontSizePt: 14, colorHex: '334155' }),
            ],
          };
        }
        if (o.name === 'Right Column' && o.kind === 'text') {
          return {
            ...o,
            paragraphs: [
              makeTextParagraph('Success Criteria', { bold: true, fontSizePt: 17, colorHex: '0F172A', spaceAfterPt: 8 }),
              makeTextParagraph('Zero external network calls offline', { bullet: true, fontSizePt: 14, colorHex: '334155', spaceAfterPt: 6 }),
              makeTextParagraph('Verified golden-file round-trip suite', { bullet: true, fontSizePt: 14, colorHex: '334155', spaceAfterPt: 6 }),
              makeTextParagraph('Clear warnings for unsupported content', { bullet: true, fontSizePt: 14, colorHex: '334155' }),
            ],
          };
        }
        return o;
      }),
    };

    const s3: PptxSlide = {
      id: nextPptxId('slide'),
      slideNumber: 3,
      layout: 'titleContent',
      backgroundHex: 'FFFFFF',
      notes: 'Walk through the delivery schedule and owners.',
      transition: { kind: 'push', durationMs: 350 },
      objects: [
        {
          id: nextPptxId('txt'),
          kind: 'text',
          name: 'Title',
          placeholderType: 'title',
          xEmu: mx,
          yEmu: Math.round(slideH * 0.08),
          wEmu: cw,
          hEmu: Math.round(slideH * 0.13),
          valign: 'ctr',
          paragraphs: [makeTextParagraph('Delivery Timeline', { bold: true, fontSizePt: 26, colorHex: '0F172A', fontFamily: 'Plus Jakarta Sans' })],
        },
        {
          id: nextPptxId('tbl'),
          kind: 'table',
          name: 'Timeline Table',
          xEmu: mx,
          yEmu: Math.round(slideH * 0.27),
          wEmu: cw,
          hEmu: Math.round(slideH * 0.5),
          borderHex: 'CBD5E1',
          headerRow: true,
          rows: [
            [
              { text: 'Milestone', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 13 },
              { text: 'Owner', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 13 },
              { text: 'Target', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 13 },
              { text: 'Status', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 13 },
            ],
            [
              { text: 'Discovery & spec', fillHex: 'FFFFFF', colorHex: '1E293B', fontSizePt: 13 },
              { text: 'Product', fillHex: 'FFFFFF', colorHex: '475569', fontSizePt: 13 },
              { text: 'Week 1', fillHex: 'FFFFFF', colorHex: '475569', fontSizePt: 13 },
              { text: 'Complete', fillHex: 'ECFDF5', colorHex: '047857', fontSizePt: 13, bold: true },
            ],
            [
              { text: 'Core editor & codec', fillHex: 'F8FAFC', colorHex: '1E293B', fontSizePt: 13 },
              { text: 'Engineering', fillHex: 'F8FAFC', colorHex: '475569', fontSizePt: 13 },
              { text: 'Week 3', fillHex: 'F8FAFC', colorHex: '475569', fontSizePt: 13 },
              { text: 'In progress', fillHex: 'EFF6FF', colorHex: '1D4ED8', fontSizePt: 13, bold: true },
            ],
            [
              { text: 'QA & golden tests', fillHex: 'FFFFFF', colorHex: '1E293B', fontSizePt: 13 },
              { text: 'Quality', fillHex: 'FFFFFF', colorHex: '475569', fontSizePt: 13 },
              { text: 'Week 4', fillHex: 'FFFFFF', colorHex: '475569', fontSizePt: 13 },
              { text: 'Planned', fillHex: 'FFFFFF', colorHex: '64748B', fontSizePt: 13 },
            ],
          ],
        },
      ],
    };

    base.slides = [s1, s2, s3];
    return base;
  }

  // Default: 'pitch' — Quarterly Review (4 rich slides showcasing shapes, tables, layouts, notes, transitions)
  const mx = Math.round(slideW * 0.075);
  const cw = slideW - mx * 2;
  const s1: PptxSlide = {
    id: nextPptxId('slide'),
    slideNumber: 1,
    layout: 'title',
    backgroundHex: 'FFFFFF',
    notes: 'Welcome everyone to the Q1 review. Highlight growth and operational efficiency.',
    transition: { kind: 'fade', durationMs: 400 },
    objects: [
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'Right Accent Block',
        preset: 'rect',
        xEmu: Math.round(slideW * 0.78),
        yEmu: 0,
        wEmu: Math.round(slideW * 0.22),
        hEmu: slideH,
        fillHex: '0F172A',
        paragraphs: [],
      },
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'Accent Pill',
        preset: 'rect',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.29),
        wEmu: Math.round(slideW * 0.07),
        hEmu: Math.round(slideH * 0.013),
        fillHex: '2563EB',
        paragraphs: [],
      },
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Title',
        placeholderType: 'ctrTitle',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.34),
        wEmu: Math.round(slideW * 0.66),
        hEmu: Math.round(slideH * 0.22),
        valign: 'b',
        paragraphs: [
          makeTextParagraph('Quarterly Business Review', { bold: true, fontSizePt: 40, colorHex: '0F172A', fontFamily: 'Plus Jakarta Sans' }),
        ],
      },
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Subtitle',
        placeholderType: 'subTitle',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.59),
        wEmu: Math.round(slideW * 0.6),
        hEmu: Math.round(slideH * 0.12),
        valign: 't',
        paragraphs: [
          makeTextParagraph('Q1 Performance, Product Roadmap & FY Outlook', { fontSizePt: 18, colorHex: '475569', fontFamily: 'DM Sans' }),
        ],
      },
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'Deck Badge Shape',
        preset: 'roundRect',
        xEmu: Math.round(slideW * 0.82),
        yEmu: Math.round(slideH * 0.43),
        wEmu: Math.round(slideW * 0.14),
        hEmu: Math.round(slideH * 0.14),
        fillHex: '2563EB',
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('Q1', { bold: true, fontSizePt: 28, colorHex: 'FFFFFF', align: 'ctr' }),
        ],
      },
    ],
  };

  const s2: PptxSlide = {
    id: nextPptxId('slide'),
    slideNumber: 2,
    layout: 'titleContent',
    backgroundHex: 'FFFFFF',
    notes: 'Walk through the three headline metrics before referencing the regional table on slide 3.',
    transition: { kind: 'fade', durationMs: 350 },
    objects: [
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Title',
        placeholderType: 'title',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.08),
        wEmu: cw,
        hEmu: Math.round(slideH * 0.13),
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('Q1 Headline Results', { bold: true, fontSizePt: 28, colorHex: '0F172A', fontFamily: 'Plus Jakarta Sans' }),
        ],
      },
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'KPI Card 1',
        preset: 'roundRect',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.27),
        wEmu: Math.round(cw * 0.31),
        hEmu: Math.round(slideH * 0.28),
        fillHex: 'F1F5F9',
        strokeHex: 'E2E8F0',
        strokeWidthPt: 1,
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('$4.8M', { bold: true, fontSizePt: 34, colorHex: '0F172A', align: 'ctr', spaceAfterPt: 4 }),
          makeTextParagraph('Recurring Revenue (+24%)', { fontSizePt: 13, colorHex: '475569', align: 'ctr' }),
        ],
      },
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'KPI Card 2',
        preset: 'roundRect',
        xEmu: mx + Math.round(cw * 0.345),
        yEmu: Math.round(slideH * 0.27),
        wEmu: Math.round(cw * 0.31),
        hEmu: Math.round(slideH * 0.28),
        fillHex: 'F1F5F9',
        strokeHex: 'E2E8F0',
        strokeWidthPt: 1,
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('96.4%', { bold: true, fontSizePt: 34, colorHex: '0F766E', align: 'ctr', spaceAfterPt: 4 }),
          makeTextParagraph('Net Retention Rate', { fontSizePt: 13, colorHex: '475569', align: 'ctr' }),
        ],
      },
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'KPI Card 3',
        preset: 'roundRect',
        xEmu: mx + Math.round(cw * 0.69),
        yEmu: Math.round(slideH * 0.27),
        wEmu: Math.round(cw * 0.31),
        hEmu: Math.round(slideH * 0.28),
        fillHex: 'F1F5F9',
        strokeHex: 'E2E8F0',
        strokeWidthPt: 1,
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('14,200', { bold: true, fontSizePt: 34, colorHex: '2563EB', align: 'ctr', spaceAfterPt: 4 }),
          makeTextParagraph('Active Workspaces', { fontSizePt: 13, colorHex: '475569', align: 'ctr' }),
        ],
      },
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Key Takeaways',
        placeholderType: 'body',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.61),
        wEmu: cw,
        hEmu: Math.round(slideH * 0.26),
        valign: 't',
        paragraphs: [
          makeTextParagraph('Enterprise renewals exceeded plan by 6 percentage points across EMEA and North America.', { bullet: true, fontSizePt: 15, colorHex: '334155', spaceAfterPt: 8 }),
          makeTextParagraph('Offline document workflows drove 42% of new team upgrades this quarter.', { bullet: true, fontSizePt: 15, colorHex: '334155' }),
        ],
      },
    ],
  };

  const s3: PptxSlide = {
    id: nextPptxId('slide'),
    slideNumber: 3,
    layout: 'titleContent',
    backgroundHex: 'FFFFFF',
    notes: 'Highlight APAC acceleration and North America stability.',
    transition: { kind: 'push', durationMs: 380 },
    objects: [
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Title',
        placeholderType: 'title',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.08),
        wEmu: cw,
        hEmu: Math.round(slideH * 0.13),
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('Regional Breakdown', { bold: true, fontSizePt: 28, colorHex: '0F172A', fontFamily: 'Plus Jakarta Sans' }),
        ],
      },
      {
        id: nextPptxId('tbl'),
        kind: 'table',
        name: 'Regional Metrics Table',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.26),
        wEmu: cw,
        hEmu: Math.round(slideH * 0.52),
        borderHex: 'CBD5E1',
        headerRow: true,
        rows: [
          [
            { text: 'Region', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 14 },
            { text: 'Q1 Actual', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 14, align: 'r' },
            { text: 'Target', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 14, align: 'r' },
            { text: 'YoY Growth', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 14, align: 'r' },
          ],
          [
            { text: 'North America', fillHex: 'FFFFFF', colorHex: '0F172A', fontSizePt: 14 },
            { text: '$2.40M', fillHex: 'FFFFFF', colorHex: '0F172A', fontSizePt: 14, align: 'r' },
            { text: '$2.25M', fillHex: 'FFFFFF', colorHex: '475569', fontSizePt: 14, align: 'r' },
            { text: '+21%', fillHex: 'ECFDF5', colorHex: '047857', fontSizePt: 14, bold: true, align: 'r' },
          ],
          [
            { text: 'EMEA', fillHex: 'F8FAFC', colorHex: '0F172A', fontSizePt: 14 },
            { text: '$1.48M', fillHex: 'F8FAFC', colorHex: '0F172A', fontSizePt: 14, align: 'r' },
            { text: '$1.40M', fillHex: 'F8FAFC', colorHex: '475569', fontSizePt: 14, align: 'r' },
            { text: '+26%', fillHex: 'ECFDF5', colorHex: '047857', fontSizePt: 14, bold: true, align: 'r' },
          ],
          [
            { text: 'APAC', fillHex: 'FFFFFF', colorHex: '0F172A', fontSizePt: 14 },
            { text: '$0.92M', fillHex: 'FFFFFF', colorHex: '0F172A', fontSizePt: 14, align: 'r' },
            { text: '$0.85M', fillHex: 'FFFFFF', colorHex: '475569', fontSizePt: 14, align: 'r' },
            { text: '+34%', fillHex: 'EFF6FF', colorHex: '1D4ED8', fontSizePt: 14, bold: true, align: 'r' },
          ],
        ],
      },
    ],
  };

  const s4: PptxSlide = {
    id: nextPptxId('slide'),
    slideNumber: 4,
    layout: 'sectionHeader',
    backgroundHex: '0F172A',
    notes: 'Close with concrete Q2 priorities and invite questions.',
    transition: { kind: 'wipe', durationMs: 380 },
    objects: [
      {
        id: nextPptxId('txt'),
        kind: 'text',
        name: 'Next Steps Title',
        placeholderType: 'title',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.24),
        wEmu: cw,
        hEmu: Math.round(slideH * 0.16),
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('Q2 Priorities', { bold: true, fontSizePt: 34, colorHex: 'FFFFFF', fontFamily: 'Plus Jakarta Sans' }),
        ],
      },
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'Step 1 Arrow',
        preset: 'chevron',
        xEmu: mx,
        yEmu: Math.round(slideH * 0.46),
        wEmu: Math.round(cw * 0.31),
        hEmu: Math.round(slideH * 0.16),
        fillHex: '1D4ED8',
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('1. Offline Suite', { bold: true, fontSizePt: 16, colorHex: 'FFFFFF', align: 'ctr' }),
        ],
      },
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'Step 2 Arrow',
        preset: 'chevron',
        xEmu: mx + Math.round(cw * 0.34),
        yEmu: Math.round(slideH * 0.46),
        wEmu: Math.round(cw * 0.31),
        hEmu: Math.round(slideH * 0.16),
        fillHex: '0F766E',
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('2. Interop QA', { bold: true, fontSizePt: 16, colorHex: 'FFFFFF', align: 'ctr' }),
        ],
      },
      {
        id: nextPptxId('shape'),
        kind: 'shape',
        name: 'Step 3 Arrow',
        preset: 'chevron',
        xEmu: mx + Math.round(cw * 0.68),
        yEmu: Math.round(slideH * 0.46),
        wEmu: Math.round(cw * 0.31),
        hEmu: Math.round(slideH * 0.16),
        fillHex: '334155',
        valign: 'ctr',
        paragraphs: [
          makeTextParagraph('3. Mobile Release', { bold: true, fontSizePt: 16, colorHex: 'FFFFFF', align: 'ctr' }),
        ],
      },
    ],
  };

  base.slides = [s1, s2, s3, s4];
  return base;
}

export function clonePptxPresentation(p: PptxPresentation): PptxPresentation {
  const media = new Map<string, PptxMediaAsset>();
  for (const [k, v] of p.media.entries()) {
    media.set(k, { ...v, bytes: v.bytes });
  }
  const preservedParts = new Map<string, Uint8Array>();
  for (const [k, v] of p.preservedParts.entries()) {
    preservedParts.set(k, v);
  }
  return {
    metadata: { ...p.metadata },
    slideWidthEmu: p.slideWidthEmu,
    slideHeightEmu: p.slideHeightEmu,
    theme: { ...p.theme },
    masterCount: p.masterCount,
    layoutCount: p.layoutCount,
    warnings: p.warnings.map((w) => ({ ...w })),
    media,
    preservedParts,
    slides: p.slides.map((s) => ({
      ...s,
      transition: { ...s.transition },
      animations: s.animations ? { ...s.animations, labels: [...s.animations.labels] } : undefined,
      extraRels: s.extraRels ? s.extraRels.map((r) => ({ ...r })) : undefined,
      objects: s.objects.map((o) => {
        if (o.kind === 'text' || o.kind === 'shape') {
          return {
            ...o,
            paragraphs: o.paragraphs.map((pa) => ({
              ...pa,
              runs: pa.runs.map((ru) => ({ ...ru })),
            })),
          };
        }
        if (o.kind === 'table') {
          return {
            ...o,
            colWidthsRatio: o.colWidthsRatio ? [...o.colWidthsRatio] : undefined,
            rows: o.rows.map((row) => row.map((cell) => ({ ...cell }))),
          };
        }
        return { ...o };
      }),
    })),
  };
}

function renumberSlides(slides: PptxSlide[]): PptxSlide[] {
  return slides.map((s, idx) => ({ ...s, slideNumber: idx + 1 }));
}

export function addSlideToPresentation(
  pres: PptxPresentation,
  layout: PptxLayoutKind,
  insertAfterIndex?: number
): { presentation: PptxPresentation; newIndex: number } {
  const next = clonePptxPresentation(pres);
  const idx =
    insertAfterIndex === undefined
      ? next.slides.length
      : Math.max(0, Math.min(next.slides.length, insertAfterIndex + 1));
  const slide = createSlide(layout, idx + 1, next.slideWidthEmu, next.slideHeightEmu, next.theme);
  next.slides.splice(idx, 0, slide);
  next.slides = renumberSlides(next.slides);
  next.metadata.modifiedIso = new Date().toISOString();
  return { presentation: next, newIndex: idx };
}

export function duplicateSlideInPresentation(
  pres: PptxPresentation,
  slideIndex: number
): { presentation: PptxPresentation; newIndex: number } {
  const next = clonePptxPresentation(pres);
  const source = next.slides[slideIndex];
  if (!source) return { presentation: next, newIndex: Math.max(0, next.slides.length - 1) };
  const copy: PptxSlide = {
    ...source,
    id: nextPptxId('slide'),
    objects: source.objects.map((o) => ({ ...o, id: nextPptxId(o.kind) })),
  };
  const newIndex = slideIndex + 1;
  next.slides.splice(newIndex, 0, copy);
  next.slides = renumberSlides(next.slides);
  next.metadata.modifiedIso = new Date().toISOString();
  return { presentation: next, newIndex };
}

export function deleteSlideFromPresentation(
  pres: PptxPresentation,
  slideIndex: number
): { presentation: PptxPresentation; nextIndex: number } {
  if (pres.slides.length <= 1) {
    return { presentation: pres, nextIndex: 0 };
  }
  const next = clonePptxPresentation(pres);
  next.slides.splice(slideIndex, 1);
  next.slides = renumberSlides(next.slides);
  next.metadata.modifiedIso = new Date().toISOString();
  return { presentation: next, nextIndex: Math.min(slideIndex, next.slides.length - 1) };
}

export function moveSlideInPresentation(
  pres: PptxPresentation,
  fromIndex: number,
  toIndex: number
): { presentation: PptxPresentation; activeIndex: number } {
  if (
    fromIndex === toIndex ||
    fromIndex < 0 ||
    toIndex < 0 ||
    fromIndex >= pres.slides.length ||
    toIndex >= pres.slides.length
  ) {
    return { presentation: pres, activeIndex: fromIndex };
  }
  const next = clonePptxPresentation(pres);
  const [moved] = next.slides.splice(fromIndex, 1);
  if (!moved) return { presentation: pres, activeIndex: fromIndex };
  next.slides.splice(toIndex, 0, moved);
  next.slides = renumberSlides(next.slides);
  next.metadata.modifiedIso = new Date().toISOString();
  return { presentation: next, activeIndex: toIndex };
}

export function applyLayoutToSlide(
  pres: PptxPresentation,
  slideIndex: number,
  layout: PptxLayoutKind
): PptxPresentation {
  const next = clonePptxPresentation(pres);
  const slide = next.slides[slideIndex];
  if (!slide) return pres;
  // Preserve existing text content from title/body when switching layouts if present.
  const prevTitle = slide.objects.find(
    (o) => (o.kind === 'text' || o.kind === 'shape') && (o.placeholderType === 'title' || o.placeholderType === 'ctrTitle')
  );
  const prevBody = slide.objects.find(
    (o) => (o.kind === 'text' || o.kind === 'shape') && (o.placeholderType === 'body' || o.placeholderType === 'subTitle')
  );
  const freshObjects = buildLayoutObjects(layout, next.slideWidthEmu, next.slideHeightEmu, next.theme);
  const merged = freshObjects.map((o) => {
    if (prevTitle && (o.placeholderType === 'title' || o.placeholderType === 'ctrTitle')) {
      return setObjectPlainText(o, getObjectPlainText(prevTitle));
    }
    if (prevBody && (o.placeholderType === 'body' || o.placeholderType === 'subTitle')) {
      return setObjectPlainText(o, getObjectPlainText(prevBody));
    }
    return o;
  });
  slide.layout = layout;
  slide.backgroundHex = layout === 'sectionHeader' ? next.theme.dk1 : slide.backgroundHex === next.theme.dk1 ? 'FFFFFF' : slide.backgroundHex;
  slide.backgroundRawXml = undefined;
  slide.objects = merged;
  next.metadata.modifiedIso = new Date().toISOString();
  return next;
}

export function setSlideDimensions(
  pres: PptxPresentation,
  widthEmu: number,
  heightEmu: number,
  scaleObjects = true
): PptxPresentation {
  const safeW = Math.max(inchesToEmu(3), Math.min(inchesToEmu(30), Math.round(widthEmu)));
  const safeH = Math.max(inchesToEmu(2), Math.min(inchesToEmu(20), Math.round(heightEmu)));
  const next = clonePptxPresentation(pres);
  if (scaleObjects && next.slideWidthEmu > 0 && next.slideHeightEmu > 0) {
    const sx = safeW / next.slideWidthEmu;
    const sy = safeH / next.slideHeightEmu;
    for (const s of next.slides) {
      s.objects = s.objects.map((o) => ({
        ...o,
        xEmu: Math.round(o.xEmu * sx),
        yEmu: Math.round(o.yEmu * sy),
        wEmu: Math.max(ptToEmu(12), Math.round(o.wEmu * sx)),
        hEmu: Math.max(ptToEmu(2), Math.round(o.hEmu * sy)),
      }));
    }
  }
  next.slideWidthEmu = safeW;
  next.slideHeightEmu = safeH;
  next.metadata.modifiedIso = new Date().toISOString();
  return next;
}

export function reorderObjectLayer(
  pres: PptxPresentation,
  slideIndex: number,
  objectId: string,
  action: 'front' | 'forward' | 'backward' | 'back'
): PptxPresentation {
  const next = clonePptxPresentation(pres);
  const slide = next.slides[slideIndex];
  if (!slide) return pres;
  const idx = slide.objects.findIndex((o) => o.id === objectId);
  if (idx < 0) return pres;
  const [item] = slide.objects.splice(idx, 1);
  if (!item) return pres;
  if (action === 'front') slide.objects.push(item);
  else if (action === 'back') slide.objects.unshift(item);
  else if (action === 'forward') slide.objects.splice(Math.min(slide.objects.length, idx + 1), 0, item);
  else slide.objects.splice(Math.max(0, idx - 1), 0, item);
  next.metadata.modifiedIso = new Date().toISOString();
  return next;
}

export function addObjectToSlide(
  pres: PptxPresentation,
  slideIndex: number,
  object: PptxObject
): PptxPresentation {
  const next = clonePptxPresentation(pres);
  const slide = next.slides[slideIndex];
  if (!slide) return pres;
  slide.objects.push(object);
  next.metadata.modifiedIso = new Date().toISOString();
  return next;
}

export function updateObjectOnSlide(
  pres: PptxPresentation,
  slideIndex: number,
  objectId: string,
  updater: (obj: PptxObject) => PptxObject
): PptxPresentation {
  const next = clonePptxPresentation(pres);
  const slide = next.slides[slideIndex];
  if (!slide) return pres;
  slide.objects = slide.objects.map((o) => (o.id === objectId ? updater(o) : o));
  next.metadata.modifiedIso = new Date().toISOString();
  return next;
}

export function deleteObjectFromSlide(
  pres: PptxPresentation,
  slideIndex: number,
  objectId: string
): PptxPresentation {
  const next = clonePptxPresentation(pres);
  const slide = next.slides[slideIndex];
  if (!slide) return pres;
  slide.objects = slide.objects.filter((o) => o.id !== objectId);
  next.metadata.modifiedIso = new Date().toISOString();
  return next;
}

export function duplicateObjectOnSlide(
  pres: PptxPresentation,
  slideIndex: number,
  objectId: string
): { presentation: PptxPresentation; newObjectId: string | null } {
  const next = clonePptxPresentation(pres);
  const slide = next.slides[slideIndex];
  if (!slide) return { presentation: pres, newObjectId: null };
  const orig = slide.objects.find((o) => o.id === objectId);
  if (!orig) return { presentation: pres, newObjectId: null };
  const newId = nextPptxId(orig.kind);
  const offset = inchesToEmu(0.25);
  const copy: PptxObject = {
    ...orig,
    id: newId,
    name: `${orig.name} copy`,
    xEmu: Math.min(next.slideWidthEmu - orig.wEmu, orig.xEmu + offset),
    yEmu: Math.min(next.slideHeightEmu - orig.hEmu, orig.yEmu + offset),
  };
  slide.objects.push(copy);
  next.metadata.modifiedIso = new Date().toISOString();
  return { presentation: next, newObjectId: newId };
}

export function replaceTextInPresentation(
  pres: PptxPresentation,
  query: string,
  replacement: string,
  caseSensitive = false
): { presentation: PptxPresentation; replacements: number } {
  if (!query) return { presentation: pres, replacements: 0 };
  const flags = caseSensitive ? 'g' : 'gi';
  const escaped = query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(escaped, flags);
  let count = 0;
  const next = clonePptxPresentation(pres);

  const applyReplace = (text: string): string => {
    const matches = text.match(re);
    if (matches) {
      count += matches.length;
      return text.replace(re, replacement);
    }
    return text;
  };

  for (const slide of next.slides) {
    slide.notes = applyReplace(slide.notes);
    for (const obj of slide.objects) {
      if (obj.kind === 'text' || obj.kind === 'shape') {
        for (const p of obj.paragraphs) {
          for (const r of p.runs) {
            r.text = applyReplace(r.text);
          }
        }
      } else if (obj.kind === 'table') {
        for (const row of obj.rows) {
          for (const cell of row) {
            cell.text = applyReplace(cell.text);
          }
        }
      }
    }
  }
  if (count > 0) next.metadata.modifiedIso = new Date().toISOString();
  return { presentation: next, replacements: count };
}

export function computePresentationStats(pres: PptxPresentation): {
  slideCount: number;
  objectCount: number;
  imageCount: number;
  tableCount: number;
  notesCount: number;
  wordCount: number;
  warningCount: number;
} {
  let objectCount = 0;
  let imageCount = 0;
  let tableCount = 0;
  let notesCount = 0;
  let wordCount = 0;
  for (const s of pres.slides) {
    objectCount += s.objects.length;
    if (s.notes.trim().length > 0) {
      notesCount += 1;
      wordCount += s.notes.trim().split(/\s+/).length;
    }
    for (const o of s.objects) {
      if (o.kind === 'image') imageCount += 1;
      if (o.kind === 'table') tableCount += 1;
      const t = getObjectPlainText(o).trim();
      if (t) wordCount += t.split(/\s+/).length;
    }
  }
  return {
    slideCount: pres.slides.length,
    objectCount,
    imageCount,
    tableCount,
    notesCount,
    wordCount,
    warningCount: pres.warnings.length,
  };
}

export function extractPresentationPlainText(pres: PptxPresentation): string {
  const parts: string[] = [];
  for (const s of pres.slides) {
    parts.push(`Slide ${s.slideNumber}`);
    for (const o of s.objects) {
      const t = getObjectPlainText(o).trim();
      if (t) parts.push(t);
    }
    if (s.notes.trim()) parts.push(s.notes.trim());
  }
  return parts.join('\n');
}

// --- Undo / Redo History ---

export interface PptxHistory {
  past: PptxPresentation[];
  present: PptxPresentation;
  future: PptxPresentation[];
}

const MAX_HISTORY_STEPS = 40;

export function createPptxHistory(initial: PptxPresentation): PptxHistory {
  return { past: [], present: initial, future: [] };
}

export function pushPptxHistory(history: PptxHistory, next: PptxPresentation): PptxHistory {
  const past = [...history.past, history.present].slice(-MAX_HISTORY_STEPS);
  return { past, present: next, future: [] };
}

export function undoPptxHistory(history: PptxHistory): PptxHistory {
  if (history.past.length === 0) return history;
  const previous = history.past[history.past.length - 1]!;
  return {
    past: history.past.slice(0, -1),
    present: previous,
    future: [history.present, ...history.future].slice(0, MAX_HISTORY_STEPS),
  };
}

export function redoPptxHistory(history: PptxHistory): PptxHistory {
  if (history.future.length === 0) return history;
  const next = history.future[0]!;
  return {
    past: [...history.past, history.present].slice(-MAX_HISTORY_STEPS),
    present: next,
    future: history.future.slice(1),
  };
}
