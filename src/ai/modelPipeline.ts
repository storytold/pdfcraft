/**
 * PC-022: Shared AI Model Installation Pipeline, Registry Lifecycle & Download Manager.
 *
 * Security & privacy invariants:
 * - Both manual local import AND opt-in in-app downloads flow through the EXACT same
 *   `validateAndInstallModelBytes()` pipeline (GGUF validation, SHA-256, compatibility,
 *   license check, content-addressed app-private storage key).
 * - Downloading strictly requires explicit `networkEnabled: true` opt-in.
 * - Partial, cancelled, failed, or unverified downloads are NEVER marked installed.
 * - Unsupported or corrupted models can NEVER be activated (`canActivateModel()`).
 * - Zero embedded API tokens, zero automatic downloads, zero document uploads.
 */

import {
  MAX_EMBED_MODEL_BYTES,
  MAX_LLM_MODEL_BYTES,
  MODEL_IMPORT_HEADROOM_MULTIPLIER,
  canActivateModel,
  validateModelCompatibility,
  type AIDeviceProfile,
  type AIDownloadTask,
  type AIHistoryEvent,
  type AIInstalledModelRecord,
  type AIModelCatalogEntry,
  type AIModelCategory,
  type AIModelHealthReport,
  type AIModelStorageSummary,
  type AIModelVersionSnapshot,
} from './aiModelTypes.ts';
import {
  computeModelSha256Hex,
  constantTimeHexEquals,
  isValidSha256Hex,
  normalizeSha256Hex,
  parseAndValidateGguf,
} from './ggufValidator.ts';
import { validateModelDownloadUrl } from './modelCatalog.ts';

export type ModelPipelineProgressStage = 'hashing' | 'validating' | 'installing' | 'done';

export interface ModelPipelineProgress {
  stage: ModelPipelineProgressStage;
  percent: number;
  message: string;
}

export interface InstallModelBytesInput {
  bytes: Uint8Array;
  fileName: string;
  origin: 'manual-import' | 'in-app-download';
  device: AIDeviceProfile;
  existingModels: readonly AIInstalledModelRecord[];
  displayName?: string;
  publisher?: string;
  category?: AIModelCategory;
  license?: string;
  supportedTasks?: readonly string[];
  catalogId?: string;
  sourceUrl?: string;
  versionTag?: string;
  expectedSha256?: string;
  requireExpectedSha256?: boolean;
  replaceModelId?: string;
  signal?: AbortSignal;
  onProgress?: (progress: ModelPipelineProgress) => void;
  now?: number;
}

export type InstallModelResult =
  | {
      ok: true;
      record: AIInstalledModelRecord;
      event: AIHistoryEvent;
      nextModels: AIInstalledModelRecord[];
      duplicateOfId?: string;
    }
  | {
      ok: false;
      error: string;
      event: AIHistoryEvent;
      cancelled?: boolean;
    };

function makeId(prefix: string, now: number): string {
  const rand = Math.random().toString(36).slice(2, 8);
  return `${prefix}-${now.toString(36)}-${rand}`;
}

function makeHistoryEvent(
  action: AIHistoryEvent['action'],
  modelId: string,
  modelName: string,
  detail: string,
  now: number
): AIHistoryEvent {
  return {
    id: makeId('aiev', now),
    timestamp: now,
    action,
    modelId,
    modelName,
    detail,
  };
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) {
    throw new DOMException('Operation cancelled by user.', 'AbortError');
  }
}

export function inferCategoryFromArch(architecture: string): AIModelCategory {
  const lower = architecture.toLowerCase();
  if (lower === 'nomic-bert' || lower === 'bert') return 'embedding';
  return 'llm';
}

export function buildStorageKey(category: AIModelCategory, sha256: string): string {
  return `models/${category}/${sha256}/model.gguf`;
}

/**
 * Shared validation & safe installation pipeline (`AIModelInstaller`).
 * Used identically for manual file picker imports AND completed in-app downloads.
 */
