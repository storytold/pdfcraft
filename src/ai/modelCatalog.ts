/**
 * PC-022: Verified AI Model Source Registry, Static Curated Catalog & Discovery Service.
 *
 * - Strictly public HTTPS sources on documented allowlisted hosts (zero scraping,
 *   zero embedded API keys/tokens, zero automatic downloads).
 * - Gated models are clearly marked and never bypass access controls.
 * - Matches the PC-021 verified compatibility & license matrix (`docs/ai/MODEL_COMPATIBILITY.md`).
 */

import {
  validateModelCompatibility,
  type AIDeviceProfile,
  type AIModelCatalogEntry,
  type AIModelCategory,
  type AIModelCompatibilityResult,
} from './aiModelTypes.ts';

export interface AIModelSourceInfo {
  id: string;
  name: string;
  host: string;
  apiBaseUrl: string;
  termsUrl: string;
  description: string;
  requiresAuthForGated: boolean;
}

export const ALLOWED_MODEL_SOURCE_HOSTS: ReadonlySet<string> = new Set([
  'huggingface.co',
  'cdn-lfs.huggingface.co',
  'github.com',
  'objects.githubusercontent.com',
]);

export const AI_MODEL_SOURCES: readonly AIModelSourceInfo[] = [
  {
    id: 'huggingface',
    name: 'Hugging Face Hub',
    host: 'huggingface.co',
    apiBaseUrl: 'https://huggingface.co/api/models',
    termsUrl: 'https://huggingface.co/terms-of-service',
    description: 'Official public REST API and GGUF resolve endpoints. Gated repos require explicit user token.',
    requiresAuthForGated: true,
  },
  {
    id: 'github-releases',
    name: 'GitHub Releases',
    host: 'github.com',
    apiBaseUrl: 'https://api.github.com/repos',
    termsUrl: 'https://docs.github.com/site-policy/github-terms/github-terms-of-service',
    description: 'Official publisher release artifacts verified by SHA-256 checksums.',
    requiresAuthForGated: false,
  },
];

/** Validates download URLs against HTTPS-only and explicit trusted host allowlist (blocks SSRF/arbitrary schemes). */
export function validateModelDownloadUrl(rawUrl: string): { ok: boolean; normalizedUrl?: string; error?: string } {
  let parsed: URL;
  try {
    parsed = new URL(rawUrl.trim());
  } catch {
    return { ok: false, error: 'Malformed model download URL.' };
  }
  if (parsed.protocol !== 'https:') {
    return { ok: false, error: 'Only HTTPS model download endpoints are allowed.' };
  }
  if (parsed.username || parsed.password) {
    return { ok: false, error: 'Embedded credentials are not permitted in model download URLs.' };
  }
  if (parsed.port && parsed.port !== '443') {
    return { ok: false, error: 'Only standard HTTPS port 443 is permitted for model downloads.' };
  }
  const rawHost = parsed.hostname.toLowerCase();
  if (rawHost.endsWith('.')) {
    return { ok: false, error: 'Trailing-dot hostnames are not permitted for model downloads.' };
  }
  const host = rawHost;
  if (
    host === 'localhost' ||
    host === '127.0.0.1' ||
    host === '::1' ||
    host === '[::1]' ||
    /^10\./.test(host) ||
    /^192\.168\./.test(host) ||
    /^172\.(1[6-9]|2\d|3[01])\./.test(host) ||
    host === '169.254.169.254' ||
    host === 'metadata.google.internal'
  ) {
    return { ok: false, error: 'Local/private network download URLs are blocked.' };
  }
  if (!ALLOWED_MODEL_SOURCE_HOSTS.has(host)) {
    return {
      ok: false,
      error: `Host "${host}" is not in the verified model source allowlist.`,
    };
  }
  return { ok: true, normalizedUrl: parsed.toString() };
}

/**
 * Curated offline-ready catalog synced with `docs/ai/MODEL_COMPATIBILITY.md`.
 * Note: Zero models are bundled inside PdfCraft; downloading is strictly opt-in.
 */
