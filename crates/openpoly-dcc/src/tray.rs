//! The importer tray (`endpoints/tray.py`, `service.py` tray methods):
//! assets queued for DCC plugins, stored as `assets.tray_order`.
use openpoly_core::Asset;
use openpoly_index::db::{ASSET_COLS, asset_from_row};
use openpoly_index::{DatabaseApi, IndexError};
use rusqlite::{OptionalExtension, params};
use thiserror::Error;

/// The original's limit on tray entries.
pub const TRAY_CAP: usize = 25;

#[derive(Debug, Error)]
pub enum TrayError {
    #[error("The importer holds at most {TRAY_CAP} assets. Remove some before adding more.")]
    TrayFull,
    #[error("asset {0} not found")]
    NotFound(i64),
    #[error("{0}")]
    Index(#[from] IndexError),
}

/// Tray assets in insertion order.
pub fn list(db: &DatabaseApi) -> Result<Vec<Asset>, TrayError> {
    let sql = format!("SELECT {ASSET_COLS} FROM assets WHERE tray_order IS NOT NULL ORDER BY tray_order");
    Ok(db.read(|c| c.prepare(&sql)?.query_map([], asset_from_row)?.collect())?)
}

/// Adds `id` at the end. Adding an asset already in the tray is a no-op.
pub fn add(db: &DatabaseApi, id: i64) -> Result<(), TrayError> {
    let r = db.write(|c| {
        let tx = c.transaction()?;
        let cur: Option<Option<i64>> = tx.query_row("SELECT tray_order FROM assets WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        let out = match cur {
            None => Err(TrayError::NotFound(id)),
            Some(Some(_)) => Ok(()),
            Some(None) => {
                let (n, max): (i64, Option<i64>) =
                    tx.query_row("SELECT COUNT(*), MAX(tray_order) FROM assets WHERE tray_order IS NOT NULL", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
                if n as usize >= TRAY_CAP {
                    Err(TrayError::TrayFull)
                } else {
                    tx.execute("UPDATE assets SET tray_order = ?1 WHERE id = ?2", params![max.unwrap_or(0) + 1, id])?;
                    Ok(())
                }
            }
        };
        tx.commit()?;
        Ok(out)
    })?;
    r
}

pub fn remove(db: &DatabaseApi, id: i64) -> Result<(), TrayError> {
    db.write(|c| c.execute("UPDATE assets SET tray_order = NULL WHERE id = ?1", [id]))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_cap_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let db = DatabaseApi::open(&dir.path().join("library.sqlite")).unwrap();
        let lib = dir.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let top = db.add_toplevel_directory(&lib).unwrap();
        db.write(|c| {
            for i in 0..30 {
                c.execute(
                    "INSERT INTO assets(name, type, toplevel_dir_id, directory_id, directory_path) VALUES (?1, 0, ?2, ?2, ?3)",
                    params![format!("a{i}"), top, lib.to_string_lossy()],
                )?;
            }
            Ok(())
        })
        .unwrap();
        let ids: Vec<i64> = db.read(|c| c.prepare("SELECT id FROM assets ORDER BY id")?.query_map([], |r| r.get(0))?.collect()).unwrap();
        for id in ids.iter().rev().take(TRAY_CAP) {
            add(&db, *id).unwrap();
        }
        add(&db, ids[29]).unwrap();
        assert!(matches!(add(&db, ids[0]), Err(TrayError::TrayFull)));
        let l = list(&db).unwrap();
        assert_eq!(l.len(), TRAY_CAP);
        assert_eq!(l[0].id, ids[29]);
        remove(&db, ids[29]).unwrap();
        add(&db, ids[0]).unwrap();
        assert_eq!(list(&db).unwrap().last().unwrap().id, ids[0]);
        assert!(matches!(add(&db, 99999), Err(TrayError::NotFound(_))));
    }
}
