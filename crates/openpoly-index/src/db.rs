//! `DatabaseApi`: one writer connection and a small pool of readers.

use crate::schema::{MIGRATION_20000, SCHEMA_10100, SCHEMA_VERSION};
use openpoly_core::{Asset, AssetMetadata, AssetType, DataFile, DirState, Directory, FileExt, FileType, SubType};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, params};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum IndexError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database schema version {0} is newer than this build supports")]
    TooNew(i64),
    #[error("{0}")]
    InvalidRequest(String),
    #[error("not found: {0}")]
    NotFound(String),
}

pub type Result<T> = std::result::Result<T, IndexError>;

const MAX_READERS: usize = 4;

pub struct DatabaseApi {
    path: PathBuf,
    writer: Mutex<Connection>,
    readers: Mutex<Vec<Connection>>,
    /// True when a corrupt file was set aside and the DB recreated on open.
    pub rebuilt: bool,
}

fn is_corrupt(err: &IndexError) -> bool {
    matches!(err, IndexError::Sqlite(rusqlite::Error::SqliteFailure(e, _)) if matches!(e.code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase))
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")?;
    Ok(())
}

fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA_10100)?;
    let current: i64 = conn.query_row("SELECT COALESCE(MAX(version), 0) FROM schema_migrations", [], |r| r.get(0))?;
    if current > SCHEMA_VERSION {
        return Err(IndexError::TooNew(current));
    }
    let now = openpoly_core::now_ms();
    if current < 10100 {
        conn.execute("INSERT INTO schema_migrations(version, path, applied_at) VALUES (10100, '10100.sql', ?1)", [now])?;
    }
    if current < SCHEMA_VERSION {
        let has_tray: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('assets') WHERE name = 'tray_order'")?
            .exists([])?;
        if has_tray {
            conn.execute_batch(&MIGRATION_20000.replace("ALTER TABLE assets ADD COLUMN tray_order INTEGER;", ""))?;
        } else {
            conn.execute_batch(MIGRATION_20000)?;
        }
        conn.execute(
            "INSERT INTO schema_migrations(version, path, applied_at) VALUES (?1, 'openpoly-20000', ?2)",
            params![SCHEMA_VERSION, now],
        )?;
    }
    Ok(())
}

fn open_conn(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    configure(&conn)?;
    Ok(conn)
}

impl DatabaseApi {
    /// Opens or creates the DB. A corrupt file is renamed to
    /// `<name>.corrupt-<ts>` and recreated (`rebuilt = true`).
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let attempt = || -> Result<Connection> {
            let conn = open_conn(path)?;
            init_schema(&conn)?;
            Ok(conn)
        };
        let (writer, rebuilt) = match attempt() {
            Ok(c) => (c, false),
            Err(err) if is_corrupt(&err) => {
                let mut aside = path.as_os_str().to_owned();
                aside.push(format!(".corrupt-{}", openpoly_core::now_ms()));
                tracing::error!("Library index is corrupt ({err}); moving it to {:?} and rebuilding", aside);
                std::fs::rename(path, PathBuf::from(aside))?;
                for suffix in ["-wal", "-shm"] {
                    let mut side = path.as_os_str().to_owned();
                    side.push(suffix);
                    let _ = std::fs::remove_file(PathBuf::from(side));
                }
                (attempt()?, true)
            }
            Err(err) => return Err(err),
        };
        Ok(Self { path: path.to_path_buf(), writer: Mutex::new(writer), readers: Mutex::new(Vec::new()), rebuilt })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs `f` on a pooled read connection.
    pub fn read<R>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> Result<R> {
        let conn = match self.readers.lock().unwrap().pop() {
            Some(c) => c,
            None => open_conn(&self.path)?,
        };
        let out = f(&conn);
        let mut pool = self.readers.lock().unwrap();
        if pool.len() < MAX_READERS {
            pool.push(conn);
        }
        Ok(out?)
    }

