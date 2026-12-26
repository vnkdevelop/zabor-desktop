use crate::chat_store::{valid_epoch_name, ChatStore, StoreError, StoreErrorKind};
use crate::profile::{valid_owner_id, OwnerPaths, Profile};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

pub fn compare_epoch(incoming: &str, stored: &str) -> Result<bool, StoreError> {
    if !valid_epoch_name(incoming) || !valid_epoch_name(stored) {
        return Err(StoreError::new(StoreErrorKind::EpochMismatch));
    }
    Ok(incoming > stored)
}

pub fn cleanup_epoch_files(paths: &OwnerPaths, epoch: &str) -> Result<(), StoreError> {
    if !valid_epoch_name(epoch) {
        return Err(StoreError::new(StoreErrorKind::EpochMismatch));
    }
    let db = paths.chat_db(epoch);
    let files = paths.chat_files(epoch);
    remove_with_retry(&db)?;
    remove_with_retry(&Path::new(&format!("{}-wal", db.display())))?;
    remove_with_retry(&Path::new(&format!("{}-shm", db.display())))?;
    remove_with_retry(&Path::new(&format!("{}-journal", db.display())))?;
    remove_dir_with_retry(&files)?;
    Ok(())
}

fn remove_with_retry(path: &Path) -> Result<(), StoreError> {
    for attempt in 0..8 {
        match std::fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if attempt < 7 => std::thread::sleep(std::time::Duration::from_millis(15)),
            Err(_) => return Err(StoreError::new(StoreErrorKind::StorageLocked)),
        }
    }
    Ok(())
}

fn remove_dir_with_retry(path: &Path) -> Result<(), StoreError> {
    for attempt in 0..8 {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if attempt < 7 => std::thread::sleep(std::time::Duration::from_millis(15)),
            Err(_) => return Err(StoreError::new(StoreErrorKind::StorageLocked)),
        }
    }
    Ok(())
}

pub fn cleanup_legacy_root_storage(root: &Path) -> Result<(), StoreError> {
    for name in [
        "chat.sqlite3",
        "chat.sqlite3-wal",
        "chat.sqlite3-shm",
        "chat.sqlite3-journal",
    ] {
        remove_with_retry(&root.join(name))?;
    }
    remove_dir_with_retry(&root.join("chat-files"))?;
    Ok(())
}

pub fn read_trusted_epoch(trusted_path: &Path) -> Result<Option<String>, StoreError> {
    let connection = match Connection::open(trusted_path) {
        Ok(connection) => connection,
        Err(error) => {
            if error.sqlite_error_code() == Some(rusqlite::ErrorCode::CannotOpen) {
                return Ok(None);
            }
            return Err(StoreError::database(error));
        }
    };
    connection.busy_timeout(std::time::Duration::from_secs(2)).map_err(StoreError::database)?;
    connection.execute_batch("CREATE TABLE IF NOT EXISTS chat_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL)").map_err(StoreError::database)?;
    connection.query_row("SELECT value FROM chat_meta WHERE key='chat_epoch'", [], |row| row.get(0)).optional().map_err(StoreError::database)
}

pub fn write_trusted_epoch(trusted_path: &Path, epoch: &str) -> Result<(), StoreError> {
    if !valid_epoch_name(epoch) {
        return Err(StoreError::new(StoreErrorKind::EpochMismatch));
    }
    if let Some(parent) = trusted_path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| StoreError::new(StoreErrorKind::StorageLocked))?;
    }
    let connection = Connection::open(trusted_path).map_err(StoreError::database)?;
    connection.busy_timeout(std::time::Duration::from_secs(2)).map_err(StoreError::database)?;
    connection.execute_batch("CREATE TABLE IF NOT EXISTS chat_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL)").map_err(StoreError::database)?;
    connection.execute("INSERT INTO chat_meta(key,value) VALUES('chat_epoch',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![epoch]).map_err(StoreError::database)?;
    Ok(())
}

fn read_pending_cleanups(trusted_path: &Path) -> Result<Vec<String>, StoreError> {
    let connection = Connection::open(trusted_path).map_err(StoreError::database)?;
    connection.busy_timeout(std::time::Duration::from_secs(2)).map_err(StoreError::database)?;
    connection.execute_batch("CREATE TABLE IF NOT EXISTS chat_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL)").map_err(StoreError::database)?;
    let value: Option<String> = connection
        .query_row("SELECT value FROM chat_meta WHERE key='pending_cleanup_epochs'", [], |row| row.get(0))
        .optional()
        .map_err(StoreError::database)?;
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    Ok(value
        .split(',')
        .filter(|epoch| valid_epoch_name(epoch))
        .map(str::to_string)
        .collect())
}

