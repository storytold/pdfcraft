/**
 * PC-022: Offline AI Model Management & In-App Model Hub — Core Types,
 * Device Profiler, License Classifier & Compatibility Validator.
 *
 * Pure TypeScript with zero DOM/network dependencies. Shared by both manual
 * local file import and opt-in in-app downloads so both paths enforce identical
 * validation, integrity, license, and device-suitability rules.
 */

export type AIModelFormat = 'gguf';
export type AIModelCategory = 'llm' | 'embedding' | 'reranker';
export type AIResourceProfile = 'low-resource' | 'balanced' | 'performance';

export type AIModelCompatibilityState =
  | 'compatible'
  | 'compatible-with-limitations'
  | 'not-recommended'
  | 'unsupported-format'
  | 'invalid-or-corrupted'
  | 'license-restricted'
  | 'requires-dependencies';

export type AIDownloadStatus =
  | 'queued'
  | 'downloading'
  | 'paused'
  | 'verifying'
  | 'installed'
  | 'failed'
  | 'cancelled';

export type AILicenseTier = 'permissive' | 'community-notice' | 'custom-restricted';

export interface AIDeviceProfile {
  totalRamGb: number;
  availableRamGb: number;
  cpuCores: number;
  abi: 'arm64-v8a' | 'armeabi-v7a' | 'x86_64' | 'web-unknown';
  androidApiLevel?: number;
  availableStorageMb: number;
  thermalState: 'nominal' | 'moderate' | 'severe' | 'critical';
  batteryPercent: number;
  isCharging: boolean;
  accelerators: readonly string[];
  recommendedProfile: AIResourceProfile;
  warnings: readonly string[];
}

export interface AIParsedGgufMetadata {
  version: 2 | 3;
  tensorCount: number;
  metadataKvCount: number;
  architecture: string;
  name?: string;
  quantization: string;
  fileTypeCode?: number;
  contextLength?: number;
  embeddingLength?: number;
  blockCount?: number;
  headCountKv?: number;
  estimatedBytesRequired?: number;
}

export interface AIModelCompatibilityResult {
  state: AIModelCompatibilityState;
  canInstall: boolean;
  canActivate: boolean;
  estimatedTotalRamMb: number;
  estimatedStorageMb: number;
  licenseTier: AILicenseTier;
  reasons: string[];
  warnings: string[];
}

export interface AIModelCatalogEntry {
  id: string;
  name: string;
  publisher: string;
  category: AIModelCategory;
  format: AIModelFormat;
  architecture: string;
  parameters: string;
  quantization: string;
  contextLength: number;
  fileSizeBytes: number;
  minRamGb: number;
  recommendedProfile: AIResourceProfile;
  supportedTasks: readonly string[];
  supportedLanguages: readonly string[];
  description: string;
  limitations: readonly string[];
  license: string;
  licenseTier: AILicenseTier;
  licenseUrl: string;
  sourceName: string;
  sourceRepoUrl: string;
  downloadUrl: string;
  fileName: string;
  expectedSha256?: string; // Published SHA-256 when pinned by release; optional user paste otherwise
  gated: boolean;
}

export interface AIModelVersionSnapshot {
  versionTag: string;
  sha256: string;
  fileName: string;
  fileSizeBytes: number;
  quantization: string;
  contextLength?: number;
  replacedAt: number;
}

export interface AIInstalledModelRecord {
  id: string;
  catalogId?: string;
  displayName: string;
  publisher: string;
  category: AIModelCategory;
  format: AIModelFormat;
  origin: 'manual-import' | 'in-app-download';
  sourceUrl?: string;
  fileName: string;
  storageKey: string; // Content-addressed app-private key (`models/<category>/<sha256>/model.gguf`)
  sha256: string;
  sha256VerifiedAgainstCatalog: boolean;
  fileSizeBytes: number;
  architecture: string;
  quantization: string;
  contextLength?: number;
  embeddingLength?: number;
  blockCount?: number;
  tensorCount: number;
  ggufVersion: 2 | 3;
  license: string;
  licenseTier: AILicenseTier;
  supportedTasks: readonly string[];
  compatibility: AIModelCompatibilityResult;
  versionTag: string;
  installedAt: number;
  lastValidatedAt: number;
  lastHealthOk: boolean;
  isActive: boolean;
  previousVersion?: AIModelVersionSnapshot;
}

