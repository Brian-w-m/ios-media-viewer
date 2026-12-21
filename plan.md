# iPhone Photo Viewer — Implementation Plan

## 1. Project goal

Build a local-first Windows desktop application for browsing photos and videos exported from an iPhone.

The application should:
- Let the user select one or more folders to index.
- Display supported photos and videos in a unified, responsive gallery.
- Open photos and play videos, including HEIC/HEIF images and HEVC/H.265 MOV files where the bundled media stack supports them.
- Associate related files, including AAE adjustment sidecars and Live Photo image/video pairs, without making unsafe assumptions based only on filenames.
- Preserve original files. The application must never alter, move, rename, or delete the user's source media.
- Work locally without requiring an account, cloud service, backend server, or internet connection during normal use.

This is a personal photo viewer, not a full photo-management product. Keep the initial scope focused on reliable indexing, browsing, viewing, and playback.

## 2. Important product constraints

### 2.1 AAE edits must be handled honestly

AAE files are Apple Photos adjustment sidecars. Their contents may include adjustment metadata and opaque data, and Apple's complete rendering pipeline is not a supported public interface.

**Do not promise that parsing an AAE file alone will reproduce the exact Apple Photos result.** Exact visual parity cannot be assumed or guaranteed from the sidecar alone.

Implement AAE handling in stages:
1. Detect and preserve AAE files.
2. Associate an AAE with a likely source asset using directory, filename stem, and available metadata.
3. Inspect and parse readable plist/XML metadata where practical, while treating unknown/opaque payloads safely.
4. Record whether an asset has an AAE sidecar and expose that status in the UI or asset details.
5. If a separately rendered/exported edited image is present, associate it as an edited rendition and allow the user to view it alongside the original.
6. Do not silently display the original while implying that the Apple Photos edit has been applied.

Represent these states distinctly:
- Original only.
- Original + AAE sidecar; edit not reproduced.
- Original + rendered edited image.
- Original + AAE sidecar + rendered edited image.

Keep AAE parsing and edit-status logic isolated so future format research or support can be added without changing the scanner or gallery architecture.

### 2.2 File association must be conservative

A matching filename stem is a useful signal, not proof that two files belong to the same logical asset. Start with same-directory and same-stem matching, then use extension, media metadata, file signatures, timestamps, dimensions, and other available evidence to classify relationships.

Do not merge files from different directories merely because their names match. Do not label an image/video pair as a confirmed Live Photo unless the available evidence supports that conclusion. When uncertain, retain the files as separate assets or mark the relationship as a candidate.

### 2.3 Local-first and non-destructive

- No cloud upload or telemetry by default.
- No changes to source files.
- Store the index, settings, and generated thumbnails in the application's user-data/cache directory, not beside the user's media.
- Treat paths and media metadata as untrusted input.
- Handle unreadable, malformed, very large, and partially copied files without crashing the application.

## 3. Recommended technology stack

| Area | Choice | Notes |
|---|---|---|
| Desktop shell | Tauri 2 | Native Windows application and Rust/JavaScript IPC. |
| Frontend | React + TypeScript + Vite | Gallery and viewer UI. No Next.js or server-side rendering is needed. |
| Backend | Rust | Scanning, indexing, file association, metadata, cache, media orchestration, and application commands. |
| Database | SQLite | Local asset/file index. Prefer a bundled SQLite build to avoid requiring a separately installed database. |
| Images | `libheif` plus an appropriate Rust image pipeline | HEIC/HEIF decoding. Validate Windows packaging and codec support early. |
| Video | Bundled FFmpeg plus the WebView player | FFmpeg prepares a cached full-resolution H.264/AAC playback copy; NVIDIA NVENC is tried first, with CPU encoding as fallback. |
| Frontend testing | Vitest + React Testing Library | Component and UI logic tests. |
| Rust testing | `cargo test` | Unit and integration tests. |
| Desktop E2E | WebdriverIO or a verified Tauri-compatible Playwright setup | Test the actual Windows desktop app. Validate tool compatibility before committing to one. |
| CI | GitHub Actions, Windows runner | Tests, formatting, linting, and installer build. |

The application backend should be Rust. Node.js is a development/build dependency for the frontend toolchain, not a runtime backend requirement. This copy is for personal use; distribution packaging and licensing review are out of scope.