fn write_pending_cleanups(trusted_path: &Path, epochs: &[String]) -> Result<(), StoreError> {
    if let Some(parent) = trusted_path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| StoreError::new(StoreErrorKind::StorageLocked))?;
    }
    let connection = Connection::open(trusted_path).map_err(StoreError::database)?;
    connection.busy_timeout(std::time::Duration::from_secs(2)).map_err(StoreError::database)?;
    connection.execute_batch("CREATE TABLE IF NOT EXISTS chat_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL)").map_err(StoreError::database)?;
    connection.execute("INSERT INTO chat_meta(key,value) VALUES('pending_cleanup_epochs',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![epochs.join(",")]).map_err(StoreError::database)?;
    Ok(())
}

fn drain_pending_cleanups(paths: &OwnerPaths, active_epoch: &str, pending: &mut Vec<String>) -> Result<(), StoreError> {
    let mut remaining = Vec::new();
    for epoch in pending.drain(..) {
        if !valid_epoch_name(&epoch) || epoch == active_epoch {
            continue;
        }
        match cleanup_epoch_files(paths, &epoch) {
            Ok(()) => {}
            Err(error) if error.kind == StoreErrorKind::StorageLocked => remaining.push(epoch),
            Err(error) => return Err(error),
        }
    }
    *pending = remaining;
    Ok(())
}

pub fn prepare_owner_paths(profile: &Profile, owner_id: &str) -> Result<OwnerPaths, StoreError> {
    if !valid_owner_id(owner_id) {
        return Err(StoreError::new(StoreErrorKind::StorageCorrupt));
    }
    let paths = profile.owner_paths(owner_id).map_err(|_| StoreError::new(StoreErrorKind::StorageLocked))?;
    std::fs::create_dir_all(&paths.root).map_err(|_| StoreError::new(StoreErrorKind::StorageLocked))?;
    Ok(paths)
}

pub fn initialize_owner_epoch(profile: &Profile, owner_id: &str, server_epoch: &str) -> Result<(OwnerPaths, String), StoreError> {
    if !valid_epoch_name(server_epoch) {
        return Err(StoreError::new(StoreErrorKind::EpochMismatch));
    }
    let paths = prepare_owner_paths(profile, owner_id)?;
    let stored = read_trusted_epoch(&paths.trusted_keys)?;
    let mut pending = read_pending_cleanups(&paths.trusted_keys)?;
    let active_epoch = match stored {
        None => {
            cleanup_legacy_root_storage(profile.root())?;
            if !paths.identity.exists() {
                if let Some(identity) = profile.load_identity().ok().flatten() {
                    if let Ok(text) = std::str::from_utf8(&identity) {
                        profile.save_owner_identity(owner_id, text).map_err(|_| StoreError::new(StoreErrorKind::StorageLocked))?;
                    }
                }
            }
            write_trusted_epoch(&paths.trusted_keys, server_epoch)?;
            drain_pending_cleanups(&paths, server_epoch, &mut pending)?;
            write_pending_cleanups(&paths.trusted_keys, &pending)?;
            server_epoch.to_string()
        }
        Some(stored_epoch) => {
            if !valid_epoch_name(&stored_epoch) {
                return Err(StoreError::new(StoreErrorKind::EpochMismatch));
            }
            if compare_epoch(server_epoch, &stored_epoch)? {
                write_trusted_epoch(&paths.trusted_keys, server_epoch)?;
                if !pending.contains(&stored_epoch) {
                    pending.push(stored_epoch);
                }
                drain_pending_cleanups(&paths, server_epoch, &mut pending)?;
                write_pending_cleanups(&paths.trusted_keys, &pending)?;
                server_epoch.to_string()
            } else {
                drain_pending_cleanups(&paths, &stored_epoch, &mut pending)?;
                write_pending_cleanups(&paths.trusted_keys, &pending)?;
                stored_epoch
            }
        }
    };
    Ok((paths, active_epoch))
}

