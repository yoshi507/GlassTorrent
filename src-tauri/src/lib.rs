use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use glass_core::{AddOpts, Engine, Settings};
use tauri::{Emitter, Manager, State};
use tauri_plugin_notification::NotificationExt;

struct AppState {
    // Engine starts asynchronously: session restore can take a while
    // (or, with a missing .torrent file, block resolving a magnet),
    // and that must never stop the UI loading. Commands report
    // "still starting" until it is ready, and the UI polls.
    engine: std::sync::RwLock<Option<Arc<Engine>>>,
    startup_error: std::sync::RwLock<Option<String>>,
}

impl AppState {
    fn engine(&self) -> CmdResult<Arc<Engine>> {
        if let Some(engine) = self.engine.read().unwrap().clone() {
            return Ok(engine);
        }
        if let Some(error) = self.startup_error.read().unwrap().clone() {
            return Err(format!("GlassTorrent engine failed to start: {error}"));
        }
        Err("GlassTorrent engine is still starting — restoring torrents, try again in a few seconds.".into())
    }
}

type CmdResult<T> = Result<T, String>;

fn err<T>(r: anyhow::Result<T>) -> CmdResult<T> {
    r.map_err(|e| format!("{e:#}"))
}

#[tauri::command(rename_all = "snake_case")]
async fn get_state(state: State<'_, AppState>) -> CmdResult<glass_core::StateView> {
    Ok(state.engine()?.state().await)
}

#[tauri::command(rename_all = "snake_case")]
async fn get_diagnostics_text(state: State<'_, AppState>) -> CmdResult<String> {
    Ok(state.engine()?.diagnostics_text().await)
}

#[tauri::command(rename_all = "snake_case")]
async fn add_torrent(
    state: State<'_, AppState>,
    source: String,
    category: String,
    tags: Vec<String>,
    paused: bool,
    only_files: Option<Vec<usize>>,
) -> CmdResult<glass_core::TorrentView> {
    err(state
        .engine()?
        .add_source(
            &source,
            AddOpts {
                category,
                tags,
                paused,
                only_files,
                initial_peers: None,
            },
        )
        .await)
}

#[tauri::command(rename_all = "snake_case")]
async fn add_torrent_bytes(
    state: State<'_, AppState>,
    name: String,
    bytes_base64: String,
    category: String,
    tags: Vec<String>,
    paused: bool,
    only_files: Option<Vec<usize>>,
) -> CmdResult<glass_core::TorrentView> {
    let _ = name;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(bytes_base64)
        .map_err(|e| e.to_string())?;
    err(state
        .engine()?
        .add_bytes(
            bytes,
            AddOpts {
                category,
                tags,
                paused,
                only_files,
                initial_peers: None,
            },
        )
        .await)
}

