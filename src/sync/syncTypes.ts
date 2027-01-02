/**
 * PC-024: User-Managed Document Synchronization Types & Provider Catalog.
 *
 * PdfCraft operates NO mandatory cloud service. Sync defaults strictly to disabled
 * (complete local-only operation). Users explicitly configure their own provider,
 * select a sync folder, and authorize uploads.
 */

export type SyncProviderId =
  | 'local-folder'
  | 'webdav'
  | 'nextcloud'
  | 'google-drive'
  | 'dropbox'
  | 'onedrive';

export type SyncAuthMode = 'none' | 'basic-app-password' | 'bearer-token' | 'oauth-pkce';

export type SyncDirection = 'upload' | 'download';

export type SyncResolutionChoice = 'keep-local' | 'keep-remote' | 'keep-both';

export type SyncScheduleInterval = 'manual' | '15m' | '1h' | '6h';

export type SyncRunState =
  | 'idle'
  | 'scanning'
  | 'syncing'
  | 'paused'
  | 'completed'
  | 'conflict'
  | 'error'
  | 'cancelled';

export interface SyncProviderCatalogEntry {
  readonly id: SyncProviderId;
  readonly name: string;
  readonly protocol: string;
  readonly authMode: SyncAuthMode;
  readonly fdroidFriendly: boolean;
  readonly webSupported: boolean;
  readonly androidSupported: boolean;
  readonly implementedNow: boolean;
  readonly summary: string;
  readonly authNotes: string;
  readonly licenseNote: string;
  readonly defaultOAuthScope?: string;
  readonly defaultAuthorizeEndpoint?: string;
}

export const SYNC_PROVIDER_CATALOG: readonly SyncProviderCatalogEntry[] = [
  {
    id: 'local-folder',
    name: 'Local Sync Folder (SAF / Syncthing)',
    protocol: 'OS Directory / File System Access',
    authMode: 'none',
    fdroidFriendly: true,
    webSupported: true,
    androidSupported: true,
    implementedNow: true,
    summary: 'Zero-cloud folder sync. Pair with Syncthing, Nextcloud Android, FolderSync, or local backups.',
    authNotes: 'Uses OS directory picker permission only. No tokens or INTERNET permission required.',
    licenseNote: 'OS platform API (no external SDK)',
  },
  {
    id: 'webdav',
    name: 'WebDAV (Self-Hosted)',
    protocol: 'RFC 4918 WebDAV over HTTPS',
    authMode: 'basic-app-password',
    fdroidFriendly: true,
    webSupported: true,
    androidSupported: true,
    implementedNow: true,
    summary: 'Connect to any HTTPS WebDAV server (ownCloud, Synology, Apache, Caddy, self-hosted NAS).',
    authNotes: 'HTTPS Basic app-password or Bearer token. Web requires server CORS headers.',
    licenseNote: 'Open RFC 4918 standard (no proprietary SDK)',
  },
  {
    id: 'nextcloud',
    name: 'Nextcloud (WebDAV)',
    protocol: 'Nextcloud WebDAV / Login Flow v2',
    authMode: 'basic-app-password',
    fdroidFriendly: true,
    webSupported: true,
    androidSupported: true,
    implementedNow: true,
    summary: 'User-owned Nextcloud instance using dedicated app passwords and remote folder confinement.',
    authNotes: 'Use a revocable Nextcloud App Password. On Android, Login Flow v2 issues tokens via browser.',
    licenseNote: 'AGPLv3 server / open WebDAV client protocol',
  },
  {
    id: 'google-drive',
    name: 'Google Drive (OAuth PKCE)',
    protocol: 'Drive REST v3 (drive.file)',
    authMode: 'oauth-pkce',
    fdroidFriendly: false,
    webSupported: false,
    androidSupported: true,
    implementedNow: false,
    summary: 'App-scoped Drive access requiring a user/build-supplied public OAuth Client ID (no PdfCraft server).',
    authNotes: 'OAuth 2.0 Authorization Code + PKCE (S256). Only files created/opened by PdfCraft are visible.',
    licenseNote: 'Proprietary Google API; PKCE contract only (no bundled secret)',
    defaultOAuthScope: 'https://www.googleapis.com/auth/drive.file',
    defaultAuthorizeEndpoint: 'https://accounts.google.com/o/oauth2/v2/auth',
  },
  {
    id: 'dropbox',
    name: 'Dropbox (OAuth PKCE)',
    protocol: 'Dropbox HTTP API v2',
    authMode: 'oauth-pkce',
    fdroidFriendly: false,
    webSupported: false,
    androidSupported: true,
    implementedNow: false,
    summary: 'User-supplied Dropbox App Key with OAuth 2.0 PKCE for app-folder synchronization.',
    authNotes: 'Requires user-registered Dropbox App Key and redirect URI. Zero PdfCraft backend.',
    licenseNote: 'Proprietary Dropbox API; PKCE contract only (no bundled secret)',
    defaultOAuthScope: 'files.metadata.read files.content.read files.content.write',
    defaultAuthorizeEndpoint: 'https://www.dropbox.com/oauth2/authorize',
  },
  {
    id: 'onedrive',
    name: 'OneDrive (OAuth PKCE)',
    protocol: 'Microsoft Graph v1.0 (AppFolder)',
    authMode: 'oauth-pkce',
    fdroidFriendly: false,
    webSupported: false,
    androidSupported: true,
    implementedNow: false,
    summary: 'User-supplied Azure public Client ID scoped strictly to Files.ReadWrite.AppFolder.',
    authNotes: 'OAuth 2.0 PKCE via browser/Custom Tabs. Zero PdfCraft backend.',
    licenseNote: 'Proprietary Microsoft API; PKCE contract only (no bundled secret)',
    defaultOAuthScope: 'offline_access Files.ReadWrite.AppFolder',
    defaultAuthorizeEndpoint: 'https://login.microsoftonline.com/common/oauth2/v2.0/authorize',
  },
];

