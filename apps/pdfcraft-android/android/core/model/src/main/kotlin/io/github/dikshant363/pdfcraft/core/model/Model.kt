package io.github.dikshant363.pdfcraft.core.model

/**
 * Pure Kotlin domain foundation for PdfCraft Android (PC-004).
 * Zero Android framework dependencies for fast JVM unit testing.
 * Mirrors `src/document/types.ts` and `docs/architecture/API_INTERFACES.md`.
 */

@JvmInline
value class DocumentKey(val contentSha256: String) {
    init {
        require(contentSha256.length == 64 && contentSha256.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) {
            "DocumentKey must be a 64-character hex SHA-256 digest."
        }
    }

    fun normalized(): DocumentKey = DocumentKey(contentSha256.lowercase())
}

@JvmInline
value class SessionHandle(val id: Long)

@JvmInline
value class JobId(val value: Long)

enum class ThemeMode {
    SYSTEM,
    LIGHT,
    DARK,
}

enum class WindowBucket {
    COMPACT,
    MEDIUM,
    EXPANDED,
}

enum class DocumentFormat(
    val extension: String,
    val mimeType: String,
) {
    PDF("pdf", "application/pdf"),
    DOCX("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    XLSX("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    PPTX("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    TXT("txt", "text/plain"),
    CSV("csv", "text/csv"),
    MARKDOWN("md", "text/markdown"),
    HTML("html", "text/html"),
    JPG("jpg", "image/jpeg"),
    PNG("png", "image/png"),
    WEBP("webp", "image/webp"),
    ;

    companion object {
        fun fromMimeOrExtension(mimeType: String?, fileName: String?): DocumentFormat? {
            val cleanMime = mimeType?.substringBefore(';')?.trim()?.lowercase()
            if (!cleanMime.isNullOrEmpty()) {
                entries.firstOrNull { it.mimeType == cleanMime }?.let { return it }
                when (cleanMime) {
                    "image/jpg" -> return JPG
                    "application/csv" -> return CSV
                    "text/x-markdown" -> return MARKDOWN
                    "application/xhtml+xml" -> return HTML
                }
            }
            val ext = fileName?.substringAfterLast('.', missingDelimiterValue = "")?.lowercase()
            return when (ext) {
                "pdf" -> PDF
                "docx" -> DOCX
                "xlsx" -> XLSX
                "pptx" -> PPTX
                "txt", "log" -> TXT
                "csv" -> CSV
                "md", "markdown" -> MARKDOWN
                "html", "htm" -> HTML
                "jpg", "jpeg" -> JPG
                "png" -> PNG
                "webp" -> WEBP
                else -> null
            }
        }
    }
}

enum class SupportLevel {
    NONE,
    LIMITED,
    PARTIAL,
    FULL,
}

enum class DocumentCapability {
    VIEW_PAGINATED,
    VIEW_REFLOW,
    SEARCH_TEXT,
    EDIT_CONTENT,
    ANNOTATE,
    FORMS,
    SIGN_DIGITAL,
    ORGANIZE_PAGES,
    EXPORT_OFFICE,
    EXPORT_PDF,
    EXPORT_IMAGES,
    OCR,
    READ_ALOUD,
    COMPARE,
    REDACT,
}

data class DocumentCapabilities(
    val format: DocumentFormat,
    val preview: SupportLevel,
    val nativeEditing: SupportLevel,
    val pdfConversion: SupportLevel,
    val originalFormatExport: SupportLevel,
    val search: SupportLevel,
    val annotations: SupportLevel,
    val encryption: SupportLevel,
    val supportedExportFormats: Set<DocumentFormat>,
    val capabilityFlags: Set<DocumentCapability>,
    val limitations: List<String>,
)

object CapabilityCatalog {
    fun forFormat(format: DocumentFormat): DocumentCapabilities = when (format) {
        DocumentFormat.PDF -> DocumentCapabilities(
            format = format,
            preview = SupportLevel.FULL,
            nativeEditing = SupportLevel.PARTIAL,
            pdfConversion = SupportLevel.NONE,
            originalFormatExport = SupportLevel.FULL,
            search = SupportLevel.FULL,
            annotations = SupportLevel.FULL,
            encryption = SupportLevel.PARTIAL,
            supportedExportFormats = setOf(DocumentFormat.PDF, DocumentFormat.DOCX, DocumentFormat.PPTX, DocumentFormat.HTML, DocumentFormat.MARKDOWN),
            capabilityFlags = setOf(
                DocumentCapability.VIEW_PAGINATED,
                DocumentCapability.VIEW_REFLOW,
                DocumentCapability.SEARCH_TEXT,
                DocumentCapability.EDIT_CONTENT,
                DocumentCapability.ANNOTATE,
                DocumentCapability.FORMS,
                DocumentCapability.SIGN_DIGITAL,
                DocumentCapability.ORGANIZE_PAGES,
                DocumentCapability.EXPORT_OFFICE,
                DocumentCapability.EXPORT_IMAGES,
                DocumentCapability.OCR,
                DocumentCapability.READ_ALOUD,
                DocumentCapability.COMPARE,
                DocumentCapability.REDACT,
            ),
            limitations = listOf(
                "PDF -> XLSX awaits crates/export/src/as_xlsx.rs (PC-013).",
                "Password-protected PDFs require credentials before preview or export.",
            ),
        )
        DocumentFormat.DOCX, DocumentFormat.XLSX, DocumentFormat.PPTX -> DocumentCapabilities(
            format = format,
            preview = SupportLevel.LIMITED,
            nativeEditing = SupportLevel.NONE,
            pdfConversion = SupportLevel.NONE,
            originalFormatExport = SupportLevel.FULL,
            search = SupportLevel.NONE,
            annotations = SupportLevel.NONE,
            encryption = SupportLevel.LIMITED,
            supportedExportFormats = setOf(format),
            capabilityFlags = emptySet(),
            limitations = listOf(
                "Container inspection and original-format export only until crates/office (PC-014).",
                "VBA macros are never executed.",
            ),
        )
        DocumentFormat.TXT -> DocumentCapabilities(
            format = format,
            preview = SupportLevel.FULL,
            nativeEditing = SupportLevel.FULL,
            pdfConversion = SupportLevel.FULL,
            originalFormatExport = SupportLevel.FULL,
            search = SupportLevel.FULL,
            annotations = SupportLevel.NONE,
            encryption = SupportLevel.NONE,
            supportedExportFormats = setOf(DocumentFormat.TXT, DocumentFormat.PDF),
            capabilityFlags = setOf(DocumentCapability.VIEW_REFLOW, DocumentCapability.SEARCH_TEXT, DocumentCapability.EDIT_CONTENT, DocumentCapability.EXPORT_PDF, DocumentCapability.READ_ALOUD),
            limitations = listOf("Plain UTF-8 text; no embedded annotations or encryption."),
        )
        DocumentFormat.CSV -> DocumentCapabilities(
            format = format,
            preview = SupportLevel.FULL,
            nativeEditing = SupportLevel.FULL,
            pdfConversion = SupportLevel.PARTIAL,
            originalFormatExport = SupportLevel.FULL,
            search = SupportLevel.FULL,
            annotations = SupportLevel.NONE,
            encryption = SupportLevel.NONE,
            supportedExportFormats = setOf(DocumentFormat.CSV, DocumentFormat.TXT, DocumentFormat.PDF),
            capabilityFlags = setOf(DocumentCapability.VIEW_REFLOW, DocumentCapability.SEARCH_TEXT, DocumentCapability.EDIT_CONTENT, DocumentCapability.EXPORT_PDF),
            limitations = listOf("No formula evaluation until crates/office (PC-014)."),
        )
        DocumentFormat.MARKDOWN -> DocumentCapabilities(
            format = format,
            preview = SupportLevel.FULL,
            nativeEditing = SupportLevel.FULL,
            pdfConversion = SupportLevel.PARTIAL,
            originalFormatExport = SupportLevel.FULL,
            search = SupportLevel.FULL,
            annotations = SupportLevel.NONE,
            encryption = SupportLevel.NONE,
            supportedExportFormats = setOf(DocumentFormat.MARKDOWN, DocumentFormat.TXT, DocumentFormat.HTML, DocumentFormat.PDF),
            capabilityFlags = setOf(DocumentCapability.VIEW_REFLOW, DocumentCapability.SEARCH_TEXT, DocumentCapability.EDIT_CONTENT, DocumentCapability.EXPORT_PDF),
            limitations = listOf("Complex math/diagram extensions are flattened during PDF export."),
        )
        DocumentFormat.HTML -> DocumentCapabilities(
            format = format,
            preview = SupportLevel.PARTIAL,
            nativeEditing = SupportLevel.FULL,
            pdfConversion = SupportLevel.PARTIAL,
            originalFormatExport = SupportLevel.FULL,
            search = SupportLevel.FULL,
            annotations = SupportLevel.NONE,
            encryption = SupportLevel.NONE,
            supportedExportFormats = setOf(DocumentFormat.HTML, DocumentFormat.TXT, DocumentFormat.PDF),
            capabilityFlags = setOf(DocumentCapability.VIEW_REFLOW, DocumentCapability.SEARCH_TEXT, DocumentCapability.EDIT_CONTENT, DocumentCapability.EXPORT_PDF),
            limitations = listOf("Scripts never execute; external CSS/images are blocked offline."),
        )
        DocumentFormat.JPG, DocumentFormat.PNG -> DocumentCapabilities(
            format = format,
            preview = SupportLevel.FULL,
            nativeEditing = SupportLevel.NONE,
            pdfConversion = SupportLevel.FULL,
            originalFormatExport = SupportLevel.FULL,
            search = SupportLevel.NONE,
            annotations = SupportLevel.NONE,
            encryption = SupportLevel.NONE,
            supportedExportFormats = setOf(format, DocumentFormat.PDF),
            capabilityFlags = setOf(DocumentCapability.VIEW_PAGINATED, DocumentCapability.EXPORT_PDF),
            limitations = listOf("Convert to PDF and run OCR to search text inside images."),
        )
        DocumentFormat.WEBP -> DocumentCapabilities(
            format = format,
            preview = SupportLevel.FULL,
            nativeEditing = SupportLevel.NONE,
            pdfConversion = SupportLevel.PARTIAL,
            originalFormatExport = SupportLevel.FULL,
            search = SupportLevel.NONE,
            annotations = SupportLevel.NONE,
            encryption = SupportLevel.NONE,
            supportedExportFormats = setOf(DocumentFormat.WEBP, DocumentFormat.PDF),
            capabilityFlags = setOf(DocumentCapability.VIEW_PAGINATED, DocumentCapability.EXPORT_PDF),
            limitations = listOf("Requires host raster decoding before PDF embedding."),
        )
    }

    fun canConvert(from: DocumentFormat, to: DocumentFormat): Boolean =
        to in forFormat(from).supportedExportFormats
}

enum class SaveConflictPolicy {
    KEEP_BOTH_CONFLICT_COPY,
    OVERWRITE,
    ABORT_AND_REPORT,
}

sealed interface PdfCraftError {
    val messageKey: String
    val causeDetail: String?
    val recoverable: Boolean

    data class PasswordRequired(
        override val messageKey: String = "err_password_required",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class InvalidPassword(
        override val messageKey: String = "err_invalid_password",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class UnsupportedFormat(
        val mimeOrExt: String,
        override val messageKey: String = "err_unsupported_format",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class CorruptedInput(
        override val messageKey: String = "err_corrupted_input",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = false,
    ) : PdfCraftError

    data class ResourceLimitExceeded(
        val limitName: String,
        override val messageKey: String = "err_limit_exceeded",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class PermissionDenied(
        val permission: String,
        override val messageKey: String = "err_permission_denied",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class InsufficientStorage(
        val requiredBytes: Long,
        val availableBytes: Long,
        override val messageKey: String = "err_storage_full",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class MissingModel(
        val category: String,
        override val messageKey: String = "err_model_missing",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class Cancelled(
        override val messageKey: String = "err_cancelled",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class SaveConflict(
        val relativePath: String,
        override val messageKey: String = "err_save_conflict",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class NativePanic(
        override val messageKey: String = "err_native_recovered",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = false,
    ) : PdfCraftError

    data class IoFailure(
        override val messageKey: String = "err_io_failure",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError

    data class NotificationPermissionRequired(
        override val messageKey: String = "err_notification_permission",
        override val causeDetail: String? = null,
        override val recoverable: Boolean = true,
    ) : PdfCraftError
}

sealed interface AppResult<out T> {
    data class Ok<T>(val value: T) : AppResult<T>
    data class Err(val error: PdfCraftError) : AppResult<Nothing>

    val isOk: Boolean get() = this is Ok

    fun getOrNull(): T? = when (this) {
        is Ok -> value
        is Err -> null
    }

    fun errorOrNull(): PdfCraftError? = when (this) {
        is Ok -> null
        is Err -> error
    }

    inline fun <R> map(transform: (T) -> R): AppResult<R> = when (this) {
        is Ok -> Ok(transform(value))
        is Err -> this
    }

    inline fun <R> fold(
        onOk: (T) -> R,
        onErr: (PdfCraftError) -> R,
    ): R = when (this) {
        is Ok -> onOk(value)
        is Err -> onErr(error)
    }
}