### Docker

Do not introduce Docker for the initial development or testing workflow. The application does not require a database server or other long-running services. Use temporary SQLite databases and Windows-native tests. Docker may be useful later for unrelated tooling or cross-platform CI, but it is not a substitute for testing the Windows desktop app and its media codecs.

## 4. High-level architecture

```text
React + TypeScript UI
        |
        | Tauri commands / events
        v
Rust application backend
  ├── Folder selection and library management
  ├── File scanner
  ├── File classifier and relationship matcher
  ├── Metadata extractor
  ├── AAE sidecar inspector / edit-status resolver
  ├── Image decoder and thumbnail generator
  ├── Video metadata / thumbnail / playback integration
  ├── SQLite repository
  └── Cache manager
        |
        +---- SQLite database in app data
        +---- Thumbnail/cache files in app cache
        +---- Read-only access to user-selected media
```

The frontend should not scan directories directly, parse AAE files, or decode full-resolution media itself. It should request library data and previews from the Rust backend through Tauri commands. Use events for long-running operations such as scanning and indexing progress.

## 5. Suggested repository structure

Adapt this to the actual starter repository rather than replacing existing project conventions unnecessarily.

```text
iphone-photo-viewer/
├── src/
│   ├── components/
│   │   ├── Gallery/
│   │   ├── PhotoCard/
│   │   ├── MediaViewer/
│   │   ├── VideoPlayer/
│   │   ├── FolderPicker/
│   │   └── common/
│   ├── hooks/
│   ├── lib/
│   │   └── tauri.ts
│   ├── types/
│   ├── App.tsx
│   └── main.tsx
├── src-tauri/
│   ├── src/
│   │   ├── commands/
│   │   ├── library/
│   │   ├── scanner/
│   │   ├── association/
│   │   ├── metadata/
│   │   ├── media/
│   │   ├── aae/
│   │   ├── cache/
│   │   ├── db/
│   │   ├── models/
│   │   └── lib.rs
│   ├── tests/
│   ├── resources/
│   └── Cargo.toml
├── tests/
│   ├── fixtures/
│   └── e2e/
└── plan.md
```

Keep modules focused. Avoid creating abstractions that do not yet solve a concrete problem. Do not put all backend logic in Tauri command handlers; commands should validate inputs and delegate to application modules.

## 6. Core data model

Use a logical asset model separate from the underlying files. One gallery item may consist of multiple physical files.

### `assets`

Suggested fields:
- `id` — stable local identifier.
- `media_type` — image, video, or other supported logical type.
- `display_name`.
- `captured_at` — nullable; use extracted capture metadata where available.
- `width`, `height` — nullable.
- `duration_ms` — nullable, primarily for video.
- `created_at`, `updated_at` — index timestamps.
- `thumbnail_path` — nullable cache path.
- `relationship_status` — standalone, candidate group, confirmed group, or equivalent explicit state.

### `files`

Suggested fields:
- `id`.
- `asset_id` — nullable if the file is not yet associated.
- `path` — canonicalised path where possible.
- `filename`, `extension`.
- `file_role` — original, edited rendition, adjustment sidecar, Live Photo video candidate/confirmed video, video, auxiliary, or unknown.
- `size_bytes`, `modified_at`.
- Optional file signature/hash and metadata fields as justified by implementation needs.

### `libraries` or `library_roots`

Track user-selected root folders so they can be rescanned. Store canonical path, last scan time, and scan status.

Use database migrations from the beginning. Add indexes for common gallery queries, especially asset date/order and file-to-asset lookup. Keep database operations parameterised and transactional where appropriate.

## 7. Functional requirements

### 7.1 Folder and library management

- Provide a native folder picker.
- Allow the user to add a folder to the library.
- Scan recursively, with clear progress and cancellation support.
- Avoid scanning the same root repeatedly unless requested or needed for refresh.
- Handle missing folders and permission errors gracefully.
- Provide a rescan/refresh action.

### 7.2 File discovery and classification

Initially recognise at least:
- Images: `.jpg`, `.jpeg`, `.png`, `.heic`, `.heif`.
- Videos: `.mov`, `.mp4`.
- Adjustment sidecars: `.aae`.
- Auxiliary/unknown files: `.dat` and other unrecognised extensions.