export interface AIDownloadTask {
  id: string;
  catalogId: string;
  modelName: string;
  fileName: string;
  downloadUrl: string;
  expectedBytes: number;
  transferredBytes: number;
  speedBytesPerSec: number;
  etaSeconds: number | null;
  status: AIDownloadStatus;
  error?: string;
  expectedSha256?: string;
  supportsResume: boolean;
  createdAt: number;
  updatedAt: number;
}

export interface AIHistoryEvent {
  id: string;
  timestamp: number;
  action:
    | 'imported'
    | 'downloaded'
    | 'activated'
    | 'deactivated'
    | 'replaced'
    | 'restored'
    | 'validated'
    | 'removed'
    | 'failed';
  modelId: string;
  modelName: string;
  detail: string;
}

export interface AIModelHealthReport {
  modelId: string;
  ok: boolean;
  checkedAt: number;
  checks: {
    filePresent: boolean;
    sizeMatches: boolean;
    headerValid: boolean;
    sha256Matches: boolean;
    architectureSupported: boolean;
  };
  issues: string[];
}

export interface AIModelStorageSummary {
  installedCount: number;
  totalModelBytes: number;
  stagingBytes: number;
  byCategoryBytes: Record<AIModelCategory, number>;
  availableStorageMb: number;
}

export const SUPPORTED_GGUF_ARCHITECTURES: ReadonlySet<string> = new Set([
  'llama',
  'qwen2',
  'qwen3',
  'gemma',
  'gemma2',
  'gemma3',
  'phi2',
  'phi3',
  'nomic-bert',
  'bert',
  'mistral',
  'smollm',
]);

export const MAX_LLM_MODEL_BYTES = 12 * 1024 * 1024 * 1024; // 12 GiB hard cap
export const MAX_EMBED_MODEL_BYTES = 1024 * 1024 * 1024; // 1 GiB hard cap
export const MODEL_IMPORT_HEADROOM_MULTIPLIER = 2.2;

export function classifyLicenseTier(license: string): { tier: AILicenseTier; note: string } {
  const lower = license.toLowerCase();
  if (
    lower.includes('mit') ||
    lower.includes('apache-2') ||
    lower.includes('apache 2') ||
    lower.includes('bsd-') ||
    lower.includes('unlicense')
  ) {
    return { tier: 'permissive', note: 'OSI-approved permissive license.' };
  }
  if (lower.includes('llama') && lower.includes('community')) {
    return {
      tier: 'community-notice',
      note: 'Community license: attribution ("Built with Llama"), Acceptable Use Policy, and 700M MAU threshold.',
    };
  }
  if (lower.includes('gemma') || lower.includes('qwen license') || lower.includes('custom')) {
    return {
      tier: 'custom-restricted',
      note: 'Custom open-weights license with prohibited-use or attribution terms. Review before commercial redistribution.',
    };
  }
  return {
    tier: 'custom-restricted',
    note: 'License not verified as OSI permissive — review original model card before redistribution.',
  };
}

/**
 * Estimates peak total RAM (MB) required at runtime, accounting for:
 * model weights + runtime overhead + KV cache (scales with context window & layers) + compute buffers.
 * Never judges suitability from parameter count alone.
 */
export function estimateModelRuntimeRamMb(input: {
  fileSizeBytes: number;
  category: AIModelCategory;
  contextLength?: number;
  blockCount?: number;
  embeddingLength?: number;
  quantization?: string;
}): number {
  const weightsMb = Math.max(1, input.fileSizeBytes / (1024 * 1024));
  const runtimeOverheadMb = input.category === 'llm' ? 280 : 120;
  const ctx = Math.min(8192, Math.max(512, input.contextLength ?? (input.category === 'llm' ? 2048 : 512)));

  let kvCacheMb = 0;
  if (input.category === 'llm') {
    const layers = input.blockCount ?? (weightsMb < 700 ? 24 : weightsMb < 1800 ? 28 : 32);
    const hidden = input.embeddingLength ?? (weightsMb < 700 ? 1024 : weightsMb < 1800 ? 2048 : 3072);
    // Assume GQA ~4:1 average and fp16 KV cache (2 bytes * 2 K/V)
    const kvDims = Math.max(256, Math.round(hidden / 4));
    kvCacheMb = (layers * kvDims * 2 * 2 * ctx) / (1024 * 1024);
  }
  const computeScratchMb = input.category === 'llm' ? Math.max(96, weightsMb * 0.12) : 64;
  return Math.round(weightsMb + runtimeOverheadMb + kvCacheMb + computeScratchMb);
}