export async function validateAndInstallModelBytes(
  input: InstallModelBytesInput
): Promise<InstallModelResult> {
  const now = input.now ?? Date.now();
  const displayName = (input.displayName || input.fileName.replace(/\.gguf$/i, '')).trim() || 'Imported Model';

  try {
    throwIfAborted(input.signal);

    if (!input.bytes || input.bytes.byteLength === 0) {
      const error = 'Model payload is empty.';
      return { ok: false, error, event: makeHistoryEvent('failed', 'none', displayName, error, now) };
    }

    input.onProgress?.({ stage: 'validating', percent: 15, message: 'Inspecting GGUF structure and headers…' });

    const ggufRes = parseAndValidateGguf(input.bytes, {
      fileName: input.fileName,
      totalFileSize: input.bytes.byteLength,
    });
    if (!ggufRes.ok || !ggufRes.metadata) {
      const error = ggufRes.error ?? 'Failed GGUF validation.';
      return { ok: false, error, event: makeHistoryEvent('failed', 'none', displayName, error, now) };
    }

    const meta = ggufRes.metadata;
    const category = input.category ?? inferCategoryFromArch(meta.architecture);
    const maxBytes = category === 'llm' ? MAX_LLM_MODEL_BYTES : MAX_EMBED_MODEL_BYTES;
    if (input.bytes.byteLength > maxBytes) {
      const error = `Model file exceeds maximum allowed size for ${category.toUpperCase()} (${Math.round(
        maxBytes / (1024 * 1024)
      )} MB).`;
      return { ok: false, error, event: makeHistoryEvent('failed', 'none', displayName, error, now) };
    }

    const neededStorageMb = Math.ceil((input.bytes.byteLength / (1024 * 1024)) * MODEL_IMPORT_HEADROOM_MULTIPLIER);
    if (input.device.availableStorageMb < Math.max(1, neededStorageMb)) {
      const error = `Insufficient free storage: needs ~${neededStorageMb} MB headroom for safe install, only ${input.device.availableStorageMb} MB available.`;
      return { ok: false, error, event: makeHistoryEvent('failed', 'none', displayName, error, now) };
    }

    throwIfAborted(input.signal);
    input.onProgress?.({ stage: 'hashing', percent: 45, message: 'Computing SHA-256 integrity checksum…' });

    const sha256 = await computeModelSha256Hex(input.bytes);
    throwIfAborted(input.signal);

    let sha256VerifiedAgainstCatalog = false;
    const rawExpected = input.expectedSha256?.trim();
    if (rawExpected) {
      const normalized = normalizeSha256Hex(rawExpected);
      if (!isValidSha256Hex(normalized)) {
        const error = 'Expected SHA-256 checksum is malformed (must be 64 hexadecimal characters).';
        return { ok: false, error, event: makeHistoryEvent('failed', 'none', displayName, error, now) };
      }
      if (!constantTimeHexEquals(sha256, normalized)) {
        const error = `SHA-256 mismatch: file hash does not match expected checksum (${normalized.slice(0, 12)}…).`;
        return { ok: false, error, event: makeHistoryEvent('failed', 'none', displayName, error, now) };
      }
      sha256VerifiedAgainstCatalog = true;
    } else if (input.requireExpectedSha256) {
      const error = 'Expected SHA-256 checksum is required for verified installation.';
      return { ok: false, error, event: makeHistoryEvent('failed', 'none', displayName, error, now) };
    }

    const license = (input.license ?? 'Unknown / User-supplied').trim();
    const compatibility = validateModelCompatibility({
      format: 'gguf',
      architecture: meta.architecture,
      fileSizeBytes: input.bytes.byteLength,
      category,
      contextLength: meta.contextLength,
      blockCount: meta.blockCount,
      embeddingLength: meta.embeddingLength,
      quantization: meta.quantization,
      license,
      headerValid: true,
      device: input.device,
    });

    if (!compatibility.canInstall) {
      const error = compatibility.reasons[0] ?? 'Model is incompatible and cannot be installed.';
      return { ok: false, error, event: makeHistoryEvent('failed', 'none', displayName, error, now) };
    }

    // Duplicate prevention by SHA-256 (unless explicitly replacing another record)
    const duplicate = input.existingModels.find(
      (m) => m.sha256 === sha256 && (!input.replaceModelId || m.id !== input.replaceModelId)
    );
    if (duplicate && !input.replaceModelId) {
      const event = makeHistoryEvent(
        'validated',
        duplicate.id,
        duplicate.displayName,
        'Duplicate SHA-256 detected; existing installed copy reused.',
        now
      );
      input.onProgress?.({ stage: 'done', percent: 100, message: 'Already installed (SHA-256 match).' });
      return {
        ok: true,
        record: duplicate,
        event,
        nextModels: [...input.existingModels],
        duplicateOfId: duplicate.id,
      };
    }

    input.onProgress?.({ stage: 'installing', percent: 85, message: 'Installing to app-private model registry…' });
    throwIfAborted(input.signal);

    const existingTarget = input.replaceModelId
      ? input.existingModels.find((m) => m.id === input.replaceModelId)
      : undefined;

    const previousVersion: AIModelVersionSnapshot | undefined = existingTarget
      ? {
          versionTag: existingTarget.versionTag,
          sha256: existingTarget.sha256,
          fileName: existingTarget.fileName,
          fileSizeBytes: existingTarget.fileSizeBytes,
          quantization: existingTarget.quantization,
          contextLength: existingTarget.contextLength,
          replacedAt: now,
        }
      : undefined;

    const record: AIInstalledModelRecord = {
      id: existingTarget ? existingTarget.id : makeId('model', now),
      catalogId: input.catalogId ?? existingTarget?.catalogId,
      displayName: meta.name && !input.displayName ? meta.name : displayName,
      publisher: input.publisher ?? existingTarget?.publisher ?? (input.origin === 'manual-import' ? 'Local / User' : 'Unknown'),
      category,
      format: 'gguf',
      origin: input.origin,
      sourceUrl: input.sourceUrl,
      fileName: input.fileName,
      storageKey: buildStorageKey(category, sha256),
      sha256,
      sha256VerifiedAgainstCatalog,
      fileSizeBytes: input.bytes.byteLength,
      architecture: meta.architecture,
      quantization: meta.quantization,
      contextLength: meta.contextLength,
      embeddingLength: meta.embeddingLength,
      blockCount: meta.blockCount,
      tensorCount: meta.tensorCount,
      ggufVersion: meta.version,
      license,
      licenseTier: compatibility.licenseTier,
      supportedTasks: input.supportedTasks ?? existingTarget?.supportedTasks ?? (category === 'embedding' ? ['Embeddings', 'RAG'] : ['Summary', 'Q&A']),
      compatibility,
      versionTag: input.versionTag ?? `v${new Date(now).toISOString().slice(0, 10)}`,
      installedAt: existingTarget ? existingTarget.installedAt : now,
      lastValidatedAt: now,
      lastHealthOk: true,
      isActive: existingTarget ? existingTarget.isActive && compatibility.canActivate : false,
      previousVersion,
    };

    const nextModels = existingTarget
      ? input.existingModels.map((m) => (m.id === existingTarget.id ? record : m))
      : [record, ...input.existingModels];

    const action: AIHistoryEvent['action'] = existingTarget
      ? 'replaced'
      : input.origin === 'in-app-download'
        ? 'downloaded'
        : 'imported';
    const detail = existingTarget
      ? `Replaced ${existingTarget.fileName} with ${record.fileName} (${record.quantization}, SHA-256 ${sha256.slice(0, 10)}…).`
      : `${input.origin === 'in-app-download' ? 'Downloaded' : 'Imported'} ${record.architecture} / ${record.quantization} (SHA-256 ${sha256.slice(0, 10)}…).`;

    input.onProgress?.({ stage: 'done', percent: 100, message: 'Installed and verified.' });
    return { ok: true, record, event: makeHistoryEvent(action, record.id, record.displayName, detail, now), nextModels };
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') {
      const error = 'Installation cancelled before commit. No partial file was registered.';
      return {
        ok: false,
        cancelled: true,
        error,
        event: makeHistoryEvent('failed', 'none', displayName, error, now),
      };
    }
    const error = err instanceof Error ? err.message : 'Unexpected model validation error.';
    return { ok: false, error, event: makeHistoryEvent('failed', 'none', displayName, error, now) };
  }
}