Classify using file content/signatures when useful, not extension alone. Record unsupported files without allowing them to break a scan. Do not display `.AAE` or `.dat` as ordinary photos.

### 7.3 Relationships and Live Photos

- Begin with same-folder/same-stem candidate matching.
- Add metadata-based checks where reliable.
- Keep candidate relationships distinguishable from confirmed relationships.
- Represent the still image and associated video in the data model without losing access to either original file.
- Allow the UI to present a confirmed Live Photo as one logical gallery item, with access to the still and motion component.
- Add tests for same-name files in different directories and unrelated same-stem files.

### 7.4 Metadata

Extract available metadata without making indexing dependent on every metadata field being present. At minimum, capture file size, dimensions, media type, and available capture date/duration. Missing or malformed metadata should result in null/unknown fields, not a failed scan.

Avoid expensive full-resolution decoding during the initial directory walk. Separate discovery from metadata enrichment and thumbnail generation so those tasks can be scheduled and reported independently.

### 7.5 Thumbnails and caching

- Generate thumbnails asynchronously.
- Cache thumbnails outside the source folders.
- Use stable cache keys based on file identity and a freshness signal (for example, path + size + modification time, with a content hash where appropriate).
- Regenerate stale/missing thumbnails safely.
- Avoid loading full-resolution originals into the gallery grid.
- Virtualise the gallery list/grid for large libraries.

### 7.6 Image viewing

- Display JPEG and PNG.
- Decode and display HEIC/HEIF through the selected media library.
- Support fit-to-window and sensible zoom behaviour.
- Preserve the original file and do not rewrite it.
- Show relevant metadata when requested.
- For assets with AAE but no rendered edit, communicate that the edit is not reproduced.

### 7.7 Video viewing

- Support MOV and MP4 playback through a tested playback approach.
- Verify HEVC/H.265 support using actual sample files on a clean Windows installation.
- Generate video thumbnails/posters.
- Display duration and basic metadata when available.
- Handle unsupported codecs with a clear message rather than a blank player or crash.

### 7.8 UI scope

Initial screens:
1. Empty state with an add-folder action.
2. Scanning/indexing state with progress and cancellation.
3. Gallery grid with image/video indicators and basic sorting.
4. Media viewer for photos and videos.
5. Minimal asset details/status for AAE and related files.
6. Basic settings/about view only if needed for paths, cache, or library maintenance.

Do not add editing tools, cloud sync, sharing, face recognition, map views, accounts, or a full album-management system in the MVP.

## 8. Implementation milestones

Work in small, reviewable increments. At the end of each milestone, run the relevant tests and update this plan with completed work, decisions, and known limitations.

### Milestone 0 — Repository and dependency validation

Tasks:
- Inspect the existing repository and preserve useful structure and conventions.
- Confirm Tauri 2, React, TypeScript, Vite, and Rust toolchain versions.
- Confirm Windows build prerequisites.
- Prototype HEIC decode with a representative HEIC file.
- Prototype MOV playback and HEVC decode with representative iPhone videos.
- Decide how the chosen FFmpeg and libheif components will be packaged on Windows.
- Review the licenses and redistribution obligations for bundled media dependencies.
- Confirm a viable desktop E2E testing tool for Tauri 2.

Exit criteria:
- A clean Windows development machine can build and launch the starter app.
- A small technical spike proves the chosen image and video media paths work, or documents a specific blocker and alternative.
- Dependency and packaging decisions are recorded.

### Milestone 1 — Application shell and basic UI

Tasks:
- Create the Tauri window and React application shell.
- Add a native folder picker.
- Establish typed frontend wrappers for Tauri commands.
- Add empty, loading, error, and progress states.
- Add basic navigation/layout for the gallery and viewer.

Exit criteria:
- The app launches as a Windows desktop window.
- The user can select a folder and see the selected path.
- Long-running operations can report progress to the UI.

### Milestone 2 — Scanner, classification, and SQLite index

Tasks:
- Implement recursive read-only directory scanning.
- Classify supported media, AAE, DAT, and unknown files.
- Build SQLite schema and migrations.
- Persist library roots, files, and logical assets.
- Add rescan behaviour and cancellation.
- Handle inaccessible folders, duplicate paths, malformed files, and interrupted scans.

