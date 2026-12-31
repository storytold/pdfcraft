package io.github.dikshant363.pdfcraft.core.database

import android.content.Context
import androidx.room.Dao
import androidx.room.Database
import androidx.room.Entity
import androidx.room.Index
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.PrimaryKey
import androidx.room.Query
import androidx.room.Room
import androidx.room.RoomDatabase
import io.github.dikshant363.pdfcraft.core.model.ThemeMode
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Room SQLite (WAL) database for PdfCraft Android structured metadata (PC-004 / ADR-011).
 * Keyed by canonical SHA-256 `contentSha256` (`DocumentKey`), enabling reliable bookmarks,
 * reading positions, future offline AI indexing, and conflict-safe sync state.
 */

@Entity(
    tableName = "documents",
    indices = [
        Index(value = ["lastOpenedAtMs"]),
        Index(value = ["safUri"]),
    ],
)
data class DocumentEntity(
    @PrimaryKey val contentSha256: String,
    val displayName: String,
    val format: String,
    val safUri: String?,
    val byteLength: Long,
    val pageCount: Int,
    val lastOpenedAtMs: Long,
    val pinned: Boolean = false,
)

@Entity(
    tableName = "bookmarks",
    primaryKeys = ["contentSha256", "pageIndex"],
)
data class BookmarkEntity(
    val contentSha256: String,
    val pageIndex: Int,
    val label: String,
    val createdAtMs: Long,
)

@Entity(tableName = "reading_positions")
data class ReadingPositionEntity(
    @PrimaryKey val contentSha256: String,
    val pageIndex: Int,
    val scrollOffsetFraction: Float,
    val zoomScale: Float,
    val updatedAtMs: Long,
)

@Entity(
    tableName = "sync_state",
    indices = [Index(value = ["providerId", "status"])],
)
data class SyncStateEntity(
    @PrimaryKey val relativePath: String,
    val providerId: String,
    val contentSha256: String,
    val remoteEtag: String?,
    val lastSyncedAtMs: Long,
    val status: String, // "SYNCED" | "PENDING_PUSH" | "CONFLICT"
)

@Entity(tableName = "ai_models")
data class AiModelEntity(
    @PrimaryKey val modelId: String,
    val displayName: String,
    val category: String, // "OCR_DETECT" | "OCR_RECOGNIZE" | "EMBEDDING" | "LLM_GGUF" | "STT_WHISPER"
    val sha256: String,
    val sizeBytes: Long,
    val licenseId: String,
    val localPath: String,
    val verifiedAtMs: Long,
)

@Dao
interface DocumentDao {
    @Query("SELECT * FROM documents ORDER BY pinned DESC, lastOpenedAtMs DESC LIMIT :limit")
    fun observeRecent(limit: Int = 50): Flow<List<DocumentEntity>>

    @Query("SELECT * FROM documents WHERE contentSha256 = :sha256 LIMIT 1")
    suspend fun findByKey(sha256: String): DocumentEntity?

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsert(entity: DocumentEntity)

    @Query("DELETE FROM documents WHERE contentSha256 = :sha256")
    suspend fun deleteByKey(sha256: String)
}

@Dao
interface BookmarkDao {
    @Query("SELECT * FROM bookmarks WHERE contentSha256 = :sha256 ORDER BY pageIndex ASC")
    fun observeForDocument(sha256: String): Flow<List<BookmarkEntity>>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsert(entity: BookmarkEntity)

    @Query("DELETE FROM bookmarks WHERE contentSha256 = :sha256 AND pageIndex = :pageIndex")
    suspend fun delete(sha256: String, pageIndex: Int)
}

@Dao
interface ReadingPositionDao {
    @Query("SELECT * FROM reading_positions WHERE contentSha256 = :sha256 LIMIT 1")
    suspend fun get(sha256: String): ReadingPositionEntity?

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsert(entity: ReadingPositionEntity)
}

@Dao
interface SyncStateDao {
    @Query("SELECT * FROM sync_state ORDER BY relativePath ASC")
    fun observeAll(): Flow<List<SyncStateEntity>>

    @Query("SELECT * FROM sync_state WHERE status = 'CONFLICT'")
    fun observeConflicts(): Flow<List<SyncStateEntity>>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsert(entity: SyncStateEntity)
}

@Dao
interface AiModelDao {
    @Query("SELECT * FROM ai_models ORDER BY category ASC, displayName ASC")
    fun observeAll(): Flow<List<AiModelEntity>>

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    suspend fun upsert(entity: AiModelEntity)

    @Query("DELETE FROM ai_models WHERE modelId = :modelId")
    suspend fun deleteById(modelId: String)
}

@Database(
    entities = [
        DocumentEntity::class,
        BookmarkEntity::class,
        ReadingPositionEntity::class,
        SyncStateEntity::class,
        AiModelEntity::class,
    ],
    version = 1,
    exportSchema = true,
)
abstract class PdfCraftDatabase : RoomDatabase() {
    abstract fun documentDao(): DocumentDao
    abstract fun bookmarkDao(): BookmarkDao
    abstract fun readingPositionDao(): ReadingPositionDao
    abstract fun syncStateDao(): SyncStateDao
    abstract fun aiModelDao(): AiModelDao

    companion object {
        const val DB_NAME = "pdfcraft.db"

        fun create(context: Context): PdfCraftDatabase =
            Room.databaseBuilder(context.applicationContext, PdfCraftDatabase::class.java, DB_NAME)
                .setJournalMode(JournalMode.WRITE_AHEAD_LOGGING)
                .build()
    }
}

/**
 * Lightweight user-preferences contract (theme, dynamic color, last tab) backed by
 * SharedPreferences or DataStore without pulling heavyweight runtime dependencies.
 */
data class UserPreferences(
    val themeMode: ThemeMode = ThemeMode.SYSTEM,
    val useDynamicColor: Boolean = false,
    val lastNavTabId: String = "home",
    val legacyImportCompleted: Boolean = false,
)

interface PreferencesRepository {
    val preferences: StateFlow<UserPreferences>
    suspend fun setThemeMode(mode: ThemeMode)
    suspend fun setUseDynamicColor(enabled: Boolean)
    suspend fun setLastNavTab(tabId: String)
    suspend fun markLegacyImportCompleted()
}

class InMemoryPreferencesRepository(
    initial: UserPreferences = UserPreferences(),
) : PreferencesRepository {
    private val state = MutableStateFlow(initial)
    override val preferences: StateFlow<UserPreferences> = state.asStateFlow()

    override suspend fun setThemeMode(mode: ThemeMode) {
        state.value = state.value.copy(themeMode = mode)
    }

    override suspend fun setUseDynamicColor(enabled: Boolean) {
        state.value = state.value.copy(useDynamicColor = enabled)
    }

    override suspend fun setLastNavTab(tabId: String) {
        state.value = state.value.copy(lastNavTabId = tabId)
    }

    override suspend fun markLegacyImportCompleted() {
        state.value = state.value.copy(legacyImportCompleted = true)
    }
}
