import { useEffect, useRef, useState } from "react";
import { cancelLibraryScan, chooseLibraryFolder, closeVideoPlayer, getAssetPreview, getAssetVideoUrl, getFullImage, listLibraryAssets, listenVideoConversionProgress, nextVideoFrame, openVideoPlayer, scanLibrary, seekVideoPlayer, setVideoPlaying, type AssetPreview, type FullImage, type IndexedAsset, type NativeVideoInfo, type ScanProgress, type ScanSummary, type VideoConversionProgress } from "./lib/tauri";
import "./App.css";

function formatDuration(durationMs: number | null) {
  if (durationMs === null) return null;
  const seconds = Math.floor(durationMs / 1000);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

function App() {
  const [folder, setFolder] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [choosing, setChoosing] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [progress, setProgress] = useState<ScanProgress>({ examined: 0, mediaFiles: 0, sidecars: 0, skipped: 0 });
  const [conversionProgress, setConversionProgress] = useState<VideoConversionProgress | null>(null);
  const [summary, setSummary] = useState<ScanSummary | null>(null);
  const [assets, setAssets] = useState<IndexedAsset[]>([]);
  const [hasMore, setHasMore] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [previews, setPreviews] = useState<Record<number, AssetPreview>>({});
  const [previewingId, setPreviewingId] = useState<number | null>(null);
  const assetListRef = useRef<HTMLUListElement>(null);
  const requestedPreviews = useRef(new Set<number>());
  const previewQueue = useRef<number[]>([]);
  const activePreviews = useRef(0);
  const [activeVideoId, setActiveVideoId] = useState<number | null>(null);
  const [videoInfo, setVideoInfo] = useState<NativeVideoInfo | null>(null);
  const [videoPlaying, setVideoPlayingState] = useState(false);
  const [videoPositionMs, setVideoPositionMs] = useState(0);
  const [loadingVideoId, setLoadingVideoId] = useState<number | null>(null);
  const [videoError, setVideoError] = useState<string | null>(null);
  const [browserVideoUrl, setBrowserVideoUrl] = useState<string | null>(null);
  const videoCanvasRef = useRef<HTMLCanvasElement>(null);
  const softwareFallbackStarted = useRef(false);
  const [viewerAsset, setViewerAsset] = useState<IndexedAsset | null>(null);
  const [fullImage, setFullImage] = useState<FullImage | null>(null);
  const [viewerScale, setViewerScale] = useState(1);
  const [viewerLoading, setViewerLoading] = useState(false);
  const [viewerError, setViewerError] = useState<string | null>(null);

  useEffect(() => {
    if (!viewerAsset) return;
    function closeOnEscape(event: KeyboardEvent) {
      if (event.key === "Escape") setViewerAsset(null);
    }
    window.addEventListener("keydown", closeOnEscape);
    return () => window.removeEventListener("keydown", closeOnEscape);
  }, [viewerAsset]);

  useEffect(() => {
    const list = assetListRef.current;
    if (!list) return;
    const observer = new IntersectionObserver((entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const assetId = Number((entry.target as HTMLElement).dataset.previewId);
        observer.unobserve(entry.target);
        if (Number.isInteger(assetId)) queuePreview(assetId);
      }
    }, { root: list, rootMargin: "120px" });
    list.querySelectorAll("[data-preview-id]").forEach((item) => observer.observe(item));
    return () => observer.disconnect();
  }, [assets]);

  useEffect(() => () => { void closeVideoPlayer(); }, []);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    void listenVideoConversionProgress(setConversionProgress).then((stop) => {
      if (active) unlisten = stop;
      else stop();
    }).catch(() => {});
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  async function drawNativeVideoFrame() {
    const packet = await nextVideoFrame();
    if (packet.byteLength < 16) return;
    const header = new DataView(packet);
    const width = header.getUint32(0, true);
    const height = header.getUint32(4, true);
    const positionMs = header.getUint32(8, true);
    const playbackState = header.getUint32(12, true);
    setVideoPositionMs(positionMs);
    if (playbackState === 2) setVideoPlayingState(false);
    if (!width || !height) return;
    if (width * height > 32_000_000 || packet.byteLength !== 16 + width * height * 4) {
      throw new Error("The decoder returned an invalid video frame.");
    }
    const canvas = videoCanvasRef.current;
    if (!canvas) throw new Error("The video display is not ready yet.");
    const context = canvas.getContext("2d");
    if (!context) throw new Error("The WebView could not create a 2D video display.");
    canvas.width = width;
    canvas.height = height;
    context.putImageData(new ImageData(new Uint8ClampedArray(packet, 16), width, height), 0, 0);
  }

  useEffect(() => {
    if (!videoInfo || !videoPlaying || activeVideoId === null) return;
    let stopped = false;
    let animation = 0;
    async function updateFrame() {
      if (stopped) return;
      try {
        await drawNativeVideoFrame();
      } catch (cause) {
        setVideoError(cause instanceof Error ? cause.message : "Video decoding failed.");
        setVideoPlayingState(false);
        return;
      }
      if (!stopped) animation = requestAnimationFrame(updateFrame);
    }
    void updateFrame();
    return () => {
      stopped = true;
      cancelAnimationFrame(animation);
    };
  }, [activeVideoId, videoInfo, videoPlaying]);

  async function addFolder() {
    setChoosing(true);
    setError(null);
    try {
      const selected = await chooseLibraryFolder();
      if (selected) {
        requestedPreviews.current.clear();
        setFolder(selected);
        setSummary(null);
        setAssets([]);
        setPreviews({});
        void closeVideoPlayer();
        setBrowserVideoUrl(null);
        setActiveVideoId(null);
        setVideoInfo(null);
        setVideoPlayingState(false);
        setHasMore(false);
        setProgress({ examined: 0, mediaFiles: 0, sidecars: 0, skipped: 0 });
      }
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not open the folder picker.");
    } finally {
      setChoosing(false);
    }
  }

  async function startScan() {
    if (!folder) return;
    setScanning(true);
    setCancelling(false);
    setError(null);
    setSummary(null);
    setConversionProgress(null);
    setAssets([]);
    requestedPreviews.current.clear();
    setPreviews({});
    void closeVideoPlayer();
    setBrowserVideoUrl(null);
    setActiveVideoId(null);
    setVideoInfo(null);
    setVideoPlayingState(false);
    setHasMore(false);
    setProgress({ examined: 0, mediaFiles: 0, sidecars: 0, skipped: 0 });
    try {
      const result = await scanLibrary(folder, setProgress);
      setSummary(result);
      const firstPage = await listLibraryAssets(folder, 0);
      setAssets(firstPage.slice(0, 100));
      setHasMore(firstPage.length > 100);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "The folder could not be scanned.");
    } finally {
      setScanning(false);
      setCancelling(false);
    }
  }

  async function loadMore() {
    if (!folder || loadingMore) return;
    setLoadingMore(true);
    try {
      const nextPage = await listLibraryAssets(folder, assets.length);
      setAssets((current) => [...current, ...nextPage.slice(0, 100)]);
      setHasMore(nextPage.length > 100);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not load more indexed items.");
    } finally {
      setLoadingMore(false);
    }
  }

  async function showPreview(assetId: number) {
    setPreviewingId(assetId);
    setError(null);
    try {
      const preview = await getAssetPreview(assetId);
      setPreviews((current) => ({ ...current, [assetId]: preview }));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not create this preview.");
    } finally {
      setPreviewingId(null);
    }
  }

  function queuePreview(assetId: number) {
    if (requestedPreviews.current.has(assetId)) return;
    requestedPreviews.current.add(assetId);
    previewQueue.current.push(assetId);
    startQueuedPreviews();
  }

  function startQueuedPreviews() {
    while (activePreviews.current < 2 && previewQueue.current.length > 0) {
      const nextId = previewQueue.current.shift()!;
      activePreviews.current += 1;
      void showPreview(nextId).finally(() => {
        activePreviews.current -= 1;
        startQueuedPreviews();
      });
    }
  }

  async function openImage(asset: IndexedAsset) {
    setViewerAsset(asset);
    setFullImage(null);
    setViewerError(null);
    setViewerLoading(true);
    try {
      const image = await getFullImage(asset.id);
      setFullImage(image);
      setViewerScale(Math.min((window.innerWidth - 96) / image.width, (window.innerHeight - 140) / image.height, 1));
    } catch (cause) {
      setViewerError(cause instanceof Error ? cause.message : "Could not open this photo.");
    } finally {
      setViewerLoading(false);
    }
  }

  async function playVideo(assetId: number) {
    setActiveVideoId(assetId);
    setBrowserVideoUrl(null);
    softwareFallbackStarted.current = false;
    setVideoInfo(null);
    setVideoPositionMs(0);
    setVideoPlayingState(false);
    setVideoError(null);
    setLoadingVideoId(assetId);
    try {
      await closeVideoPlayer();
      const source = await getAssetVideoUrl(assetId);
      setBrowserVideoUrl(source.url);
    } catch (cause) {
      setVideoError(cause instanceof Error ? cause.message : "Could not open this video.");
    } finally {
      setLoadingVideoId(null);
    }
  }

  async function fallBackToSoftwareVideo(assetId: number) {
    if (softwareFallbackStarted.current) return;
    softwareFallbackStarted.current = true;
    setBrowserVideoUrl(null);
    setLoadingVideoId(assetId);
    setVideoError("Windows could not decode this video. Trying slower software playback.");
    try {
      const info = await openVideoPlayer(assetId);
      setVideoInfo(info);
      setVideoPlayingState(true);
    } catch (cause) {
      setVideoError(cause instanceof Error ? cause.message : "Could not open this video.");
    } finally {
      setLoadingVideoId(null);
    }
  }

  async function toggleVideoPlayback() {
    const next = !videoPlaying;
    try {
      await setVideoPlaying(next);
      setVideoPlayingState(next);
    } catch (cause) {
      setVideoError(cause instanceof Error ? cause.message : "Could not change playback state.");
    }
  }

  async function seekVideo(positionMs: number) {
    setVideoPositionMs(positionMs);
    try {
      await seekVideoPlayer(positionMs);
      if (!videoPlaying) await drawNativeVideoFrame();
    } catch (cause) {
      setVideoError(cause instanceof Error ? cause.message : "Could not seek in this video.");
    }
  }

  async function cancelScan() {
    setCancelling(true);
    try {
      const accepted = await cancelLibraryScan();
      if (!accepted) setCancelling(false);
    } catch (cause) {
      setCancelling(false);
      setError(cause instanceof Error ? cause.message : "Could not cancel the scan.");
    }
  }

  return (
    <main className="app-shell">
      <aside className="sidebar" aria-label="Main navigation">
        <a className="brand" href="#home" aria-label="Stillroom home">
          <span className="brand-mark" aria-hidden="true">◉</span>
          <span>stillroom</span>
        </a>
        <div className="nav-label">LIBRARY</div>
        <button className="nav-item active" type="button" aria-current="page">
          <span className="nav-icon" aria-hidden="true">▦</span> All media
        </button>
        <div className="sidebar-note">Your photos stay on this device.</div>
        <div className="sidebar-footer"><span className="status-dot" /> Local library</div>
      </aside>

      <section className="main-panel">
        <header className="topbar">
          <div className="breadcrumb">Library <span>/</span> All media</div>
          <div className="offline-pill"><span className="status-dot" /> On this device</div>
        </header>

        <div className="empty-state">
          <div className="artwork" aria-hidden="true">
            <div className="photo-card photo-back"><span /></div>
            <div className="photo-card photo-front"><span /></div>
            <div className="art-sun" />
          </div>
          <div className="eyebrow">A LITTLE SPACE FOR YOUR MEMORIES</div>
          <h1>Your library starts here.</h1>
          <p className="intro">Choose a folder of iPhone photos and videos to browse them together, right on your computer.</p>
          <button className="primary-button" type="button" onClick={addFolder} disabled={choosing || scanning}>
            <span aria-hidden="true">＋</span> {choosing ? "Opening folders…" : "Add a folder"}
          </button>
          {error && <p className="error-message" role="alert">{error}</p>}
          {folder ? (
            <>
              <div className="selected-folder" role="status">
                <span className="folder-icon" aria-hidden="true">▱</span>
                <div><strong>Selected folder</strong><span>{folder}</span></div>
                <span className="selected-check" aria-label="Ready">✓</span>
              </div>
              {scanning ? (
                <div className="scan-panel" role="status" aria-live="polite">
                  <div className="scan-heading"><span className="scan-spinner" />{cancelling ? "Stopping scan…" : "Scanning folder…"}</div>
                  <div className="scan-counts">{progress.examined.toLocaleString()} checked · {progress.mediaFiles.toLocaleString()} photos and videos · {progress.sidecars.toLocaleString()} AAE sidecars</div>
                  {conversionProgress && <div className="scan-note">MP4 playback copies: {Math.max(0, conversionProgress.completed - conversionProgress.failed).toLocaleString()} / {conversionProgress.total.toLocaleString()} ready{conversionProgress.failed > 0 ? ` · ${conversionProgress.failed} failed` : conversionProgress.completed < conversionProgress.total ? " · converting in background" : ""}</div>}
                  <button className="cancel-button" type="button" onClick={cancelScan} disabled={cancelling}>Cancel scan</button>
                </div>
              ) : summary ? (
                <div className="scan-panel" role="status">
                  <strong>{summary.cancelled ? "Scan cancelled" : summary.partial ? "Scan finished with some unreadable items" : "Scan complete"}</strong>
                  <div className="scan-counts">{summary.indexedFiles.toLocaleString()} files indexed · {summary.mediaFiles.toLocaleString()} photos and videos · {summary.sidecars.toLocaleString()} AAE sidecars · {summary.otherFiles.toLocaleString()} other files</div>
                  {conversionProgress && <div className="scan-note">MP4 playback copies: {Math.max(0, conversionProgress.completed - conversionProgress.failed).toLocaleString()} / {conversionProgress.total.toLocaleString()} ready{conversionProgress.failed > 0 ? ` · ${conversionProgress.failed} failed` : conversionProgress.completed < conversionProgress.total ? " · converting in background" : ""}</div>}
                  {(summary.aaeCandidates > 0 || summary.livePhotoCandidates > 0) && (
                    <div className="scan-note">
                      {summary.aaeCandidates > 0 && `${summary.aaeCandidates.toLocaleString()} possible AAE sidecar matches. `}
                      {summary.livePhotoCandidates > 0 && `${summary.livePhotoCandidates.toLocaleString()} possible Live Photo pairs; unconfirmed.`}
                    </div>
                  )}
                  {summary.aaeCandidates > 0 && <div className="scan-note">AAE edits are not reproduced.</div>}
                  {summary.partial && <div className="scan-note">{summary.skipped} items were skipped. Existing entries were kept because the scan was incomplete.</div>}
                  {summary.cancelled && <div className="scan-note">The previous index was kept.</div>}
                  {assets.length > 0 ? (
                    <section className="asset-list-section" aria-label="Indexed media">
                      <h2>Indexed media</h2>
                      <ul className="asset-list" ref={assetListRef}>
                        {assets.map((asset) => (
                          <li key={asset.id} className="asset-row" data-preview-id={asset.mediaType === "image" ? asset.id : undefined}>
                            <span className={`asset-icon ${asset.mediaType}`} aria-hidden="true">{asset.mediaType === "video" ? "▶" : "▧"}</span>
                            <div className="asset-main">
                              <strong>{asset.displayName}</strong>
                              <span>{asset.mediaType === "video" ? "Video" : "Photo"} · {asset.extension.toUpperCase()}</span>
                              <div className="asset-badges">
                                {asset.hasAaeCandidate && <span className="asset-badge aae">AAE sidecar candidate · edit not rendered</span>}
                                {asset.hasLivePhotoCandidate && <span className="asset-badge live">Possible Live Photo · unconfirmed</span>}
                              </div>
                              {asset.mediaType === "image" && (
                                <>
                                  {previews[asset.id] && <img className="asset-preview" src={previews[asset.id].dataUrl} alt={asset.displayName} width={previews[asset.id].width} height={previews[asset.id].height} />}
                                  <button className="preview-button" type="button" onClick={() => showPreview(asset.id)} disabled={previewingId !== null}>{previewingId === asset.id ? "Loading preview…" : previews[asset.id] ? "Refresh preview" : "Preview"}</button>
                                  <button className="preview-button" type="button" onClick={() => openImage(asset)} disabled={viewerLoading}>Open photo</button>
                                </>
                              )}
                              {asset.mediaType === "video" && (
                                <>
                                  <button className="preview-button" type="button" onClick={() => playVideo(asset.id)} disabled={loadingVideoId !== null}>{loadingVideoId === asset.id ? "Preparing playback…" : "Play video"}</button>
                                  {activeVideoId === asset.id && browserVideoUrl && <video className="asset-video" src={browserVideoUrl} controls autoPlay playsInline preload="auto" aria-label={`Video: ${asset.displayName}`} onError={() => void fallBackToSoftwareVideo(asset.id)} />}
                                  {activeVideoId === asset.id && videoInfo && <canvas ref={videoCanvasRef} className="asset-video" aria-label={`Video: ${asset.displayName}`} />}
                                  {activeVideoId === asset.id && loadingVideoId === asset.id && <div className="scan-note" role="status">Converting to an MP4 playback copy…</div>}
                                  {activeVideoId === asset.id && videoInfo && (
                                    <>
                                      <div className="video-duration">{formatDuration(videoPositionMs)} / {formatDuration(videoInfo.durationMs)} · {videoInfo.width.toLocaleString()} × {videoInfo.height.toLocaleString()}{videoInfo.hasAudio ? " · Audio" : ""}</div>
                                      <div className="video-controls">
                                        <button className="preview-button" type="button" onClick={toggleVideoPlayback}>{videoPlaying ? "Pause" : "Play"}</button>
                                        <input aria-label="Seek video" type="range" min="0" max={videoInfo.durationMs ?? 0} value={Math.min(videoPositionMs, videoInfo.durationMs ?? videoPositionMs)} onChange={(event) => void seekVideo(Number(event.currentTarget.value))} disabled={!videoInfo.durationMs} />
                                      </div>
                                    </>
                                  )}
                                  {activeVideoId === asset.id && videoError && <div className="scan-note" role="alert">{videoError}</div>}
                                </>
                              )}
                            </div>
                          </li>
                        ))}
                      </ul>
                      {hasMore && <button className="secondary-button load-more" type="button" onClick={loadMore} disabled={loadingMore}>{loadingMore ? "Loading…" : "Load more"}</button>}
                    </section>
                  ) : !summary.cancelled ? (
                    <p className="no-assets">No supported photos or videos were found in this folder.</p>
                  ) : null}
                  <button className="secondary-button" type="button" onClick={startScan}>Scan again</button>
                </div>
              ) : (
                <div className="scan-actions">
                  <button className="secondary-button" type="button" onClick={startScan}>Scan folder</button>
                </div>
              )}
            </>
          ) : (
            <div className="privacy-note"><span aria-hidden="true">♧</span> Your originals are never moved or changed.</div>
          )}
          <div className="supported-types">PHOTOS <i /> VIDEOS <i /> RELATED FILES</div>
        </div>
        {viewerAsset && (
          <div className="viewer-overlay" role="dialog" aria-modal="true" aria-labelledby="viewer-title">
            <header className="viewer-toolbar">
              <button className="viewer-close" type="button" onClick={() => setViewerAsset(null)} aria-label="Close photo viewer">×</button>
              <div className="viewer-heading">
                <h2 id="viewer-title">{viewerAsset.displayName}</h2>
                {fullImage && <span>{fullImage.width.toLocaleString()} × {fullImage.height.toLocaleString()} px</span>}
              </div>
              <div className="zoom-controls">
                <button type="button" onClick={() => setViewerScale((scale) => Math.max(scale / 1.25, 0.05))} aria-label="Zoom out">−</button>
                <button type="button" onClick={() => fullImage && setViewerScale(Math.min((window.innerWidth - 96) / fullImage.width, (window.innerHeight - 140) / fullImage.height, 1))} aria-label="Fit photo">Fit</button>
                <button type="button" onClick={() => setViewerScale((scale) => Math.min(scale * 1.25, 4))} aria-label="Zoom in">＋</button>
              </div>
            </header>
            <div className="viewer-stage">
              {viewerLoading && <div className="viewer-message">Preparing full-resolution photo…</div>}
              {viewerError && <div className="viewer-message" role="alert">{viewerError}</div>}
              {fullImage && <img className="viewer-image" src={fullImage.url} alt={viewerAsset.displayName} style={{ width: `${fullImage.width * viewerScale}px` }} />}
            </div>
          </div>
        )}
      </section>
    </main>
  );
}

export default App;
