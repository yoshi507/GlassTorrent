# GlassTorrent

A liquid-glass BitTorrent client for desktop and Android, built with
[Tauri v2](https://v2.tauri.app/) — a Rust core with a small, fast vanilla
web frontend, wrapped in a clean liquid-glass UI.

**Version:** 0.2.5 · **Identifier:** `com.yoshi507.glasstorrent` · **Licence:** MIT

> ⚠️ Early days: expect rough edges, and please report anything that breaks.
>
> **v0.2.5:** Linux ARM64 builds — native arm64 `.deb` (`_arm64`)
> and AppImage (`_aarch64`) for Raspberry Pi / arm64 Debian/Ubuntu,
> built on an arm64 runner at the same Ubuntu 22.04 glibc floor and
> verified in CI (package Architecture + ELF). Android signing is
> unchanged (same stable release key, updates install over the top).
>
> **v0.2.4:** deep Android download audit — dual-stack networking
> (IPv4-only skipped every IPv6 peer), session startup retry ladder
> (random port / IPv4 / no-DHT before safe mode, mode shown in
> diagnostics), engine starts asynchronously so restore cannot block
> the UI, magnet add/inspect timeouts with actionable errors, queue
> starvation fix (stalled torrents no longer block later ones, queued
> state explained), pause/re-add desync fixes, empty file-selection
> guards and healing, category-folder writability fallback, settings
> sanitisation (categories survive settings saves), atomic store
> writes, restored-session healing, librqbit trace log, and a
> **Copy diagnostics** button in Settings. CI now adds a real Debian
> torrent in the Android emulator and asserts peers/progress.
>
> **v0.2.3:** Android download-stall fix — default public trackers on every torrent (magnets no longer rely on DHT alone), TCP+uTP peer connections, explicit DHT bootstrap, cleartext HTTP trackers allowed on Android, and plain-words stall status + diagnostics log so a torrent waiting for peers never looks like "nothing happens".
>
> **v0.2.2:** removes the sample-data fallback from production entirely —
> no badge and no fake torrents/settings. If the Tauri bridge is unavailable,
> GlassTorrent now shows a clear “Backend unavailable” error instead.
>
> **v0.2.1:** fixes the Linux graphics glitch properly — WebKitGTK
> compositing/DMABUF rendering is disabled in-app before the WebView
> starts (that was the black spots/noisy text on old Intel graphics,
> even after blur removal in v0.2.0), the UI is now flat opaque with a
> visibly new violet theme and version badge, and Android builds are
> signed with a **stable release key** so updates install over the
> top (updating from v0.2.0 or earlier needs one uninstall first).
>
> **v0.2.0:** fixes the Android instant crash on launch in v0.1.1 (DHT
> persistence resolving a desktop config directory that does not exist on
> Android, plus downloads now use app-private storage under Android scoped
> storage; engine startup failures now show in the UI instead of crashing).
> Also: a redesigned, professional clean-glass UI with **no backdrop blur,
> no animated background and no noise** — the old heavy effects glitched
> into black spots and noisy text under WebKitGTK on old Intel graphics —
> a fixed Tauri detection so the real app reaches its backend, a
> built-in **Discover** catalogue of legal torrents (Linux ISOs,
> public-domain / Creative Commons films, open-source software) with
> search, category filters and one-click add, and a clear error when a
> torrent website/search page URL is pasted instead of a magnet link or
> direct .torrent URL.

## Features

- **Discover catalogue** of legal torrents built in (Linux ISOs,
  public-domain / Creative Commons films, open-source software) with
  search, category filters and one-click add from official sources
- Magnet links, `.torrent` files, http(s) torrent URLs and bare info-hashes
  (pasting a torrent website/search page gives a clear explanation)
- DHT, trackers, peer exchange and local service discovery (via librqbit)
- Pause/resume, queue ordering with max active downloads/seeds
- Global speed limits, seeding ratio limits
- Per-file selection and staged priority (high files finish first)
- Categories (with optional per-category save folders) and tags
- Search, status/category/tag filters, sorting, live speed graph
- RSS auto-download with title filters
- Watched folder for `.torrent` files
- Create torrents from files/folders and seed them
- Desktop notifications on completion / RSS adds
- Clean liquid-glass interface (solid panels, no backdrop blur — safe on
  old graphics under WebKitGTK), responsive down to phone width
- One codebase for **Linux (x86_64 + ARM64), Windows, macOS and Android**

## Install

Grab the file for your platform from the
[latest GitHub Release](../../releases/latest).

### Linux

- **`.deb`** (Debian / Ubuntu / Linux Mint, x86_64):
  ```sh
  sudo apt install ./GlassTorrent_0.2.5_amd64.deb
  ```
- **`.deb` ARM64** (Raspberry Pi with a 64-bit OS / arm64 Debian/Ubuntu):
  ```sh
  sudo apt install ./GlassTorrent_0.2.5_arm64.deb
  ```
- **`.AppImage`** (any distro, portable — `_amd64` for x86_64,
  `_aarch64` for ARM64):
  ```sh
  chmod +x GlassTorrent_0.2.5_amd64.AppImage
  ./GlassTorrent_0.2.5_amd64.AppImage
  ```
  Linux builds (both architectures) are made on Ubuntu 22.04, so they
  run on anything with glibc 2.35 or newer (including noble-based
  Linux Mint and current Raspberry Pi OS 64-bit). The `.deb` pulls in
  WebKitGTK 4.1 from your distro; on a Pi, download performance and
  UI speed depend on the model/storage — it has not been hardware-
  tested on every Pi yet, so please report how it runs.

### Windows

Download the NSIS **`.exe`** installer (recommended) or the **`.msi`**, then
run it. See the SmartScreen note under [Signing caveats](#signing-caveats).

### macOS

Download the universal **`.dmg`** (works on both Intel and Apple Silicon),
open it, and drag **GlassTorrent** into Applications. See the Gatekeeper
note under [Signing caveats](#signing-caveats).

### Android

Download the **`.apk`** from the release and open it on your phone — you'll
need to allow installing apps from your browser/files app when Android asks.
See the debug-signing note under [Signing caveats](#signing-caveats).

## Signing caveats

GlassTorrent's builds are not yet code-signed with paid certificates, so
your OS will warn you the first time. This is expected for now:

- **Windows (unsigned):** SmartScreen may say *"Windows protected your PC"*.
  Click **More info → Run anyway**.
- **macOS (unsigned, not notarised):** Gatekeeper may refuse to open the app
  on double-click. **Right-click (or Control-click) GlassTorrent → Open**,
  then confirm. You only need to do this once.
- **Android (stable release key):** from v0.2.1 the APK is signed with a
  stable GlassTorrent release key, so later versions update over the top.
  v0.2.0 and earlier used an ephemeral CI key, so updating from those to
  v0.2.1+ needs **one uninstall first** ("App not installed" otherwise),
  then install v0.2.1 or later. Downloaded files are not touched by uninstalling,
  but app settings and torrent state may be reset.

Only download GlassTorrent from this repository's Releases page.

## Build from source

### Prerequisites

- [Rust](https://rustup.rs/) (stable)
- [Node.js](https://nodejs.org/) 18+ (for the Tauri CLI)
- Python 3 with Pillow (`pip install pillow`) — generates the app icon
- Platform dependencies from the
  [Tauri prerequisites guide](https://v2.tauri.app/start/prerequisites/);
  on Debian/Ubuntu/Mint that's:
  ```sh
  sudo apt install libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf
  ```

### Desktop

Icons are generated rather than committed, so generate them first:

```sh
npm install
python3 scripts/make_icons.py          # draws src-tauri/app-icon.png (1024×1024)
npx tauri icon src-tauri/app-icon.png  # fans it out into src-tauri/icons/

npx tauri dev      # run in development
npx tauri build    # produce installers for your OS
```

On Linux, `npx tauri build --bundles deb,appimage` builds just those two.

### Android

You also need Java 17 and the Android SDK + NDK 26 (via Android Studio or
`sdkmanager`), with `ANDROID_HOME` and `NDK_HOME` set:

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi \
                  i686-linux-android x86_64-linux-android
npx tauri android init --ci --skip-targets-install
npx tauri android build --apk --debug   # debug-signed local APK
```

The APK lands under `src-tauri/gen/android/app/build/outputs/apk/`.

### Tests

```sh
cargo test -p glass-core   # core engine logic, no GUI needed
node --check src/main.js   # frontend syntax check
```

CI runs both on every push/PR, plus a Linux bundle build. Pushing a `v*`
tag builds and publishes Linux, Windows, macOS and Android artifacts to a
GitHub Release automatically.

## Architecture

```
GlassTorrent/
├── src/                  # Frontend: vanilla HTML/CSS/JS (liquid-glass UI)
├── src-tauri/            # Tauri v2 shell: window, commands, bundling config
├── crates/
│   └── glass-core/       # Torrent engine/session logic, GUI-independent
├── scripts/
│   └── make_icons.py     # Pillow script that draws the droplet app icon
└── .github/workflows/    # CI (tests + Linux build) and release (all platforms)
```

- **`crates/glass-core`** holds the torrent logic as a plain Rust library,
  so it can be unit-tested (`cargo test -p glass-core`) without building
  the GUI.
- **`src-tauri`** is the thin Tauri shell: it owns the window, exposes
  commands to the frontend, and forwards torrent state/events.
- **`src`** is deliberately framework-free vanilla JS/CSS — the glass look
  comes from CSS gradients and solid translucent panels (no backdrop
blur, which glitches on old Intel graphics under WebKitGTK), keeping the
  bundle tiny.

## Legal use

GlassTorrent is a general-purpose BitTorrent client. Only download and
share content you have the legal right to — for example Linux ISOs, open
datasets, public-domain media, or your own files. You are responsible for
what you transfer with it and for complying with the laws where you live.