Exit criteria:
- A test directory can be scanned and indexed repeatably.
- Rescanning does not create duplicate database entries for unchanged files.
- Tests verify no source files are modified.

### Milestone 3 — Asset relationships and AAE status

Tasks:
- Implement conservative same-directory/same-stem candidate grouping.
- Add further evidence checks for image/video relationships where reliable.
- Associate AAE sidecars with candidate source assets.
- Parse safe, supported AAE plist/XML metadata where feasible; tolerate unknown structures and opaque data.
- Model rendered edited exports separately from AAE sidecars.
- Expose clear relationship and AAE status to the UI.

Exit criteria:
- Tests cover standalone files, AAE associations, same-name files in different directories, possible Live Photos, and unrelated same-stem files.
- UI never claims an AAE adjustment has been rendered unless a supported rendered rendition is actually available.

### Milestone 4 — Metadata and thumbnail pipeline

Tasks:
- Extract basic image/video metadata.
- Implement asynchronous thumbnail generation for JPEG, PNG, HEIC/HEIF, and supported video formats.
- Add cache location, cache keys, invalidation, and cleanup strategy.
- Report per-file failures without aborting the overall scan.

Exit criteria:
- Supported test fixtures generate thumbnails.
- Large collections do not require loading full-resolution media for the grid.
- Missing/corrupt files produce stable error states.

### Milestone 5 — Gallery and photo viewer

Tasks:
- Implement gallery queries, sorting, and virtualised rendering.
- Display generated thumbnails and media-type indicators.
- Implement full photo viewer with zoom/fit behaviour.
- Show AAE/rendered-edit status accurately.
- Add a way to inspect related files for a logical asset.

Exit criteria:
- User can browse a mixed test library and open images.
- Gallery scrolling remains responsive with a large synthetic/test dataset.
- Original media remains unchanged.

### Milestone 6 — Video and Live Photo experience

Tasks:
- Implement the selected video playback path.
- Test MOV/MP4 and HEVC/H.265 cases.
- Add duration and poster thumbnails.
- Present confirmed Live Photo pairs as one logical item while preserving separate file access.
- Show clear unsupported-codec errors.

Exit criteria:
- Representative iPhone videos play on the target Windows environment.
- Live Photo relationships are only presented as confirmed when evidence supports that classification.
- Unsupported formats fail gracefully.

### Milestone 7 — Reliability, performance, and packaging

Tasks:
- Add robust cancellation and error handling.
- Test large folder scans and large libraries.
- Check memory use during image viewing and video playback.
- Ensure cache and database paths use the correct Windows application-data locations.
- Bundle required native media resources and licences/notices.
- Build the Windows installer (NSIS initially; MSI can be added if required).
- Test installation, launch, update/reinstall behaviour, and uninstall on a clean Windows environment.

Exit criteria:
- Release build installs and launches on a clean supported Windows machine.
- Normal browsing and playback work without a development environment installed.
- The app remains offline-capable after installation, except for any explicitly documented first-install WebView2 bootstrapper requirement.

## 9. Testing strategy

### 9.1 Rust unit tests

Use `cargo test` for isolated backend logic, including:
- Extension and file-signature classification.
- Path canonicalisation and safe path handling.
- Candidate relationship matching.
- AAE state resolution.
- Cache-key and invalidation logic.
- Metadata parsing helpers.
- Database repository functions.

Keep tests deterministic and avoid depending on the user's real photo library.

### 9.2 Rust integration tests

Use temporary directories and temporary SQLite databases to test whole backend flows:
- Scan a fixture directory and index its contents.
- Rescan unchanged files without duplicating records.
- Detect changed, removed, and inaccessible files.
- Create and retrieve thumbnails.
- Associate related files conservatively.
- Cancel an in-progress scan.
- Continue after one corrupt/unsupported file.

### 9.3 Frontend tests

Use Vitest and React Testing Library for:
- Empty/loading/error states.
- Gallery rendering and sorting.
- Selection and viewer navigation.
- AAE status messaging.
- Video unsupported/error states.
- Progress and cancellation controls.

Mock Tauri IPC at the UI-test boundary. Test backend behaviour separately with real Rust tests.

### 9.4 Media regression fixtures

Create a small, legally usable fixture set with representative real files:

