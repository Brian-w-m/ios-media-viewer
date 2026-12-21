# ios-media-viewer
An application to view ios media

## Run on Windows

Install Node.js and Rust, then run `npm install` followed by `npm run tauri -- dev`.
The Tauri command downloads the pinned FFmpeg 9.1 Essentials build on first run and verifies its SHA-256 before placing `ffmpeg.exe` in `src-tauri/resources`.
To install or verify it separately, run `npm run setup:ffmpeg`.