export interface SyncProviderConfig {
  readonly enabled: boolean;
  readonly providerId: SyncProviderId;
  readonly displayName: string;
  /** User-chosen relative folder name or path (sanitized, no traversal). */
  readonly folderPath: string;
  /** Remote base URL for WebDAV / Nextcloud. Must be HTTPS unless allowSelfHostedLan is true. */
  readonly serverUrl?: string;
  /** Explicit opt-in for self-hosted LAN/loopback HTTP servers (e.g. home NAS / dev test). */
  readonly allowSelfHostedLan?: boolean;
  readonly authMode: SyncAuthMode;
  readonly username?: string;
  /** Kept in memory/session only unless user explicitly chooses to save in device storage. */
  readonly rememberCredentials?: boolean;
  /** Optional user-supplied public OAuth Client ID (never hardcoded by PdfCraft). */
  readonly oauthClientId?: string;
  /** Optional user-supplied redirect URI for PKCE. */
  readonly oauthRedirectUri?: string;
  /** Whether the user has explicitly authorized uploading local documents to this provider. */
  readonly uploadAuthorized: boolean;
  readonly schedule: SyncScheduleConfig;
}

export interface SyncScheduleConfig {
  readonly interval: SyncScheduleInterval;
  readonly wifiOnly: boolean;
  readonly lastScheduledRunAt: number | null;
}

export interface SyncCredentials {
  readonly username?: string;
  /** App password or basic password (never logged or returned in status). */
  readonly password?: string;
  /** Bearer/OAuth access token (never logged or returned in status). */
  readonly accessToken?: string;
}

export interface RemoteFileEntry {
  readonly relativePath: string;
  readonly name: string;
  readonly size: number;
  readonly modifiedAt: number;
  readonly etag?: string;
  /** Optional SHA-256 hex digest if provided by server/metadata sidecar. */
  readonly sha256?: string;
}

export interface LocalSyncDocument {
  readonly docId: string;
  readonly name: string;
  readonly relativePath: string;
  readonly size: number;
  readonly modifiedAt: number;
  readonly sha256: string;
  readonly bytes: Uint8Array;
}

export interface SyncManifestEntry {
  readonly relativePath: string;
  readonly docId?: string;
  readonly baseSha256: string;
  readonly baseSize: number;
  readonly lastSyncedAt: number;
  readonly lastRemoteEtag?: string;
}

