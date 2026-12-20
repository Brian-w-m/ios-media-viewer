import { useState } from "react";
import { chooseLibraryFolder } from "./lib/tauri";
import "./App.css";

function App() {
  const [folder, setFolder] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [choosing, setChoosing] = useState(false);

  async function addFolder() {
    setChoosing(true);
    setError(null);
    try {
      const selected = await chooseLibraryFolder();
      if (selected) setFolder(selected);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "Could not open the folder picker.");
    } finally {
      setChoosing(false);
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
          <button className="primary-button" type="button" onClick={addFolder} disabled={choosing}>
            <span aria-hidden="true">＋</span> {choosing ? "Opening folders…" : "Add a folder"}
          </button>
          {error && <p className="error-message" role="alert">{error}</p>}
          {folder ? (
            <div className="selected-folder" role="status">
              <span className="folder-icon" aria-hidden="true">▱</span>
              <div><strong>Folder selected</strong><span>{folder}</span></div>
              <span className="selected-check" aria-label="Ready">✓</span>
            </div>
          ) : (
            <div className="privacy-note"><span aria-hidden="true">♧</span> Your originals are never moved or changed.</div>
          )}
          <div className="supported-types">PHOTOS <i /> VIDEOS <i /> LIVE PHOTOS</div>
        </div>
      </section>
    </main>
  );
}

export default App;
