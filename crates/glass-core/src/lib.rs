//! GlassTorrent engine.
//!
//! Wraps a librqbit [`Session`] (DHT, trackers, peer exchange and LSD come
//! from librqbit itself) and adds the client-level features a desktop/mobile
//! BitTorrent client needs: persisted settings, categories/tags, a download
//! queue with active limits, seeding ratio limits, staged per-file priority,
//! RSS auto-download and a watched folder.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, CreateTorrentOptions, DhtSessionConfig,
    ListenerMode, ListenerOptions, Session, SessionOptions, SessionPersistenceConfig,
    TorrentStatsState,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

// ---------------------------------------------------------------- settings

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Category {
    pub name: String,
    /// Optional per-category save folder. Empty = default download dir.
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub download_dir: String,
    pub listen_port: u16,
    /// 0 = unlimited.
    pub download_limit_kbps: u32,
    pub upload_limit_kbps: u32,
    pub max_active_downloads: usize,
    pub max_active_seeds: usize,
    pub enable_dht: bool,
    pub enable_trackers: bool,
    pub watched_folder: String,
    pub notifications: bool,
    pub default_ratio_limit: Option<f64>,
    /// Extra trackers added to every torrent, one per line.
    pub extra_trackers: String,
    pub peer_limit: usize,
    pub categories: Vec<Category>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: String::new(),
            listen_port: 6881,
            download_limit_kbps: 0,
            upload_limit_kbps: 0,
            max_active_downloads: 3,
            max_active_seeds: 5,
            enable_dht: true,
            enable_trackers: true,
            watched_folder: String::new(),
            notifications: true,
            default_ratio_limit: None,
            extra_trackers: String::new(),
            peer_limit: 200,
            categories: vec![
                Category {
                    name: "Movies".into(),
                    path: String::new(),
                },
                Category {
                    name: "Music".into(),
                    path: String::new(),
                },
                Category {
                    name: "Games".into(),
                    path: String::new(),
                },
                Category {
                    name: "Software".into(),
                    path: String::new(),
                },
                Category {
                    name: "Books".into(),
                    path: String::new(),
                },
            ],
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
    fn limits(&self) -> LimitsConfig {
        LimitsConfig {
            download_bps: NonZeroU32::new(self.download_limit_kbps.saturating_mul(1024)),
            upload_bps: NonZeroU32::new(self.upload_limit_kbps.saturating_mul(1024)),
        }
    }
    fn extra_tracker_list(&self) -> Vec<String> {
        self.extra_trackers
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }
}

/// Well-known public trackers added to EVERY torrent (on top of any
/// trackers in the torrent/magnet and the user's extra trackers).
/// Without these, a magnet link with no tr= parameters relies on DHT
/// alone for peer discovery, which can stall at 0 peers for a long
/// time on mobile networks (the Android "nothing downloads, no error"
/// report on v0.2.2).
pub const DEFAULT_TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://tracker.bittor.pw:1337/announce",
    "udp://public.popcorn-tracker.org:6969/announce",
    "udp://tracker.dler.org:6969/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://open.demonii.com:1337/announce",
    "https://tracker.tamersunion.org:443/announce",
    "http://tracker.openbittorrent.com:80/announce",
];

/// Explicit DHT bootstrap nodes (hostnames resolve on Android via the
/// system resolver; librqbit's built-in defaults are the same family,
/// but naming them here makes the config visible in diagnostics).
pub const DHT_BOOTSTRAP: &[&str] = &[
    "router.bittorrent.com:6881",
    "dht.transmissionbt.com:6881",
    "router.utorrent.com:6881",
    "dht.libtorrent.org:25401",
];

// ------------------------------------------------------------------- store

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TorrentMeta {
    pub category: String,
    pub tags: Vec<String>,
    pub queue_pos: i64,
    pub ratio_limit: Option<f64>,
    /// file index -> "high" | "normal" | "low" | "skip"
    pub file_priorities: HashMap<usize, String>,
    pub added_at: u64,
    /// User explicitly paused it; queue manager must not auto-resume.
    pub user_paused: bool,
    pub completed_notified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RssFeed {
    pub id: String,
    pub url: String,
    /// Case-insensitive substring filter; empty = accept all.
    pub filter: String,
    pub category: String,
    pub last_checked: u64,
    pub last_error: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    meta: HashMap<String, TorrentMeta>, // info_hash hex -> meta
    rss_feeds: Vec<RssFeed>,
    rss_seen: HashSet<String>,
    watched_seen: HashSet<String>,
    next_queue_pos: i64,
}

impl Store {
    fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    fn save(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, serde_json::to_string_pretty(self).unwrap_or_default());
    }
}

// ------------------------------------------------------------------- views

