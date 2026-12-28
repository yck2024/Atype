use crate::atype::attempts::{self, Call, LlmAttempt, LlmPatterns};
use anyhow::{anyhow, Result};
use chrono::{DateTime, Local, Utc};
use log::{debug, error, info, warn};
use rusqlite::{params, Connection, OptionalExtension};
use rusqlite_migration::{Migrations, M};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::fs;
use std::path::PathBuf;
use tauri::AppHandle;
use tauri_specta::Event;

/// Database migrations for transcription history.
/// Each migration is applied in order. The library tracks which migrations
/// have been applied using SQLite's user_version pragma.
///
/// Note: For users upgrading from tauri-plugin-sql, migrate_from_tauri_plugin_sql()
/// converts the old _sqlx_migrations table tracking to the user_version pragma,
/// ensuring migrations don't re-run on existing databases.
pub(crate) static MIGRATIONS: &[M] = &[
    M::up(
        "CREATE TABLE IF NOT EXISTS transcription_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            file_name TEXT NOT NULL,
            timestamp INTEGER NOT NULL,
            saved BOOLEAN NOT NULL DEFAULT 0,
            title TEXT NOT NULL,
            transcription_text TEXT NOT NULL
        );",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_processed_text TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_process_prompt TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_process_requested BOOLEAN NOT NULL DEFAULT 0;"),
    // Atype: the text that was pasted, and what the LLM step did (atype::attempts).
    M::up(
        "ALTER TABLE transcription_history ADD COLUMN pasted_text TEXT;
        ALTER TABLE transcription_history ADD COLUMN redone BOOLEAN NOT NULL DEFAULT 0;
        ALTER TABLE transcription_history ADD COLUMN llm_call_id INTEGER;
        CREATE TABLE llm_attempts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            entry_id INTEGER,
            call_id INTEGER NOT NULL,
            timestamp INTEGER NOT NULL,
            provider_id TEXT NOT NULL,
            model TEXT NOT NULL,
            role TEXT NOT NULL,
            position INTEGER NOT NULL,
            duration_ms INTEGER NOT NULL,
            limit_ms INTEGER NOT NULL,
            outcome TEXT NOT NULL,
            error_kind TEXT,
            http_status INTEGER,
            chars INTEGER NOT NULL,
            path TEXT NOT NULL,
            budget_ms INTEGER NOT NULL,
            main_provider_id TEXT NOT NULL,
            main_model TEXT NOT NULL,
            counted BOOLEAN NOT NULL DEFAULT 1,
            orphaned_at INTEGER
        );
        CREATE INDEX llm_attempts_entry ON llm_attempts (entry_id);
        CREATE TRIGGER llm_attempts_entry_deleted AFTER DELETE ON transcription_history
        BEGIN
            DELETE FROM llm_attempts WHERE entry_id = OLD.id AND counted = 0;
            UPDATE llm_attempts
            SET entry_id = NULL, orphaned_at = CAST(strftime('%s', 'now') AS INTEGER)
            WHERE entry_id = OLD.id;
        END;",
    ),
];

const ENTRY_COLUMNS: &str = "id, file_name, timestamp, saved, title, transcription_text, \
    post_processed_text, post_process_prompt, post_process_requested, pasted_text, redone, \
    llm_call_id";

/// Atype: what else is kept with an entry's text.
#[derive(Debug, Clone, Default)]
pub struct SavedOutput {
    /// The text that was pasted (for a re-transcription: the new result).
    pub pasted_text: Option<String>,
    /// The LLM call that produced it.
    pub llm_call_id: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct PaginatedHistory {
    pub entries: Vec<HistoryEntry>,
    pub has_more: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type, tauri_specta::Event)]
