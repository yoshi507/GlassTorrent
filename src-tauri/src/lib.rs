use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use glass_core::{AddOpts, Engine, Settings};
use tauri::{Emitter, Manager, State};
use tauri_plugin_notification::NotificationExt;

struct AppState {
    // None if the engine failed to start: the UI must still load and
    // show the error instead of the app crashing instantly.
    engine: Option<Arc<Engine>>,
    startup_error: Option<String>,
}

impl AppState {
    fn engine(&self) -> CmdResult<Arc<Engine>> {
        self.engine.clone().ok_or_else(|| {
            format!(
                "GlassTorrent engine failed to start: {}",
                self.startup_error.as_deref().unwrap_or("unknown error")
            )
        })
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
            // Engine startup is async; block setup briefly so commands
            // never race an uninitialised session. A failure here must
            // NOT panic (that was the v0.1.1 Android instant crash):
            // log it, keep the UI alive, and surface it via commands.
            let engine_result =
                tauri::async_runtime::block_on(Engine::new(data_dir.clone(), download_dir));
            let (engine, startup_error) = match engine_result {
                Ok(engine) => (Some(engine), None),
                Err(e) => {
                    let msg = format!("{e:#}");
                    eprintln!("GlassTorrent: engine failed to start: {msg}");
                    let _ = std::fs::write(
                        data_dir.join("startup-error.log"),
                        format!("engine failed to start: {msg}\n"),
                    );
                    (None, Some(msg))
                }
            };
            app.manage(AppState {
                engine: engine.clone(),
                startup_error,
            });

            if let Some(engine) = engine {
                // Housekeeping loop: queue/ratio/priority every 2s,
                // watched folder every 10s, RSS every 15 minutes.
                tauri::async_runtime::spawn(async move {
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
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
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