#[derive(Debug, Clone, Serialize)]
pub struct FileView {
    pub index: usize,
    pub path: String,
    pub size: u64,
    pub progress: u64,
    pub selected: bool,
    pub priority: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TorrentView {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
    pub state: String,
    pub progress_bytes: u64,
    pub total_bytes: u64,
    pub uploaded_bytes: u64,
    pub down_bps: u64,
    pub up_bps: u64,
    pub eta_secs: Option<u64>,
    pub peers: u32,
    pub seeders: u32,
    pub finished: bool,
    pub category: String,
    pub tags: Vec<String>,
    pub queue_pos: i64,
    pub ratio_limit: Option<f64>,
    pub output_folder: String,
    pub error: Option<String>,
    /// Plain-words status, e.g. why nothing is moving yet.
    pub status_detail: String,
    pub added_at: u64,
    pub files: Vec<FileView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectResult {
    pub name: String,
    pub info_hash: String,
    pub total_bytes: u64,
    pub files: Vec<FileView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlobalStats {
    pub down_bps: u64,
    pub up_bps: u64,
    pub peers: u32,
    pub seeders: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct StateView {
    pub torrents: Vec<TorrentView>,
    pub settings: Settings,
    pub rss_feeds: Vec<RssFeed>,
    pub stats: GlobalStats,
    pub categories: Vec<Category>,
    pub diagnostics: Diagnostics,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostics {
    pub version: String,
    pub download_dir: String,
    pub listen_port: Option<u16>,
    pub dht_enabled: bool,
    pub trackers_enabled: bool,
    pub default_trackers: usize,
    pub log_path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineEvent {
    pub kind: String, // "completed" | "added" | "rss" | "error"
    pub title: String,
    pub body: String,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ------------------------------------------------------------------ engine

pub struct Engine {
    session: Arc<Session>,
    settings: Mutex<Settings>,
    store: Mutex<Store>,
    data_dir: PathBuf,
    download_dir: PathBuf,
    /// info_hash -> (progress_bytes, unix secs when progress last changed)
    progress_seen: Mutex<HashMap<String, (u64, u64)>>,
}

pub struct AddOpts {
    pub category: String,
    pub tags: Vec<String>,
    pub paused: bool,
    pub only_files: Option<Vec<usize>>,
    pub initial_peers: Option<Vec<SocketAddr>>,
}

impl Default for AddOpts {
    fn default() -> Self {
        Self {
            category: String::new(),
            tags: Vec::new(),
            paused: false,
            only_files: None,
            initial_peers: None,
        }
    }
}

fn ensure_writable_dir(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".glasstorrent-write-probe");
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Human-readable rejection for inputs that cannot be a torrent — most
/// importantly a torrent website / search page URL (e.g. bitsearch.eu)
/// pasted instead of a magnet link or direct .torrent URL.
/// Returns None when the source looks addable.
pub fn validate_source(source: &str) -> Option<String> {
    let src = source.trim();
    if src.is_empty() {
        return Some(
            "Paste a magnet link, a direct .torrent URL, an info-hash, or choose a .torrent file."
                .into(),
        );
    }
    let lower = src.to_ascii_lowercase();
    if lower.starts_with("magnet:?") {
        return if lower.contains("xt=urn:btih:") {
            None
        } else {
            Some("That magnet link has no info-hash (xt=urn:btih:…). Copy the full magnet link from the site.".into())
        };
    }
    if src.len() == 40 && src.chars().all(|c| c.is_ascii_hexdigit()) {
        return None; // bare info-hash
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let path = lower.split(['?', '#']).next().unwrap_or("");
        if path.ends_with(".torrent") || lower.contains(".torrent?") {
            return None;
        }
        let host = src
            .split("://")
            .nth(1)
            .unwrap_or("")
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("that site")
            .trim_start_matches("www.");
        return Some(format!(
            "“{host}” is a website, not a torrent. GlassTorrent cannot add a torrent site or search page. \
             Open the result on {host}, copy its magnet link (starts with magnet:?xt=urn:btih:) or download \
             its .torrent file, then paste or choose it here. For legal torrents, try the Discover tab."
        ));
    }
    // Bare domain like bitsearch.eu or bitsearch.eu/search?q=…
    let first = src.split('/').next().unwrap_or("");
    if first.contains('.')
        && !lower.ends_with(".torrent")
        && first
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && first
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
        && !Path::new(src).exists()
    {
        return Some(format!(
            "“{first}” looks like a website address, not a torrent. Paste a magnet link \
             (starts with magnet:?xt=urn:btih:) or a direct .torrent file URL instead."
        ));
    }
    None
}

impl Engine {
    /// `data_dir` holds settings/store/session persistence.
    /// `default_download_dir` is used when settings has no download_dir.
    pub async fn new(data_dir: PathBuf, default_download_dir: PathBuf) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&data_dir)?;
        let settings = Settings::load(&data_dir.join("settings.json"));
        let download_dir = if settings.download_dir.trim().is_empty() {
            default_download_dir
        } else {
            PathBuf::from(settings.download_dir.trim())
        };
        // Android scoped storage makes the public Download folder
        // unwritable without a permission this app does not hold. Never
        // hand librqbit a folder we cannot actually write to: probe it
        // and fall back to app-private storage.
        let download_dir = if ensure_writable_dir(&download_dir) {
            download_dir
        } else {
            let fallback = data_dir.join("Downloads");
            let _ = ensure_writable_dir(&fallback);
            fallback
        };

        let mut listener = ListenerOptions::default();
        // TCP + uTP: outgoing uTP needs the listener's uTP socket, and
        // many peers (especially behind NAT / on mobile) are reachable
        // over uTP when TCP connect fails. TCP-only could leave a
        // torrent sitting at 0 peers with no error.
        listener.mode = ListenerMode::TcpAndUtp;
        listener.listen_addr = (std::net::Ipv4Addr::UNSPECIFIED, settings.listen_port).into();
        // UPnP/LSD use multicast, which Android gates behind extra
        // permissions; they must never be able to kill startup there.
        listener.enable_upnp_port_forwarding = !cfg!(target_os = "android");

        let mut trackers: HashSet<url::Url> = settings
            .extra_tracker_list()
            .iter()
            .filter_map(|t| url::Url::parse(t).ok())
            .collect();
        if settings.enable_trackers {
            for t in DEFAULT_TRACKERS {
                if let Ok(u) = url::Url::parse(t) {
                    trackers.insert(u);
                }
            }
        }

        // DHT persistence must be OFF: librqbit's default persistence
        // config resolves an OS configuration directory, which does
        // not exist on Android, so session creation failed there and
        // the app crashed instantly on launch (v0.1.1). DHT itself
        // still runs; only routing-table persistence is skipped.
        let make_opts = |safe_mode: bool| SessionOptions {
            dht: if settings.enable_dht && !safe_mode {
                Some(DhtSessionConfig {
                    bootstrap_addrs: Some(
                        DHT_BOOTSTRAP.iter().map(|a| a.to_string()).collect(),
                    ),
                    port: None,
                    persistence: None,
                })
            } else {
                None
            },
            disable_trackers: !settings.enable_trackers,
            disable_local_service_discovery: cfg!(target_os = "android") || safe_mode,
            ipv4_only: cfg!(target_os = "android"),
            fastresume: true,
            persistence: Some(SessionPersistenceConfig::Json {
                folder: Some(data_dir.join("session")),
            }),
            listen: if safe_mode {
                None
            } else {
                Some(listener.clone())
            },
            ratelimits: settings.limits(),
            trackers: trackers.clone(),
            peer_limit: Some(settings.peer_limit.max(10)),
            client_name_and_version: Some(format!("GlassTorrent {}", env!("CARGO_PKG_VERSION"))),
            ..Default::default()
        };
        let session = match Session::new_with_opts(download_dir.clone(), make_opts(false)).await {
            Ok(session) => session,
            Err(first) => {
                eprintln!("GlassTorrent: session start failed ({first:#}); retrying in safe mode");
                Session::new_with_opts(download_dir.clone(), make_opts(true))
                    .await
                    .context("starting torrent session (safe mode)")?
            }
        };
        let store = Store::load(&data_dir.join("store.json"));
        let engine = Arc::new(Self {
            session,
            settings: Mutex::new(settings),
            store: Mutex::new(store),
            data_dir,
            download_dir,
            progress_seen: Mutex::new(HashMap::new()),
        });
        {
            let st = engine.settings.lock().await.clone();
            engine.log(&format!(
                "engine started version={} download_dir={} listen_port={:?} dht={} trackers={} default_trackers={}",
                env!("CARGO_PKG_VERSION"),
                engine.download_dir.display(),
                engine.listen_port(),
                st.enable_dht,
                st.enable_trackers,
                DEFAULT_TRACKERS.len(),
            ));
        }
        Ok(engine)
    }

    pub fn listen_port(&self) -> Option<u16> {
        self.session.listen_addr().map(|a| a.port())
    }

    pub fn log_path(&self) -> PathBuf {
        self.data_dir.join("glasstorrent.log")
    }

    /// Append one timestamped line to glasstorrent.log in the data dir
    /// (kept small: truncated back when it grows past ~256 KiB).
    pub fn log(&self, msg: &str) {
        use std::io::Write;
        let path = self.log_path();
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() > 256 * 1024 {
                let _ = std::fs::write(&path, "");
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(f, "[{}] {msg}", now_secs());
        }
        eprintln!("GlassTorrent: {msg}");
    }

    async fn save_store(&self) {
        let store = self.store.lock().await;
        store.save(&self.data_dir.join("store.json"));
    }

    pub async fn settings(&self) -> Settings {
        self.settings.lock().await.clone()
    }

    pub async fn save_settings(&self, settings: Settings) -> Result<()> {
        settings.save(&self.data_dir.join("settings.json"))?;
        // Live-apply speed limits; listen port / DHT apply on next start.
        let limits = settings.limits();
        self.session
            .ratelimits
            .set_download_bps(limits.download_bps);
        self.session.ratelimits.set_upload_bps(limits.upload_bps);
        *self.settings.lock().await = settings;
        Ok(())
    }

    fn output_for_category(&self, settings: &Settings, category: &str) -> Option<String> {
        settings
            .categories
            .iter()
            .find(|c| c.name == category && !c.path.trim().is_empty())
            .map(|c| c.path.clone())
    }

    async fn add_internal(&self, add: AddTorrent<'_>, opts: AddOpts) -> Result<TorrentView> {
        let settings = self.settings.lock().await.clone();
        let add_opts = AddTorrentOptions {
            paused: opts.paused,
            only_files: opts.only_files.clone(),
            overwrite: true,
            output_folder: self.output_for_category(&settings, &opts.category),
            initial_peers: opts.initial_peers.clone(),
            ..Default::default()
        };
        let resp = self
            .session
            .add_torrent(add, Some(add_opts))
            .await
            .context("adding torrent")?;
        let handle = match resp {
            AddTorrentResponse::Added(_, h) => h,
            AddTorrentResponse::AlreadyManaged(_, h) => h,
            AddTorrentResponse::ListOnly(_) => anyhow::bail!("unexpected list-only response"),
        };
        let hash = handle.info_hash().as_string();
        {
            let mut store = self.store.lock().await;
            let pos = store.next_queue_pos;
            store.next_queue_pos += 1;
            let meta = store.meta.entry(hash).or_insert_with(|| TorrentMeta {
                added_at: now_secs(),
                queue_pos: pos,
                ratio_limit: settings.default_ratio_limit,
                ..Default::default()
            });
            if !opts.category.is_empty() {
                meta.category = opts.category.clone();
            }
            if !opts.tags.is_empty() {
                meta.tags = opts.tags.clone();
            }
            meta.user_paused = opts.paused;
        }
        self.save_store().await;
        let view = self.view_of(&handle).await;
        self.log(&format!(
            "torrent added id={} hash={} name={:?} state={} total={} peers={} paused={}",
            view.id, view.info_hash, view.name, view.state, view.total_bytes, view.peers,
            opts.paused
        ));
        Ok(view)
    }

    /// Magnet link, http(s) .torrent URL, bare info-hash, or local .torrent path.
    pub async fn add_source(&self, source: &str, opts: AddOpts) -> Result<TorrentView> {
        let source = source.trim();
        if let Some(problem) = validate_source(source) {
            anyhow::bail!("{problem}");
        }
        if source.starts_with("magnet:")
            || source.starts_with("http://")
            || source.starts_with("https://")
        {
            self.add_internal(AddTorrent::from_url(source.to_string()), opts)
                .await
        } else if Path::new(source).exists() {
            let bytes = std::fs::read(source).context("reading .torrent file")?;
            self.add_internal(AddTorrent::from_bytes(bytes), opts).await
        } else if source.len() == 40 && source.chars().all(|c| c.is_ascii_hexdigit()) {
            self.add_internal(
                AddTorrent::from_url(format!("magnet:?xt=urn:btih:{source}")),
                opts,
            )
            .await
        } else {
            anyhow::bail!("not a magnet link, URL, info-hash or existing .torrent path")
        }
    }

    pub async fn add_bytes(&self, bytes: Vec<u8>, opts: AddOpts) -> Result<TorrentView> {
        self.add_internal(AddTorrent::from_bytes(bytes), opts).await
    }

    async fn inspect_internal(&self, add: AddTorrent<'_>) -> Result<InspectResult> {
        let resp = self
            .session
            .add_torrent(
                add,
                Some(AddTorrentOptions {
                    list_only: true,
                    ..Default::default()
                }),
            )
            .await
            .context("inspecting torrent")?;
        match resp {
            AddTorrentResponse::ListOnly(r) => {
                let files = r
                    .info
                    .iter_file_details()
                    .enumerate()
                    .map(|(index, fd)| FileView {
                        index,
                        path: fd.filename.to_string(),
                        size: fd.len,
                        progress: 0,
                        selected: true,
                        priority: "normal".into(),
                    })
                    .collect::<Vec<_>>();
                Ok(InspectResult {
                    name: r.info.name().map(|n| n.into_owned()).unwrap_or_default(),
                    info_hash: r.info_hash.as_string(),
                    total_bytes: files.iter().map(|f| f.size).sum(),
                    files,
                })
            }
            _ => anyhow::bail!("torrent already in session; see torrent list"),
        }
    }

    pub async fn inspect_source(&self, source: &str) -> Result<InspectResult> {
        let source = source.trim();
        if let Some(problem) = validate_source(source) {
            anyhow::bail!("{problem}");
        }
        if Path::new(source).exists() && !source.starts_with("magnet:") {
            let bytes = std::fs::read(source)?;
            self.inspect_internal(AddTorrent::from_bytes(bytes)).await
        } else {
            self.inspect_internal(AddTorrent::from_url(source.to_string()))
                .await
        }
    }

    pub async fn inspect_bytes(&self, bytes: Vec<u8>) -> Result<InspectResult> {
        self.inspect_internal(AddTorrent::from_bytes(bytes)).await
    }

    async fn view_of(&self, handle: &Arc<librqbit::ManagedTorrent>) -> TorrentView {
        let stats = handle.stats();
        let hash = handle.info_hash().as_string();
        let store = self.store.lock().await;
        let meta = store.meta.get(&hash).cloned().unwrap_or_default();
        drop(store);
        let only = handle.only_files();
        let files = handle
            .with_metadata(|m| {
                m.file_infos
                    .iter()
                    .enumerate()
                    .map(|(index, fi)| FileView {
                        index,
                        path: fi.relative_filename.to_string_lossy().into_owned(),
                        size: fi.len,
                        progress: stats.file_progress.get(index).copied().unwrap_or(0),
                        selected: only.as_ref().map(|o| o.contains(&index)).unwrap_or(true),
                        priority: meta
                            .file_priorities
                            .get(&index)
                            .cloned()
                            .unwrap_or_else(|| "normal".into()),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let (down_bps, up_bps, eta_secs, peers, seeders) = match &stats.live {
            Some(live) => (
                live.download_speed.as_bytes(),
                live.upload_speed.as_bytes(),
                if live.download_speed.as_bytes() > 0 && stats.total_bytes > stats.progress_bytes {
                    Some(
                        (stats.total_bytes - stats.progress_bytes) / live.download_speed.as_bytes(),
                    )
                } else {
                    None
                },
                live.snapshot.peer_stats.live,
                live.snapshot.peer_stats.live_seeders,
            ),
            None => (0, 0, None, 0, 0),
        };
        // Plain-words status so a stalled torrent never looks like
        // "nothing happens, no error": name the stage it is stuck at.
        let state_str = match stats.state {
            TorrentStatsState::Initializing { .. } => "initializing",
            TorrentStatsState::Live => {
                if stats.finished { "seeding" } else { "downloading" }
            }
            TorrentStatsState::Paused => "paused",
            TorrentStatsState::Error => "error",
        };
        let now = now_secs();
        let age = now.saturating_sub(meta.added_at);
        let stall_secs = {
            let mut seen = self.progress_seen.lock().await;
            let entry = seen.entry(hash.clone()).or_insert((stats.progress_bytes, now));
            if entry.0 != stats.progress_bytes {
                *entry = (stats.progress_bytes, now);
            }
            now.saturating_sub(entry.1)
        };
        let status_detail = if let Some(e) = &stats.error {
            format!("Error: {e}")
        } else if state_str == "paused" {
            "Paused".into()
        } else if stats.finished {
            "Complete — seeding".into()
        } else if state_str == "initializing" && peers == 0 && age > 20 {
            format!(
                "Waiting for metadata — no peers found yet after {age}s. DHT and trackers are still searching; check the connection, or try a torrent with more seeders."
            )
        } else if state_str == "initializing" {
            "Resolving metadata from peers…".into()
        } else if peers == 0 && stall_secs > 30 {
            format!(
                "No peers connected for {stall_secs}s — DHT/trackers still searching. This torrent may have no seeders online, or the network is blocking peer connections."
            )
        } else if down_bps == 0 && stall_secs > 60 {
            format!(
                "Connected to {peers} peer(s) but no data for {stall_secs}s — seeders may be slow or gone."
            )
        } else if down_bps > 0 {
            "Downloading".into()
        } else {
            "Connecting to peers…".into()
        };
        TorrentView {
            id: handle.id(),
            info_hash: hash,
            name: handle
                .name()
                .unwrap_or_else(|| "Resolving metadata…".into()),
            state: state_str.into(),
            progress_bytes: stats.progress_bytes,
            total_bytes: stats.total_bytes,
            uploaded_bytes: stats.uploaded_bytes,
            down_bps,
            up_bps,
            eta_secs,
            peers,
            seeders,
            finished: stats.finished,
            category: meta.category,
            tags: meta.tags,
            queue_pos: meta.queue_pos,
            ratio_limit: meta.ratio_limit,
            output_folder: handle.output_folder().to_string_lossy().into_owned(),
            error: stats.error,
            status_detail,
            added_at: meta.added_at,
            files,
        }
    }

    pub async fn state(&self) -> StateView {
        let handles: Vec<_> = self
            .session
            .with_torrents(|it| it.map(|(_, h)| h.clone()).collect());
        let mut torrents = Vec::new();
        for h in &handles {
            torrents.push(self.view_of(h).await);
        }
        torrents.sort_by_key(|t| t.queue_pos);
        let stats = GlobalStats {
            down_bps: torrents.iter().map(|t| t.down_bps).sum(),
            up_bps: torrents.iter().map(|t| t.up_bps).sum(),
            peers: torrents.iter().map(|t| t.peers).sum(),
            seeders: torrents.iter().map(|t| t.seeders).sum(),
        };
        let settings = self.settings.lock().await.clone();
        let rss_feeds = self.store.lock().await.rss_feeds.clone();
        let diagnostics = Diagnostics {
            version: env!("CARGO_PKG_VERSION").into(),
            download_dir: self.download_dir.to_string_lossy().into_owned(),
            listen_port: self.listen_port(),
            dht_enabled: settings.enable_dht,
            trackers_enabled: settings.enable_trackers,
            default_trackers: if settings.enable_trackers {
                DEFAULT_TRACKERS.len()
            } else {
                0
            },
            log_path: self.log_path().to_string_lossy().into_owned(),
        };
        StateView {
            categories: settings.categories.clone(),
            torrents,
            settings,
            rss_feeds,
            stats,
            diagnostics,
        }
    }

    fn handle(&self, id: usize) -> Result<Arc<librqbit::ManagedTorrent>> {
        self.session.get(id.into()).context("no such torrent")
    }

    pub async fn pause(&self, id: usize) -> Result<()> {
        let h = self.handle(id)?;
        self.session.pause(&h).await?;
        let mut store = self.store.lock().await;
        if let Some(m) = store.meta.get_mut(&h.info_hash().as_string()) {
            m.user_paused = true;
        }
        drop(store);
        self.save_store().await;
        Ok(())
    }

    pub async fn resume(&self, id: usize) -> Result<()> {
        let h = self.handle(id)?;
        {
            let mut store = self.store.lock().await;
            if let Some(m) = store.meta.get_mut(&h.info_hash().as_string()) {
                m.user_paused = false;
                m.completed_notified = m.completed_notified && h.stats().finished;
            }
        }
        self.save_store().await;
        self.session.unpause(&h).await
    }

    pub async fn pause_all(&self) {
        let ids: Vec<usize> = self
            .session
            .with_torrents(|it| it.map(|(id, _)| id).collect());
        for id in ids {
            let _ = self.pause(id).await;
        }
    }

    pub async fn resume_all(&self) {
        let ids: Vec<usize> = self
            .session
            .with_torrents(|it| it.map(|(id, _)| id).collect());
        for id in ids {
            let _ = self.resume(id).await;
        }
    }

    pub async fn remove(&self, id: usize, delete_files: bool) -> Result<()> {
        let h = self.handle(id)?;
        let hash = h.info_hash().as_string();
        self.session.delete(id.into(), delete_files).await?;
        self.store.lock().await.meta.remove(&hash);
        self.save_store().await;
        Ok(())
    }

    pub async fn set_only_files(&self, id: usize, only_files: Vec<usize>) -> Result<()> {
        let h = self.handle(id)?;
        let set: HashSet<usize> = only_files.into_iter().collect();
        self.session.update_only_files(&h, &set).await
    }

    pub async fn set_file_priorities(
        &self,
        id: usize,
        priorities: Vec<(usize, String)>,
    ) -> Result<()> {
        let h = self.handle(id)?;
        {
            let mut store = self.store.lock().await;
            let meta = store.meta.entry(h.info_hash().as_string()).or_default();
            for (idx, prio) in priorities {
                if prio == "normal" {
                    meta.file_priorities.remove(&idx);
                } else {
                    meta.file_priorities.insert(idx, prio);
                }
            }
        }
        self.save_store().await;
        self.apply_staged_priority(&h).await;
        Ok(())
    }

    /// Staged priority: while any "high" file is incomplete only high files
    /// download; then normal; "low" last; "skip" never.
    async fn apply_staged_priority(&self, h: &Arc<librqbit::ManagedTorrent>) {
        let view = self.view_of(h).await;
        if view.files.is_empty() || view.files.iter().all(|f| f.priority == "normal") {
            return;
        }
        let incomplete = |p: &str| {
            view.files
                .iter()
                .filter(|f| f.priority == p)
                .any(|f| f.progress < f.size)
        };
        let wanted: Vec<usize> = if incomplete("high") {
            view.files
                .iter()
                .filter(|f| f.priority == "high")
                .map(|f| f.index)
                .collect()
        } else if incomplete("normal") {
            view.files
                .iter()
                .filter(|f| f.priority == "high" || f.priority == "normal")
                .map(|f| f.index)
                .collect()
        } else {
            view.files
                .iter()
                .filter(|f| f.priority != "skip")
                .map(|f| f.index)
                .collect()
        };
        let set: HashSet<usize> = wanted.into_iter().collect();
        let _ = self.session.update_only_files(h, &set).await;
    }

    pub async fn set_meta(
        &self,
        id: usize,
        category: String,
        tags: Vec<String>,
        ratio_limit: Option<f64>,
    ) -> Result<()> {
        let h = self.handle(id)?;
        {
            let mut store = self.store.lock().await;
            let meta = store.meta.entry(h.info_hash().as_string()).or_default();
            meta.category = category;
            meta.tags = tags;
            meta.ratio_limit = ratio_limit;
        }
        self.save_store().await;
        Ok(())
    }

    pub async fn move_queue(&self, id: usize, direction: &str) -> Result<()> {
        let state = self.state().await;
        let mut order: Vec<(usize, String)> = state
            .torrents
            .iter()
            .map(|t| (t.id, t.info_hash.clone()))
            .collect();
        let pos = order
            .iter()
            .position(|(tid, _)| *tid == id)
            .context("no such torrent")?;
        let swap = match direction {
            "up" if pos > 0 => pos - 1,
            "down" if pos + 1 < order.len() => pos + 1,
            _ => return Ok(()),
        };
        order.swap(pos, swap);
        {
            let mut store = self.store.lock().await;
            for (i, (_, hash)) in order.iter().enumerate() {
                if let Some(m) = store.meta.get_mut(hash) {
                    m.queue_pos = i as i64;
                }
            }
            store.next_queue_pos = order.len() as i64;
        }
        self.save_store().await;
        Ok(())
    }

    // ------------------------------------------------------------------ RSS

    pub async fn add_rss(&self, url: String, filter: String, category: String) -> Result<()> {
        let mut store = self.store.lock().await;
        store.rss_feeds.push(RssFeed {
            id: format!("{}-{}", now_secs(), url.len()),
            url,
            filter,
            category,
            last_checked: 0,
            last_error: String::new(),
        });
        drop(store);
        self.save_store().await;
        Ok(())
    }

    pub async fn remove_rss(&self, id: &str) -> Result<()> {
        self.store.lock().await.rss_feeds.retain(|f| f.id != id);
        self.save_store().await;
        Ok(())
    }

    pub async fn check_rss(&self) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        let feeds = self.store.lock().await.rss_feeds.clone();
        for feed in feeds {
            match self.check_one_feed(&feed).await {
                Ok(mut ev) => events.append(&mut ev),
                Err(e) => {
                    let mut store = self.store.lock().await;
                    if let Some(f) = store.rss_feeds.iter_mut().find(|f| f.id == feed.id) {
                        f.last_checked = now_secs();
                        f.last_error = format!("{e:#}");
                    }
                }
            }
        }
        self.save_store().await;
        events
    }

    async fn check_one_feed(&self, feed: &RssFeed) -> Result<Vec<EngineEvent>> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("GlassTorrent RSS")
            .build()?;
        let text = client
            .get(&feed.url)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        let items = parse_rss_items(&text);
        let mut events = Vec::new();
        for (title, link) in items {
            if !feed.filter.is_empty()
                && !title.to_lowercase().contains(&feed.filter.to_lowercase())
            {
                continue;
            }
            let key = format!("{}|{}", feed.id, link);
            {
                let mut store = self.store.lock().await;
                if store.rss_seen.contains(&key) {
                    continue;
                }
                store.rss_seen.insert(key);
            }
            match self
                .add_source(
                    &link,
                    AddOpts {
                        category: feed.category.clone(),
                        tags: vec!["rss".into()],
                        ..Default::default()
                    },
                )
                .await
            {
                Ok(v) => events.push(EngineEvent {
                    kind: "rss".into(),
                    title: "RSS download added".into(),
                    body: v.name,
                }),
                Err(e) => events.push(EngineEvent {
                    kind: "error".into(),
                    title: format!("RSS item failed: {title}"),
                    body: format!("{e:#}"),
                }),
            }
        }
        let mut store = self.store.lock().await;
        if let Some(f) = store.rss_feeds.iter_mut().find(|f| f.id == feed.id) {
            f.last_checked = now_secs();
            f.last_error = String::new();
        }
        Ok(events)
    }

    // --------------------------------------------------------- watched folder

    pub async fn scan_watched_folder(&self) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        let folder = self.settings.lock().await.watched_folder.clone();
        if folder.trim().is_empty() {
            return events;
        }
        let Ok(entries) = std::fs::read_dir(folder.trim()) else {
            return events;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_torrent = path
                .extension()
                .map(|e| e.eq_ignore_ascii_case("torrent"))
                .unwrap_or(false);
            if !is_torrent {
                continue;
            }
            let key = path.to_string_lossy().into_owned();
            {
                let mut store = self.store.lock().await;
                if store.watched_seen.contains(&key) {
                    continue;
                }
                store.watched_seen.insert(key);
            }
            if let Ok(bytes) = std::fs::read(&path) {
                match self
                    .add_bytes(
                        bytes,
                        AddOpts {
                            tags: vec!["watched".into()],
                            ..Default::default()
                        },
                    )
                    .await
                {
                    Ok(v) => events.push(EngineEvent {
                        kind: "added".into(),
                        title: "Watched folder torrent added".into(),
                        body: v.name,
                    }),
                    Err(e) => events.push(EngineEvent {
                        kind: "error".into(),
                        title: "Watched folder torrent failed".into(),
                        body: format!("{e:#}"),
                    }),
                }
            }
        }
        self.save_store().await;
        events
    }

    // ------------------------------------------------------------ create

    pub async fn create_torrent(
        &self,
        path: &str,
        trackers: Vec<String>,
        seed: bool,
    ) -> Result<serde_json::Value> {
        let p = Path::new(path);
        anyhow::ensure!(p.exists(), "path does not exist: {path}");
        let spawner = librqbit::spawn_utils::BlockingSpawner::new(2);
        let result = librqbit::create_torrent(
            p,
            CreateTorrentOptions {
                name: None,
                trackers: trackers.clone(),
                piece_length: None,
            },
            &spawner,
        )
        .await
        .context("creating torrent")?;
        let bytes = result.as_bytes().context("serialising torrent")?;
        let info_hash = result.info_hash().as_string();
        // Save the .torrent next to the data / in download dir.
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "torrent".into());
        let torrent_path = self.download_dir.join(format!("{name}.torrent"));
        std::fs::write(&torrent_path, &bytes).ok();
        let magnet = {
            let mut m = format!("magnet:?xt=urn:btih:{info_hash}&dn={}", urlencoding(&name));
            for t in &trackers {
                m.push_str(&format!("&tr={}", urlencoding(t)));
            }
            m
        };
        if seed {
            let parent = p.parent().map(|x| x.to_string_lossy().into_owned());
            let settings = self.settings.lock().await.clone();
            let _ = settings;
            let add_opts = AddTorrentOptions {
                overwrite: true,
                output_folder: parent,
                ..Default::default()
            };
            let _ = self
                .session
                .add_torrent(AddTorrent::from_bytes(bytes.to_vec()), Some(add_opts))
                .await;
            let mut store = self.store.lock().await;
            let pos = store.next_queue_pos;
            store.next_queue_pos += 1;
            store
                .meta
                .entry(info_hash.clone())
                .or_insert_with(|| TorrentMeta {
                    added_at: now_secs(),
                    queue_pos: pos,
                    tags: vec!["created".into()],
                    ..Default::default()
                });
            drop(store);
            self.save_store().await;
        }
        Ok(serde_json::json!({
            "info_hash": info_hash,
            "magnet": magnet,
            "torrent_path": torrent_path.to_string_lossy(),
        }))
    }

    // ------------------------------------------------------------------ tick

    /// Periodic housekeeping: queue limits, ratio limits, staged priority,
    /// completion events. RSS/watched folder run on their own slower cadence
    /// in the app loop.
    pub async fn tick(&self) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        let settings = self.settings.lock().await.clone();
        let state = self.state().await;

        // Completion + ratio limit.
        for t in &state.torrents {
            if t.finished && t.total_bytes > 0 {
                let mut store = self.store.lock().await;
                let meta = store.meta.entry(t.info_hash.clone()).or_default();
                if !meta.completed_notified {
                    meta.completed_notified = true;
                    events.push(EngineEvent {
                        kind: "completed".into(),
                        title: "Download complete".into(),
                        body: t.name.clone(),
                    });
                }
                drop(store);
                if let Some(ratio) = t.ratio_limit {
                    if ratio > 0.0
                        && (t.uploaded_bytes as f64) >= ratio * (t.total_bytes as f64)
                        && t.state == "seeding"
                    {
                        let _ = self.pause(t.id).await;
                        events.push(EngineEvent {
                            kind: "completed".into(),
                            title: "Seeding ratio reached".into(),
                            body: t.name.clone(),
                        });
                    }
                }
            }
        }
        self.save_store().await;

        // Staged file priority progression.
        let handles: Vec<_> = self
            .session
            .with_torrents(|it| it.map(|(_, h)| h.clone()).collect());
        for h in &handles {
            self.apply_staged_priority(h).await;
        }

        // Queue: at most N active downloads / seeds, in queue order.
        // Torrents the user paused stay paused.
        let user_paused: HashSet<String> = {
            let store = self.store.lock().await;
            store
                .meta
                .iter()
                .filter(|(_, m)| m.user_paused)
                .map(|(k, _)| k.clone())
                .collect()
        };
        let mut active_downloads = 0usize;
        let mut active_seeds = 0usize;
        for t in &state.torrents {
            if user_paused.contains(&t.info_hash) || t.state == "error" {
                continue;
            }
            if t.finished {
                if active_seeds < settings.max_active_seeds.max(1) {
                    active_seeds += 1;
                    if t.state == "paused" {
                        if let Ok(h) = self.handle(t.id) {
                            let _ = self.session.unpause(&h).await;
                        }
                    }
                } else if t.state == "seeding" {
                    if let Ok(h) = self.handle(t.id) {
                        let _ = self.session.pause(&h).await;
                    }
                }
            } else if active_downloads < settings.max_active_downloads.max(1) {
                active_downloads += 1;
                if t.state == "paused" {
                    if let Ok(h) = self.handle(t.id) {
                        let _ = self.session.unpause(&h).await;
                    }
                }
            } else if t.state == "downloading" || t.state == "initializing" {
                if let Ok(h) = self.handle(t.id) {
                    let _ = self.session.pause(&h).await;
                }
            }
        }
        events
    }
}

fn urlencoding(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Minimal RSS/Atom item extraction: title + magnet/torrent link.
/// Handles <link>, <enclosure url=...> and magnet URIs anywhere in an item.
pub fn parse_rss_items(xml: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for chunk in xml.split("<item").skip(1) {
        let item = chunk.split("</item>").next().unwrap_or(chunk);
        let title = extract_tag(item, "title").unwrap_or_else(|| "RSS item".into());
        let link = find_magnet(item)
            .or_else(|| extract_attr(item, "enclosure", "url"))
            .or_else(|| extract_tag(item, "link"));
        if let Some(link) = link {
            let link = link.trim().to_string();
            if link.starts_with("magnet:") || link.contains(".torrent") {
                out.push((title.trim().to_string(), link));
            }
        }
    }
    if out.is_empty() {
        // Atom entries
        for chunk in xml.split("<entry").skip(1) {
            let item = chunk.split("</entry>").next().unwrap_or(chunk);
            let title = extract_tag(item, "title").unwrap_or_else(|| "RSS item".into());
            if let Some(link) = find_magnet(item).or_else(|| extract_attr(item, "link", "href")) {
                if link.starts_with("magnet:") || link.contains(".torrent") {
                    out.push((title.trim().to_string(), link));
                }
            }
        }
    }
    out
}

fn extract_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = xml.find(&open)?;
    let after = &xml[start..];
    let gt = after.find('>')?;
    let rest = &after[gt + 1..];
    let end = rest.find(&format!("</{tag}>"))?;
    let inner = rest[..end].trim();
    let inner = inner
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
        .unwrap_or(inner);
    Some(decode_entities(inner))
}

fn extract_attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let start = xml.find(&format!("<{tag}"))?;
    let after = &xml[start..];
    let end = after.find('>')?;
    let tag_text = &after[..end];
    let needle = format!("{attr}=\"");
    let astart = tag_text.find(&needle)? + needle.len();
    let rest = &tag_text[astart..];
    let aend = rest.find('"')?;
    Some(decode_entities(&rest[..aend]))
}

fn find_magnet(xml: &str) -> Option<String> {
    let start = xml.find("magnet:?")?;
    let rest = &xml[start..];
    let end = rest
        .find(|c: char| c == '"' || c == '\'' || c == '<' || c.is_whitespace())
        .unwrap_or(rest.len());
    Some(decode_entities(&rest[..end]))
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_trackers_and_dht_bootstrap_are_valid() {
        assert!(DEFAULT_TRACKERS.len() >= 8);
        for t in DEFAULT_TRACKERS {
            let u = url::Url::parse(t).unwrap_or_else(|_| panic!("bad tracker {t}"));
            assert!(matches!(u.scheme(), "udp" | "http" | "https"), "{t}");
            assert!(u.host_str().is_some(), "{t}");
        }
        assert!(DHT_BOOTSTRAP.len() >= 3);
        for a in DHT_BOOTSTRAP {
            assert!(a.contains(':'), "{a}");
        }
    }

    #[test]
    fn rss_parse_magnet_and_enclosure() {
        let xml = r#"<rss><channel>
        <item><title>Ubuntu 24.04 ISO</title><link>magnet:?xt=urn:btih:abc&amp;dn=ubuntu</link></item>
        <item><title>Other thing</title><enclosure url="https://example.com/x.torrent" type="application/x-bittorrent"/></item>
        <item><title>No torrent</title><link>https://example.com/page</link></item>
        </channel></rss>"#;
        let items = parse_rss_items(xml);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].0, "Ubuntu 24.04 ISO");
        assert!(items[0].1.starts_with("magnet:?xt=urn:btih:abc&dn="));
        assert_eq!(items[1].1, "https://example.com/x.torrent");
    }

    #[test]
    fn validate_source_rejects_websites() {
        // Website / search-page URLs get the explanatory error.
        let e = validate_source("https://bitsearch.eu/search?q=ubuntu").unwrap();
        assert!(e.contains("bitsearch.eu") && e.contains("magnet"), "{e}");
        assert!(validate_source("bitsearch.eu").unwrap().contains("website"));
        assert!(validate_source("https://example.com/page.html").is_some());
        // Real torrent sources pass.
        assert!(
            validate_source("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567")
                .is_none()
        );
        assert!(validate_source("https://releases.ubuntu.com/26.04/ubuntu.iso.torrent").is_none());
        assert!(validate_source("0123456789abcdef0123456789abcdef01234567").is_none());
        assert!(validate_source("/home/user/file.torrent").is_none());
        assert!(validate_source("magnet:?dn=no-hash").is_some());
        assert!(validate_source("").is_some());
    }

    #[test]
    fn settings_roundtrip() {
        let dir = std::env::temp_dir().join(format!("glass-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = Settings::default();
        s.download_limit_kbps = 500;
        s.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.download_limit_kbps, 500);
        assert_eq!(loaded.categories.len(), 5);
    }
}