#[serde(tag = "action")]
pub enum HistoryUpdatePayload {
    #[serde(rename = "added")]
    Added { entry: HistoryEntry },
    #[serde(rename = "updated")]
    Updated { entry: HistoryEntry },
    #[serde(rename = "deleted")]
    Deleted { id: i64 },
    #[serde(rename = "toggled")]
    Toggled { id: i64 },
    /// Atype: the LLM attempts of an entry were saved. Not `updated`, which the
    /// second brain would archive again.
    #[serde(rename = "annotated")]
    Annotated { entry: Option<HistoryEntry> },
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct HistoryEntry {
    pub id: i64,
    pub file_name: String,
    pub timestamp: i64,
    pub saved: bool,
    pub title: String,
    pub transcription_text: String,
    pub post_processed_text: Option<String>,
    pub post_process_prompt: Option<String>,
    pub post_process_requested: bool,
    /// Atype: `None` for entries saved before it was kept.
    pub pasted_text: Option<String>,
    /// Atype: re-transcribed, so the text shown was not pasted.
    pub redone: bool,
    /// Atype: which of `llm_attempts` produced the text.
    pub llm_call_id: Option<i64>,
    pub llm_attempts: Vec<LlmAttempt>,
}

/// Bring the database up to date.
fn prepare_database(conn: &mut Connection) -> Result<()> {
    // Create migrations object and run to latest version
    let migrations = Migrations::new(MIGRATIONS.to_vec());

    // Validate migrations in debug builds
    #[cfg(debug_assertions)]
    migrations.validate().expect("Invalid migrations");

    // Get current version before migration
    let version_before: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    debug!("Database version before migration: {}", version_before);

    // Apply any pending migrations
    migrations.to_latest(conn)?;

    // Get version after migration
    let version_after: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

    if version_after > version_before {
        info!(
            "Database migrated from version {} to {}",
            version_before, version_after
        );
    } else {
        debug!("Database already at latest version {}", version_after);
    }

    // Atype: drop old numbers, and rewrite the file so that words deleted
    // before this start are gone from it.
    if let Err(e) = attempts::purge(conn, Utc::now().timestamp()) {
        warn!("Atype: could not purge old LLM numbers: {e}");
    }
    if let Err(e) = conn.execute_batch("VACUUM") {
        warn!("Atype: could not vacuum the history database: {e}");
    }

    Ok(())
}

/// Atype: deleted words must not linger in free space of the file.
fn open(db_path: &std::path::Path) -> Result<Connection> {
    let conn = Connection::open(db_path)?;
    conn.query_row("PRAGMA secure_delete = ON", [], |_| Ok(()))?;
    Ok(conn)
}

pub struct HistoryManager {
    app_handle: AppHandle,
    recordings_dir: PathBuf,
    db_path: PathBuf,
}

impl HistoryManager {
    pub fn new(app_handle: &AppHandle) -> Result<Self> {
        // Create recordings directory in app data dir
        let app_data_dir = crate::portable::app_data_dir(app_handle)?;
        let recordings_dir = app_data_dir.join("recordings");
        let db_path = app_data_dir.join("history.db");

        // Ensure recordings directory exists
        if !recordings_dir.exists() {
            fs::create_dir_all(&recordings_dir)?;
            debug!("Created recordings directory: {:?}", recordings_dir);
        }

        let manager = Self {
            app_handle: app_handle.clone(),
            recordings_dir,
            db_path,
        };

        // Initialize database and run migrations synchronously
        manager.init_database()?;

        Ok(manager)
    }

    fn init_database(&self) -> Result<()> {
        info!("Initializing database at {:?}", self.db_path);

        let mut conn = Connection::open(&self.db_path)?;

        // Handle migration from tauri-plugin-sql to rusqlite_migration
        // tauri-plugin-sql used _sqlx_migrations table, rusqlite_migration uses user_version pragma
        self.migrate_from_tauri_plugin_sql(&conn)?;

        prepare_database(&mut conn)
    }

    /// Migrate from tauri-plugin-sql's migration tracking to rusqlite_migration's.
    /// tauri-plugin-sql used a _sqlx_migrations table, while rusqlite_migration uses
    /// SQLite's user_version pragma. This function checks if the old system was in use
    /// and sets the user_version accordingly so migrations don't re-run.
    fn migrate_from_tauri_plugin_sql(&self, conn: &Connection) -> Result<()> {
        // Check if the old _sqlx_migrations table exists
        let has_sqlx_migrations: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(false);

        if !has_sqlx_migrations {
            return Ok(());
        }

        // Check current user_version
        let current_version: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if current_version > 0 {
            // Already migrated to rusqlite_migration system
            return Ok(());
        }

        // Get the highest version from the old migrations table
        let old_version: i32 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);