#[tauri::command(rename_all = "snake_case")]
async fn inspect_torrent(
    state: State<'_, AppState>,
    source: String,
) -> CmdResult<glass_core::InspectResult> {
    err(state.engine()?.inspect_source(&source).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn inspect_bytes(
    state: State<'_, AppState>,
    bytes_base64: String,
) -> CmdResult<glass_core::InspectResult> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(bytes_base64)
        .map_err(|e| e.to_string())?;
    err(state.engine()?.inspect_bytes(bytes).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn pause_torrent(state: State<'_, AppState>, id: usize) -> CmdResult<()> {
    err(state.engine()?.pause(id).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn resume_torrent(state: State<'_, AppState>, id: usize) -> CmdResult<()> {
    err(state.engine()?.resume(id).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn pause_all(state: State<'_, AppState>) -> CmdResult<()> {
    state.engine()?.pause_all().await;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn resume_all(state: State<'_, AppState>) -> CmdResult<()> {
    state.engine()?.resume_all().await;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn remove_torrent(
    state: State<'_, AppState>,
    id: usize,
    delete_files: bool,
) -> CmdResult<()> {
    err(state.engine()?.remove(id, delete_files).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn set_only_files(
    state: State<'_, AppState>,
    id: usize,
    only_files: Vec<usize>,
) -> CmdResult<()> {
    err(state.engine()?.set_only_files(id, only_files).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn set_file_priorities(
    state: State<'_, AppState>,
    id: usize,
    priorities: Vec<(usize, String)>,
) -> CmdResult<()> {
    err(state.engine()?.set_file_priorities(id, priorities).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn set_torrent_meta(
    state: State<'_, AppState>,
    id: usize,
    category: String,
    tags: Vec<String>,
    ratio_limit: Option<f64>,
) -> CmdResult<()> {
    err(state
        .engine()?
        .set_meta(id, category, tags, ratio_limit)
        .await)
}

#[tauri::command(rename_all = "snake_case")]
async fn move_queue(state: State<'_, AppState>, id: usize, direction: String) -> CmdResult<()> {
    err(state.engine()?.move_queue(id, &direction).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn save_settings(state: State<'_, AppState>, settings: Settings) -> CmdResult<()> {
    err(state.engine()?.save_settings(settings).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn add_rss(
    state: State<'_, AppState>,
    url: String,
    filter: String,
    category: String,
) -> CmdResult<()> {
    err(state.engine()?.add_rss(url, filter, category).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn remove_rss(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    err(state.engine()?.remove_rss(&id).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn check_rss_now(state: State<'_, AppState>) -> CmdResult<usize> {
    Ok(state.engine()?.check_rss().await.len())
}

#[tauri::command(rename_all = "snake_case")]
async fn create_torrent(
    state: State<'_, AppState>,
    path: String,
    trackers: Vec<String>,
    seed: bool,
) -> CmdResult<serde_json::Value> {
    err(state.engine()?.create_torrent(&path, trackers, seed).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn open_folder(state: State<'_, AppState>, id: usize) -> CmdResult<()> {
    let view = state.engine()?.state().await;
    let torrent = view
        .torrents
        .iter()
        .find(|t| t.id == id)
        .ok_or_else(|| "no such torrent".to_string())?;
    let folder = torrent.output_folder.clone();
    open_path(&folder)
}

fn open_path(path: &str) -> CmdResult<()> {
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(target_os = "android")]
    {
        let _ = path;
        return Err("Open folder is not available on Android; files are in the app download folder shown in Settings".into());
    }
    #[cfg(not(target_os = "android"))]
    {
        cmd.spawn().map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // WebKitGTK compositing/DMABUF rendering glitches into black spots
    // and noisy text on old Intel graphics (ILK, OpenGL 2.1) even with
    // plain CSS. Disable both before any WebView is created so the
    // software path paints cleanly. Respect values the user set.
    #[cfg(target_os = "linux")]
    {
        for var in [
            "WEBKIT_DISABLE_COMPOSITING_MODE",
            "WEBKIT_DISABLE_DMABUF_RENDERER",
        ] {
            if std::env::var_os(var).is_none() {
                std::env::set_var(var, "1");
            }
        }
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir: PathBuf = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| PathBuf::from(".glasstorrent"));
            // On Android the public Download folder is not writable
            // under scoped storage, so downloads live in app-private
            // storage there. Desktop keeps ~/Downloads/GlassTorrent.
            let download_dir: PathBuf = if cfg!(target_os = "android") {
                data_dir.join("Downloads")
            } else {
                app.path()
                    .download_dir()
                    .map(|d| d.join("GlassTorrent"))
                    .unwrap_or_else(|_| data_dir.join("Downloads"))
            };

            let handle = app.handle().clone();
            app.manage(AppState {
                engine: std::sync::RwLock::new(None),
                startup_error: std::sync::RwLock::new(None),
            });
            // Start the engine in the background so a slow/blocked
            // session restore never stops the UI loading. A failure
            // must NOT panic (that was the v0.1.1 Android instant
            // crash): log it and surface it via commands.
            tauri::async_runtime::spawn(async move {
                let engine_result = Engine::new(data_dir.clone(), download_dir).await;
                let engine = match engine_result {
                    Ok(engine) => engine,
                    Err(e) => {
                        let msg = format!("{e:#}");
                        eprintln!("GlassTorrent: engine failed to start: {msg}");
                        let _ = std::fs::write(
                            data_dir.join("startup-error.log"),
                            format!("engine failed to start: {msg}\n"),
                        );
                        if let Some(state) = handle.try_state::<AppState>() {
                            *state.startup_error.write().unwrap() = Some(msg);
                        }
                        return;
                    }
                };
                if let Some(state) = handle.try_state::<AppState>() {
                    *state.engine.write().unwrap() = Some(engine.clone());
                }
                // Debug-only self-test hook for the CI emulator: a
                // flag file in the data dir adds the Debian netinst
                // torrent and logs state/peers/progress for two
                // minutes, so CI can prove downloads actually move
                // on Android. Not compiled into release builds.
                #[cfg(debug_assertions)]
                {
                    let flag = data_dir.join("selftest-debian");
                    if flag.exists() {
                        let engine = engine.clone();
                        tauri::async_runtime::spawn(async move {
                            engine.log("selftest: adding Debian netinst torrent");
                            let source = "https://cdimage.debian.org/debian-cd/current/amd64/bt-cd/debian-13.8.0-amd64-netinst.iso.torrent";
                            match engine
                                .add_source(
                                    source,
                                    glass_core::AddOpts {
                                        category: "Linux ISOs".into(),
                                        tags: vec!["selftest".into()],
                                        ..Default::default()
                                    },
                                )
                                .await
                            {
                                Ok(view) => engine.log(&format!(
                                    "selftest: added id={} state={} total={}",
                                    view.id, view.state, view.total_bytes
                                )),
                                Err(e) => {
                                    engine.log(&format!("selftest: add failed: {e:#}"))
                                }
                            }
                            for i in 0..24 {
                                tokio::time::sleep(Duration::from_secs(5)).await;
                                let state = engine.state().await;
                                for t in &state.torrents {
                                    engine.log(&format!(
                                        "selftest state t={} state={} peers={} seeders={} down_bps={} progress={}/{} status={:?} error={:?}",
                                        (i + 1) * 5,
                                        t.state,
                                        t.peers,
                                        t.seeders,
                                        t.down_bps,
                                        t.progress_bytes,
                                        t.total_bytes,
                                        t.status_detail,
                                        t.error
                                    ));
                                }
                            }
                            engine.log("selftest: done");
                        });
                    }
                }
                // Housekeeping loop: queue/ratio/priority every 2s,
                // watched folder every 10s, RSS every 15 minutes.
                let mut tick_count: u64 = 0;
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    tick_count += 1;
                    let mut events = engine.tick().await;
                    if tick_count % 5 == 0 {
                        events.extend(engine.scan_watched_folder().await);
                    }
                    if tick_count % 450 == 0 {
                        events.extend(engine.check_rss().await);
                    }
                    if !events.is_empty() {
                        let notifications = engine.settings().await.notifications;
                        for ev in &events {
                            let _ = handle.emit("torrent-event", ev.clone());
                            if notifications {
                                let _ = handle
                                    .notification()
                                    .builder()
                                    .title(&ev.title)
                                    .body(&ev.body)
                                    .show();
                            }
                        }
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            get_diagnostics_text,
            add_torrent,
            add_torrent_bytes,
            inspect_torrent,
            inspect_bytes,
            pause_torrent,
            resume_torrent,
            pause_all,
            resume_all,
            remove_torrent,
            set_only_files,
            set_file_priorities,
            set_torrent_meta,
            move_queue,
            save_settings,
            add_rss,
            remove_rss,
            check_rss_now,
            create_torrent,
            open_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running GlassTorrent");
}