/**
 * Device capability profiler (`AIModelDeviceProfiler`).
 * Uses safe feature detection on Web and explicit metrics on Android 12+ tests.
 */
export function evaluateDeviceProfile(input?: {
  totalRamGb?: number;
  availableRamGb?: number;
  cpuCores?: number;
  abi?: AIDeviceProfile['abi'];
  androidApiLevel?: number;
  availableStorageMb?: number;
  thermalState?: AIDeviceProfile['thermalState'];
  batteryPercent?: number;
  isCharging?: boolean;
  accelerators?: readonly string[];
}): AIDeviceProfile {
  const totalRamGb = Number.isFinite(input?.totalRamGb) ? Math.max(1, input!.totalRamGb!) : 6;
  const availableRamGb = Number.isFinite(input?.availableRamGb)
    ? Math.max(0.5, Math.min(totalRamGb, input!.availableRamGb!))
    : Math.max(1.5, Number((totalRamGb * 0.58).toFixed(1)));
  const cpuCores = Number.isFinite(input?.cpuCores) ? Math.max(1, Math.floor(input!.cpuCores!)) : 4;
  const abi = input?.abi ?? 'arm64-v8a';
  const availableStorageMb = Number.isFinite(input?.availableStorageMb)
    ? Math.max(0, Math.round(input!.availableStorageMb!))
    : 8192;
  const thermalState = input?.thermalState ?? 'nominal';
  const batteryPercent = Number.isFinite(input?.batteryPercent)
    ? Math.max(0, Math.min(100, Math.round(input!.batteryPercent!)))
    : 80;
  const isCharging = input?.isCharging ?? false;
  const accelerators = input?.accelerators ?? (abi === 'arm64-v8a' ? ['CPU NEON'] : ['CPU']);

  const warnings: string[] = [];
  if (abi === 'armeabi-v7a') {
    warnings.push('32-bit ABI lacks virtual address space for safe LLM mmap (use 64-bit arm64-v8a).');
  }
  if (thermalState === 'severe' || thermalState === 'critical') {
    warnings.push(`Device thermal state is ${thermalState}; large model inference should pause.`);
  }
  if (!isCharging && batteryPercent < 20) {
    warnings.push(`Battery low (${batteryPercent}%). Connect charger before downloading or running large models.`);
  }
  if (availableStorageMb < 1024) {
    warnings.push(`Low free storage (${availableStorageMb} MB). Free space before importing models.`);
  }

  let recommendedProfile: AIResourceProfile = 'balanced';
  if (abi === 'armeabi-v7a' || totalRamGb <= 5 || cpuCores <= 2 || availableRamGb < 2.2) {
    recommendedProfile = 'low-resource';
  } else if (totalRamGb >= 8 && availableRamGb >= 4.0 && cpuCores >= 6) {
    recommendedProfile = 'performance';
  }

  return {
    totalRamGb,
    availableRamGb,
    cpuCores,
    abi,
    androidApiLevel: input?.androidApiLevel,
    availableStorageMb,
    thermalState,
    batteryPercent,
    isCharging,
    accelerators,
    recommendedProfile,
    warnings,
  };
}

