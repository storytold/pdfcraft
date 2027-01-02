package io.github.dikshant363.pdfcraft.feature.sync

import java.net.URI

/**
 * PC-024: Android User-Managed Document Synchronization Policy Mirror.
 *
 * Pure Kotlin stdlib (Android 12+ / API 31+ safe, zero API 33+ calls).
 * Mirrors `src/sync/syncSecurity.ts`, `syncProviders.ts`, and `syncEngine.ts`:
 * - Sync defaults strictly to disabled (`local-only`).
 * - Blocks AI model weights, OCR packs, Digital IDs, and keystores unconditionally.
 * - Enforces HTTPS-only remote URLs & SSRF/metadata IP rejection.
 * - Strict relative path confinement (blocks `..`, backslashes, control chars).
 * - Conservative 3-way conflict detection (never silently overwrites).
 * - Redacts Bearer/Basic/password secrets in logs.
 */
object SyncEnginePolicy {

    enum class PlanAction { NOOP, UPLOAD, DOWNLOAD, CONFLICT, SKIP_FORBIDDEN }

    private val FORBIDDEN_EXTENSIONS = setOf(
        ".gguf", ".ggml", ".onnx", ".rten", ".safetensors", ".bin", ".pt", ".pth", ".ckpt",
        ".traineddata", ".pcocr",
        ".p12", ".pfx", ".pem", ".key", ".jks", ".keystore", ".pcvault",
        ".tmp", ".part", ".crdownload", ".lock",
    )

    private val WINDOWS_RESERVED = Regex("^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\\.|$)", RegexOption.IGNORE_CASE)

    fun isForbiddenForSync(relativePath: String): Boolean {
        val base = relativePath.lowercase().substringAfterLast('/')
        if (base == ".sync-journal" || base.startsWith(".sync-journal") || base == "ids.json" || base == ".ds_store") {
            return true
        }
        val dot = base.lastIndexOf('.')
        return dot >= 0 && base.substring(dot) in FORBIDDEN_EXTENSIONS
    }

    fun sanitizeRelativePath(raw: String): String? {
        if (raw.isBlank() || raw.contains('\\') || raw.any { it.code < 0x20 || it.code == 0x7f }) return null
        val trimmed = raw.trim()
        if (trimmed.startsWith('/') || trimmed.endsWith('/')) return null
        val parts = trimmed.split('/')
        val clean = mutableListOf<String>()
        for (part in parts) {
            val s = part.trim()
            if (s.isEmpty() || s == "." || s == ".." || s.contains(':') || WINDOWS_RESERVED.containsMatchIn(s)) {
                return null
            }
            clean += s
        }
        return clean.joinToString("/").takeIf { it.isNotEmpty() && it.length <= 512 }
    }

    private fun parseIpv6MappedIpv4(bareHost: String): String? {
        if (!bareHost.startsWith("::ffff:")) return null
        val tail = bareHost.removePrefix("::ffff:")
        if (Regex("^\\d{1,3}(\\.\\d{1,3}){3}$").matches(tail)) return tail
        val hexMatch = Regex("^([0-9a-f]{1,4}):([0-9a-f]{1,4})$").matchEntire(tail) ?: return null
        val hi = hexMatch.groupValues[1].toIntOrNull(16) ?: return null
        val lo = hexMatch.groupValues[2].toIntOrNull(16) ?: return null
        return "${(hi ushr 8) and 0xff}.${hi and 0xff}.${(lo ushr 8) and 0xff}.${lo and 0xff}"
    }

    private fun isMetadataOrUnspecifiedHost(host: String): Boolean {
        val bare = host.removeSurrounding("[", "]")
        if (bare == "metadata.google.internal" || bare == "metadata.goog" || bare == "instance-data") return true
        if (bare == "::" || bare == "0:0:0:0:0:0:0:0" || bare.startsWith("169.254.") || bare.startsWith("0.")) return true
        val mapped = parseIpv6MappedIpv4(bare)
        if (mapped != null && (mapped.startsWith("169.254.") || mapped.startsWith("0."))) return true
        return false
    }

    private fun isLocalOrPrivateHost(host: String): Boolean {
        val bare = host.removeSurrounding("[", "]")
        val checkIp = parseIpv6MappedIpv4(bare) ?: bare
        if (bare == "::1" || bare.startsWith("fe80:") || bare.startsWith("fc") || bare.startsWith("fd")) {
            return true
        }
        return checkIp == "localhost" || checkIp.endsWith(".local") ||
            checkIp.startsWith("127.") || checkIp.startsWith("10.") || checkIp.startsWith("192.168.") ||
            Regex("^172\\.(1[6-9]|2[0-9]|3[0-1])\\.").containsMatchIn(checkIp)
    }

    fun validateRemoteEndpointUrl(rawUrl: String, allowSelfHostedLan: Boolean = false): Boolean {
        return try {
            val uri = URI(rawUrl.trim())
            if (uri.userInfo != null) return false
            val scheme = uri.scheme?.lowercase() ?: return false
            if (scheme != "https" && scheme != "http") return false
            val rawHost = uri.host?.lowercase()?.trimEnd('.') ?: return false
            if (rawHost.isEmpty() || isMetadataOrUnspecifiedHost(rawHost)) return false
            val isLocal = isLocalOrPrivateHost(rawHost)
            if (scheme == "http" && !(allowSelfHostedLan && isLocal)) return false
            if (isLocal && !allowSelfHostedLan) return false
            true
        } catch (_: Exception) {
            false
        }
    }

    fun containsUnsafeXml(xml: String): Boolean =
        Regex("<!\\s*(DOCTYPE|ENTITY)\\b", RegexOption.IGNORE_CASE).containsMatchIn(xml) ||
            Regex("\\b(SYSTEM|PUBLIC)\\s+[\"']", RegexOption.IGNORE_CASE).containsMatchIn(xml)

    fun planAction(localSha: String?, remoteSha: String?, baseSha: String?): PlanAction {
        if (localSha != null && remoteSha == null) return PlanAction.UPLOAD
        if (localSha == null && remoteSha != null) return PlanAction.DOWNLOAD
        if (localSha == null && remoteSha == null) return PlanAction.NOOP
        if (localSha == remoteSha) return PlanAction.NOOP
        if (baseSha != null) {
            val localChanged = localSha != baseSha
            val remoteChanged = remoteSha != baseSha
            return when {
                localChanged && !remoteChanged -> PlanAction.UPLOAD
                !localChanged && remoteChanged -> PlanAction.DOWNLOAD
                else -> PlanAction.CONFLICT
            }
        }
        return PlanAction.CONFLICT
    }

    fun redactSecrets(text: String): String = text
        .replace(Regex("Authorization\\s*:\\s*(Basic|Bearer)\\s+\\S+", RegexOption.IGNORE_CASE), "Authorization: $1 [REDACTED]")
        .replace(Regex("X-API-Key\\s*:\\s*\\S+", RegexOption.IGNORE_CASE), "X-API-Key: [REDACTED]")
        .replace(Regex("\\b(Bearer|Basic)\\s+[A-Za-z0-9._~+/=-]{6,}", RegexOption.IGNORE_CASE), "$1 [REDACTED]")
        .replace(Regex("(password|token|secret|access_token|refresh_token|api_?key)\\s*[:=]\\s*[^\\s&\"',;]+", RegexOption.IGNORE_CASE), "$1=[REDACTED]")
}