export interface FileVersionRecord {
  readonly id: string;
  readonly docId: string;
  readonly relativePath: string;
  readonly sha256: string;
  readonly size: number;
  readonly createdAt: number;
  readonly source: 'local-backup' | 'remote-backup' | 'pre-resolve';
  readonly bytes?: Uint8Array;
}

export interface SyncConflict {
  readonly id: string;
  readonly docId: string;
  readonly relativePath: string;
  readonly localName: string;
  readonly localSha256: string;
  readonly localSize: number;
  readonly localModifiedAt: number;
  readonly remoteSha256: string;
  readonly remoteSize: number;
  readonly remoteModifiedAt: number;
  readonly remoteEtag?: string;
  readonly baseSha256: string | null;
  readonly reason: string;
  readonly detectedAt: number;
}

export interface SyncJournalEntry {
  readonly opId: string;
  readonly direction: SyncDirection;
  readonly relativePath: string;
  readonly docId?: string;
  readonly expectedSha256?: string;
  readonly status: 'pending' | 'completed' | 'failed';
  readonly attempts: number;
  readonly startedAt: number;
  readonly updatedAt: number;
  readonly lastError?: string;
}

export type SyncPlanAction = 'noop' | 'upload' | 'download' | 'conflict' | 'skip-forbidden';

export interface SyncPlanItem {
  readonly action: SyncPlanAction;
  readonly relativePath: string;
  readonly docId?: string;
  readonly reason: string;
  readonly local?: LocalSyncDocument;
  readonly remote?: RemoteFileEntry;
  readonly baseSha256?: string | null;
}

export interface SyncActivityLogEntry {
  readonly id: string;
  readonly timestamp: number;
  readonly level: 'info' | 'warn' | 'error';
  readonly message: string;
  readonly relativePath?: string;
}

export interface SyncStatusSnapshot {
  readonly state: SyncRunState;
  readonly providerId: SyncProviderId | null;
  readonly folderPath: string;
  readonly lastSyncAt: number | null;
  readonly uploadedCount: number;
  readonly downloadedCount: number;
  readonly skippedCount: number;
  readonly conflictCount: number;
  readonly pendingJournalCount: number;
  readonly progressCurrent: number;
  readonly progressTotal: number;
  readonly message: string;
}

export interface SyncPersistedState {
  readonly config: SyncProviderConfig;
  readonly manifest: Record<string, SyncManifestEntry>;
  readonly conflicts: SyncConflict[];
  readonly journal: SyncJournalEntry[];
  readonly versions: FileVersionRecord[];
  readonly activityLog: SyncActivityLogEntry[];
  readonly lastSyncAt: number | null;
}

export interface SyncProviderAdapter {
  readonly id: SyncProviderId;
  readonly displayName: string;
  testConnection(signal?: AbortSignal): Promise<{ ok: boolean; message: string }>;
  listFiles(folderPath: string, signal?: AbortSignal): Promise<RemoteFileEntry[]>;
  downloadFile(
    folderPath: string,
    relativePath: string,
    signal?: AbortSignal
  ): Promise<{ bytes: Uint8Array; etag?: string; sha256?: string; modifiedAt?: number }>;
  uploadFile(
    folderPath: string,
    relativePath: string,
    bytes: Uint8Array,
    options: {
      expectedEtag?: string;
      sha256: string;
      signal?: AbortSignal;
    }
  ): Promise<{ ok: true; etag?: string; sha256: string; modifiedAt: number } | { ok: false; conflict: boolean; reason: string }>;
  deleteFile?(folderPath: string, relativePath: string, signal?: AbortSignal): Promise<void>;
}

export function createDefaultSyncConfig(): SyncProviderConfig {
  return {
    enabled: false,
    providerId: 'local-folder',
    displayName: 'Local Sync Folder',
    folderPath: 'PdfCraft-Sync',
    authMode: 'none',
    allowSelfHostedLan: false,
    rememberCredentials: false,
    uploadAuthorized: false,
    schedule: {
      interval: 'manual',
      wifiOnly: true,
      lastScheduledRunAt: null,
    },
  };
}

export function createDefaultSyncPersistedState(): SyncPersistedState {
  return {
    config: createDefaultSyncConfig(),
    manifest: {},
    conflicts: [],
    journal: [],
    versions: [],
    activityLog: [],
    lastSyncAt: null,
  };
}