```text
tests/fixtures/
├── jpeg-png/
├── heic-heif/
├── videos-mov-mp4/
├── hevc/
├── live-photo-candidates/
├── aae-sidecars/
├── same-stem-different-folders/
├── duplicate-names-unrelated-files/
└── corrupt-and-unsupported/
```

Include files that exercise:
- JPEG, PNG, HEIC, and HEIF decoding.
- MOV/MP4 playback, including HEVC where supported.
- AAE with readable metadata and AAE with unknown/opaque content.
- A source plus an exported edited rendition.
- Same filename in different folders.
- An image and video with matching names that are not necessarily a Live Photo.
- Missing, zero-byte, truncated, and corrupt files.
- Large images and long videos.

Do not commit private personal photos to the repository. Use synthetic, public-domain, or specifically approved anonymised fixtures. Document fixture provenance and redistribution permissions.

### 9.5 Desktop end-to-end tests

Run on Windows against the built Tauri application. Automate where feasible, but retain a small manual release checklist for media behaviour that automation cannot reliably validate.

Cover:
- Launch and first-run empty state.
- Native folder picker.
- Scan progress and cancellation.
- Gallery loading and navigation.
- Open HEIC image.
- Play MOV/HEVC video.
- AAE status and rendered-edit selection.
- Missing folder and corrupt media handling.
- Confirm that source file modification times and hashes remain unchanged after browsing.

### 9.6 Performance checks

Use a generated or approved test library to measure:
- Initial scan time and memory consumption.
- Thumbnail generation throughput.
- Gallery responsiveness with thousands of items.
- Memory behaviour when repeatedly opening large photos and videos.
- Cache growth and cleanup.

Do not set arbitrary performance targets before measuring a baseline. Record environment, dataset size, and results so regressions can be compared consistently.

## 10. CI and developer workflow

Use GitHub Actions on `windows-latest` for the main CI workflow. Initial checks should include:
- `cargo fmt --check`.
- `cargo clippy` with the project's agreed warning policy.
- `cargo test`.
- Frontend lint/type-check.
- Vitest suite.
- Tauri Windows release build.

A simple initial workflow can run on pushes and pull requests. Add caching for Cargo and npm only after the workflow is stable. Keep desktop E2E tests in a separate job if they need a GUI/session setup that is unreliable in ordinary CI.

Example command set (adjust scripts and paths to the repository):

```bash
npm ci
npm run lint
npm run typecheck
npm test
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
npm run tauri build
```

Do not assume that a successful CI build proves the codecs work on a user's Windows machine. Keep a clean-machine install/playback check in the release process.

## 11. Packaging and application data

- Bundle the app as a Windows installer, initially NSIS unless repository constraints dictate otherwise.
- Keep application binaries and bundled resources in the installation directory.
- Store database, settings, logs, and thumbnails in the appropriate per-user Windows application-data/cache directories.
- Keep source media in its original user-selected location.
- Bundle or otherwise reliably provision FFmpeg/libheif dependencies required by the app.
- Test the installer on a clean Windows environment without Rust, Node.js, or development tools installed.
- Decide and document the WebView2 runtime installation mode. A bootstrapper is smaller but may require internet access on first install; fully offline installation requires bundling the appropriate runtime installer and increases installer size.
- Include notices/licences for redistributed third-party components.

## 12. Security, reliability, and quality requirements

- Treat all filenames, paths, metadata, and media contents as untrusted.
- Do not construct shell commands by concatenating user-controlled paths. Use safe process APIs and argument arrays if invoking FFmpeg or another executable.
- Limit resource consumption for malformed or extremely large media where feasible.
- Do not follow directory symlinks/reparse points outside the intended scan scope without an explicit policy.
- Do not expose unrestricted filesystem access to the frontend. Keep file operations behind narrow Rust commands and Tauri permissions/capabilities.
- Make long-running operations cancellable and report progress.
- Log errors usefully without logging private file contents or unnecessary personal metadata.
- Ensure corrupt media cannot crash the full scan or application.
- Keep source files read-only from the application's point of view.

## 13. Agent working instructions

