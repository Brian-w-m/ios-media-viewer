import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

export type ScanProgress = {
  examined: number;
  mediaFiles: number;
  sidecars: number;
  skipped: number;
};

export type VideoConversionProgress = {
  total: number;
  completed: number;
  failed: number;
};

export type ScanSummary = {
  root: string;
  indexedFiles: number;
  mediaFiles: number;
  sidecars: number;
  otherFiles: number;
  aaeCandidates: number;
  livePhotoCandidates: number;
  skipped: number;
  cancelled: boolean;
  partial: boolean;
};

export type IndexedAsset = {
  id: number;
  displayName: string;
  mediaType: "image" | "video";
  extension: string;
  hasAaeCandidate: boolean;
  hasLivePhotoCandidate: boolean;
};

export type AssetPreview = {
  dataUrl: string;
  width: number;
  height: number;
};

export type FullImage = {
  url: string;
  width: number;
  height: number;
};

export type VideoSource = {
  url: string;
  durationMs: number | null;
};

export type NativeVideoInfo = {
  durationMs: number | null;
  width: number;
  height: number;
  hasAudio: boolean;
};

export async function chooseLibraryFolder(): Promise<string | null> {
  const selection = await open({ directory: true, multiple: false, title: "Choose a folder of photos and videos" });
  return typeof selection === "string" ? selection : null;
}

export async function scanLibrary(path: string, onProgress: (progress: ScanProgress) => void): Promise<ScanSummary> {
  const unlisten = await listen<ScanProgress>("library-scan-progress", ({ payload }) => onProgress(payload));
  try {
    return await invoke<ScanSummary>("scan_library", { path });
  } finally {
    unlisten();
  }
}

export function cancelLibraryScan(): Promise<boolean> {
  return invoke<boolean>("cancel_scan");
}

export function listenVideoConversionProgress(onProgress: (progress: VideoConversionProgress) => void): Promise<() => void> {
  return listen<VideoConversionProgress>("video-conversion-progress", ({ payload }) => onProgress(payload));
}

export function listLibraryAssets(path: string, offset: number): Promise<IndexedAsset[]> {
  return invoke<IndexedAsset[]>("list_library_assets", { path, offset });
}

export function getAssetPreview(assetId: number): Promise<AssetPreview> {
  return invoke<AssetPreview>("get_asset_preview", { assetId });
}

export async function getFullImage(assetId: number): Promise<FullImage> {
  const image = await invoke<{ path: string; width: number; height: number }>("get_asset_image_path", { assetId });
  return { url: convertFileSrc(image.path), width: image.width, height: image.height };
}

export async function getAssetVideoUrl(assetId: number): Promise<VideoSource> {
  const video = await invoke<{ path: string; durationMs: number | null }>("prepare_video_playback", { assetId });
  return { url: convertFileSrc(video.path), durationMs: video.durationMs };
}

export function openVideoPlayer(assetId: number): Promise<NativeVideoInfo> {
  return invoke<NativeVideoInfo>("open_video_player", { assetId });
}

export function nextVideoFrame(): Promise<ArrayBuffer> {
  return invoke<ArrayBuffer>("next_video_frame");
}

export function setVideoPlaying(playing: boolean): Promise<void> {
  return invoke("set_video_playing", { playing });
}

export function seekVideoPlayer(positionMs: number): Promise<void> {
  return invoke("seek_video_player", { positionMs });
}

export function closeVideoPlayer(): Promise<void> {
  return invoke("close_video_player");
}
