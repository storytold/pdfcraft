# PdfCraft Android — API & Interface Specifications (PC-002)

These contracts define the production boundaries between modules. No product features are implemented yet; interfaces are designed to keep `core:model` pure Kotlin, isolate UniFFI inside `core:bridge`, preserve all existing Rust capabilities, and standardize error handling and cancellation.

---

## 1. Unified Error Taxonomy (`core:model`)

```kotlin
sealed interface PdfCraftError {
    val messageKey: String
    val causeDetail: String?

    data class PasswordRequired(override val messageKey: String = "err_password_required", override val causeDetail: String? = null) : PdfCraftError
    data class InvalidPassword(override val messageKey: String = "err_invalid_password", override val causeDetail: String? = null) : PdfCraftError
    data class UnsupportedFormat(val mimeOrExt: String, override val messageKey: String = "err_unsupported_format", override val causeDetail: String? = null) : PdfCraftError
    data class CorruptedInput(override val messageKey: String = "err_corrupted_input", override val causeDetail: String? = null) : PdfCraftError
    data class ResourceLimitExceeded(val limitName: String, override val messageKey: String = "err_limit_exceeded", override val causeDetail: String? = null) : PdfCraftError
    data class PermissionDenied(val permission: String, override val messageKey: String = "err_permission_denied", override val causeDetail: String? = null) : PdfCraftError
    data class InsufficientStorage(val requiredBytes: Long, val availableBytes: Long, override val messageKey: String = "err_storage_full", override val causeDetail: String? = null) : PdfCraftError
    data class MissingModel(val category: String, override val messageKey: String = "err_model_missing", override val causeDetail: String? = null) : PdfCraftError
    data class Cancelled(override val messageKey: String = "err_cancelled", override val causeDetail: String? = null) : PdfCraftError
    data class SyncConflict(val relativePath: String, override val messageKey: String = "err_sync_conflict", override val causeDetail: String? = null) : PdfCraftError
    data class NativePanic(override val messageKey: String = "err_native_recovered", override val causeDetail: String? = null) : PdfCraftError
    data class IoFailure(override val messageKey: String = "err_io_failure", override val causeDetail: String? = null) : PdfCraftError
}

sealed interface AppResult<out T> {
    data class Ok<T>(val value: T) : AppResult<T>
    data class Err(val error: PdfCraftError) : AppResult<Nothing>
}
```

---

## 2. Core Identity, Capabilities & Cancellation (`core:model`, `core:common`)

```kotlin
@JvmInline value class DocumentKey(val contentSha256: String)
@JvmInline value class SessionHandle(val id: Long)
@JvmInline value class JobId(val value: Long)

enum class DocumentFormat { PDF, DOCX, XLSX, PPTX, RTF, HTML, MARKDOWN, CSV, IMAGE, TEXT }

enum class DocumentCapability {
    VIEW_PAGINATED, VIEW_REFLOW, SEARCH_TEXT, EDIT_CONTENT, ANNOTATE,
    FORMS, SIGN_DIGITAL, ORGANIZE_PAGES, EXPORT_OFFICE, EXPORT_PDF,
    EXPORT_IMAGES, OCR, READ_ALOUD, COMPARE, REDACT,
}

interface JobToken {
    val id: JobId
    val isCancelled: Boolean
    fun cancel()
}

data class JobProgress(val fraction: Float, val currentUnit: Int, val totalUnits: Int, val stageLabel: String)
```

---

## 3. Rust UniFFI Bridge Contract (`apps/pdfcraft-android/src/` — Target Additions)

Every exported function wraps execution in `std::panic::catch_unwind(AssertUnwindSafe(...))` returning `MobileError::InternalPanic { detail }` rather than unwinding across FFI.

```rust
#[derive(uniffi::Enum)]
pub enum MobileError {
    PasswordRequired,
    InvalidPassword,
    UnsupportedFormat { format: String },
    InvalidArgs { message: String },
    ResourceLimit { limit: String },
    Cancelled,
    Io { message: String },
    InternalPanic { message: String },
}

#[derive(uniffi::Record)]
pub struct ConversionResult {
    pub output_path: String,
    pub bytes_written: u64,
    pub truncated_pages: Vec<u32>,
    pub warnings: Vec<String>,
}

#[uniffi::export]
impl MobileSession {
    // Existing core APIs retained: open, close, render_page, outline, links,
    // comments, attachments, widgets, word_at, find_in_page, execute, release_memory

    // Target additions:
    pub fn cancel_job(&self, job_id: u64);
    pub fn execute_cancellable(&self, job_id: u64, name: String, args_json: String) -> Result<String, MobileError>;
    pub fn export_document(&self, job_id: u64, doc: u64, format: String, output_path: String) -> Result<ConversionResult, MobileError>;
    pub fn office_inspect(&self, path: String) -> Result<OfficeSummary, MobileError>;
    pub fn office_convert_to_pdf(&self, job_id: u64, input_path: String, output_path: String) -> Result<ConversionResult, MobileError>;
    pub fn ocr_recognize_cancellable(&self, job_id: u64, doc: u64, pages: Vec<u32>) -> Result<OcrSummary, MobileError>;
}
```

