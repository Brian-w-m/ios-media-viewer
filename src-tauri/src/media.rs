use std::process::Command;
use std::{
    fs,
    io::{Cursor, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, atomic::AtomicUsize, mpsc},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageBuffer, ImageFormat, ImageReader, Rgba};
use paleo_player::{Player, PlayerOptions, PlayerState};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, ipc::Response};
use zune_heic::{
    HeifDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 32_000_000;
const THUMBNAIL_EDGE: u32 = 768;
const VIDEO_FRAME_EDGE: u32 = 960;
static VIDEO_PROXY_LOCKS: OnceLock<Vec<Mutex<()>>> = OnceLock::new();

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetPreview {
    data_url: String,
    width: u32,
    height: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetImage {
    path: String,
    width: u32,
    height: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetVideo {
    path: String,
    duration_ms: Option<u64>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoConversionProgress {
    total: usize,
    completed: usize,
    failed: usize,
}

pub fn queue_video_conversions(app: AppHandle, asset_ids: Vec<i64>) {
    if asset_ids.is_empty() {
        return;
    }
    let total = asset_ids.len();
    let _ = app.emit(
        "video-conversion-progress",
        VideoConversionProgress {
            total,
            completed: 0,
            failed: 0,
        },
    );
    let asset_ids = Arc::new(asset_ids);
    let next = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));
    for _ in 0..total.min(2) {
        let app = app.clone();
        let asset_ids = asset_ids.clone();
        let next = next.clone();
        let completed = completed.clone();
        let failed = failed.clone();
        let _ = tauri::async_runtime::spawn_blocking(move || {
            loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(asset_id) = asset_ids.get(index) else {
                    break;
                };
                if tauri::async_runtime::block_on(prepare_video_playback(app.clone(), *asset_id))
                    .is_err()
                {
                    failed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                let _ = app.emit(
                    "video-conversion-progress",
                    VideoConversionProgress {
                        total,
                        completed: completed.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
                        failed: failed.load(std::sync::atomic::Ordering::Relaxed),
                    },
                );
            }
        });
    }
}

#[derive(Default)]
pub struct VideoPlayerState(Mutex<Option<mpsc::Sender<VideoCommand>>>);

enum VideoCommand {
    NextFrame(mpsc::SyncSender<Result<Vec<u8>, String>>),
    SetPlaying(bool, mpsc::SyncSender<Result<(), String>>),
    Seek(u64, mpsc::SyncSender<Result<(), String>>),
    Close,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoPlayerInfo {
    duration_ms: Option<u64>,
    width: u32,
    height: u32,
    has_audio: bool,
}

#[tauri::command]
pub async fn open_video_player(
    app: AppHandle,
    state: State<'_, VideoPlayerState>,
    asset_id: i64,
) -> Result<VideoPlayerInfo, String> {
    let source = get_asset_video_path(app, asset_id).await?;
    if let Some(previous) = state
        .0
        .lock()
        .map_err(|_| "Video player state is unavailable")?
        .take()
    {
        let _ = previous.send(VideoCommand::Close);
    }
    let path = source.path;
    let (command_tx, command_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("stillroom-video-player".into())
        .spawn(move || run_video_player(path, command_rx, ready_tx))
        .map_err(|error| format!("Could not start video decoder: {error}"))?;
    let info = tauri::async_runtime::spawn_blocking(move || ready_rx.recv())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())??;
    *state
        .0
        .lock()
        .map_err(|_| "Video player state is unavailable")? = Some(command_tx);
    Ok(info)
}

fn run_video_player(
    path: String,
    commands: mpsc::Receiver<VideoCommand>,
    ready: mpsc::SyncSender<Result<VideoPlayerInfo, String>>,
) {
    let mut player = match Player::open_with(&path, &PlayerOptions::new().with_autoplay(true)) {
        Ok(player) => player,
        Err(error) => {
            let _ = ready.send(Err(format!("Could not open video: {error}")));
            return;
        }
    };
    let info = player.info();
    if !info.has_video() {
        let _ = ready.send(Err(info
            .video_error()
            .unwrap_or("No supported video decoder is available.")
            .to_owned()));
        return;
    }
    let info = VideoPlayerInfo {
        duration_ms: player
            .duration()
            .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64),
        width: info.width(),
        height: info.height(),
        has_audio: info.has_audio(),
    };
    if ready.send(Ok(info)).is_err() {
        return;
    }
    let epoch = Instant::now();
    while let Ok(command) = commands.recv() {
        match command {
            VideoCommand::NextFrame(reply) => {
                let _ = reply.send(read_next_video_frame(&mut player, epoch));
            }
            VideoCommand::SetPlaying(playing, reply) => {
                let result = if playing {
                    player.play().map_err(|error| error.to_string())
                } else {
                    player.pause();
                    Ok(())
                };
                let _ = reply.send(result);
            }
            VideoCommand::Seek(position_ms, reply) => {
                let _ = reply.send(
                    player
                        .seek(Duration::from_millis(position_ms))
                        .map_err(|error| error.to_string()),
                );
            }
            VideoCommand::Close => break,
        }
    }
}

fn read_next_video_frame(player: &mut Player, epoch: Instant) -> Result<Vec<u8>, String> {
    let update = player
        .update(epoch.elapsed())
        .map_err(|error| format!("Video decode failed: {error}"))?;
    let frame = if update.frame_changed() {
        player
            .frame()
            .map(|frame| {
                let pixels = ImageBuffer::<Rgba<u8>, _>::from_raw(
                    frame.width(),
                    frame.height(),
                    frame.pixels().to_vec(),
                )
                .ok_or_else(|| "The decoder returned an invalid video frame.".to_owned())?;
                Ok::<_, String>(image::imageops::thumbnail(
                    &pixels,
                    VIDEO_FRAME_EDGE,
                    VIDEO_FRAME_EDGE,
                ))
            })
            .transpose()?
    } else {
        None
    };
    let (width, height) = frame.as_ref().map_or((0, 0), |frame| frame.dimensions());
    let state = match update.state() {
        PlayerState::Paused => 0_u32,
        PlayerState::Playing => 1,
        PlayerState::Ended => 2,
    };
    let mut bytes = Vec::with_capacity(16 + frame.as_ref().map_or(0, |frame| frame.as_raw().len()));
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(
        &(update.position().as_millis().min(u32::MAX as u128) as u32).to_le_bytes(),
    );
    bytes.extend_from_slice(&state.to_le_bytes());
    if let Some(frame) = frame {
        bytes.extend_from_slice(frame.as_raw());
    }
    Ok(bytes)
}

#[tauri::command]
pub async fn next_video_frame(state: State<'_, VideoPlayerState>) -> Result<Response, String> {
    let sender = {
        let player = state
            .0
            .lock()
            .map_err(|_| "Video player state is unavailable")?;
        player.clone().ok_or("No video is open")?
    };
    let (reply, response) = mpsc::sync_channel(1);
    sender
        .send(VideoCommand::NextFrame(reply))
        .map_err(|error| error.to_string())?;
    let bytes = tauri::async_runtime::spawn_blocking(move || response.recv())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())??;
    Ok(Response::new(bytes))
}

#[tauri::command]
pub async fn set_video_playing(
    state: State<'_, VideoPlayerState>,
    playing: bool,
) -> Result<(), String> {
    send_video_command(&state, move |reply| {
        VideoCommand::SetPlaying(playing, reply)
    })
    .await
}

#[tauri::command]
pub async fn seek_video_player(
    state: State<'_, VideoPlayerState>,
    position_ms: u64,
) -> Result<(), String> {
    send_video_command(&state, move |reply| VideoCommand::Seek(position_ms, reply)).await
}

async fn send_video_command(
    state: &State<'_, VideoPlayerState>,
    command: impl FnOnce(mpsc::SyncSender<Result<(), String>>) -> VideoCommand + Send + 'static,
) -> Result<(), String> {
    let sender = state
        .0
        .lock()
        .map_err(|_| "Video player state is unavailable")?
        .clone()
        .ok_or("No video is open")?;
    let (reply, response) = mpsc::sync_channel(1);
    sender
        .send(command(reply))
        .map_err(|error| error.to_string())?;
    tauri::async_runtime::spawn_blocking(move || response.recv())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn close_video_player(state: State<'_, VideoPlayerState>) -> Result<(), String> {
    if let Some(sender) = state
        .0
        .lock()
        .map_err(|_| "Video player state is unavailable")?
        .take()
    {
        let _ = sender.send(VideoCommand::Close);
    }
    Ok(())
}

#[tauri::command]
pub async fn prepare_video_playback(app: AppHandle, asset_id: i64) -> Result<AssetVideo, String> {
    let source = get_asset_video_path(app.clone(), asset_id).await?;
    let ffmpeg = ffmpeg_executable(&app)?;
    let cache_dir = app
        .path()
        .app_cache_dir()
        .map_err(|error| error.to_string())?
        .join("video-proxies");
    tauri::async_runtime::spawn_blocking(move || {
        let source_path = PathBuf::from(&source.path);
        let metadata = fs::metadata(&source_path).map_err(|error| error.to_string())?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_secs());
        fs::create_dir_all(&cache_dir).map_err(|error| error.to_string())?;
        let name = format!("asset-{asset_id}-{}-{modified}-nvenc-v3", metadata.len());
        let proxy = cache_dir.join(format!("{name}.mp4"));
        let proxy_locks =
            VIDEO_PROXY_LOCKS.get_or_init(|| (0..64).map(|_| Mutex::new(())).collect());
        let _proxy_guard = proxy_locks[asset_id as usize % proxy_locks.len()]
            .lock()
            .map_err(|_| "Video conversion state is unavailable")?;
        if !proxy.is_file() {
            let temporary = cache_dir.join(format!("{name}-{}.tmp.mp4", std::process::id()));
            let _ = fs::remove_file(&temporary);
            transcode_video_proxy(&ffmpeg, &source.path, &temporary)?;
            fs::rename(&temporary, &proxy).map_err(|error| {
                let _ = fs::remove_file(&temporary);
                format!("Could not cache the playback copy: {error}")
            })?;
        }
        app.asset_protocol_scope()
            .allow_file(&proxy)
            .map_err(|error| format!("Could not open the MP4 playback copy: {error}"))?;
        Ok(AssetVideo {
            path: proxy
                .to_str()
                .ok_or("Playback path cannot be represented as Unicode")?
                .to_owned(),
            duration_ms: source.duration_ms,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

fn ffmpeg_executable(app: &AppHandle) -> Result<PathBuf, String> {
    let development = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources")
        .join("ffmpeg.exe");
    app.path()
        .resource_dir()
        .ok()
        .and_then(|root| {
            [root.join("ffmpeg.exe"), root.join("resources/ffmpeg.exe")]
                .into_iter()
                .find(|path| path.is_file())
        })
        .or_else(|| development.is_file().then_some(development))
        .ok_or_else(|| "FFmpeg is missing from the app resources.".into())
}

fn transcode_video_proxy(ffmpeg: &Path, input: &str, output: &Path) -> Result<(), String> {
    for attempt in 0..3 {
        let mut command = Command::new(ffmpeg);
        command.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]);
        if attempt == 0 {
            command.args(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]);
        } else if attempt == 1 {
            command.args(["-hwaccel", "d3d11va"]);
        }
        command
            .arg("-i")
            .arg(input)
            .args(["-map", "0:v:0", "-map", "0:a?"]);
        if attempt == 0 {
            command.args([
                "-vf",
                "scale_cuda=format=nv12",
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p1",
                "-rc",
                "vbr",
                "-cq",
                "30",
                "-b:v",
                "0",
            ]);
        } else {
            command.args([
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "24", "-threads", "2",
                "-pix_fmt", "yuv420p",
            ]);
        }
        command
            .args(["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"])
            .arg(output);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let result = command
            .output()
            .map_err(|error| format!("Could not run FFmpeg: {error}"))?;
        if result.status.success() {
            return Ok(());
        }
        let _ = fs::remove_file(output);
        if attempt == 2 {
            return Err(format!(
                "FFmpeg could not prepare this video: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            ));
        }
    }
    unreachable!()
}

#[tauri::command]
pub async fn get_asset_image_path(app: AppHandle, asset_id: i64) -> Result<AssetImage, String> {
    if asset_id <= 0 {
        return Err("Invalid media item.".into());
    }
    let data_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("Cannot find the application data folder: {e}"))?;
    let cache_dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("Cannot find the application cache folder: {e}"))?
        .join("full-resolution");
    tauri::async_runtime::spawn_blocking(move || {
        let db = Connection::open(data_dir.join("library.sqlite3")).map_err(|e| e.to_string())?;
        let record: Option<(String, String, i64, Option<i64>, String)> = db
            .query_row(
                "SELECT a.media_type, f.path, f.size_bytes, f.modified_at, l.root_path
                 FROM assets a JOIN files f ON f.asset_id = a.id
                 JOIN libraries l ON l.id = a.library_id WHERE a.id = ?1",
                [asset_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((media_type, path, indexed_size, indexed_modified, root)) = record else {
            return Err("This media item is no longer indexed.".into());
        };
        if media_type != "image" {
            return Err("This item is not a photo.".into());
        }
        let source = PathBuf::from(path);
        let metadata = fs::symlink_metadata(&source)
            .map_err(|_| "The source image is unavailable. Rescan the folder.")?;
        if !metadata.is_file()
            || is_reparse_point(&metadata)
            || indexed_size < 0
            || metadata.len() != indexed_size as u64
            || metadata.len() > MAX_SOURCE_BYTES
        {
            return Err("The source image changed or is unavailable. Rescan the folder.".into());
        }
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|duration| i64::try_from(duration.as_secs()).ok());
        if modified != indexed_modified {
            return Err("The source image changed. Rescan the folder.".into());
        }
        let canonical_source = source
            .canonicalize()
            .map_err(|_| "The source image is unavailable.")?;
        let canonical_root = Path::new(&root)
            .canonicalize()
            .map_err(|_| "The library folder is unavailable.")?;
        if !canonical_source.starts_with(&canonical_root) {
            return Err("The source image is outside the selected library.".into());
        }
        let extension = canonical_source
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let (display_path, width, height) = if extension == "heic" || extension == "heif" {
            fs::create_dir_all(&cache_dir)
                .map_err(|e| format!("Cannot create image cache: {e}"))?;
            let cache_path = cache_dir.join(format!(
                "asset-{asset_id}-{indexed_size}-{}.png",
                modified.unwrap_or_default()
            ));
            let dimensions = if cache_path.is_file() {
                image_dimensions(&cache_path).ok()
            } else {
                None
            };
            let (width, height) = if let Some(dimensions) = dimensions {
                dimensions
            } else {
                let image = decode_heic(&canonical_source)?;
                let (width, height) = (image.width(), image.height());
                let mut file = fs::File::create(&cache_path)
                    .map_err(|e| format!("Cannot cache full-resolution image: {e}"))?;
                image
                    .write_to(&mut file, ImageFormat::Png)
                    .map_err(|e| format!("Cannot encode full-resolution image: {e}"))?;
                dimensions_update(&db, asset_id, width, height)?;
                (width, height)
            };
            (cache_path, width, height)
        } else {
            let (width, height) = image_dimensions(&canonical_source)?;
            (canonical_source, width, height)
        };
        app.asset_protocol_scope()
            .allow_file(&display_path)
            .map_err(|e| format!("Cannot open this photo safely: {e}"))?;
        let path = display_path
            .to_str()
            .ok_or("Image path cannot be represented as Unicode")?
            .to_owned();
        Ok(AssetImage {
            path,
            width,
            height,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_asset_video_path(app: AppHandle, asset_id: i64) -> Result<AssetVideo, String> {
    if asset_id <= 0 {
        return Err("Invalid media item.".into());
    }
    let data_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("Cannot find the application data folder: {e}"))?;
    let db = Connection::open(data_dir.join("library.sqlite3")).map_err(|e| e.to_string())?;
    let record: Option<(String, String, i64, Option<i64>, String)> = db
        .query_row(
            "SELECT a.media_type, f.path, f.size_bytes, f.modified_at, l.root_path
             FROM assets a JOIN files f ON f.asset_id = a.id
             JOIN libraries l ON l.id = a.library_id WHERE a.id = ?1",
            [asset_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((media_type, path, indexed_size, indexed_modified, root)) = record else {
        return Err("This media item is no longer indexed.".into());
    };
    if media_type != "video" {
        return Err("This item is not a video.".into());
    }
    let source = PathBuf::from(path);
    let metadata = fs::symlink_metadata(&source)
        .map_err(|_| "The video is unavailable. Rescan the folder.")?;
    if !metadata.is_file()
        || is_reparse_point(&metadata)
        || indexed_size < 0
        || metadata.len() != indexed_size as u64
    {
        return Err("The video changed or is unavailable. Rescan the folder.".into());
    }
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|duration| i64::try_from(duration.as_secs()).ok());
    if modified != indexed_modified {
        return Err("The video changed. Rescan the folder.".into());
    }
    let canonical_source = source
        .canonicalize()
        .map_err(|_| "The video is unavailable.")?;
    let canonical_root = Path::new(&root)
        .canonicalize()
        .map_err(|_| "The library folder is unavailable.")?;
    if !canonical_source.starts_with(&canonical_root) {
        return Err("The video is outside the selected library.".into());
    }
    app.asset_protocol_scope()
        .allow_file(&canonical_source)
        .map_err(|e| format!("Cannot open this video safely: {e}"))?;
    let path = canonical_source
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "Video path cannot be represented as Unicode".to_string())?;
    Ok(AssetVideo {
        path,
        duration_ms: read_movie_duration(&canonical_source).ok(),
    })
}

#[tauri::command]
pub async fn get_asset_preview(app: AppHandle, asset_id: i64) -> Result<AssetPreview, String> {
    if asset_id <= 0 {
        return Err("Invalid media item.".into());
    }
    let data_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("Cannot find the application data folder: {e}"))?;
    let cache_dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("Cannot find the application cache folder: {e}"))?
        .join("thumbnails");
    tauri::async_runtime::spawn_blocking(move || {
        let db = Connection::open(data_dir.join("library.sqlite3")).map_err(|e| e.to_string())?;
        let record: Option<(String, String, i64, Option<i64>, Option<i64>, Option<i64>)> = db
            .query_row(
                "SELECT a.media_type, f.path, f.size_bytes, f.modified_at, a.width, a.height
                 FROM assets a JOIN files f ON f.asset_id = a.id WHERE a.id = ?1",
                [asset_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((media_type, path, indexed_size, indexed_modified, cached_width, cached_height)) = record else {
            return Err("This media item is no longer indexed.".into());
        };
        if media_type != "image" {
            return Err("Video previews are not available yet.".into());
        }
        let source = PathBuf::from(path);
        let metadata = fs::symlink_metadata(&source).map_err(|_| "The source image is unavailable. Rescan the folder.")?;
        if !metadata.is_file()
            || is_reparse_point(&metadata)
            || indexed_size < 0
            || metadata.len() != indexed_size as u64
        {
            return Err("The source image changed or is unavailable. Rescan the folder.".into());
        }
        if metadata.len() > MAX_SOURCE_BYTES {
            return Err("This image is too large to preview.".into());
        }
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|duration| i64::try_from(duration.as_secs()).ok());
        if modified != indexed_modified {
            return Err("The source image changed. Rescan the folder.".into());
        }
        let canonical_source = source.canonicalize().map_err(|_| "The source image is unavailable.")?;
        let canonical_root = db
            .query_row(
                "SELECT root_path FROM libraries WHERE id = (SELECT library_id FROM assets WHERE id = ?1)",
                [asset_id],
                |row| row.get::<_, String>(0),
            )
            .map_err(|e| e.to_string())?;
        let canonical_root = Path::new(&canonical_root)
            .canonicalize()
            .map_err(|_| "The library folder is unavailable.")?;
        if !canonical_source.starts_with(&canonical_root) {
            return Err("The source image is outside the selected library.".into());
        }

        fs::create_dir_all(&cache_dir).map_err(|e| format!("Cannot create thumbnail cache: {e}"))?;
        let cache_path = cache_dir.join(format!("asset-{asset_id}-{indexed_size}-{}.png", modified.unwrap_or_default()));
        let cached_dimensions = match (cached_width, cached_height) {
            (Some(width), Some(height)) => u32::try_from(width)
                .ok()
                .zip(u32::try_from(height).ok())
                .filter(|(width, height)| validate_dimensions(*width, *height).is_ok()),
            _ => None,
        };
        let cached = cached_dimensions.and_then(|(width, height)| {
            if !cache_path.is_file() {
                return None;
            }
            let png = fs::read(&cache_path).ok()?;
            let decoded = image::load_from_memory(&png).ok()?;
            (decoded.width() == width && decoded.height() == height).then_some((png, width, height))
        });
        let (png, width, height) = if let Some(cached) = cached {
            cached
        } else {
            let (png, width, height) = create_thumbnail(&canonical_source)?;
            fs::write(&cache_path, &png).map_err(|e| format!("Cannot cache thumbnail: {e}"))?;
            db.execute(
                "UPDATE assets SET width = ?1, height = ?2 WHERE id = ?3",
                params![width, height, asset_id],
            )
            .map_err(|e| e.to_string())?;
            (png, width, height)
        };
        Ok(AssetPreview {
            data_url: format!("data:image/png;base64,{}", STANDARD.encode(png)),
            width,
            height,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

fn create_thumbnail(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let image = if extension == "heic" || extension == "heif" {
        decode_heic(path)?
    } else {
        let reader = ImageReader::open(path)
            .and_then(ImageReader::with_guessed_format)
            .map_err(|e| format!("Cannot inspect image: {e}"))?;
        let (width, height) = reader
            .into_dimensions()
            .map_err(|e| format!("Cannot read image dimensions: {e}"))?;
        validate_dimensions(width, height)?;
        ImageReader::open(path)
            .and_then(ImageReader::with_guessed_format)
            .map_err(|e| format!("Cannot open image: {e}"))?
            .decode()
            .map_err(|e| format!("Cannot decode image: {e}"))?
    };
    let image = image.thumbnail(THUMBNAIL_EDGE, THUMBNAIL_EDGE);
    let (width, height) = (image.width(), image.height());
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|e| format!("Cannot encode thumbnail: {e}"))?;
    Ok((png.into_inner(), width, height))
}

fn image_dimensions(path: &Path) -> Result<(u32, u32), String> {
    let reader = ImageReader::open(path)
        .and_then(ImageReader::with_guessed_format)
        .map_err(|e| format!("Cannot inspect image: {e}"))?;
    let dimensions = reader
        .into_dimensions()
        .map_err(|e| format!("Cannot read image dimensions: {e}"))?;
    validate_dimensions(dimensions.0, dimensions.1)?;
    Ok(dimensions)
}

fn dimensions_update(
    db: &Connection,
    asset_id: i64,
    width: u32,
    height: u32,
) -> Result<(), String> {
    db.execute(
        "UPDATE assets SET width = ?1, height = ?2 WHERE id = ?3",
        params![width, height, asset_id],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn read_movie_duration(path: &Path) -> Result<u64, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("Cannot read video metadata: {e}"))?;
    let file_size = file.metadata().map_err(|e| e.to_string())?.len();
    let mut offset = 0;
    let mut movie_header = None;
    let mut atoms = 0;
    while let Some(atom) = read_atom(&mut file, offset, file_size)? {
        atoms += 1;
        if atoms > 100_000 {
            return Err("Video container contains too many top-level atoms".into());
        }
        if atom.kind == *b"moov" {
            movie_header = find_movie_header(&mut file, atom.payload_start, atom.end)?;
            break;
        }
        offset = atom.end;
    }
    let (payload_start, end) = movie_header.ok_or("Video duration metadata is unavailable")?;
    file.seek(SeekFrom::Start(payload_start))
        .map_err(|e| e.to_string())?;
    let mut version_flags = [0; 4];
    file.read_exact(&mut version_flags)
        .map_err(|_| "Video duration metadata is truncated")?;
    let version = version_flags[0];
    let required = match version {
        0 => 20,
        1 => 32,
        _ => return Err("Unknown video duration metadata version".into()),
    };
    if end.saturating_sub(payload_start) < required {
        return Err("Video duration metadata is truncated".into());
    }
    let (timescale, duration) = match version {
        0 => {
            file.seek(SeekFrom::Current(8)).map_err(|e| e.to_string())?;
            let timescale = read_u32(&mut file)? as u64;
            let duration = read_u32(&mut file)? as u64;
            (timescale, duration)
        }
        1 => {
            file.seek(SeekFrom::Current(16))
                .map_err(|e| e.to_string())?;
            let timescale = read_u32(&mut file)? as u64;
            let duration = read_u64(&mut file)?;
            (timescale, duration)
        }
        _ => unreachable!(),
    };
    if timescale == 0 {
        return Err("Video duration metadata is invalid".into());
    }
    u64::try_from((duration as u128) * 1000 / timescale as u128)
        .map_err(|_| "Video duration is out of range".into())
}

struct Atom {
    kind: [u8; 4],
    payload_start: u64,
    end: u64,
}

fn read_atom(file: &mut fs::File, offset: u64, parent_end: u64) -> Result<Option<Atom>, String> {
    if offset == parent_end {
        return Ok(None);
    }
    if parent_end.saturating_sub(offset) < 8 {
        return Err("Video container has a truncated atom header".into());
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| e.to_string())?;
    let mut header = [0; 8];
    file.read_exact(&mut header).map_err(|e| e.to_string())?;
    let size = u32::from_be_bytes(header[..4].try_into().unwrap()) as u64;
    let kind = header[4..8].try_into().unwrap();
    let (size, header_size) = if size == 1 {
        if parent_end.saturating_sub(offset) < 16 {
            return Err("Video container has a truncated extended atom header".into());
        }
        let size = read_u64(file)?;
        (size, 16)
    } else if size == 0 {
        (parent_end - offset, 8)
    } else {
        (size, 8)
    };
    let end = offset
        .checked_add(size)
        .ok_or("Video container atom size overflow")?;
    if size < header_size || end > parent_end {
        return Err("Video container has an invalid atom size".into());
    }
    Ok(Some(Atom {
        kind,
        payload_start: offset + header_size,
        end,
    }))
}

fn find_movie_header(
    file: &mut fs::File,
    mut offset: u64,
    end: u64,
) -> Result<Option<(u64, u64)>, String> {
    let mut atoms = 0;
    while let Some(atom) = read_atom(file, offset, end)? {
        atoms += 1;
        if atoms > 100_000 {
            return Err("Video container contains too many metadata atoms".into());
        }
        if atom.kind == *b"mvhd" {
            return Ok(Some((atom.payload_start, atom.end)));
        }
        offset = atom.end;
    }
    Ok(None)
}

fn read_u32(file: &mut fs::File) -> Result<u32, String> {
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    Ok(u32::from_be_bytes(bytes))
}

fn read_u64(file: &mut fs::File) -> Result<u64, String> {
    let mut bytes = [0; 8];
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    Ok(u64::from_be_bytes(bytes))
}

fn decode_heic(path: &Path) -> Result<DynamicImage, String> {
    let bytes = fs::read(path).map_err(|e| format!("Cannot read HEIC image: {e}"))?;
    let options = DecoderOptions::default()
        .set_max_width(16_384)
        .set_max_height(16_384)
        .set_hevc_max_mdat_size(MAX_SOURCE_BYTES as usize)
        .set_num_threads(2);
    let mut decoder = HeifDecoder::new_with_options(ZCursor::new(&bytes), options);
    decoder
        .decode_headers()
        .map_err(|e| format!("Cannot read HEIC metadata: {e}"))?;
    let width = u32::try_from(decoder.width().ok_or("HEIC image has no width")?)
        .map_err(|_| "HEIC image is too wide")?;
    let height = u32::try_from(decoder.height().ok_or("HEIC image has no height")?)
        .map_err(|_| "HEIC image is too tall")?;
    validate_dimensions(width, height)?;
    let colorspace = decoder.colorspace().ok_or("HEIC image has no colorspace")?;
    let pixels = decoder
        .decode()
        .map_err(|e| format!("Cannot decode HEIC image: {e}"))?;
    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
    match colorspace {
        ColorSpace::RGB => {
            for pixel in pixels.chunks_exact(3) {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
        }
        ColorSpace::RGBA => rgba = pixels,
        ColorSpace::Luma => {
            for pixel in pixels {
                rgba.extend_from_slice(&[pixel, pixel, pixel, 255]);
            }
        }
        ColorSpace::LumaA => {
            for pixel in pixels.chunks_exact(2) {
                rgba.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
        }
        _ => return Err("This HEIC colorspace is not supported for previews.".into()),
    }
    ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, rgba)
        .map(DynamicImage::ImageRgba8)
        .ok_or_else(|| "HEIC image data has an invalid size.".into())
}

fn validate_dimensions(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 || (width as u64) * (height as u64) > MAX_IMAGE_PIXELS {
        return Err("This image exceeds the preview size limit.".into());
    }
    Ok(())
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        VIDEO_FRAME_EDGE, create_thumbnail, read_movie_duration, read_next_video_frame,
        transcode_video_proxy,
    };
    use std::{
        collections::HashSet,
        env, fs,
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    #[ignore = "set MEDIA_TEST_FOLDER to an approved read-only sample folder"]
    fn create_previews_for_sample_still_formats() {
        let root = env::var_os("MEDIA_TEST_FOLDER").expect("MEDIA_TEST_FOLDER must be set");
        let files = fs::read_dir(root).expect("sample folder should be readable");
        let mut tested = HashSet::new();
        for entry in files.flatten() {
            let path = entry.path();
            let extension = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ["jpg", "jpeg", "png", "heic", "heif"].contains(&extension.as_str())
                && !tested.contains(&extension)
            {
                let (preview, width, height) =
                    create_thumbnail(&path).expect("sample still should decode");
                assert!(!preview.is_empty() && width > 0 && height > 0);
                tested.insert(extension);
            }
        }
        assert!(
            tested.contains("heic"),
            "sample folder should include a HEIC image"
        );
        assert!(
            tested
                .iter()
                .any(|extension| extension == "jpg" || extension == "jpeg"),
            "sample folder should include a JPEG image"
        );
    }

    #[test]
    #[ignore = "set MEDIA_TEST_FOLDER to an approved read-only sample folder"]
    fn read_sample_video_duration() {
        let root = env::var_os("MEDIA_TEST_FOLDER").expect("MEDIA_TEST_FOLDER must be set");
        let video = fs::read_dir(root)
            .expect("sample folder should be readable")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|extension| {
                        matches!(extension.to_ascii_lowercase().as_str(), "mov" | "mp4")
                    })
            })
            .expect("sample folder should include a MOV or MP4");
        assert!(read_movie_duration(&video).expect("sample video should have a movie header") > 0);
    }

    #[test]
    #[ignore = "set MEDIA_TEST_FOLDER to an approved read-only sample folder"]
    fn decode_sample_video_with_paleo() {
        use paleo_player::{Player, PlayerOptions};
        let root = env::var_os("MEDIA_TEST_FOLDER").expect("MEDIA_TEST_FOLDER must be set");
        let video = fs::read_dir(root)
            .expect("sample folder should be readable")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("mov"))
                    && fs::metadata(path).is_ok_and(|metadata| metadata.len() > 10_000_000)
                    && fs::metadata(path).is_ok_and(|metadata| metadata.len() > 10_000_000)
            })
            .expect("sample folder should include an HEVC MOV");
        let mut player = Player::open_with(&video, &PlayerOptions::new().with_autoplay(true))
            .expect("Paleo should open the sample video");
        eprintln!("Audio output enabled: {}", player.info().has_audio());
        assert!(
            player.info().has_video(),
            "Paleo should find a video decoder"
        );
        let epoch = Instant::now();
        let started = Instant::now();
        let mut frames = 0;
        for _ in 0..1200 {
            let packet =
                read_next_video_frame(&mut player, epoch).expect("sample video should decode");
            if packet.len() > 16 {
                let width = u32::from_le_bytes(packet[0..4].try_into().unwrap());
                let height = u32::from_le_bytes(packet[4..8].try_into().unwrap());
                assert!(width > 0 && height > 0);
                assert!(width <= VIDEO_FRAME_EDGE && height <= VIDEO_FRAME_EDGE);
                assert_eq!(packet.len(), 16 + width as usize * height as usize * 4);
                frames += 1;
                eprintln!(
                    "Decoded frame {frames} at {:.2}s",
                    started.elapsed().as_secs_f64()
                );
                if frames == 10 {
                    eprintln!(
                        "Decoded 10 HEVC frames in {:.2}s ({:.1} fps)",
                        started.elapsed().as_secs_f64(),
                        frames as f64 / started.elapsed().as_secs_f64()
                    );
                    return;
                }
            }
            thread::sleep(Duration::from_millis(16));
        }
        eprintln!(
            "Decoded {frames} frames in {:.2}s; player position {:.2}s",
            started.elapsed().as_secs_f64(),
            player.position().as_secs_f64()
        );
        assert!(frames > 0, "Paleo did not produce an RGBA video frame");
    }

    #[test]
    #[ignore = "set MEDIA_TEST_FOLDER to an approved read-only sample folder"]
    fn transcode_sample_video_with_ffmpeg() {
        let root = env::var_os("MEDIA_TEST_FOLDER").expect("MEDIA_TEST_FOLDER must be set");
        let video = fs::read_dir(root)
            .expect("sample folder should be readable")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("mov"))
                    && fs::read(path).is_ok_and(|bytes| {
                        bytes.windows(4).any(|tag| tag == b"hvc1" || tag == b"hev1")
                    })
            })
            .expect("sample folder should include an HEVC MOV");
        let ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("ffmpeg.exe");
        let proxy = env::temp_dir().join(format!("stillroom-proxy-{}.mp4", std::process::id()));
        let _ = fs::remove_file(&proxy);
        transcode_video_proxy(
            &ffmpeg,
            video.to_str().expect("sample path should be Unicode"),
            &proxy,
        )
        .expect("FFmpeg should transcode the sample");
        let proxy_size = fs::metadata(&proxy).expect("proxy should exist").len();
        assert!(proxy_size > 0 && proxy_size < fs::metadata(&video).unwrap().len());
        fs::remove_file(proxy).expect("temporary proxy should be removed");
    }
}