export const CURATED_AI_MODEL_CATALOG: readonly AIModelCatalogEntry[] = [
  {
    id: 'smollm2-360m-q4km',
    name: 'SmolLM2 360M Instruct',
    publisher: 'Hugging Face',
    category: 'llm',
    format: 'gguf',
    architecture: 'llama',
    parameters: '360M',
    quantization: 'Q4_K_M',
    contextLength: 8192,
    fileSizeBytes: 271 * 1024 * 1024,
    minRamGb: 4,
    recommendedProfile: 'low-resource',
    supportedTasks: ['Summary', 'Rewrite', 'Explain'],
    supportedLanguages: ['English'],
    description: 'Ultra-compact Apache-2.0 instruction model tuned for low-RAM Android devices.',
    limitations: ['Best for short passages; limited complex reasoning and multilingual fluency.'],
    license: 'Apache-2.0',
    licenseTier: 'permissive',
    licenseUrl: 'https://www.apache.org/licenses/LICENSE-2.0',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/HuggingFaceTB/SmolLM2-360M-Instruct-GGUF',
    downloadUrl:
      'https://huggingface.co/HuggingFaceTB/SmolLM2-360M-Instruct-GGUF/resolve/main/smollm2-360m-instruct-q4_k_m.gguf',
    fileName: 'smollm2-360m-instruct-q4_k_m.gguf',
    gated: false,
  },
  {
    id: 'qwen3-0.6b-q4km',
    name: 'Qwen3 0.6B',
    publisher: 'Qwen Team',
    category: 'llm',
    format: 'gguf',
    architecture: 'qwen3',
    parameters: '0.6B',
    quantization: 'Q4_K_M',
    contextLength: 32768,
    fileSizeBytes: 425 * 1024 * 1024,
    minRamGb: 4,
    recommendedProfile: 'low-resource',
    supportedTasks: ['Summary', 'Q&A', 'Extraction', 'Explain'],
    supportedLanguages: ['English', 'Hindi', 'Gujarati', 'Multilingual'],
    description: 'Tiny Apache-2.0 dense model offering broad multilingual basics on 4 GB devices.',
    limitations: ['Cap mobile context at 2K–4K tokens to prevent slowdowns and heat.'],
    license: 'Apache-2.0',
    licenseTier: 'permissive',
    licenseUrl: 'https://www.apache.org/licenses/LICENSE-2.0',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/Qwen/Qwen3-0.6B-GGUF',
    downloadUrl: 'https://huggingface.co/Qwen/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q4_K_M.gguf',
    fileName: 'Qwen3-0.6B-Q4_K_M.gguf',
    gated: false,
  },
  {
    id: 'qwen3-1.7b-q4km',
    name: 'Qwen3 1.7B',
    publisher: 'Qwen Team',
    category: 'llm',
    format: 'gguf',
    architecture: 'qwen3',
    parameters: '1.7B',
    quantization: 'Q4_K_M',
    contextLength: 32768,
    fileSizeBytes: 1180 * 1024 * 1024,
    minRamGb: 6,
    recommendedProfile: 'balanced',
    supportedTasks: ['Summary', 'Q&A', 'RAG', 'Extraction', 'Study Notes', 'Translation'],
    supportedLanguages: ['English', 'Hindi', 'Gujarati', 'Multilingual'],
    description: 'Recommended default balanced model: strong grounded Q&A, study notes, and summaries.',
    limitations: ['Verify Hindi/Gujarati translation quality manually; cap context at 4K on 6 GB RAM.'],
    license: 'Apache-2.0',
    licenseTier: 'permissive',
    licenseUrl: 'https://www.apache.org/licenses/LICENSE-2.0',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/Qwen/Qwen3-1.7B-GGUF',
    downloadUrl: 'https://huggingface.co/Qwen/Qwen3-1.7B-GGUF/resolve/main/Qwen3-1.7B-Q4_K_M.gguf',
    fileName: 'Qwen3-1.7B-Q4_K_M.gguf',
    gated: false,
  },
  {
    id: 'smollm2-1.7b-q4km',
    name: 'SmolLM2 1.7B Instruct',
    publisher: 'Hugging Face',
    category: 'llm',
    format: 'gguf',
    architecture: 'llama',
    parameters: '1.7B',
    quantization: 'Q4_K_M',
    contextLength: 8192,
    fileSizeBytes: 1055 * 1024 * 1024,
    minRamGb: 6,
    recommendedProfile: 'balanced',
    supportedTasks: ['Summary', 'Writing', 'Grammar', 'Q&A'],
    supportedLanguages: ['English'],
    description: 'Strong Apache-2.0 English assistant suited for editing, rewriting, and summaries.',
    limitations: ['Primarily English; 8K context limit.'],
    license: 'Apache-2.0',
    licenseTier: 'permissive',
    licenseUrl: 'https://www.apache.org/licenses/LICENSE-2.0',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/HuggingFaceTB/SmolLM2-1.7B-Instruct-GGUF',
    downloadUrl:
      'https://huggingface.co/HuggingFaceTB/SmolLM2-1.7B-Instruct-GGUF/resolve/main/smollm2-1.7b-instruct-q4_k_m.gguf',
    fileName: 'smollm2-1.7b-instruct-q4_k_m.gguf',
    gated: false,
  },
  {
    id: 'llama-3.2-1b-q4km',
    name: 'Llama 3.2 1B Instruct',
    publisher: 'Meta',
    category: 'llm',
    format: 'gguf',
    architecture: 'llama',
    parameters: '1.2B',
    quantization: 'Q4_K_M',
    contextLength: 131072,
    fileSizeBytes: 808 * 1024 * 1024,
    minRamGb: 6,
    recommendedProfile: 'balanced',
    supportedTasks: ['Summary', 'Q&A', 'Rewrite'],
    supportedLanguages: ['English', 'Spanish', 'French', 'German', 'Hindi'],
    description: 'Compact instruction model with wide mobile runtime support.',
    limitations: ['Requires Llama 3.2 Community License notice; repo may require user authorization.'],
    license: 'Llama 3.2 Community License',
    licenseTier: 'community-notice',
    licenseUrl: 'https://www.llama.com/llama3_2/license/',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/meta-llama/Llama-3.2-1B-Instruct',
    downloadUrl: 'https://huggingface.co/bartowski/Llama-3.2-1B-Instruct-GGUF/resolve/main/Llama-3.2-1B-Instruct-Q4_K_M.gguf',
    fileName: 'Llama-3.2-1B-Instruct-Q4_K_M.gguf',
    gated: true,
  },
  {
    id: 'phi-4-mini-q4km',
    name: 'Phi-4-mini Instruct',
    publisher: 'Microsoft',
    category: 'llm',
    format: 'gguf',
    architecture: 'phi3',
    parameters: '3.8B',
    quantization: 'Q4_K_M',
    contextLength: 131072,
    fileSizeBytes: 2490 * 1024 * 1024,
    minRamGb: 8,
    recommendedProfile: 'performance',
    supportedTasks: ['Reasoning', 'RAG', 'XLSX Analysis', 'Summary', 'Compare'],
    supportedLanguages: ['English', 'Multilingual'],
    description: 'High-capability MIT-licensed model well-suited for formulas, tables, and structured QA.',
    limitations: ['Requires 8 GB+ RAM devices and produces more heat under long generations.'],
    license: 'MIT',
    licenseTier: 'permissive',
    licenseUrl: 'https://opensource.org/licenses/MIT',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/microsoft/Phi-4-mini-instruct',
    downloadUrl:
      'https://huggingface.co/bartowski/microsoft_Phi-4-mini-instruct-GGUF/resolve/main/microsoft_Phi-4-mini-instruct-Q4_K_M.gguf',
    fileName: 'microsoft_Phi-4-mini-instruct-Q4_K_M.gguf',
    gated: false,
  },
  {
    id: 'qwen3-4b-q4km',
    name: 'Qwen3 4B',
    publisher: 'Qwen Team',
    category: 'llm',
    format: 'gguf',
    architecture: 'qwen3',
    parameters: '4B',
    quantization: 'Q4_K_M',
    contextLength: 32768,
    fileSizeBytes: 2560 * 1024 * 1024,
    minRamGb: 8,
    recommendedProfile: 'performance',
    supportedTasks: ['Summary', 'RAG', 'Compare', 'Extraction', 'Study Notes', 'Translation'],
    supportedLanguages: ['English', 'Hindi', 'Gujarati', 'Multilingual'],
    description: 'Recommended flagship Apache-2.0 model for long document synthesis and multilingual QA.',
    limitations: ['Best on 8–12 GB+ phones and tablets; ~2.5 GB download size.'],
    license: 'Apache-2.0',
    licenseTier: 'permissive',
    licenseUrl: 'https://www.apache.org/licenses/LICENSE-2.0',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/Qwen/Qwen3-4B-GGUF',
    downloadUrl: 'https://huggingface.co/Qwen/Qwen3-4B-GGUF/resolve/main/Qwen3-4B-Q4_K_M.gguf',
    fileName: 'Qwen3-4B-Q4_K_M.gguf',
    gated: false,
  },
  {
    id: 'gemma-3-1b-q4km',
    name: 'Gemma 3 1B IT',
    publisher: 'Google',
    category: 'llm',
    format: 'gguf',
    architecture: 'gemma3',
    parameters: '1B',
    quantization: 'Q4_K_M',
    contextLength: 32768,
    fileSizeBytes: 806 * 1024 * 1024,
    minRamGb: 6,
    recommendedProfile: 'balanced',
    supportedTasks: ['Summary', 'Q&A', 'Rewrite'],
    supportedLanguages: ['English', 'Multilingual'],
    description: 'Compact instruction model with strong prose quality.',
    limitations: ['Governed by custom Gemma Terms of Use (not OSI-approved).'],
    license: 'Gemma Terms of Use',
    licenseTier: 'custom-restricted',
    licenseUrl: 'https://ai.google.dev/gemma/terms',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/google/gemma-3-1b-it',
    downloadUrl: 'https://huggingface.co/bartowski/google_gemma-3-1b-it-GGUF/resolve/main/google_gemma-3-1b-it-Q4_K_M.gguf',
    fileName: 'google_gemma-3-1b-it-Q4_K_M.gguf',
    gated: true,
  },
  {
    id: 'nomic-embed-text-v1.5-q8',
    name: 'Nomic Embed Text v1.5',
    publisher: 'Nomic AI',
    category: 'embedding',
    format: 'gguf',
    architecture: 'nomic-bert',
    parameters: '137M',
    quantization: 'Q8_0',
    contextLength: 8192,
    fileSizeBytes: 146 * 1024 * 1024,
    minRamGb: 4,
    recommendedProfile: 'low-resource',
    supportedTasks: ['Embeddings', 'Semantic Search', 'RAG'],
    supportedLanguages: ['English'],
    description: 'Apache-2.0 Matryoshka embedding model (768/512/256-d) running directly in llama.cpp.',
    limitations: ['Primarily English documents.'],
    license: 'Apache-2.0',
    licenseTier: 'permissive',
    licenseUrl: 'https://www.apache.org/licenses/LICENSE-2.0',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/nomic-ai/nomic-embed-text-v1.5-GGUF',
    downloadUrl:
      'https://huggingface.co/nomic-ai/nomic-embed-text-v1.5-GGUF/resolve/main/nomic-embed-text-v1.5.Q8_0.gguf',
    fileName: 'nomic-embed-text-v1.5.Q8_0.gguf',
    gated: false,
  },
  {
    id: 'bge-small-en-v1.5-q8',
    name: 'BGE Small EN v1.5',
    publisher: 'BAAI',
    category: 'embedding',
    format: 'gguf',
    architecture: 'bert',
    parameters: '33M',
    quantization: 'Q8_0',
    contextLength: 512,
    fileSizeBytes: 38 * 1024 * 1024,
    minRamGb: 4,
    recommendedProfile: 'low-resource',
    supportedTasks: ['Embeddings', 'Semantic Search', 'RAG'],
    supportedLanguages: ['English'],
    description: 'Ultra-tiny MIT 384-d English embedding model ideal for low-memory semantic search.',
    limitations: ['English only; 512-token chunk limit.'],
    license: 'MIT',
    licenseTier: 'permissive',
    licenseUrl: 'https://opensource.org/licenses/MIT',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/BAAI/bge-small-en-v1.5',
    downloadUrl:
      'https://huggingface.co/CompendiumLabs/bge-small-en-v1.5-gguf/resolve/main/bge-small-en-v1.5-q8_0.gguf',
    fileName: 'bge-small-en-v1.5-q8_0.gguf',
    gated: false,
  },
  {
    id: 'multilingual-e5-small-q8',
    name: 'Multilingual E5 Small',
    publisher: 'Microsoft / intfloat',
    category: 'embedding',
    format: 'gguf',
    architecture: 'bert',
    parameters: '118M',
    quantization: 'Q8_0',
    contextLength: 512,
    fileSizeBytes: 124 * 1024 * 1024,
    minRamGb: 4,
    recommendedProfile: 'low-resource',
    supportedTasks: ['Embeddings', 'Semantic Search', 'RAG'],
    supportedLanguages: ['English', 'Hindi', 'Gujarati', 'Multilingual'],
    description: 'Compact MIT 384-d multilingual embedding model for English + Indic RAG search.',
    limitations: ['Requires "query: " / "passage: " prefixes; 512-token chunk limit.'],
    license: 'MIT',
    licenseTier: 'permissive',
    licenseUrl: 'https://opensource.org/licenses/MIT',
    sourceName: 'Hugging Face Hub',
    sourceRepoUrl: 'https://huggingface.co/intfloat/multilingual-e5-small',
    downloadUrl:
      'https://huggingface.co/intfloat/multilingual-e5-small/resolve/main/model.gguf',
    fileName: 'multilingual-e5-small-q8_0.gguf',
    gated: false,
  },
];