pub fn open_owner_store(paths: &OwnerPaths, epoch: &str) -> Result<ChatStore, StoreError> {
    if !valid_epoch_name(epoch) {
        return Err(StoreError::new(StoreErrorKind::EpochMismatch));
    }
    std::fs::create_dir_all(&paths.root).map_err(|_| StoreError::new(StoreErrorKind::StorageLocked))?;
    std::fs::create_dir_all(paths.chat_files(epoch)).map_err(|_| StoreError::new(StoreErrorKind::StorageLocked))?;
    ChatStore::open_with_trusted(&paths.chat_db(epoch), &paths.trusted_keys, epoch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_comparison_only_moves_forward_and_validates_format() {
        assert!(compare_epoch("2027-01", "2026-12").unwrap());
        assert!(!compare_epoch("2026-12", "2026-12").unwrap());
        assert!(!compare_epoch("2026-11", "2026-12").unwrap());
        assert!(compare_epoch("2026-13", "2026-12").is_err());
    }

    #[test]
    fn legacy_cleanup_removes_root_chat_files_without_touching_saved_files() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("chat.sqlite3"), b"old").unwrap();
        std::fs::write(root.path().join("chat.sqlite3-wal"), b"old").unwrap();
        std::fs::create_dir_all(root.path().join("chat-files")).unwrap();
        std::fs::write(root.path().join("chat-files").join("cached.bin"), b"old").unwrap();
        std::fs::create_dir_all(root.path().join("saved")).unwrap();
        std::fs::write(root.path().join("saved").join("user-copy.bin"), b"keep").unwrap();
        cleanup_legacy_root_storage(root.path()).unwrap();
        assert!(!root.path().join("chat.sqlite3").exists());
        assert!(!root.path().join("chat-files").exists());
        assert!(root.path().join("saved").join("user-copy.bin").exists());
    }

    #[test]
    fn epoch_cleanup_deletes_only_requested_old_epoch_files() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("owner");
        let paths = OwnerPaths {
            root: root.clone(),
            identity: root.join("chat-identity.enc"),
            trusted_keys: root.join("trusted-keys.sqlite3"),
            prekeys: root.join("chat-prekeys.enc"),
            files_root: root.join("chat-files"),
        };
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(paths.chat_files("2026-11")).unwrap();
        std::fs::create_dir_all(paths.chat_files("2026-12")).unwrap();
        std::fs::write(paths.chat_db("2026-11"), b"old").unwrap();
        std::fs::write(paths.chat_db("2026-12"), b"new").unwrap();
        std::fs::write(paths.chat_files("2026-11").join("cached.bin"), b"old").unwrap();
        cleanup_epoch_files(&paths, "2026-11").unwrap();
        assert!(!paths.chat_db("2026-11").exists());
        assert!(!paths.chat_files("2026-11").exists());
        assert!(paths.chat_db("2026-12").exists());
        assert!(paths.chat_files("2026-12").exists());
    }

    #[test]
    fn pending_cleanup_read_does_not_hide_corrupt_database() {
        let temporary = tempfile::tempdir().unwrap();
        let trusted = temporary.path().join("trusted-keys.sqlite3");
        std::fs::write(&trusted, b"not a sqlite database").unwrap();
        assert!(read_pending_cleanups(&trusted).is_err());
    }

    #[test]
    fn pending_cleanup_drain_skips_active_epoch() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("owner");
        let paths = OwnerPaths {
            root: root.clone(),
            identity: root.join("chat-identity.enc"),
            trusted_keys: root.join("trusted-keys.sqlite3"),
            prekeys: root.join("chat-prekeys.enc"),
            files_root: root.join("chat-files"),
        };
        std::fs::create_dir_all(paths.chat_files("2026-11")).unwrap();
        std::fs::create_dir_all(paths.chat_files("2026-12")).unwrap();
        std::fs::write(paths.chat_db("2026-11"), b"old").unwrap();
        std::fs::write(paths.chat_db("2026-12"), b"active").unwrap();
        let mut pending = vec!["2026-12".to_string(), "2026-11".to_string()];
        drain_pending_cleanups(&paths, "2026-12", &mut pending).unwrap();
        assert!(pending.is_empty());
        assert!(!paths.chat_db("2026-11").exists());
        assert!(paths.chat_db("2026-12").exists());
        assert!(paths.chat_files("2026-12").exists());
    }
}