export function activateModel(
  models: readonly AIInstalledModelRecord[],
  modelId: string,
  now = Date.now()
): { ok: true; models: AIInstalledModelRecord[]; event: AIHistoryEvent } | { ok: false; error: string } {
  const target = models.find((m) => m.id === modelId);
  if (!target) return { ok: false, error: 'Model not found in registry.' };
  if (!canActivateModel(target)) {
    const reason = !target.lastHealthOk
      ? 'Model failed its last health check.'
      : target.compatibility.reasons[0] ?? 'Model compatibility prevents activation.';
    return { ok: false, error: `Cannot activate "${target.displayName}": ${reason}` };
  }
  const next = models.map((m) =>
    m.category === target.category ? { ...m, isActive: m.id === target.id } : m
  );
  return {
    ok: true,
    models: next,
    event: makeHistoryEvent('activated', target.id, target.displayName, `Set active ${target.category.toUpperCase()} model.`, now),
  };
}

export function deactivateModel(
  models: readonly AIInstalledModelRecord[],
  modelId: string,
  now = Date.now()
): { ok: true; models: AIInstalledModelRecord[]; event: AIHistoryEvent } | { ok: false; error: string } {
  const target = models.find((m) => m.id === modelId);
  if (!target) return { ok: false, error: 'Model not found in registry.' };
  const next = models.map((m) => (m.id === modelId ? { ...m, isActive: false } : m));
  return {
    ok: true,
    models: next,
    event: makeHistoryEvent('deactivated', target.id, target.displayName, 'Deactivated local model.', now),
  };
}

