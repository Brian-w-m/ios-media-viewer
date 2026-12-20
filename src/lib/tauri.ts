import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

export type ScanProgress = {
  examined: number;
  mediaFiles: number;
  sidecars: number;
  skipped: number;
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

export function listLibraryAssets(path: string, offset: number): Promise<IndexedAsset[]> {
  return invoke<IndexedAsset[]>("list_library_assets", { path, offset });
}