1. Start by inspecting the current repository. Do not assume it is empty and do not overwrite working code without understanding it.
2. Read this plan before making changes. Treat the product constraints and acceptance criteria as requirements.
3. Implement one milestone at a time. Prefer small, buildable changes over a large one-shot implementation.
4. Before adding a dependency, explain why it is needed, check that it is maintained and suitable for Windows, and review its licence and packaging implications.
5. Validate the actual APIs and versions used. Do not invent crate names, Tauri APIs, FFmpeg flags, or configuration fields.
6. Add tests alongside each feature. Use real media fixtures for codec and thumbnail behaviour; mock only at appropriate boundaries.
7. Run relevant formatting, linting, type-checking, and tests after each milestone. Report commands run and their results accurately.
8. Never claim HEIC, HEVC, AAE, or Live Photo support until it has been tested with representative fixtures on Windows.
9. Never claim that AAE edits are reproduced exactly unless there is a verified implementation and a visual regression test against Apple Photos output. Otherwise show the sidecar status and explain the limitation.
10. Never modify original media. Add a test that verifies this invariant.
11. Update this `plan.md` as implementation decisions change. Record completed milestones, deviations, known issues, and next steps.
12. If blocked by licensing, native packaging, unavailable fixture files, or uncertain format semantics, stop and document the blocker and alternatives rather than silently substituting a weaker implementation.

## 14. Definition of done for the initial release

The MVP is ready for an initial personal release when:
- It installs and launches as a Windows desktop application.
- The user can select and index folders containing iPhone exports.
- JPEG, PNG, and HEIC/HEIF photos display correctly.
- Supported MOV/MP4 videos play, with HEVC support verified for the target sample set or clearly reported as unsupported.
- The gallery works with a realistically sized library and uses cached thumbnails.
- Related files and Live Photo candidates are handled conservatively.
- AAE sidecars are preserved, associated where evidence supports it, and clearly represented without falsely claiming exact Apple Photos rendering.
- A separately rendered edited image can be associated and displayed where available.
- Corrupt, missing, and unsupported files do not crash the application.
- The application does not modify source media.
- Metadata, database, and thumbnails are stored locally outside source folders.
- Automated tests pass, and the release has been manually checked on a clean Windows installation.
- Third-party media dependencies and licensing/redistribution notices have been reviewed.

---

## Current status

### Milestone 0 — Repository and dependency validation (in progress)

- [x] Confirmed the repository began with only this plan and a short README.
- [x] Created the Tauri 2 + React/TypeScript/Vite shell using the official scaffold.
- [x] Confirmed Node.js 26 and npm 11 are available.
- [x] Confirmed WebView2 is present on this development machine.
- [x] Installed Rust stable MSVC (rustc 1.100.1) and compiled the Tauri shell with `cargo check` on Windows.
- [x] Read-only decoder smoke check passed for representative JPEG, PNG, and HEIC files in `C:\Users\Brian\Downloads\202611_a`.
- [x] Read a MOV/MP4 movie header from `C:\Users\Brian\Downloads\202611_a` read-only and verify duration extraction.
- [ ] Decide codec packaging, licensing, and desktop E2E approach.

Use only `C:\Users\Brian\Downloads\202611_a` for media testing. Never access the D: drive media folder. Source files are read-only; no implementation code writes, moves, renames, or deletes them. Preview cache output is stored in app cache.

### Milestone 1 — Application shell and basic UI (in progress)

- [x] Added the Tauri 2, React, TypeScript, and Vite application shell.
- [x] Added the native folder picker and typed picker wrapper.
- [x] Added an empty state, folder selection feedback, and picker error state.
- [x] Added scan progress and cancellation controls to the UI.
- [x] Launch the native app window against the existing Vite server using an isolated WebView2 user-data directory. The window stayed running; picker and scan interaction still need manual exercise.

The selected folder path is displayed in the UI. The desktop window has not yet been launched.

### Milestone 2 — Scanner, classification, and SQLite index (in progress)

- [x] Added recursive Rust discovery for images, videos, AAE sidecars, and other files.
- [x] Skip symlinks/reparse points and keep per-file/folder errors from aborting the scan.
- [x] Added a bundled SQLite migration and local database under application data.
- [x] Added idempotent upserts and safe stale-entry pruning only after a complete scan.
- [x] Added cancellation; cancelling rolls back the index update and preserves the previous index.
- [x] Added same-directory/same-stem AAE and image/video candidate relationships.
- [x] Kept AAE and possible Live Photo relationships explicitly unconfirmed in scan results.
- [ ] Exercise scanning and cancellation in the desktop app and inspect the resulting local index.
- [ ] Add deterministic scanner/database tests when test work is requested.