export function switchActiveModel(
  models: readonly AIInstalledModelRecord[],
  nextModelId: string,
  now = Date.now()
): { ok: true; models: AIInstalledModelRecord[]; event: AIHistoryEvent } | { ok: false; error: string } {
  return activateModel(models, nextModelId, now);
}

export function restorePreviousVersion(
  models: readonly AIInstalledModelRecord[],
  modelId: string,
  now = Date.now()
): { ok: true; models: AIInstalledModelRecord[]; event: AIHistoryEvent } | { ok: false; error: string } {
  const target = models.find((m) => m.id === modelId);
  if (!target || !target.previousVersion) {
    return { ok: false, error: 'No previous version snapshot is available for rollback.' };
  }
  const prev = target.previousVersion;
  const restored: AIInstalledModelRecord = {
    ...target,
    versionTag: prev.versionTag,
    sha256: prev.sha256,
    fileName: prev.fileName,
    fileSizeBytes: prev.fileSizeBytes,
    storageKey: buildStorageKey(target.category, prev.sha256),
    quantization: prev.quantization,
    contextLength: prev.contextLength,
    lastValidatedAt: now,
    previousVersion: {
      versionTag: target.versionTag,
      sha256: target.sha256,
      fileName: target.fileName,
      fileSizeBytes: target.fileSizeBytes,
      quantization: target.quantization,
      contextLength: target.contextLength,
      replacedAt: now,
    },
  };
  const next = models.map((m) => (m.id === modelId ? restored : m));
  return {
    ok: true,
    models: next,
    event: makeHistoryEvent(
      'restored',
      restored.id,
      restored.displayName,
      `Rolled back to ${prev.fileName} (SHA-256 ${prev.sha256.slice(0, 10)}…).`,
      now
    ),
  };
}

export function removeModel(
  models: readonly AIInstalledModelRecord[],
  modelId: string,
  now = Date.now()
): { ok: true; models: AIInstalledModelRecord[]; removed: AIInstalledModelRecord; event: AIHistoryEvent } | { ok: false; error: string } {
  const target = models.find((m) => m.id === modelId);
  if (!target) return { ok: false, error: 'Model not found in registry.' };
  const next = models.filter((m) => m.id !== modelId);
  return {
    ok: true,
    models: next,
    removed: target,
    event: makeHistoryEvent(
      'removed',
      target.id,
      target.displayName,
      `Removed ${target.fileName} (${Math.round(target.fileSizeBytes / (1024 * 1024))} MB freed).`,
      now
    ),
  };
}