export interface ModelDiscoveryFilter {
  query?: string;
  category?: AIModelCategory | 'all';
  publisher?: string;
  architecture?: string;
  quantization?: string;
  maxSizeMb?: number;
  compatibleOnly?: boolean;
  includeGated?: boolean;
}

export interface EvaluatedCatalogEntry {
  entry: AIModelCatalogEntry;
  compatibility: AIModelCompatibilityResult;
  recommendedForDevice: boolean;
}

export function evaluateAndFilterCatalog(
  entries: readonly AIModelCatalogEntry[],
  device: AIDeviceProfile,
  filter: ModelDiscoveryFilter = {}
): EvaluatedCatalogEntry[] {
  const q = (filter.query ?? '').trim().toLowerCase();

  return entries
    .map((entry) => {
      const compatibility = validateModelCompatibility({
        format: entry.format,
        architecture: entry.architecture,
        fileSizeBytes: entry.fileSizeBytes,
        category: entry.category,
        contextLength: Math.min(entry.contextLength, 4096),
        quantization: entry.quantization,
        license: entry.license,
        headerValid: true,
        device,
      });
      const recommendedForDevice =
        entry.recommendedProfile === device.recommendedProfile ||
        (device.recommendedProfile === 'performance' && entry.category === 'embedding') ||
        (device.recommendedProfile === 'balanced' && entry.category === 'embedding') ||
        (compatibility.state === 'compatible' && entry.recommendedProfile === 'low-resource' && entry.category === 'embedding');
      return { entry, compatibility, recommendedForDevice };
    })
    .filter(({ entry, compatibility }) => {
      if (filter.category && filter.category !== 'all' && entry.category !== filter.category) return false;
      if (filter.publisher && filter.publisher !== 'all' && entry.publisher !== filter.publisher) return false;
      if (filter.architecture && filter.architecture !== 'all' && entry.architecture !== filter.architecture) {
        return false;
      }
      if (filter.quantization && filter.quantization !== 'all' && entry.quantization !== filter.quantization) {
        return false;
      }
      if (filter.maxSizeMb && entry.fileSizeBytes > filter.maxSizeMb * 1024 * 1024) return false;
      if (filter.includeGated === false && entry.gated) return false;
      if (
        filter.compatibleOnly &&
        compatibility.state !== 'compatible' &&
        compatibility.state !== 'compatible-with-limitations'
      ) {
        return false;
      }
      if (q) {
        const hay = [
          entry.name,
          entry.publisher,
          entry.architecture,
          entry.quantization,
          entry.license,
          entry.description,
          ...entry.supportedTasks,
          ...entry.supportedLanguages,
        ]
          .join(' ')
          .toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    })
    .sort((a, b) => Number(b.recommendedForDevice) - Number(a.recommendedForDevice) || a.entry.fileSizeBytes - b.entry.fileSizeBytes);
}