The scanner only reads source paths. Index writes go to the app-local database. Incomplete scans preserve prior index rows so permission failures cannot delete previously indexed items.

### Milestone 3 — Asset relationships and AAE status (in progress)

- [x] Added a versioned SQLite migration for candidate file relationships.
- [x] Match AAE sidecars and image/video pairs only inside the same directory with the same stem.
- [x] Report candidate counts and state that AAE edits are not reproduced.
- [x] Expose candidate AAE and Live Photo labels beside each indexed item.
- [ ] Add rendered-edit matching and safe AAE metadata inspection.

No relationship is confirmed from filenames alone. AAE payloads are not parsed and rendered exports are not yet associated.

The index view pages 100 rows at a time. Still-image previews are generated on demand; visible video rows try to capture a poster from the same WebView media source used for playback. Posters are held in memory for the current session.

### Milestone 4 — Metadata and thumbnail pipeline (in progress)

- [x] Added bounded still-image dimension inspection and thumbnail generation for JPEG, PNG, and HEIC/HEIF.
- [x] Store generated PNG thumbnails in app cache and expose them through a narrow asset-ID command.
- [x] Added a full-resolution photo viewer. JPEG/PNG files are served read-only through one-file asset scope; HEIC/HEIF is converted to PNG under app cache.
- [x] Smoke-tested one sample per still-image extension found in the approved C: folder; previews were generated in memory and source files were not changed.
- [x] Added MOV/MP4 movie-header duration extraction, shown when opening a video.
- [x] Added lazy video poster capture from the scoped Tauri asset URL using the WebView decoder; poster work is limited to two concurrent items and unsupported codecs show a per-item error.
- [ ] Extract capture dates.
- [ ] Persist video posters in the app cache and add broader cache invalidation/cleanup.
- [ ] Verify decoder behavior against the full representative sample set.

`zune-heic` is MIT/Apache-2.0/Zlib licensed and has no C dependency, but its documented support is limited to 8-bit intra-coded HEVC stills and its notice says patent rights are not granted. Review that before redistribution. HEVC video playback remains undecided; FFmpeg tools were not found on PATH.

### Milestone 5 — Gallery and photo viewer (in progress)

- [x] Added a paged list of indexed photos/videos and per-item relationship status.
- [x] Added a full-resolution still-image viewer with fit and zoom controls.
- [x] Load still previews as rows approach the visible area, limiting preview decoding to two concurrent requests.
- [ ] Add thumbnail grid layout, captured-date sorting, keyboard navigation, and large-library virtualisation.
- [ ] Exercise the viewer in the desktop app.

### Milestone 6 — Video and Live Photo experience (in progress)

- [x] Added an FFmpeg 9.1 NVENC CUDA transcode path that creates a cached full-resolution H.264/AAC copy; CPU x264 is retried if NVENC is unavailable.
- [x] Start preparing all indexed video playback copies after a successful scan, using two background workers and reporting completion/failure counts in the UI.
- [x] Added a read-only opt-in HEVC MOV transcode smoke check using a sample in `C:\Users\Brian\Downloads\202611_a`.
- [x] Confirmed the sample transcode produces a non-empty proxy smaller than its source.
- [ ] Exercise transcoded in-app playback and audio in the desktop UI with the approved C: samples.
- [ ] Exercise the transcoded in-app playback and audio in the desktop UI with the approved C: samples.
- [ ] Improve video poster generation; the existing manual poster action still uses WebView decoding and can fail on HEVC.
- [ ] Verify performance on long and high-resolution videos; decoded frames currently cross IPC as uncompressed RGBA.

Video source access reuses the existing indexed-path validation and reads the media file without modifying it. On the approved 10.5-second 4K/60 HEVC sample, NVIDIA NVENC produced a full-resolution H.264/AAC copy in 13.1 seconds (about 63 MB); CPU x264 with two threads took 41.5 seconds (about 44 MB). NVENC reduces CPU load and is about three times faster on this machine, with a modest increase in output size. Playback copies are stored under app cache and keyed by source asset ID, size, modification time, and transcode profile. The FFmpeg executable is about 110.6 MB. Personal-use dependency review only; no distribution build is planned.