    /// Runs `f` on the single writer connection.
    pub fn write<R>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<R>) -> Result<R> {
        let mut conn = self.writer.lock().unwrap();
        Ok(f(&mut conn)?)
    }

    // ---- directories ----

    pub fn toplevel_directories(&self) -> Result<Vec<Directory>> {
        self.read(|c| {
            let mut st = c.prepare(&format!("SELECT {DIR_COLS} FROM directories WHERE id = toplevel_dir_id ORDER BY name COLLATE NOCASE, id"))?;
            st.query_map([], dir_from_row)?.collect()
        })
    }

    pub fn all_directories(&self) -> Result<Vec<Directory>> {
        self.read(|c| {
            let mut st = c.prepare(&format!("SELECT {DIR_COLS} FROM directories ORDER BY absolute_path COLLATE NOCASE"))?;
            st.query_map([], dir_from_row)?.collect()
        })
    }

    pub fn directory(&self, id: i64) -> Result<Option<Directory>> {
        self.read(|c| c.query_row(&format!("SELECT {DIR_COLS} FROM directories WHERE id = ?1"), [id], dir_from_row).optional())
    }

    /// Case-insensitive lookup by absolute path.
    pub fn directory_by_path(&self, path: &str) -> Result<Option<Directory>> {
        let p = clean_path(path);
        self.read(|c| {
            c.query_row(
                &format!("SELECT {DIR_COLS} FROM directories WHERE absolute_path = ?1 COLLATE NOCASE ORDER BY id LIMIT 1"),
                [p],
                dir_from_row,
            )
            .optional()
        })
    }

    /// Adds a library row (idempotent) and returns its id.
    pub fn add_toplevel_directory(&self, path: &Path) -> Result<i64> {
        let p = clean_path(&path.to_string_lossy());
        if let Some(d) = self.directory_by_path(&p)?.filter(|d| d.is_toplevel()) {
            return Ok(d.id);
        }
        let name = Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
        self.write(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO directories(name, display_name, parent_id, hierarchy_ids, hierarchy_names, toplevel_dir_id, toplevel_dir_path, absolute_path, state, process_start_ms, process_end_ms, priority)
                 VALUES (?1, ?1, NULL, '[]', ?2, 0, ?3, ?3, ?4, 0, 0, 0)",
                params![name, serde_json::to_string(&[&name]).unwrap(), p, DirState::Pending.to_i64()],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "UPDATE directories SET toplevel_dir_id = ?1, hierarchy_ids = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(&[id]).unwrap()],
            )?;
            tx.commit()?;
            Ok(id)
        })
    }

    /// Deletes a library with all its folders, assets and files.
    pub fn remove_toplevel(&self, toplevel_id: i64) -> Result<()> {
        self.write(|c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM assets WHERE toplevel_dir_id = ?1", [toplevel_id])?;
            tx.execute("DELETE FROM data_files WHERE toplevel_dir_id = ?1", [toplevel_id])?;
            tx.execute("DELETE FROM directories WHERE toplevel_dir_id = ?1", [toplevel_id])?;
            tx.commit()
        })
    }

    pub fn set_dir_state(&self, id: i64, state: DirState) -> Result<()> {
        let now = openpoly_core::now_ms();
        self.write(|c| {
            let col = if state == DirState::Scanning { "process_start_ms" } else { "process_end_ms" };
            c.execute(&format!("UPDATE directories SET state = ?1, {col} = ?2 WHERE id = ?3"), params![state.to_i64(), now, id])?;
            Ok(())
        })
    }

    /// Deletes every asset and file (and every directory unless `retain`).
    pub fn reset(&self, retain_directories: bool) -> Result<()> {
        self.write(|c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM assets", [])?;
            tx.execute("DELETE FROM data_files", [])?;
            if retain_directories {
                tx.execute("DELETE FROM directories WHERE id != toplevel_dir_id", [])?;
                tx.execute("UPDATE directories SET state = ?1", [DirState::Pending.to_i64()])?;
            } else {
                tx.execute("DELETE FROM directories", [])?;
            }
            tx.commit()
        })
    }
}

/// Paths are stored without `\\?\` and without a trailing separator.
pub fn clean_path(path: &str) -> String {
    let simplified = dunce::simplified(Path::new(path)).to_string_lossy().into_owned();
    let mut s = simplified;
    while s.len() > 3 && (s.ends_with('\\') || s.ends_with('/')) {
        s.pop();
    }
    s
}

