package io.github.dikshant363.pdfcraft.ai.models

import java.net.URI

/**
 * PC-022: Android Offline AI Model Import & Hub Policy Mirror.
 *
 * Pure Kotlin policy module enforcing identical invariants to `src/ai/*.ts`:
 * - Strict offline-first default (`networkDiscoveryEnabled = false`).
 * - HTTPS-only allowlisted model download hosts (no SSRF / arbitrary redirects).
 * - Safe GGUF v2/v3 header & executable magic blocking (never executes arbitrary files).
 * - RAM suitability estimation including KV cache and runtime headroom.
 * - Content-addressed app-private storage keys (`models/<category>/<sha256>/model.gguf`).
 * - Partial/corrupted/unsupported models can NEVER be activated.
 *
 * Android integration blueprint (see `docs/ai/PC-022_MODEL_MANAGER_AND_HUB.md`):
 * - Downloads: OkHttp 4 (`Apache-2.0`) HTTP `Range: bytes=<offset>-` + WorkManager foreground job.
 * - Storage: `context.noBackupFilesDir/ai_models/` + `StatFs` headroom check (`2.2x` multiplier).
 * - Picker: `ActivityResultContracts.OpenDocument` (no broad storage permission required).
 */
object AiModelManagerPolicy {

    const val GGUF_MAGIC_LE: Int = 0x46554747 // "GGUF"
    const val MAX_TENSOR_COUNT: Long = 100_000L
    const val MAX_KV_COUNT: Long = 10_000L
    const val MAX_LLM_BYTES: Long = 12L * 1024L * 1024L * 1024L
    const val MAX_EMBED_BYTES: Long = 1024L * 1024L * 1024L
    const val IMPORT_HEADROOM_MULTIPLIER: Double = 2.2

    val ALLOWED_HOSTS: Set<String> = setOf(
        "huggingface.co",
        "cdn-lfs.huggingface.co",
        "github.com",
        "objects.githubusercontent.com",
    )

    val SUPPORTED_ARCHITECTURES: Set<String> = setOf(
        "llama", "qwen2", "qwen3", "gemma", "gemma2", "gemma3",
        "phi2", "phi3", "nomic-bert", "bert", "mistral", "smollm",
    )

    private val BLOCKED_EXTENSIONS: Set<String> = setOf(
        "pt", "pth", "pkl", "pickle", "so", "apk", "dex", "exe", "sh", "py", "safetensors", "bin",
    )

    enum class DownloadStatus {
        QUEUED, DOWNLOADING, PAUSED, VERIFYING, INSTALLED, FAILED, CANCELLED
    }

    enum class CompatibilityState {
        COMPATIBLE,
        COMPATIBLE_WITH_LIMITATIONS,
        NOT_RECOMMENDED,
        UNSUPPORTED_FORMAT,
        INVALID_OR_CORRUPTED,
        LICENSE_RESTRICTED,
        REQUIRES_DEPENDENCIES,
    }

    data class ValidationResult(val ok: Boolean, val error: String? = null)

    fun validateFileName(fileName: String): ValidationResult {
        if (fileName.isBlank()) return ValidationResult(false, "Filename is empty.")
        if (fileName.contains("..") || fileName.contains('/') || fileName.contains('\\') ||
            fileName.any { it.code < 0x20 || it.code == 0x7f }
        ) {
            return ValidationResult(false, "Path traversal or control characters blocked.")
        }
        val ext = fileName.substringAfterLast('.', "").lowercase()
        if (ext in BLOCKED_EXTENSIONS) {
            return ValidationResult(false, "Unsafe or unsupported extension .$ext rejected.")
        }
        if (ext != "gguf") {
            return ValidationResult(false, "Only standalone .gguf files are accepted.")
        }
        return ValidationResult(true)
    }