export async function runModelHealthCheck(
  record: AIInstalledModelRecord,
  bytes: Uint8Array | null,
  device: AIDeviceProfile,
  now = Date.now()
): Promise<AIModelHealthReport> {
  const issues: string[] = [];
  const filePresent = bytes !== null && bytes.byteLength > 0;
  let sizeMatches = false;
  let headerValid = false;
  let sha256Matches = false;
  let architectureSupported = false;

  if (!filePresent) {
    issues.push('Model binary is missing from app-private storage.');
  } else {
    sizeMatches = bytes.byteLength === record.fileSizeBytes;
    if (!sizeMatches) {
      issues.push(`File size mismatch: expected ${record.fileSizeBytes} bytes, found ${bytes.byteLength} bytes.`);
    }
    const parsed = parseAndValidateGguf(bytes, { fileName: record.fileName, totalFileSize: bytes.byteLength });
    headerValid = parsed.ok && !!parsed.metadata;
    if (!headerValid) {
      issues.push(parsed.error ?? 'GGUF header failed verification.');
    } else if (parsed.metadata) {
      const compat = validateModelCompatibility({
        format: 'gguf',
        architecture: parsed.metadata.architecture,
        fileSizeBytes: bytes.byteLength,
        category: record.category,
        contextLength: parsed.metadata.contextLength,
        blockCount: parsed.metadata.blockCount,
        embeddingLength: parsed.metadata.embeddingLength,
        quantization: parsed.metadata.quantization,
        license: record.license,
        headerValid: true,
        device,
      });
      architectureSupported = compat.state !== 'requires-dependencies';
      if (!architectureSupported) {
        issues.push(`Architecture "${parsed.metadata.architecture}" is not supported by the current runtime.`);
      }
    }
    const digest = await computeModelSha256Hex(bytes);
    sha256Matches = constantTimeHexEquals(digest, record.sha256);
    if (!sha256Matches) {
      issues.push('SHA-256 digest mismatch — file may be corrupted or modified.');
    }
  }

  return {
    modelId: record.id,
    ok: filePresent && sizeMatches && headerValid && sha256Matches && architectureSupported,
    checkedAt: now,
    checks: {
      filePresent,
      sizeMatches,
      headerValid,
      sha256Matches,
      architectureSupported,
    },
    issues,
  };
}

export function computeStorageSummary(
  models: readonly AIInstalledModelRecord[],
  stagingBytes: number,
  availableStorageMb: number
): AIModelStorageSummary {
  const byCategoryBytes: Record<AIModelCategory, number> = {
    llm: 0,
    embedding: 0,
    reranker: 0,
  };
  let totalModelBytes = 0;
  for (const m of models) {
    totalModelBytes += m.fileSizeBytes;
    byCategoryBytes[m.category] += m.fileSizeBytes;
  }
  return {
    installedCount: models.length,
    totalModelBytes,
    stagingBytes: Math.max(0, Math.round(stagingBytes)),
    byCategoryBytes,
    availableStorageMb: Math.max(0, Math.round(availableStorageMb)),
  };
}

// ---------------------------------------------------------------------------
// Opt-in Resumable Download Manager (`AIModelDownloadManager`)
// ---------------------------------------------------------------------------

export interface DownloadManagerOptions {
  fetchImpl?: typeof fetch;
  onTaskUpdate?: (task: AIDownloadTask) => void;
  onChunk?: (taskId: string, bytes: Uint8Array) => void;
}