*Ownership rule:* Only `core:bridge` imports generated `io.github.dikshant363.pdfcraft.core.*` types and maps `MobileError` → `PdfCraftError`.

---

## 4. Document Adapter & Office Contracts (`document:api`)

```kotlin
interface DocumentAdapter {
    val supportedFormats: Set<DocumentFormat>
    suspend fun open(source: DocumentSource, password: String? = null): AppResult<DocumentSession>
}

interface DocumentSession : AutoCloseable {
    val key: DocumentKey
    val handle: SessionHandle
    val format: DocumentFormat
    val capabilities: Set<DocumentCapability>
    val displayName: String
    val pageCount: Int
    val isDirty: Boolean
    val isReadOnly: Boolean

    suspend fun save(target: DocumentTarget? = null): AppResult<SaveOutcome>
    suspend fun releaseMemory()
}

interface OfficeDocumentSession : DocumentSession {
    suspend fun readBlocks(sectionIndex: Int): AppResult<List<OfficeBlock>>
    suspend fun applyEdit(edit: OfficeEdit): AppResult<Unit>
    suspend fun exportToPdf(outputPath: String, job: JobToken): AppResult<ConversionOutcome>
}

interface ConversionRegistry {
    fun targetsFor(source: DocumentFormat): List<ConversionTarget>
    fun supportedInputsForPdfCreation(): List<DocumentFormat>
    fun canConvert(from: DocumentFormat, to: DocumentFormat): Boolean
}

interface ConversionPipeline {
    fun convert(request: ConversionRequest, job: JobToken): Flow<ConversionEvent>
}
```

---

## 5. OCR, Offline AI & Model Lifecycle Contracts (`ai:api`)

```kotlin
sealed interface OcrAvailability {
    data object Ready : OcrAvailability
    data class MissingModels(val expectedFiles: List<String>) : OcrAvailability
    data class Unsupported(val reason: String) : OcrAvailability
}

interface OcrEngine {
    suspend fun status(): OcrAvailability
    fun recognize(session: DocumentSession, pages: List<Int>, job: JobToken): Flow<OcrEvent>
}

enum class ModelCategory { OCR_DETECT, OCR_RECOGNIZE, EMBEDDING, LLM_GGUF, STT_WHISPER }

data class ModelRecord(
    val id: String,
    val displayName: String,
    val category: ModelCategory,
    val sha256: String,
    val sizeBytes: Long,
    val licenseId: String,
    val minRamBytes: Long,
    val localPath: String,
    val verifiedAtEpochMs: Long,
)

interface ModelRepository {
    val models: StateFlow<List<ModelRecord>>
    suspend fun importFromUri(uri: String, category: ModelCategory, declaredLicense: String): AppResult<ModelRecord>
    suspend fun verifyIntegrity(modelId: String): AppResult<Boolean>
    suspend fun delete(modelId: String): AppResult<Unit>
}

interface AiRuntime {
    suspend fun deviceCapabilities(): DeviceAiCapabilities
    suspend fun loadModel(modelId: String): AppResult<Unit>
    suspend fun unload(): AppResult<Unit>
    fun generate(request: AiPromptRequest, job: JobToken): Flow<AiStreamEvent>
}

interface EmbeddingIndex {
    suspend fun indexDocument(key: DocumentKey, chunks: List<TextChunk>, job: JobToken): AppResult<Unit>
    suspend fun search(key: DocumentKey, query: String, topK: Int = 5): AppResult<List<CitedChunk>>
    suspend fun deleteIndex(key: DocumentKey)
}
```

*`:ai` Process IPC contract:* Bound via AIDL `IAiInferenceService` passing large prompts/context via `ParcelFileDescriptor` (pipes/temp FDs) to avoid Binder's 1 MB payload cap.

---

## 6. Storage, Security & Sync Contracts (`core:security`, `core:database`, `sync:api`)

```kotlin
interface LinkRouter {
    sealed interface Decision {
        data class OpenDirectly(val uri: String) : Decision
        data class ConfirmWithUser(val uri: String) : Decision
        data class Blocked(val scheme: String) : Decision
    }
    fun classify(rawUri: String): Decision
}

interface TempFileVault {
    fun createTemp(prefix: String, extension: String, sensitive: Boolean): File
    fun release(file: File)
    suspend fun sweepOrphans()
}

interface PathGuard {
    fun requireInside(root: File, candidate: File): AppResult<File>
}

interface SyncProvider {
    val providerId: String
    val requiresNetwork: Boolean
    suspend fun listRemote(): AppResult<List<RemoteEntry>>
    suspend fun pull(entry: RemoteEntry, destPart: File, job: JobToken): AppResult<RemoteMeta>
    suspend fun push(relativePath: String, localFile: File, expectedEtag: String?, job: JobToken): AppResult<RemoteMeta>
}

enum class ConflictResolution { KEEP_BOTH_CONFLICT_COPY, PREFER_LOCAL, PREFER_REMOTE }

interface SyncCoordinator {
    val status: StateFlow<SyncStatus>
    suspend fun enqueueSync(manual: Boolean = false)
    suspend fun resolveConflict(conflictId: String, resolution: ConflictResolution): AppResult<Unit>
}
```
