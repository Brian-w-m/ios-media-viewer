use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageBuffer, ImageFormat, ImageReader, Rgba};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use tauri::{AppHandle, Manager};
use zune_heic::{
    HeifDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 32_000_000;
const THUMBNAIL_EDGE: u32 = 768;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetPreview {
    data_url: String,
    width: u32,
    height: u32,
}

#[tauri::command]
pub async fn get_asset_video_path(app: AppHandle, asset_id: i64) -> Result<String, String> {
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
    canonical_source
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "Video path cannot be represented as Unicode".into())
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
    use super::create_thumbnail;
    use std::{collections::HashSet, env, fs};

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
}
