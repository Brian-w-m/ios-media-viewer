use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::media;

const REPARSE_POINT: u32 = 0x400;

#[derive(Default)]
pub struct ScanControl(Mutex<Option<Arc<AtomicBool>>>);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    examined: usize,
    media_files: usize,
    sidecars: usize,
    skipped: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSummary {
    root: String,
    indexed_files: usize,
    media_files: usize,
    sidecars: usize,
    other_files: usize,
    aae_candidates: usize,
    live_photo_candidates: usize,
    skipped: usize,
    cancelled: bool,
    partial: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetSummary {
    id: i64,
    display_name: String,
    media_type: String,
    extension: String,
    has_aae_candidate: bool,
    has_live_photo_candidate: bool,
}

struct DiscoveredFile {
    path: String,
    filename: String,
    extension: String,
    media_type: Option<&'static str>,
    role: &'static str,
    size: i64,
    modified_at: Option<i64>,
}

struct IndexedFile {
    id: i64,
    path: PathBuf,
    media_type: Option<String>,
    role: String,
}

#[tauri::command]
pub async fn scan_library(
    app: AppHandle,
    state: State<'_, ScanControl>,
    path: String,
) -> Result<ScanSummary, String> {
    let chosen = PathBuf::from(path);
    let metadata =
        fs::symlink_metadata(&chosen).map_err(|e| format!("Cannot access folder: {e}"))?;
    if !metadata.is_dir() || is_reparse_point(&metadata) {
        return Err("Choose a regular folder, not a link or reparse point.".into());
    }
    let root = chosen
        .canonicalize()
        .map_err(|e| format!("Cannot resolve folder: {e}"))?;
    let cancellation = Arc::new(AtomicBool::new(false));
    {
        let mut active = state.0.lock().map_err(|_| "Scanner state is unavailable")?;
        if active.is_some() {
            return Err("A library scan is already running.".into());
        }
        *active = Some(cancellation.clone());
    }

    let scan_token = cancellation.clone();
    let task = tauri::async_runtime::spawn_blocking(move || scan(root, app, scan_token));
    let result = task.await;
    if let Ok(mut active) = state.0.lock() {
        if active
            .as_ref()
            .is_some_and(|running| Arc::ptr_eq(running, &cancellation))
        {
            *active = None;
        }
    }
    result.map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn cancel_scan(state: State<'_, ScanControl>) -> bool {
    let Ok(active) = state.0.lock() else {
        return false;
    };
    if let Some(token) = active.as_ref() {
        token.store(true, Ordering::Relaxed);
        true
    } else {
        false
    }
}

#[tauri::command]
pub async fn list_library_assets(
    app: AppHandle,
    path: String,
    offset: usize,
) -> Result<Vec<AssetSummary>, String> {
    let root = PathBuf::from(path)
        .canonicalize()
        .map_err(|e| format!("Cannot resolve library folder: {e}"))?;
    let data_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("Cannot find the application data folder: {e}"))?;
    tauri::async_runtime::spawn_blocking(move || {
        let db = Connection::open(data_dir.join("library.sqlite3")).map_err(|e| e.to_string())?;
        let root = root
            .to_str()
            .ok_or("Folder path cannot be represented as Unicode")?;
        let Some(library_id) = db
            .query_row(
                "SELECT id FROM libraries WHERE root_path = ?1",
                [root],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
        else {
            return Ok(Vec::new());
        };
        let mut statement = db
            .prepare(
                "SELECT a.id, a.display_name, a.media_type, f.extension,
                    EXISTS(SELECT 1 FROM file_relationships r
                           WHERE r.related_file_id = f.id AND r.relationship_type = 'aae_sidecar'),
                    EXISTS(SELECT 1 FROM file_relationships r
                           WHERE (r.source_file_id = f.id OR r.related_file_id = f.id)
                             AND r.relationship_type = 'live_photo')
             FROM assets a JOIN files f ON f.asset_id = a.id
             WHERE a.library_id = ?1
             ORDER BY a.display_name COLLATE NOCASE, a.id
             LIMIT 101 OFFSET ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(
                params![library_id, i64::try_from(offset).unwrap_or(i64::MAX)],
                |row| {
                    Ok(AssetSummary {
                        id: row.get(0)?,
                        display_name: row.get(1)?,
                        media_type: row.get(2)?,
                        extension: row.get(3)?,
                        has_aae_candidate: row.get(4)?,
                        has_live_photo_candidate: row.get(5)?,
                    })
                },
            )
            .map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn scan(root: PathBuf, app: AppHandle, cancelled: Arc<AtomicBool>) -> Result<ScanSummary, String> {
    let root_text = root
        .to_str()
        .ok_or("Folder path cannot be represented as Unicode")?
        .to_owned();
    let data_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("Cannot find the application data folder: {e}"))?;
    fs::create_dir_all(&data_dir)
        .map_err(|e| format!("Cannot create the application data folder: {e}"))?;
    let mut db = Connection::open(data_dir.join("library.sqlite3"))
        .map_err(|e| format!("Cannot open the local library index: {e}"))?;
    migrate(&mut db).map_err(|e| format!("Cannot prepare the local library index: {e}"))?;
    db.execute(
        "INSERT INTO libraries(root_path, scan_status) VALUES (?1, 'scanning')
         ON CONFLICT(root_path) DO UPDATE SET scan_status = 'scanning'",
        [&root_text],
    )
    .map_err(|e| format!("Cannot update the local library index: {e}"))?;
    let library_id: i64 = db
        .query_row(
            "SELECT id FROM libraries WHERE root_path = ?1",
            [&root_text],
            |row| row.get(0),
        )
        .map_err(|e| format!("Cannot read the local library index: {e}"))?;

    let result = (|| -> Result<ScanSummary, String> {
        let (files, skipped, partial) = discover(&root, &app, &cancelled);
        let media_files = files
            .iter()
            .filter(|file| file.media_type.is_some())
            .count();
        let sidecars = files
            .iter()
            .filter(|file| file.role == "adjustment_sidecar")
            .count();
        let other_files = files.len().saturating_sub(media_files + sidecars);
        let was_cancelled = cancelled.load(Ordering::Relaxed);
        if was_cancelled {
            db.execute(
                "UPDATE libraries SET scan_status = 'cancelled' WHERE id = ?1",
                [library_id],
            )
            .map_err(|e| e.to_string())?;
            return Ok(summary(
                &root_text,
                0,
                media_files,
                sidecars,
                other_files,
                skipped,
                true,
                true,
            ));
        }

        let scan_id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string();
        let transaction = db.transaction().map_err(|e| e.to_string())?;
        for (index, file) in files.iter().enumerate() {
            if cancelled.load(Ordering::Relaxed) {
                drop(transaction);
                db.execute(
                    "UPDATE libraries SET scan_status = 'cancelled' WHERE id = ?1",
                    [library_id],
                )
                .map_err(|e| e.to_string())?;
                return Ok(summary(
                    &root_text,
                    0,
                    media_files,
                    sidecars,
                    other_files,
                    skipped,
                    true,
                    true,
                ));
            }
            let asset_id = if let Some(media_type) = file.media_type {
                transaction
                    .execute(
                        "INSERT INTO assets(library_id, path, media_type, display_name)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(library_id, path) DO UPDATE SET
                       media_type = excluded.media_type, display_name = excluded.display_name",
                        params![library_id, file.path, media_type, file.filename],
                    )
                    .map_err(|e| e.to_string())?;
                Some(
                    transaction
                        .query_row(
                            "SELECT id FROM assets WHERE library_id = ?1 AND path = ?2",
                            params![library_id, file.path],
                            |row| row.get::<_, i64>(0),
                        )
                        .map_err(|e| e.to_string())?,
                )
            } else {
                None
            };
            transaction
                .execute(
                    "INSERT INTO files(library_id, asset_id, path, filename, extension, file_role,
                                   media_type, size_bytes, modified_at, last_seen_scan)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(library_id, path) DO UPDATE SET
                   asset_id = excluded.asset_id, filename = excluded.filename,
                   extension = excluded.extension, file_role = excluded.file_role,
                   media_type = excluded.media_type, size_bytes = excluded.size_bytes,
                   modified_at = excluded.modified_at, last_seen_scan = excluded.last_seen_scan",
                    params![
                        library_id,
                        asset_id,
                        file.path,
                        file.filename,
                        file.extension,
                        file.role,
                        file.media_type,
                        file.size,
                        file.modified_at,
                        scan_id
                    ],
                )
                .map_err(|e| e.to_string())?;
            if index % 128 == 0 && cancelled.load(Ordering::Relaxed) {
                drop(transaction);
                db.execute(
                    "UPDATE libraries SET scan_status = 'cancelled' WHERE id = ?1",
                    [library_id],
                )
                .map_err(|e| e.to_string())?;
                return Ok(summary(
                    &root_text,
                    0,
                    media_files,
                    sidecars,
                    other_files,
                    skipped,
                    true,
                    true,
                ));
            }
        }

        if !partial {
            transaction
                .execute(
                    "DELETE FROM files WHERE library_id = ?1 AND last_seen_scan <> ?2",
                    params![library_id, scan_id],
                )
                .map_err(|e| e.to_string())?;
            transaction
                .execute(
                    "DELETE FROM assets WHERE library_id = ?1
                 AND NOT EXISTS (SELECT 1 FROM files WHERE files.asset_id = assets.id)",
                    [library_id],
                )
                .map_err(|e| e.to_string())?;
        }
        let (aae_candidates, live_photo_candidates) =
            rebuild_candidates(&transaction, library_id).map_err(|e| e.to_string())?;
        transaction
            .execute(
                "UPDATE libraries SET last_scan_at = unixepoch(), scan_status = ?1 WHERE id = ?2",
                params![if partial { "partial" } else { "complete" }, library_id],
            )
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        let indexed_files = files.len();
        let mut result = summary(
            &root_text,
            indexed_files,
            media_files,
            sidecars,
            other_files,
            skipped,
            false,
            partial,
        );
        result.aae_candidates = aae_candidates;
        result.live_photo_candidates = live_photo_candidates;
        Ok(result)
    })();
    if result.is_err() {
        let _ = db.execute(
            "UPDATE libraries SET scan_status = 'error' WHERE id = ?1",
            [library_id],
        );
    }
    if result.as_ref().is_ok_and(|summary| !summary.cancelled) {
        let video_ids = db
            .prepare("SELECT id FROM assets WHERE library_id = ?1 AND media_type = 'video'")
            .and_then(|mut statement| {
                statement
                    .query_map([library_id], |row| row.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default();
        media::queue_video_conversions(app, video_ids);
    }
    result
}

fn discover(
    root: &Path,
    app: &AppHandle,
    cancelled: &AtomicBool,
) -> (Vec<DiscoveredFile>, usize, bool) {
    let mut files = Vec::new();
    let mut skipped = 0;
    let mut partial = false;
    let mut examined = 0;
    let mut media_files = 0;
    let mut sidecars = 0;
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(_) => {
                skipped += 1;
                partial = true;
                continue;
            }
        };
        for entry in entries {
            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            examined += 1;
            if examined % 128 == 0 {
                let _ = app.emit(
                    "library-scan-progress",
                    ScanProgress {
                        examined,
                        media_files,
                        sidecars,
                        skipped,
                    },
                );
            }
            let Ok(entry) = entry else {
                skipped += 1;
                partial = true;
                continue;
            };
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                skipped += 1;
                partial = true;
                continue;
            };
            if is_reparse_point(&metadata) {
                skipped += 1;
                continue;
            }
            if metadata.is_dir() {
                directories.push(path);
                continue;
            }
            if !metadata.is_file() {
                skipped += 1;
                continue;
            }
            let Some(path_text) = path.to_str() else {
                skipped += 1;
                partial = true;
                continue;
            };
            let Some(filename) = path.file_name().and_then(|name| name.to_str()) else {
                skipped += 1;
                partial = true;
                continue;
            };
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let (media_type, role) = classify(&extension);
            media_files += usize::from(media_type.is_some());
            sidecars += usize::from(role == "adjustment_sidecar");
            let modified_at = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .and_then(|duration| i64::try_from(duration.as_secs()).ok());
            files.push(DiscoveredFile {
                path: path_text.to_owned(),
                filename: filename.to_owned(),
                extension,
                media_type,
                role,
                size: i64::try_from(metadata.len()).unwrap_or(i64::MAX),
                modified_at,
            });
        }
    }
    (files, skipped, partial)
}

fn classify(extension: &str) -> (Option<&'static str>, &'static str) {
    match extension {
        "jpg" | "jpeg" | "png" | "heic" | "heif" => (Some("image"), "original"),
        "mov" | "mp4" => (Some("video"), "video"),
        "aae" => (None, "adjustment_sidecar"),
        _ => (None, "unknown"),
    }
}

fn rebuild_candidates(
    transaction: &rusqlite::Transaction<'_>,
    library_id: i64,
) -> rusqlite::Result<(usize, usize)> {
    transaction.execute(
        "DELETE FROM file_relationships
         WHERE source_file_id IN (SELECT id FROM files WHERE library_id = ?1)
            OR related_file_id IN (SELECT id FROM files WHERE library_id = ?1)",
        [library_id],
    )?;
    let mut statement = transaction
        .prepare("SELECT id, path, media_type, file_role FROM files WHERE library_id = ?1")?;
    let rows = statement.query_map([library_id], |row| {
        Ok(IndexedFile {
            id: row.get(0)?,
            path: PathBuf::from(row.get::<_, String>(1)?),
            media_type: row.get(2)?,
            role: row.get(3)?,
        })
    })?;
    let mut groups: HashMap<(PathBuf, String), Vec<IndexedFile>> = HashMap::new();
    for row in rows {
        let file = row?;
        let Some(stem) = file.path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let parent = file.path.parent().unwrap_or(Path::new("")).to_path_buf();
        groups
            .entry((parent, stem.to_lowercase()))
            .or_default()
            .push(file);
    }
    drop(statement);

    let mut aae_candidates = 0;
    let mut live_photo_candidates = 0;
    for group in groups.values() {
        let sidecars: Vec<_> = group
            .iter()
            .filter(|file| file.role == "adjustment_sidecar")
            .collect();
        let images: Vec<_> = group
            .iter()
            .filter(|file| file.media_type.as_deref() == Some("image"))
            .collect();
        let videos: Vec<_> = group
            .iter()
            .filter(|file| file.media_type.as_deref() == Some("video"))
            .collect();
        for sidecar in sidecars {
            for media in images.iter().chain(&videos) {
                transaction.execute(
                    "INSERT INTO file_relationships(source_file_id, related_file_id, relationship_type)
                     VALUES (?1, ?2, 'aae_sidecar')",
                    params![sidecar.id, media.id],
                )?;
                aae_candidates += 1;
            }
        }
        for image in &images {
            for video in &videos {
                transaction.execute(
                    "INSERT INTO file_relationships(source_file_id, related_file_id, relationship_type)
                     VALUES (?1, ?2, 'live_photo')",
                    params![image.id, video.id],
                )?;
                live_photo_candidates += 1;
            }
        }
    }
    Ok((aae_candidates, live_photo_candidates))
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = REPARSE_POINT;
        metadata.file_type().is_symlink()
    }
}

fn migrate(db: &mut Connection) -> rusqlite::Result<()> {
    db.pragma_update(None, "foreign_keys", "ON")?;
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version == 0 {
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE TABLE libraries (
               id INTEGER PRIMARY KEY,
               root_path TEXT NOT NULL UNIQUE,
               last_scan_at INTEGER,
               scan_status TEXT NOT NULL DEFAULT 'idle'
             );
             CREATE TABLE assets (
               id INTEGER PRIMARY KEY,
               library_id INTEGER NOT NULL REFERENCES libraries(id) ON DELETE CASCADE,
               path TEXT NOT NULL,
               media_type TEXT NOT NULL,
               display_name TEXT NOT NULL,
               captured_at INTEGER,
               width INTEGER,
               height INTEGER,
               UNIQUE(library_id, path)
             );
             CREATE TABLE files (
               id INTEGER PRIMARY KEY,
               library_id INTEGER NOT NULL REFERENCES libraries(id) ON DELETE CASCADE,
               asset_id INTEGER REFERENCES assets(id) ON DELETE SET NULL,
               path TEXT NOT NULL,
               filename TEXT NOT NULL,
               extension TEXT NOT NULL,
               file_role TEXT NOT NULL,
               media_type TEXT,
               size_bytes INTEGER NOT NULL,
               modified_at INTEGER,
               last_seen_scan TEXT NOT NULL,
               UNIQUE(library_id, path)
             );
             CREATE INDEX assets_library_date ON assets(library_id, captured_at);
             CREATE INDEX files_asset_id ON files(asset_id);
             CREATE INDEX files_library_seen ON files(library_id, last_seen_scan);",
        )?;
        tx.pragma_update(None, "user_version", 1)?;
        tx.commit()?;
    } else if version > 2 {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version == 1 {
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE TABLE file_relationships (
               source_file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
               related_file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
               relationship_type TEXT NOT NULL,
               status TEXT NOT NULL DEFAULT 'candidate',
               PRIMARY KEY(source_file_id, related_file_id, relationship_type)
             );
             CREATE INDEX file_relationships_related ON file_relationships(related_file_id);
             PRAGMA user_version = 2;",
        )?;
        tx.commit()?;
    }
    Ok(())
}

fn summary(
    root: &str,
    indexed_files: usize,
    media_files: usize,
    sidecars: usize,
    other_files: usize,
    skipped: usize,
    cancelled: bool,
    partial: bool,
) -> ScanSummary {
    ScanSummary {
        root: root.to_owned(),
        indexed_files,
        media_files,
        sidecars,
        other_files,
        skipped,
        cancelled,
        partial,
        aae_candidates: 0,
        live_photo_candidates: 0,
    }
}