        if old_version > 0 {
            info!(
                "Migrating from tauri-plugin-sql (version {}) to rusqlite_migration",
                old_version
            );

            // Set user_version to match the old migration state
            conn.pragma_update(None, "user_version", old_version)?;

            // Optionally drop the old migrations table (keeping it doesn't hurt)
            // conn.execute("DROP TABLE IF EXISTS _sqlx_migrations", [])?;

            info!(
                "Migration tracking converted: user_version set to {}",
                old_version
            );
        }

        Ok(())
    }

    fn get_connection(&self) -> Result<Connection> {
        open(&self.db_path)
    }

    fn map_history_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
        Ok(HistoryEntry {
            id: row.get("id")?,
            file_name: row.get("file_name")?,
            timestamp: row.get("timestamp")?,
            saved: row.get("saved")?,
            title: row.get("title")?,
            transcription_text: row.get("transcription_text")?,
            post_processed_text: row.get("post_processed_text")?,
            post_process_prompt: row.get("post_process_prompt")?,
            post_process_requested: row.get("post_process_requested")?,
            pasted_text: row.get("pasted_text")?,
            redone: row.get("redone")?,
            llm_call_id: row.get("llm_call_id")?,
            llm_attempts: Vec::new(),
        })
    }

    /// Atype: one entry with its LLM attempts.
    fn load_entry(conn: &Connection, id: i64) -> Result<Option<HistoryEntry>> {
        let entry = conn
            .query_row(
                &format!("SELECT {ENTRY_COLUMNS} FROM transcription_history WHERE id = ?1"),
                params![id],
                Self::map_history_entry,
            )
            .optional()?;
        Ok(match entry {
            Some(mut entry) => {
                entry.llm_attempts = attempts::for_entry(conn, id)?;
                Some(entry)
            }
            None => None,
        })
    }

    pub fn recordings_dir(&self) -> &std::path::Path {
        &self.recordings_dir
    }

    /// Save a new history entry to the database.
    /// The WAV file should already have been written to the recordings directory.
    pub fn save_entry(
        &self,
        file_name: String,
        transcription_text: String,
        post_process_requested: bool,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
        output: SavedOutput,
    ) -> Result<HistoryEntry> {
        let timestamp = Utc::now().timestamp();
        let title = self.format_timestamp_title(timestamp);

        let conn = self.get_connection()?;
        conn.execute(
            "INSERT INTO transcription_history (
                file_name,
                timestamp,
                saved,
                title,
                transcription_text,
                post_processed_text,
                post_process_prompt,
                post_process_requested,
                pasted_text,
                llm_call_id
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                &file_name,
                timestamp,
                false,
                &title,
                &transcription_text,
                &post_processed_text,
                &post_process_prompt,
                post_process_requested,
                &output.pasted_text,
                output.llm_call_id,
            ],
        )?;

        let entry = HistoryEntry {
            id: conn.last_insert_rowid(),
            file_name,
            timestamp,
            saved: false,
            title,
            transcription_text,
            post_processed_text,
            post_process_prompt,
            post_process_requested,
            pasted_text: output.pasted_text,
            redone: false,
            llm_call_id: output.llm_call_id,
            llm_attempts: Vec::new(),
        };

        debug!("Saved history entry with id {}", entry.id);

        self.cleanup_old_entries()?;

        // Emit typed event for real-time frontend updates
        if let Err(e) = (HistoryUpdatePayload::Added {
            entry: entry.clone(),
        })
        .emit(&self.app_handle)
        {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(entry)
    }

    /// Update an existing history entry with new transcription results (used by retry).
    pub fn update_transcription(
        &self,
        id: i64,
        transcription_text: String,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
        output: SavedOutput,
    ) -> Result<HistoryEntry> {
        let conn = self.get_connection()?;
        let updated = conn.execute(
            "UPDATE transcription_history
             SET transcription_text = ?1,
                 post_processed_text = ?2,
                 post_process_prompt = ?3,
                 pasted_text = ?4,
                 llm_call_id = ?5,
                 redone = 1
             WHERE id = ?6",
            params![
                transcription_text,
                post_processed_text,
                post_process_prompt,
                output.pasted_text,
                output.llm_call_id,
                id
            ],
        )?;

        if updated == 0 {
            return Err(anyhow!("History entry {} not found", id));
        }

        let entry = Self::load_entry(&conn, id)?
            .ok_or_else(|| anyhow!("History entry {} not found", id))?;

        debug!("Updated transcription for history entry {}", id);

        if let Err(e) = (HistoryUpdatePayload::Updated {
            entry: entry.clone(),
        })
        .emit(&self.app_handle)
        {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(entry)
    }

    /// Atype: save what the LLM step did, for the entry when there is one.
    /// Failing here only costs the numbers.
    pub fn save_llm_call(&self, entry_id: Option<i64>, call: Call) {
        let save = || -> Result<Option<HistoryEntry>> {
            let mut conn = self.get_connection()?;
            attempts::insert(&mut conn, entry_id, &call)?;
            attempts::purge(&conn, Utc::now().timestamp())?;
            match entry_id {
                Some(id) => Self::load_entry(&conn, id),
                None => Ok(None),
            }
        };
        match save() {
            // Also without an entry: the patterns changed.
            Ok(entry) => {
                if let Err(e) = (HistoryUpdatePayload::Annotated { entry }).emit(&self.app_handle) {
                    error!("Failed to emit history-updated event: {}", e);
                }
            }
            Err(e) => warn!("Atype: could not save the LLM attempts: {e}"),
        }
    }

    /// Atype: the patterns of one main model over the last `days` days.
    pub fn llm_patterns(&self, provider_id: &str, model: &str, days: u32) -> Result<LlmPatterns> {
        let conn = self.get_connection()?;
        let now = Utc::now().timestamp();
        Ok(attempts::patterns(&conn, provider_id, model, days, now)?)
    }

    /// Atype: start the patterns over.
    pub fn clear_llm_patterns(&self) -> Result<()> {
        Ok(attempts::clear(&self.get_connection()?)?)
    }

    pub fn cleanup_old_entries(&self) -> Result<()> {
        // Atype: old numbers expire also while the AI step is off.
        let purged = self
            .get_connection()
            .and_then(|conn| Ok(attempts::purge(&conn, Utc::now().timestamp())?));
        if let Err(e) = purged {
            warn!("Atype: could not purge old LLM numbers: {e}");
        }

        let retention_period = crate::settings::get_recording_retention_period(&self.app_handle);

        match retention_period {
            crate::settings::RecordingRetentionPeriod::Never => {
                // Don't delete anything
                Ok(())
            }
            crate::settings::RecordingRetentionPeriod::PreserveLimit => {
                // Use the old count-based logic with history_limit
                let limit = crate::settings::get_history_limit(&self.app_handle);
                self.cleanup_by_count(limit)
            }
            _ => {
                // Use time-based logic
                self.cleanup_by_time(retention_period)
            }
        }
    }

    fn delete_entries_and_files(&self, entries: &[(i64, String)]) -> Result<usize> {
        if entries.is_empty() {
            return Ok(0);
        }

        let conn = self.get_connection()?;
        let mut deleted_count = 0;

        for (id, file_name) in entries {
            // Delete database entry
            conn.execute(
                "DELETE FROM transcription_history WHERE id = ?1",
                params![id],
            )?;

            // Delete WAV file
            let file_path = self.recordings_dir.join(file_name);
            if file_path.exists() {
                if let Err(e) = fs::remove_file(&file_path) {
                    error!("Failed to delete WAV file {}: {}", file_name, e);
                } else {
                    debug!("Deleted old WAV file: {}", file_name);
                    deleted_count += 1;
                }
            }
        }

        Ok(deleted_count)
    }

    fn cleanup_by_count(&self, limit: usize) -> Result<()> {
        let conn = self.get_connection()?;

        // Get all entries that are not saved, ordered by timestamp desc
        let mut stmt = conn.prepare(
            "SELECT id, file_name FROM transcription_history WHERE saved = 0 ORDER BY timestamp DESC"
        )?;

        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>("id")?, row.get::<_, String>("file_name")?))
        })?;

        let mut entries: Vec<(i64, String)> = Vec::new();
        for row in rows {
            entries.push(row?);
        }

        if entries.len() > limit {
            let entries_to_delete = &entries[limit..];
            let deleted_count = self.delete_entries_and_files(entries_to_delete)?;

            if deleted_count > 0 {
                debug!("Cleaned up {} old history entries by count", deleted_count);
            }
        }

        Ok(())
    }

    fn cleanup_by_time(
        &self,
        retention_period: crate::settings::RecordingRetentionPeriod,
    ) -> Result<()> {
        let conn = self.get_connection()?;

        // Calculate cutoff timestamp (current time minus retention period)
        let now = Utc::now().timestamp();
        let cutoff_timestamp = match retention_period {
            crate::settings::RecordingRetentionPeriod::Days3 => now - (3 * 24 * 60 * 60), // 3 days in seconds
            crate::settings::RecordingRetentionPeriod::Weeks2 => now - (2 * 7 * 24 * 60 * 60), // 2 weeks in seconds
            crate::settings::RecordingRetentionPeriod::Months3 => now - (3 * 30 * 24 * 60 * 60), // 3 months in seconds (approximate)
            _ => unreachable!("Should not reach here"),
        };

        // Get all unsaved entries older than the cutoff timestamp
        let mut stmt = conn.prepare(
            "SELECT id, file_name FROM transcription_history WHERE saved = 0 AND timestamp < ?1",
        )?;

        let rows = stmt.query_map(params![cutoff_timestamp], |row| {
            Ok((row.get::<_, i64>("id")?, row.get::<_, String>("file_name")?))
        })?;

        let mut entries_to_delete: Vec<(i64, String)> = Vec::new();
        for row in rows {
            entries_to_delete.push(row?);
        }

        let deleted_count = self.delete_entries_and_files(&entries_to_delete)?;

        if deleted_count > 0 {
            debug!(
                "Cleaned up {} old history entries based on retention period",
                deleted_count
            );
        }

        Ok(())
    }

    pub async fn get_history_entries(
        &self,
        cursor: Option<i64>,
        limit: Option<usize>,
        problems_only: bool,
    ) -> Result<PaginatedHistory> {
        let conn = self.get_connection()?;
        Self::history_page(&conn, cursor, limit, problems_only)
    }

    fn history_page(
        conn: &Connection,
        cursor: Option<i64>,
        limit: Option<usize>,
        problems_only: bool,
    ) -> Result<PaginatedHistory> {
        let limit = limit.map(|l| l.min(100));
        // Atype: "problems only" means the LLM step fell back or failed.
        let problem = if problems_only {
            attempts::HAS_PROBLEM
        } else {
            "1"
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS} FROM transcription_history h
             WHERE (?1 IS NULL OR h.id < ?1) AND {problem}
             ORDER BY h.id DESC
             LIMIT ?2"
        ))?;
        // One more than asked for, to know whether there is more. -1: no limit.
        let fetch_count = limit.map_or(-1, |l| l as i64 + 1);
        let mut entries: Vec<HistoryEntry> = stmt
            .query_map(params![cursor, fetch_count], Self::map_history_entry)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let has_more = limit.is_some_and(|lim| entries.len() > lim);
        if has_more {
            entries.pop();
        }
        for entry in &mut entries {
            entry.llm_attempts = attempts::for_entry(conn, entry.id)?;
        }

        Ok(PaginatedHistory { entries, has_more })
    }

    #[cfg(test)]
    fn get_latest_entry_with_conn(conn: &Connection) -> Result<Option<HistoryEntry>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS} FROM transcription_history
             ORDER BY timestamp DESC
             LIMIT 1"
        ))?;

        let entry = stmt.query_row([], Self::map_history_entry).optional()?;
        Ok(entry)
    }

    /// Get the latest entry with non-empty transcription text.
    pub fn get_latest_completed_entry(&self) -> Result<Option<HistoryEntry>> {
        let conn = self.get_connection()?;
        Self::get_latest_completed_entry_with_conn(&conn)
    }

    fn get_latest_completed_entry_with_conn(conn: &Connection) -> Result<Option<HistoryEntry>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS} FROM transcription_history
             WHERE transcription_text != ''
             ORDER BY timestamp DESC
             LIMIT 1"
        ))?;

        let entry = stmt.query_row([], Self::map_history_entry).optional()?;
        Ok(entry)
    }

    pub async fn toggle_saved_status(&self, id: i64) -> Result<()> {
        let conn = self.get_connection()?;

        // Get current saved status
        let current_saved: bool = conn.query_row(
            "SELECT saved FROM transcription_history WHERE id = ?1",
            params![id],
            |row| row.get("saved"),
        )?;

        let new_saved = !current_saved;

        conn.execute(
            "UPDATE transcription_history SET saved = ?1 WHERE id = ?2",
            params![new_saved, id],
        )?;

        debug!("Toggled saved status for entry {}: {}", id, new_saved);

        // Emit history updated event
        if let Err(e) = (HistoryUpdatePayload::Toggled { id }).emit(&self.app_handle) {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(())
    }

    pub fn get_audio_file_path(&self, file_name: &str) -> PathBuf {
        self.recordings_dir.join(file_name)
    }

    pub async fn get_entry_by_id(&self, id: i64) -> Result<Option<HistoryEntry>> {
        Self::load_entry(&self.get_connection()?, id)
    }

    pub async fn delete_entry(&self, id: i64) -> Result<()> {
        let conn = self.get_connection()?;

        // Get the entry to find the file name
        if let Some(entry) = self.get_entry_by_id(id).await? {
            // Delete the audio file first
            let file_path = self.get_audio_file_path(&entry.file_name);
            if file_path.exists() {
                if let Err(e) = fs::remove_file(&file_path) {
                    error!("Failed to delete audio file {}: {}", entry.file_name, e);
                    // Continue with database deletion even if file deletion fails
                }
            }
        }

        // Delete from database
        conn.execute(
            "DELETE FROM transcription_history WHERE id = ?1",
            params![id],
        )?;

        debug!("Deleted history entry with id: {}", id);

        // Emit history updated event
        if let Err(e) = (HistoryUpdatePayload::Deleted { id }).emit(&self.app_handle) {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(())
    }

    fn format_timestamp_title(&self, timestamp: i64) -> String {
        if let Some(utc_datetime) = DateTime::from_timestamp(timestamp, 0) {
            // Convert UTC to local timezone
            let local_datetime = utc_datetime.with_timezone(&Local);
            local_datetime.format("%B %e, %Y - %l:%M%p").to_string()
        } else {
            format!("Recording {}", timestamp)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atype::attempts::{CallPath, ErrorKind, Recorder, Role};
    use rusqlite::{params, Connection};
    use std::time::Duration;

    fn setup_conn() -> Connection {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        Migrations::new(MIGRATIONS.to_vec())
            .to_latest(&mut conn)
            .expect("migrate");
        conn
    }

    fn insert_entry(conn: &Connection, timestamp: i64, text: &str, post_processed: Option<&str>) {
        conn.execute(
            "INSERT INTO transcription_history (
                file_name,
                timestamp,
                saved,
                title,
                transcription_text,
                post_processed_text,
                post_process_prompt,
                post_process_requested
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                format!("handy-{}.wav", timestamp),
                timestamp,
                false,
                format!("Recording {}", timestamp),
                text,
                post_processed,
                Option::<String>::None,
                false,
            ],
        )
        .expect("insert history entry");
    }

    #[test]
    fn get_latest_entry_returns_none_when_empty() {
        let conn = setup_conn();
        let entry = HistoryManager::get_latest_entry_with_conn(&conn).expect("fetch latest entry");
        assert!(entry.is_none());
    }

    #[test]
    fn get_latest_entry_returns_newest_entry() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "first", None);
        insert_entry(&conn, 200, "second", Some("processed"));

        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");

        assert_eq!(entry.timestamp, 200);
        assert_eq!(entry.transcription_text, "second");
        assert_eq!(entry.post_processed_text.as_deref(), Some("processed"));
    }

    #[test]
    fn get_latest_completed_entry_skips_empty_entries() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "completed", None);
        insert_entry(&conn, 200, "", None);

        let entry = HistoryManager::get_latest_completed_entry_with_conn(&conn)
            .expect("fetch latest completed entry")
            .expect("completed entry exists");

        assert_eq!(entry.timestamp, 100);
        assert_eq!(entry.transcription_text, "completed");
    }

    /// The schema and version of a database written by Atype 0.3.9.
    const SCHEMA_0_3_9: &str = "
        CREATE TABLE transcription_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            file_name TEXT NOT NULL,
            timestamp INTEGER NOT NULL,
            saved BOOLEAN NOT NULL DEFAULT 0,
            title TEXT NOT NULL,
            transcription_text TEXT NOT NULL
        );
        ALTER TABLE transcription_history ADD COLUMN post_processed_text TEXT;
        ALTER TABLE transcription_history ADD COLUMN post_process_prompt TEXT;
        ALTER TABLE transcription_history ADD COLUMN post_process_requested BOOLEAN NOT NULL DEFAULT 0;
        PRAGMA user_version = 4;";

    fn file_contains(path: &std::path::Path, needle: &str) -> bool {
        std::fs::read(path)
            .unwrap()
            .windows(needle.len())
            .any(|w| w == needle.as_bytes())
    }

    fn call(entry_text: &str, error: Option<ErrorKind>, role: Role) -> Call {
        let recorder = Recorder::new(CallPath::Command);
        let settings = crate::settings::AppSettings::default();
        recorder.begin(&settings, Duration::from_secs(12), entry_text);
        recorder
            .start(role, &settings, Duration::from_secs(4))
            .finish(error.map(|kind| (kind, None)));
        recorder.take().expect("one attempt")
    }

    fn attempt_rows(conn: &Connection) -> Vec<(Option<i64>, i64)> {
        conn.prepare("SELECT entry_id, counted FROM llm_attempts ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn a_0_3_9_database_gains_the_new_fields_and_keeps_its_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        {
            // Written and pruned the way 0.3.9 did it: without secure_delete.
            let conn = Connection::open(&path).unwrap();
            conn.query_row("PRAGMA secure_delete = OFF", [], |_| Ok(()))
                .unwrap();
            conn.execute_batch(SCHEMA_0_3_9).unwrap();
            conn.execute_batch(
                "INSERT INTO transcription_history
                    (file_name, timestamp, title, transcription_text, post_processed_text, post_process_requested)
                 VALUES ('a.wav', 100, 't', 'kept words', 'Kept words.', 1),
                        ('b.wav', 200, 't', 'words-deleted-before-the-upgrade', NULL, 0);
                 DELETE FROM transcription_history WHERE file_name = 'b.wav';",
            )
            .unwrap();
        }
        assert!(file_contains(&path, "words-deleted-before-the-upgrade"));

        let mut conn = open(&path).unwrap();
        prepare_database(&mut conn).unwrap();

        let page = HistoryManager::history_page(&conn, None, Some(30), false).unwrap();
        assert_eq!(page.entries.len(), 1);
        let entry = &page.entries[0];
        assert_eq!(entry.transcription_text, "kept words");
        assert_eq!(entry.post_processed_text.as_deref(), Some("Kept words."));
        assert_eq!(entry.pasted_text, None);
        assert_eq!(entry.llm_call_id, None);
        assert!(!entry.redone);
        assert!(entry.llm_attempts.is_empty());
        assert!(!file_contains(&path, "words-deleted-before-the-upgrade"));
        // Running it again changes nothing.
        prepare_database(&mut conn).unwrap();
    }

    #[test]
    fn deleting_an_entry_leaves_its_numbers_and_no_text_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let mut conn = open(&path).unwrap();
        prepare_database(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO transcription_history
                (file_name, timestamp, title, transcription_text, post_processed_text,
                 pasted_text, post_process_prompt)
             VALUES ('a.wav', 100, 't', 'secret-heard', 'secret-rewritten', 'secret-pasted', 'p')",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        attempts::insert(&mut conn, Some(id), &call("secret-sent", None, Role::Main)).unwrap();
        assert!(file_contains(&path, "secret-heard"));
        // The numbers never held the text that was sent.
        assert!(!file_contains(&path, "secret-sent"));

        conn.execute("DELETE FROM transcription_history WHERE id = ?1", [id])
            .unwrap();

        for word in ["secret-heard", "secret-rewritten", "secret-pasted"] {
            assert!(!file_contains(&path, word), "{word}");
        }
        assert_eq!(attempt_rows(&conn), [(None, 1)]);
    }

    #[test]
    fn numbers_last_30_days_after_their_entry_is_gone() {
        const DAY: i64 = 24 * 60 * 60;
        let mut conn = setup_conn();
        let now = Utc::now().timestamp();
        insert_entry(&conn, 100, "kept", None);
        let kept = conn.last_insert_rowid();
        let save = |conn: &mut Connection, entry: Option<i64>, age_days: i64| {
            let mut call = call("text", None, Role::Main);
            call.attempts[0].timestamp = now - age_days * DAY;
            attempts::insert(conn, entry, &call).unwrap();
        };
        // An old saved entry, and calls that never had an entry to go with
        // (cancelled, or history kept off: the entry is gone before the write).
        save(&mut conn, Some(kept), 400);
        save(&mut conn, None, 29);
        save(&mut conn, None, 31);
        save(&mut conn, Some(9999), 1);

        attempts::purge(&conn, now).unwrap();
        assert_eq!(attempt_rows(&conn), [(Some(kept), 1), (None, 1), (None, 1)]);

        // Deleting the old entry starts its 30 days, it does not end them.
        conn.execute("DELETE FROM transcription_history", [])
            .unwrap();
        attempts::purge(&conn, now + 29 * DAY).unwrap();
        assert_eq!(attempt_rows(&conn), [(None, 1), (None, 1)]);
        attempts::purge(&conn, now + 31 * DAY).unwrap();
        assert!(attempt_rows(&conn).is_empty());
    }

    #[test]
    fn clearing_the_numbers_keeps_the_steps_of_entries_until_they_go() {
        let mut conn = setup_conn();
        insert_entry(&conn, 100, "kept", None);
        let kept = conn.last_insert_rowid();
        attempts::insert(&mut conn, Some(kept), &call("a", None, Role::Main)).unwrap();
        attempts::insert(&mut conn, None, &call("b", None, Role::Main)).unwrap();

        attempts::clear(&conn).unwrap();
        assert_eq!(attempt_rows(&conn), [(Some(kept), 0)]);
        assert_eq!(attempts::for_entry(&conn, kept).unwrap().len(), 1);

        conn.execute("DELETE FROM transcription_history", [])
            .unwrap();
        assert!(attempt_rows(&conn).is_empty());
    }

    #[test]
    fn problems_only_lists_entries_that_fell_back_or_failed() {
        let mut conn = setup_conn();
        let mut add = |text: &str, calls: &[Call]| {
            insert_entry(&conn, 100, text, None);
            let id = conn.last_insert_rowid();
            for call in calls {
                attempts::insert(&mut conn, Some(id), call).unwrap();
            }
        };
        add("no ai", &[]);
        add("fine", &[call("x", None, Role::Main)]);
        add("fell back", &[call("x", None, Role::Fallback)]);
        add("failed", &[call("x", Some(ErrorKind::Timeout), Role::Main)]);
        // A later good re-transcription does not hide the first failure.
        add(
            "failed, then fine",
            &[
                call("x", Some(ErrorKind::Connect), Role::Main),
                call("x", None, Role::Main),
            ],
        );

        let texts = |page: PaginatedHistory| -> Vec<String> {
            page.entries
                .into_iter()
                .map(|e| e.transcription_text)
                .collect()
        };
        let problems = HistoryManager::history_page(&conn, None, Some(2), true).unwrap();
        assert!(problems.has_more);
        let next = problems.entries.last().unwrap().id;
        assert_eq!(texts(problems), ["failed, then fine", "failed"]);
        let rest = HistoryManager::history_page(&conn, Some(next), Some(2), true).unwrap();
        assert!(!rest.has_more);
        assert_eq!(texts(rest), ["fell back"]);
        let all = HistoryManager::history_page(&conn, None, None, false).unwrap();
        assert_eq!(all.entries.len(), 5);
        assert_eq!(all.entries[0].llm_attempts.len(), 2);
    }
}