    fun validateMagicBytes(bytes: ByteArray): ValidationResult {
        if (bytes.size >= 4 && bytes[0] == 0x7f.toByte() && bytes[1] == 0x45.toByte() &&
            bytes[2] == 0x4c.toByte() && bytes[3] == 0x46.toByte()
        ) {
            return ValidationResult(false, "ELF executable rejected.")
        }
        if (bytes.size >= 2 && bytes[0] == 0x4d.toByte() && bytes[1] == 0x5a.toByte()) {
            return ValidationResult(false, "MZ executable rejected.")
        }
        if (bytes.size >= 4 && bytes[0] == 0x64.toByte() && bytes[1] == 0x65.toByte() &&
            bytes[2] == 0x78.toByte() && bytes[3] == 0x0a.toByte()
        ) {
            return ValidationResult(false, "DEX bytecode rejected.")
        }
        if (bytes.size >= 4 && bytes[0] == 0x50.toByte() && bytes[1] == 0x4b.toByte() &&
            bytes[2] == 0x03.toByte() && bytes[3] == 0x04.toByte()
        ) {
            return ValidationResult(false, "ZIP/PyTorch archive rejected.")
        }
        if (bytes.size >= 2 && bytes[0] == 0x80.toByte() && bytes[1].toInt() in 2..5) {
            return ValidationResult(false, "Python pickle payload rejected.")
        }
        if (bytes.size < 24) {
            return ValidationResult(false, "Truncated GGUF header (< 24 bytes).")
        }
        val magic = (bytes[0].toInt() and 0xff) or
            ((bytes[1].toInt() and 0xff) shl 8) or
            ((bytes[2].toInt() and 0xff) shl 16) or
            ((bytes[3].toInt() and 0xff) shl 24)
        if (magic != GGUF_MAGIC_LE) {
            return ValidationResult(false, "Invalid GGUF magic header.")
        }
        val version = (bytes[4].toInt() and 0xff) or
            ((bytes[5].toInt() and 0xff) shl 8) or
            ((bytes[6].toInt() and 0xff) shl 16) or
            ((bytes[7].toInt() and 0xff) shl 24)
        if (version != 2 && version != 3) {
            return ValidationResult(false, "Unsupported GGUF version $version.")
        }
        return ValidationResult(true)
    }

    fun validateDownloadUrl(rawUrl: String, networkDiscoveryEnabled: Boolean): ValidationResult {
        if (!networkDiscoveryEnabled) {
            return ValidationResult(false, "Network discovery is disabled (offline-first default).")
        }
        val uri = try {
            URI(rawUrl.trim())
        } catch (_: Exception) {
            return ValidationResult(false, "Malformed URL.")
        }
        if (!"https".equals(uri.scheme, ignoreCase = true)) {
            return ValidationResult(false, "Only HTTPS URLs are allowed.")
        }
        if (uri.userInfo != null) {
            return ValidationResult(false, "Embedded credentials in model URLs are blocked.")
        }
        if (uri.port != -1 && uri.port != 443) {
            return ValidationResult(false, "Only standard HTTPS port 443 is allowed.")
        }
        val rawHost = uri.host?.lowercase() ?: return ValidationResult(false, "Missing host.")
        val host = rawHost.trimEnd('.').removeSurrounding("[", "]")
        if (host.isEmpty() || host == "localhost" || host == "127.0.0.1" || host == "::1" || host == "::" ||
            host == "169.254.169.254" || host == "metadata.google.internal" || host == "metadata.goog" ||
            host.startsWith("10.") || host.startsWith("192.168.") || host.startsWith("169.254.")
        ) {
            return ValidationResult(false, "Local/private host blocked.")
        }
        if (rawHost.endsWith(".") || host !in ALLOWED_HOSTS) {
            return ValidationResult(false, "Host $rawHost is not on the verified allowlist.")
        }
        return ValidationResult(true)
    }

    fun estimateRuntimeRamMb(
        fileSizeBytes: Long,
        isLlm: Boolean,
        contextLength: Int = if (isLlm) 2048 else 512,
        blockCount: Int = 28,
        embeddingLength: Int = 2048,
    ): Int {
        val weightsMb = (fileSizeBytes.toDouble() / (1024.0 * 1024.0)).coerceAtLeast(1.0)
        val overheadMb = if (isLlm) 280.0 else 120.0
        val ctx = contextLength.coerceIn(512, 8192)
        val kvMb = if (isLlm) {
            val kvDims = (embeddingLength / 4).coerceAtLeast(256)
            (blockCount.toDouble() * kvDims * 4.0 * ctx) / (1024.0 * 1024.0)
        } else 0.0
        val scratchMb = if (isLlm) (weightsMb * 0.12).coerceAtLeast(96.0) else 64.0
        return kotlin.math.round(weightsMb + overheadMb + kvMb + scratchMb).toInt()
    }

    fun storageKeyFor(category: String, sha256Hex: String): String {
        require(Regex("^[a-f0-9]{64}$").matches(sha256Hex.lowercase())) { "Invalid SHA-256 hex" }
        return "models/${category.lowercase()}/${sha256Hex.lowercase()}/model.gguf"
    }

    fun canActivate(
        state: CompatibilityState,
        healthOk: Boolean,
        architecture: String,
    ): Boolean {
        if (!healthOk) return false
        if (architecture.lowercase() !in SUPPORTED_ARCHITECTURES) return false
        return state != CompatibilityState.UNSUPPORTED_FORMAT &&
            state != CompatibilityState.INVALID_OR_CORRUPTED &&
            state != CompatibilityState.REQUIRES_DEPENDENCIES
    }
}