export function validateModelCompatibility(params: {
  format: string;
  architecture?: string;
  fileSizeBytes: number;
  category: AIModelCategory;
  contextLength?: number;
  blockCount?: number;
  embeddingLength?: number;
  quantization?: string;
  license: string;
  headerValid: boolean;
  headerError?: string;
  device: AIDeviceProfile;
}): AIModelCompatibilityResult {
  const reasons: string[] = [];
  const warnings: string[] = [];
  const licenseInfo = classifyLicenseTier(params.license);
  const estimatedTotalRamMb = estimateModelRuntimeRamMb({
    fileSizeBytes: params.fileSizeBytes,
    category: params.category,
    contextLength: params.contextLength,
    blockCount: params.blockCount,
    embeddingLength: params.embeddingLength,
    quantization: params.quantization,
  });
  const estimatedStorageMb = Math.ceil((params.fileSizeBytes / (1024 * 1024)) * MODEL_IMPORT_HEADROOM_MULTIPLIER);

  if (params.format.toLowerCase() !== 'gguf') {
    reasons.push(`Format "${params.format}" is not supported by the llama.cpp GGUF runtime.`);
    return {
      state: 'unsupported-format',
      canInstall: false,
      canActivate: false,
      estimatedTotalRamMb,
      estimatedStorageMb,
      licenseTier: licenseInfo.tier,
      reasons,
      warnings,
    };
  }

  if (!params.headerValid) {
    reasons.push(params.headerError ?? 'Model file header failed structural validation.');
    return {
      state: 'invalid-or-corrupted',
      canInstall: false,
      canActivate: false,
      estimatedTotalRamMb,
      estimatedStorageMb,
      licenseTier: licenseInfo.tier,
      reasons,
      warnings,
    };
  }

  const arch = (params.architecture ?? '').toLowerCase();
  if (!arch || !SUPPORTED_GGUF_ARCHITECTURES.has(arch)) {
    reasons.push(
      `Architecture "${arch || 'unknown'}" is not in the verified llama.cpp runtime allowlist.`
    );
    return {
      state: 'requires-dependencies',
      canInstall: true, // Can keep cataloged if user wants, but CANNOT activate!
      canActivate: false,
      estimatedTotalRamMb,
      estimatedStorageMb,
      licenseTier: licenseInfo.tier,
      reasons,
      warnings: ['Updating the inference engine binary is required before activating this architecture.'],
    };
  }

  if (params.device.abi === 'armeabi-v7a' && params.category === 'llm') {
    reasons.push('32-bit Android ABIs cannot safely memory-map local LLMs.');
    return {
      state: 'not-recommended',
      canInstall: true,
      canActivate: false,
      estimatedTotalRamMb,
      estimatedStorageMb,
      licenseTier: licenseInfo.tier,
      reasons,
      warnings,
    };
  }

  const availRamMb = params.device.availableRamGb * 1024;
  if (params.device.availableStorageMb < estimatedStorageMb) {
    warnings.push(
      `Needs ~${estimatedStorageMb} MB free during safe import; device reports ${params.device.availableStorageMb} MB.`
    );
  }
  if (licenseInfo.tier !== 'permissive') {
    warnings.push(licenseInfo.note);
  }

  if (params.device.thermalState === 'critical') {
    warnings.push('Device is thermally critical; cool down before running local inference.');
  }

  // RAM suitability check
  if (availRamMb < estimatedTotalRamMb * 1.1) {
    reasons.push(
      `Estimated runtime RAM (~${estimatedTotalRamMb} MB incl. KV cache) exceeds available memory (~${Math.round(availRamMb)} MB).`
    );
    return {
      state: 'not-recommended',
      canInstall: true,
      canActivate: true, // Allow explicit user override only with warning (still valid format)
      estimatedTotalRamMb,
      estimatedStorageMb,
      licenseTier: licenseInfo.tier,
      reasons,
      warnings,
    };
  }

  if (licenseInfo.tier === 'custom-restricted') {
    reasons.push(licenseInfo.note);
    return {
      state: 'license-restricted',
      canInstall: true,
      canActivate: true,
      estimatedTotalRamMb,
      estimatedStorageMb,
      licenseTier: licenseInfo.tier,
      reasons,
      warnings,
    };
  }

  if (availRamMb < estimatedTotalRamMb * 1.45 || warnings.length > 0) {
    reasons.push(
      availRamMb < estimatedTotalRamMb * 1.45
        ? `Memory headroom is tight (~${estimatedTotalRamMb} MB est. vs ~${Math.round(availRamMb)} MB free); cap context length.`
        : 'Runs locally with minor limitations noted below.'
    );
    return {
      state: 'compatible-with-limitations',
      canInstall: true,
      canActivate: true,
      estimatedTotalRamMb,
      estimatedStorageMb,
      licenseTier: licenseInfo.tier,
      reasons,
      warnings,
    };
  }

  reasons.push(`Fits comfortably (~${estimatedTotalRamMb} MB est. runtime RAM incl. KV cache).`);
  return {
    state: 'compatible',
    canInstall: true,
    canActivate: true,
    estimatedTotalRamMb,
    estimatedStorageMb,
    licenseTier: licenseInfo.tier,
    reasons,
    warnings,
  };
}

export function canActivateModel(record: Pick<AIInstalledModelRecord, 'compatibility' | 'lastHealthOk'>): boolean {
  return record.lastHealthOk && record.compatibility.canActivate;
}