function concatChunks(chunks: Uint8Array[], totalLength: number): Uint8Array {
  const merged = new Uint8Array(totalLength);
  let offset = 0;
  for (const chunk of chunks) {
    merged.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return merged;
}

export class AIModelDownloadManager {
  private readonly fetchImpl: typeof fetch;
  private readonly onTaskUpdate?: (task: AIDownloadTask) => void;
  private readonly controllers = new Map<string, AbortController>();
  private readonly partials = new Map<string, { chunks: Uint8Array[]; totalBytes: number }>();

  constructor(options?: DownloadManagerOptions) {
    this.fetchImpl = options?.fetchImpl ?? ((input, init) => globalThis.fetch(input, init));
    this.onTaskUpdate = options?.onTaskUpdate;
  }

  getStagingBytes(): number {
    let total = 0;
    for (const p of this.partials.values()) total += p.totalBytes;
    return total;
  }

  clearPartial(taskId: string): void {
    this.partials.delete(taskId);
  }

  /**
   * Queues a download only if:
   * 1. Explicit network opt-in is enabled.
   * 2. Download URL is HTTPS and on the verified source allowlist.
   * 3. Storage headroom is sufficient.
   * 4. Model is not already actively downloading or already installed (when SHA/catalog matches).
   */
  enqueueDownload(params: {
    entry: AIModelCatalogEntry;
    networkEnabled: boolean;
    device: AIDeviceProfile;
    existingTasks: readonly AIDownloadTask[];
    installedModels: readonly AIInstalledModelRecord[];
    expectedSha256Override?: string;
    now?: number;
  }): { ok: true; task: AIDownloadTask } | { ok: false; error: string } {
    const now = params.now ?? Date.now();
    if (!params.networkEnabled) {
      return {
        ok: false,
        error: 'Model discovery and downloads are disabled (Offline-only mode). Enable network downloads explicitly in the privacy toggle.',
      };
    }

    const urlCheck = validateModelDownloadUrl(params.entry.downloadUrl);
    if (!urlCheck.ok || !urlCheck.normalizedUrl) {
      return { ok: false, error: urlCheck.error ?? 'Download URL blocked by allowlist.' };
    }

    const alreadyInstalled = params.installedModels.find(
      (m) =>
        m.catalogId === params.entry.id ||
        (params.entry.expectedSha256 && constantTimeHexEquals(m.sha256, params.entry.expectedSha256))
    );
    if (alreadyInstalled) {
      return { ok: false, error: `"${params.entry.name}" is already installed.` };
    }

    const duplicateTask = params.existingTasks.find(
      (t) =>
        t.catalogId === params.entry.id &&
        (t.status === 'queued' || t.status === 'downloading' || t.status === 'paused' || t.status === 'verifying')
    );
    if (duplicateTask) {
      return { ok: false, error: `"${params.entry.name}" is already in the download queue (${duplicateTask.status}).` };
    }

    const neededMb = Math.ceil((params.entry.fileSizeBytes / (1024 * 1024)) * MODEL_IMPORT_HEADROOM_MULTIPLIER);
    if (params.device.availableStorageMb < neededMb) {
      return {
        ok: false,
        error: `Insufficient storage: requires ~${neededMb} MB free space, device has ${params.device.availableStorageMb} MB.`,
      };
    }

    const task: AIDownloadTask = {
      id: makeId('dl', now),
      catalogId: params.entry.id,
      modelName: params.entry.name,
      fileName: params.entry.fileName,
      downloadUrl: urlCheck.normalizedUrl,
      expectedBytes: params.entry.fileSizeBytes,
      transferredBytes: 0,
      speedBytesPerSec: 0,
      etaSeconds: null,
      status: 'queued',
      expectedSha256: params.expectedSha256Override?.trim() || params.entry.expectedSha256,
      supportsResume: true,
      createdAt: now,
      updatedAt: now,
    };
    this.onTaskUpdate?.(task);
    return { ok: true, task };
  }

  /**
   * Starts or resumes an HTTP download using `Range: bytes=<offset>-` when partial bytes exist.
   * On completion, routes the full byte buffer directly through `validateAndInstallModelBytes()`.
   * Partial bytes are NEVER marked installed.
   */
  async startOrResumeDownload(params: {
    task: AIDownloadTask;
    entry: AIModelCatalogEntry;
    networkEnabled: boolean;
    device: AIDeviceProfile;
    existingModels: readonly AIInstalledModelRecord[];
  }): Promise<{ task: AIDownloadTask; installResult?: InstallModelResult; bytes?: Uint8Array }> {
    let task: AIDownloadTask = { ...params.task };
    const emit = (patch: Partial<AIDownloadTask>) => {
      task = { ...task, ...patch, updatedAt: Date.now() };
      this.onTaskUpdate?.(task);
    };

    if (!params.networkEnabled) {
      emit({
        status: 'failed',
        error: 'Network downloads are disabled (Offline-only mode).',
        speedBytesPerSec: 0,
        etaSeconds: null,
      });
      return { task };
    }

    const urlCheck = validateModelDownloadUrl(task.downloadUrl);
    if (!urlCheck.ok || !urlCheck.normalizedUrl) {
      emit({ status: 'failed', error: urlCheck.error ?? 'Blocked download URL.' });
      return { task };
    }

    const controller = new AbortController();
    this.controllers.set(task.id, controller);

    const existingPartial = this.partials.get(task.id) ?? { chunks: [], totalBytes: 0 };
    const resumeFrom = existingPartial.totalBytes;

    const headers: Record<string, string> = {};
    if (resumeFrom > 0) {
      headers.Range = `bytes=${resumeFrom}-`;
    }

    emit({ status: 'downloading', error: undefined });
    const startTime = Date.now();
    let sessionBytes = 0;

    try {
      const response = await this.fetchImpl(urlCheck.normalizedUrl, {
        method: 'GET',
        headers,
        signal: controller.signal,
        credentials: 'omit',
      });

      if (!response.ok && response.status !== 206) {
        emit({
          status: 'failed',
          error:
            response.status === 401 || response.status === 403
              ? `HTTP ${response.status}: Repository may be gated or require user authorization. Download manually and use Import Local Model.`
              : `Download failed with HTTP ${response.status}.`,
          speedBytesPerSec: 0,
          etaSeconds: null,
        });
        return { task };
      }

      if (response.url) {
        const finalUrlCheck = validateModelDownloadUrl(response.url);
        if (!finalUrlCheck.ok) {
          emit({
            status: 'failed',
            error: `Blocked redirect to unverified host during model download (${finalUrlCheck.error ?? 'untrusted origin'}).`,
            speedBytesPerSec: 0,
            etaSeconds: null,
          });
          return { task };
        }
      }

      const maxAllowedBytes = params.entry.category === 'llm' ? MAX_LLM_MODEL_BYTES : MAX_EMBED_MODEL_BYTES;
      const isPartialResponse = response.status === 206;
      if (resumeFrom > 0 && !isPartialResponse) {
        // Server ignored Range header; restart buffer cleanly
        existingPartial.chunks = [];
        existingPartial.totalBytes = 0;
      }

      const contentLenHeader = response.headers?.get?.('content-length');
      const parsedLen = contentLenHeader ? Number.parseInt(contentLenHeader, 10) : NaN;
      const expectedTotal =
        Number.isFinite(parsedLen) && parsedLen > 0
          ? (isPartialResponse ? resumeFrom : 0) + parsedLen
          : task.expectedBytes;

      if (expectedTotal > maxAllowedBytes) {
        emit({
          status: 'failed',
          error: `Model download exceeds maximum allowed size (${Math.round(maxAllowedBytes / (1024 * 1024))} MB).`,
          speedBytesPerSec: 0,
          etaSeconds: null,
        });
        return { task };
      }

      this.partials.set(task.id, existingPartial);

      if (response.body && typeof response.body.getReader === 'function') {
        const reader = response.body.getReader();
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          if (value && value.byteLength > 0) {
            if (existingPartial.totalBytes + value.byteLength > maxAllowedBytes) {
              await reader.cancel().catch(() => {});
              this.partials.delete(task.id);
              emit({
                status: 'failed',
                error: `Download aborted: stream exceeded maximum allowed size (${Math.round(maxAllowedBytes / (1024 * 1024))} MB).`,
                speedBytesPerSec: 0,
                etaSeconds: null,
              });
              return { task };
            }
            existingPartial.chunks.push(value);
            existingPartial.totalBytes += value.byteLength;
            sessionBytes += value.byteLength;
            const elapsedSec = Math.max(0.05, (Date.now() - startTime) / 1000);
            const speed = Math.round(sessionBytes / elapsedSec);
            const remaining = Math.max(0, expectedTotal - existingPartial.totalBytes);
            emit({
              transferredBytes: existingPartial.totalBytes,
              expectedBytes: expectedTotal,
              speedBytesPerSec: speed,
              etaSeconds: speed > 0 ? Math.round(remaining / speed) : null,
              supportsResume: isPartialResponse || response.headers?.get?.('accept-ranges') === 'bytes',
            });
          }
        }
      } else {
        const ab = await response.arrayBuffer();
        const full = new Uint8Array(ab);
        if (existingPartial.totalBytes + full.byteLength > maxAllowedBytes) {
          this.partials.delete(task.id);
          emit({
            status: 'failed',
            error: `Download aborted: payload exceeded maximum allowed size (${Math.round(maxAllowedBytes / (1024 * 1024))} MB).`,
            speedBytesPerSec: 0,
            etaSeconds: null,
          });
          return { task };
        }
        existingPartial.chunks.push(full);
        existingPartial.totalBytes += full.byteLength;
        sessionBytes += full.byteLength;
        emit({
          transferredBytes: existingPartial.totalBytes,
          expectedBytes: Math.max(expectedTotal, existingPartial.totalBytes),
          speedBytesPerSec: sessionBytes,
          etaSeconds: 0,
        });
      }

      // Check incomplete transfer before verifying
      if (task.status === 'paused' || task.status === 'cancelled') {
        return { task };
      }

      const fullBytes = concatChunks(existingPartial.chunks, existingPartial.totalBytes);
      emit({ status: 'verifying', speedBytesPerSec: 0, etaSeconds: 0 });

      const installResult = await validateAndInstallModelBytes({
        bytes: fullBytes,
        fileName: params.entry.fileName,
        origin: 'in-app-download',
        device: params.device,
        existingModels: params.existingModels,
        displayName: params.entry.name,
        publisher: params.entry.publisher,
        category: params.entry.category,
        license: params.entry.license,
        supportedTasks: params.entry.supportedTasks,
        catalogId: params.entry.id,
        sourceUrl: urlCheck.normalizedUrl,
        expectedSha256: task.expectedSha256,
        signal: controller.signal,
      });

      // Clear staging once verified or failed integrity check
      this.partials.delete(task.id);

      if (!installResult.ok) {
        emit({
          status: installResult.cancelled ? 'cancelled' : 'failed',
          error: installResult.error,
          speedBytesPerSec: 0,
          etaSeconds: null,
        });
        return { task, installResult };
      }

      emit({
        status: 'installed',
        transferredBytes: fullBytes.byteLength,
        expectedBytes: fullBytes.byteLength,
        speedBytesPerSec: 0,
        etaSeconds: 0,
        error: undefined,
      });
      return { task, installResult, bytes: fullBytes };
    } catch (err) {
      if (controller.signal.aborted) {
        // Status already updated by pauseDownload or cancelDownload
        return { task };
      }
      const msg = err instanceof Error ? err.message : 'Network error during model download.';
      const corsHint = /failed to fetch|networkerror|cors/i.test(msg)
        ? ' Browser CORS or offline mode blocked direct fetch. Use "Import Local Model" after downloading externally, or use the Android app OkHttp downloader.'
        : '';
      emit({
        status: 'failed',
        error: `${msg}${corsHint}`,
        speedBytesPerSec: 0,
        etaSeconds: null,
      });
      return { task };
    } finally {
      this.controllers.delete(task.id);
    }
  }

  pauseDownload(task: AIDownloadTask): AIDownloadTask {
    const ctrl = this.controllers.get(task.id);
    if (ctrl) ctrl.abort();
    const updated: AIDownloadTask = {
      ...task,
      status: 'paused',
      speedBytesPerSec: 0,
      etaSeconds: null,
      updatedAt: Date.now(),
    };
    this.onTaskUpdate?.(updated);
    return updated;
  }

  cancelDownload(task: AIDownloadTask): AIDownloadTask {
    const ctrl = this.controllers.get(task.id);
    if (ctrl) ctrl.abort();
    this.partials.delete(task.id);
    const updated: AIDownloadTask = {
      ...task,
      status: 'cancelled',
      transferredBytes: 0,
      speedBytesPerSec: 0,
      etaSeconds: null,
      error: 'Download cancelled; partial data removed.',
      updatedAt: Date.now(),
    };
    this.onTaskUpdate?.(updated);
    return updated;
  }

  retryDownload(task: AIDownloadTask): AIDownloadTask {
    const updated: AIDownloadTask = {
      ...task,
      status: 'queued',
      error: undefined,
      speedBytesPerSec: 0,
      etaSeconds: null,
      updatedAt: Date.now(),
    };
    this.onTaskUpdate?.(updated);
    return updated;
  }
}
