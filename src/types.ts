export type HomeTab = 'home' | 'documents' | 'create' | 'tools' | 'settings';
export type ThemeChoice = 'system' | 'light' | 'dark';
export type ToolCategory = 'All' | 'Read' | 'Create' | 'Edit' | 'Convert';

export type ViewerTool =
  | 'none'
  | 'comment'
  | 'highlight'
  | 'underline'
  | 'strike'
  | 'squiggly'
  | 'draw'
  | 'text'
  | 'shape'
  | 'arrow'
  | 'line'
  | 'attach'
  | 'audio'
  | 'fillSign'
  | 'forms';

export type FileToolAction =
  | 'open'
  | 'edit'
  | 'readAloud'
  | 'fillSign'
  | 'comment'
  | 'organize'
  | 'crop'
  | 'compress'
  | 'export'
  | 'protect'
  | 'ocr';

export type LibraryPermissionState = 'granted' | 'revoked' | 'needs_regrant' | 'unavailable';
export type LibrarySourceKind = 'indexeddb' | 'saf_tree' | 'saf_document' | 'web_handle';
export type LibraryDateFilter = 'all' | 'today' | 'week' | 'month' | 'older';
export type LibraryFormatFilter = 'all' | 'pdf' | 'docx' | 'xlsx' | 'pptx' | 'txt' | 'csv' | 'markdown' | 'html' | 'image';

export interface DocHistoryEvent {
  id: string;
  docId: string;
  docName: string;
  action:
    | 'imported'
    | 'opened'
    | 'renamed'
    | 'duplicated'
    | 'moved'
    | 'copied'
    | 'tagged'
    | 'pinned'
    | 'unpinned'
    | 'favorited'
    | 'unfavorited'
    | 'exported'
    | 'shared'
    | 'trashed'
    | 'restored'
    | 'deleted_permanently'
    | 'permission_revoked'
    | 'permission_restored'
    | 'indexed'
    | 'index_purged';
  detail?: string;
  timestamp: number;
}

export interface SearchPrivacySettings {
  indexMetadata: boolean;
  indexContent: boolean;
  excludedFolders: string[];
  excludedCollections: string[];
  maxSnippetLength: number;
}

export interface StoredDocMeta {
  id: string;
  name: string;
  size: number;
  pageCount: number;
  updatedAt: number;
  openedAt: number;
  createdAt?: number;
  starred: boolean; // Pinned
  favorite?: boolean;
  folder: string; // Collection name (preserved for PC-005 compatibility)
  localFolder?: string; // Local logical folder path (no raw OS paths)
  tags?: string[];
  format?: string; // e.g. 'pdf', 'txt', 'docx', ...
  author?: string;
  subject?: string;
  keywords?: string[];
  thumbnailDataUrl?: string;
  deletedAt?: number | null; // Soft-delete timestamp for Recently Deleted
  originalFolder?: string;
  originalLocalFolder?: string;
  sourceKind?: LibrarySourceKind;
  sourceUri?: string; // Opaque content:// URI or logical handle id, never raw filesystem path
  permissionState?: LibraryPermissionState;
  lastPermissionCheckAt?: number;
  version?: number;
  contentIndexedAt?: number | null;
}

export interface InkStroke {
  id: string;
  page: number; // 0-indexed
  points: Array<{ x: number; y: number }>; // normalized 0..1 of displayed page
  color: string;
  width: number; // in PDF points approx (relative to 612pt width)
  opacity: number;
}

export interface HighlightMark {
  id: string;
  page: number;
  kind: 'highlight' | 'underline' | 'strike' | 'squiggly';
  x: number; // normalized 0..1
  y: number;
  w: number;
  h: number;
  color: string;
  opacity: number;
}

export interface CommentNote {
  id: string;
  page: number;
  x: number; // normalized 0..1
  y: number;
  text: string;
  author: string;
  createdAt: number;
  color: string;
  replies: Array<{ id: string; author: string; text: string; createdAt: number }>;
}

export interface TextAnnotation {
  id: string;
  page: number;
  x: number; // normalized 0..1
  y: number;
  text: string;
  color: string;
  fontSize: number;
}

export interface FillSignItem {
  id: string;
  page: number;
  kind: 'text' | 'check' | 'cross' | 'dot' | 'signature';
  x: number; // normalized 0..1
  y: number;
  value: string; // text or signature data URL
  width?: number; // normalized width for signatures
  height?: number; // normalized height for signatures
  color: string;
  fontSize?: number;
}

export type ShapeKind = 'rect' | 'ellipse' | 'line' | 'arrow';

export interface ShapeAnnotation {
  id: string;
  page: number;
  kind: ShapeKind;
  x0: number; // normalized 0..1
  y0: number;
  x1: number;
  y1: number;
  color: string;
  strokeWidth: number;
  fillColor?: string;
  opacity: number;
}

export interface FileAttachmentAnnotation {
  id: string;
  page: number;
  x: number; // normalized 0..1
  y: number;
  name: string;
  mime: string;
  size: number;
  dataBase64: string;
  createdAt: number;
}

export interface AudioAnnotation {
  id: string;
  page: number;
  x: number; // normalized 0..1
  y: number;
  label: string;
  mime: string;
  durationSec: number;
  dataBase64: string;
  createdAt: number;
}

export type FormFieldValue = string | boolean | string[];
export type FormValueMap = Record<string, FormFieldValue>;

export type SelectedAnnotationKind =
  | 'ink'
  | 'markup'
  | 'comment'
  | 'text'
  | 'fillSign'
  | 'shape'
  | 'attachment'
  | 'audio';

export interface SelectedAnnotationRef {
  kind: SelectedAnnotationKind;
  id: string;
}

export interface DocAnnotations {
  inks: InkStroke[];
  markups: HighlightMark[];
  comments: CommentNote[];
  texts: TextAnnotation[];
  fillSigns: FillSignItem[];
  shapes?: ShapeAnnotation[];
  attachments?: FileAttachmentAnnotation[];
  audioNotes?: AudioAnnotation[];
  formValues?: FormValueMap;
}

export interface AppPreferences {
  theme: ThemeChoice;
  author: string;
  nightModePdf: boolean;
  continuousScroll: boolean;
  showHitCount: boolean;
  gridView: boolean;
  recentSearches: string[];
  savedSignatureDataUrl: string | null;
  savedInitials: string;
  collections: string[];
  tags: string[];
  localFolders: string[];
  trashRetentionDays: number;
  searchPrivacy: SearchPrivacySettings;
}

export const EMPTY_ANNOTATIONS: DocAnnotations = {
  inks: [],
  markups: [],
  comments: [],
  texts: [],
  fillSigns: [],
  shapes: [],
  attachments: [],
  audioNotes: [],
  formValues: {},
};