pub const DIR_COLS: &str = "id, name, display_name, parent_id, hierarchy_ids, hierarchy_names, toplevel_dir_id, toplevel_dir_path, absolute_path, state, process_start_ms, process_end_ms, priority";
pub const ASSET_COLS: &str = "id, name, type, thumbnail_path, thumbnail_path_override, toplevel_dir_id, directory_id, directory_path, sub_assets, data_files, hide_toplevel_auto, hide_toplevel_user, provider_source, is_parent, metadata, tray_order";
pub const FILE_COLS: &str = "id, file_name, toplevel_dir_id, directory_id, absolute_directory, sub_file_path, extension, type, sub_type, created_time_in_ms, last_modified_time_in_ms, import_group, resolution, has_asset_reference, byte_size";

fn json_or<T: serde::de::DeserializeOwned + Default>(s: Option<String>) -> T {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn dir_from_row(r: &Row) -> rusqlite::Result<Directory> {
    Ok(Directory {
        id: r.get(0)?,
        name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        display_name: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
        parent_id: r.get(3)?,
        hierarchy_ids: json_or(r.get(4)?),
        hierarchy_names: json_or(r.get(5)?),
        toplevel_dir_id: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
        toplevel_dir_path: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
        absolute_path: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
        state: DirState::from_i64(r.get::<_, Option<i64>>(9)?.unwrap_or(0)).unwrap_or(DirState::Pending),
        process_start_ms: r.get::<_, Option<i64>>(10)?.unwrap_or(0),
        process_end_ms: r.get::<_, Option<i64>>(11)?.unwrap_or(0),
        priority: r.get::<_, Option<i64>>(12)?.unwrap_or(0),
    })
}

pub fn asset_from_row(r: &Row) -> rusqlite::Result<Asset> {
    Ok(Asset {
        id: r.get(0)?,
        name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        asset_type: AssetType::from_i64(r.get::<_, Option<i64>>(2)?.unwrap_or(0)).unwrap_or(AssetType::Unknown),
        thumbnail_path: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        thumbnail_path_override: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        toplevel_dir_id: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
        directory_id: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
        directory_path: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
        sub_assets: json_or(r.get(8)?),
        data_files: json_or(r.get(9)?),
        hide_toplevel_auto: r.get::<_, Option<i64>>(10)?.unwrap_or(0) != 0,
        hide_toplevel_user: r.get::<_, Option<i64>>(11)?.unwrap_or(0) != 0,
        provider_source: r.get::<_, Option<String>>(12)?.unwrap_or_else(|| "UNKNOWN".into()),
        is_parent: r.get::<_, Option<i64>>(13)?.unwrap_or(0) != 0,
        metadata: json_or::<AssetMetadata>(r.get(14)?),
        tray_order: r.get(15)?,
    })
}

pub fn file_from_row(r: &Row) -> rusqlite::Result<DataFile> {
    Ok(DataFile {
        id: r.get(0)?,
        file_name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        toplevel_dir_id: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
        directory_id: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
        absolute_directory: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        sub_file_path: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        extension: FileExt::from_i64(r.get::<_, Option<i64>>(6)?.unwrap_or(-1)).unwrap_or(FileExt::Other),
        file_type: FileType::from_i64(r.get::<_, Option<i64>>(7)?.unwrap_or(4)).unwrap_or(FileType::GenericFile),
        sub_type: SubType::from_i64(r.get::<_, Option<i64>>(8)?.unwrap_or(-1)).unwrap_or(SubType::None),
        created_time_in_ms: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
        last_modified_time_in_ms: r.get::<_, Option<i64>>(10)?.unwrap_or(0),
        import_group: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
        resolution: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
        has_asset_reference: r.get::<_, Option<i64>>(13)?.unwrap_or(0) != 0,
        byte_size: r.get::<_, Option<i64>>(14)?.unwrap_or(0).max(0) as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_and_corrupt_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let db = DatabaseApi::open(&path).unwrap();
        assert!(!db.rebuilt);
        let v: i64 = db.read(|c| c.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r.get(0))).unwrap();
        assert_eq!(v, 20000);
        drop(db);
        // Reopen is a no-op migration.
        let db = DatabaseApi::open(&path).unwrap();
        let n: i64 = db.read(|c| c.query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))).unwrap();
        assert_eq!(n, 2);
        drop(db);
        let bad = dir.path().join("bad.sqlite");
        std::fs::write(&bad, vec![b'x'; 4096]).unwrap();
        let db = DatabaseApi::open(&bad).unwrap();
        assert!(db.rebuilt);
        assert!(std::fs::read_dir(dir.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("bad.sqlite.corrupt-")));
    }
}
