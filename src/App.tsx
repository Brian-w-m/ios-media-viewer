import { useState } from "react";
import { cancelLibraryScan, chooseLibraryFolder, scanLibrary, type ScanProgress, type ScanSummary } from "./lib/tauri";
import "./App.css";

function App() {
  const [folder, setFolder] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [choosing, setChoosing] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [progress, setProgress] = useState<ScanProgress>({ examined: 0, mediaFiles: 0, sidecars: 0, skipped: 0 });
  const [summary, setSummary] = useState<ScanSummary | null>(null);

  async function addFolder() {
    setChoosing(true);
    setError(null);
    try {
      const selected = await chooseLibraryFolder();
      if (selected) {
        setFolder(selected);
        setSummary(null);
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
    setProgress({ examined: 0, mediaFiles: 0, sidecars: 0, skipped: 0 });
    try {
      setSummary(await scanLibrary(folder, setProgress));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "The folder could not be scanned.");
    } finally {
      setScanning(false);
      setCancelling(false);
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
                  <button className="cancel-button" type="button" onClick={cancelScan} disabled={cancelling}>Cancel scan</button>
                </div>
              ) : summary ? (
                <div className="scan-panel" role="status">
                  <strong>{summary.cancelled ? "Scan cancelled" : summary.partial ? "Scan finished with some unreadable items" : "Scan complete"}</strong>
                  <div className="scan-counts">{summary.mediaFiles.toLocaleString()} photos and videos · {summary.sidecars.toLocaleString()} AAE sidecars · {summary.otherFiles.toLocaleString()} other files</div>
                  {summary.partial && <div className="scan-note">{summary.skipped} items were skipped. Existing entries were kept because the scan was incomplete.</div>}
                  {summary.cancelled && <div className="scan-note">The previous index was kept.</div>}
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
      </section>
    </main>
  );
}

export default App;
