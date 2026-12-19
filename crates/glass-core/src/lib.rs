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

fn expand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(rest)
                .to_string_lossy()
                .into_owned();
        }
    }
    path.to_string()
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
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
    /// Repair values that would silently stop downloads: a max-active of
    /// 0, a peer limit of 0, duplicate/blank categories, and so on.
    /// Called on every load and save so a bad settings file (or an older
    /// UI that omitted fields) can never wedge the queue.
    pub fn sanitize(mut self) -> Self {
        if self.max_active_downloads == 0 {
            self.max_active_downloads = 3;
        }
        self.max_active_downloads = self.max_active_downloads.min(50);
        if self.max_active_seeds == 0 {
            self.max_active_seeds = 5;
        }
        self.max_active_seeds = self.max_active_seeds.min(50);
        if self.peer_limit == 0 {
            self.peer_limit = 200;
        }
        self.peer_limit = self.peer_limit.clamp(10, 1000);
        self.download_dir = expand_home(self.download_dir.trim());
        self.watched_folder = expand_home(self.watched_folder.trim());
        if self.listen_port != 0 && self.listen_port < 1024 {
            self.listen_port = 6881;
        }
        if let Some(r) = self.default_ratio_limit {
            if !r.is_finite() || r < 0.0 {
                self.default_ratio_limit = None;
            }
        }
        let mut seen = HashSet::new();
        self.categories.retain(|c| {
            let name = c.name.trim();
            !name.is_empty() && seen.insert(name.to_ascii_lowercase())
        });
        if self.categories.is_empty() {
            self.categories = Settings::default().categories;
        }
        self
    }
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default()
            .sanitize()
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        atomic_write(path, serde_json::to_string_pretty(self)?.as_bytes())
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
    /// Staged priority currently owns the only_files selection.
    #[serde(default)]
    pub staged_active: bool,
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
        let _ = atomic_write(
            path,
            serde_json::to_string_pretty(self)
                .unwrap_or_default()
                .as_bytes(),
        );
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
    pub user_paused: bool,
    pub queue_paused: bool,
    pub only_files: Option<Vec<usize>>,
    pub selected_files: usize,
    pub stall_secs: u64,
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
    pub session_mode: String,
    pub platform: String,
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
    /// Torrents paused by the queue manager (not by the user).
    queue_paused: Mutex<HashSet<String>>,
    session_mode: String,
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

fn heal_session_persistence(data_dir: &Path, download_dir: &Path) {
    let path = data_dir.join("session").join("session.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let mut changed = false;
    if let Some(torrents) = value.get_mut("torrents").and_then(|t| t.as_object_mut()) {
        for torrent in torrents.values_mut() {
            if let Some(folder) = torrent
                .get("output_folder")
                .and_then(|f| f.as_str())
                .map(|f| f.to_string())
            {
                if !folder.is_empty() && !ensure_writable_dir(Path::new(&folder)) {
                    torrent["output_folder"] =
                        serde_json::Value::String(download_dir.to_string_lossy().into_owned());
                    changed = true;
                }
            }
            if torrent
                .get("only_files")
                .and_then(|f| f.as_array())
                .is_some_and(|a| a.is_empty())
            {
                torrent["only_files"] = serde_json::Value::Null;
                changed = true;
            }
        }
    }
    if changed {
        if let Ok(bytes) = serde_json::to_vec(&value) {
            let _ = atomic_write(&path, &bytes);
        }
    }
}

// ------------------------------------------------------------- trace log
// librqbit reports tracker/DHT/peer failures through `tracing`. With no
// subscriber installed those errors vanish, which is exactly how a
// torrent can sit at 0 peers with "no error". Capture them to a file in
// the data dir so Copy diagnostics can show the real reason.
struct TraceLogSubscriber {
    file: std::sync::Mutex<std::fs::File>,
}
struct FieldVisitor<'a>(&'a mut String);
impl tracing::field::Visit for FieldVisitor<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write as _;
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}
impl tracing::Subscriber for TraceLogSubscriber {
    fn enabled(&self, meta: &tracing::Metadata<'_>) -> bool {
        let target = meta.target();
        if target.starts_with("librqbit") || target.starts_with("glass_core") {
            *meta.level() <= tracing::Level::DEBUG
        } else {
            *meta.level() <= tracing::Level::WARN
        }
    }
    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        use std::io::Write as _;
        let meta = event.metadata();
        if !self.enabled(meta) {
            return;
        }
        let mut fields = String::new();
        event.record(&mut FieldVisitor(&mut fields));
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(
                f,
                "[{}] {} {}:{}",
                now_secs(),
                meta.level(),
                meta.target(),
                fields
            );
        }
    }
    fn enter(&self, _span: &tracing::span::Id) {}
    fn exit(&self, _span: &tracing::span::Id) {}
}
fn init_trace_log(data_dir: &Path) {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let path = data_dir.join("glasstorrent-trace.log");
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() > 1024 * 1024 {
                let _ = std::fs::write(&path, "");
            }
        }
        if let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = tracing::subscriber::set_global_default(TraceLogSubscriber {
                file: std::sync::Mutex::new(file),
            });
        }
    });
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
        // Dual-stack by default: forcing IPv4-only on Android skipped
        // every IPv6 peer, which on an IPv6/NAT64 mobile network is
        // 0 peers with no error. IPv4-only is now only a retry mode.
        listener.listen_addr = (std::net::Ipv6Addr::UNSPECIFIED, settings.listen_port).into();
        // UPnP/LSD use multicast, which Android gates behind extra
        // permissions; they must never be able to kill startup there.
        listener.enable_upnp_port_forwarding = !cfg!(target_os = "android");
        listener.ipv4_only = false;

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
        //
        // Retry ladder: a single startup failure must not silently
        // drop DHT *and* the listener (the old safe mode), because
        // that leaves trackers as the only peer source with no
        // incoming connections. Try, in order: full, random listen
        // port (configured port busy), no-DHT-but-listening, and only
        // then safe mode. The mode that won is logged + shown in
        // diagnostics.
        #[derive(Clone, Copy, PartialEq)]
        enum Mode {
            Full,
            RandomPort,
            Ipv4Only,
            NoDht,
            Safe,
        }
        impl Mode {
            fn label(self) -> &'static str {
                match self {
                    Mode::Full => "full (DHT + trackers + TCP/uTP listener)",
                    Mode::RandomPort => "random listen port (DHT + trackers + listener)",
                    Mode::Ipv4Only => "IPv4-only (DHT + trackers + listener)",
                    Mode::NoDht => "no DHT (trackers + listener)",
                    Mode::Safe => "safe mode (trackers only, no DHT, no listener)",
                }
            }
        }
        let make_opts = |mode: Mode| {
            let mut listener = listener.clone();
            if mode == Mode::RandomPort {
                listener.listen_addr = (std::net::Ipv6Addr::UNSPECIFIED, 0).into();
            }
            if mode == Mode::Ipv4Only {
                listener.listen_addr =
                    (std::net::Ipv4Addr::UNSPECIFIED, settings.listen_port).into();
                listener.ipv4_only = true;
            }
            SessionOptions {
                dht: if settings.enable_dht
                    && matches!(mode, Mode::Full | Mode::RandomPort | Mode::Ipv4Only)
                {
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
                disable_local_service_discovery: cfg!(target_os = "android") || mode == Mode::Safe,
                ipv4_only: mode == Mode::Ipv4Only,
                fastresume: true,
                persistence: Some(SessionPersistenceConfig::Json {
                    folder: Some(data_dir.join("session")),
                }),
                listen: if mode == Mode::Safe {
                    None
                } else {
                    Some(listener)
                },
                ratelimits: settings.limits(),
                trackers: trackers.clone(),
                peer_limit: Some(settings.peer_limit.max(10)),
                client_name_and_version: Some(format!(
                    "GlassTorrent {}",
                    env!("CARGO_PKG_VERSION")
                )),
                ..Default::default()
            }
        };
        // Heal restored session state before librqbit reads it: an
        // output folder that is no longer writable (old public
        // Android Download path, removed category folder) otherwise
        // makes the torrent silently vanish on restore, and an empty
        // only_files selection can never download.
        heal_session_persistence(&data_dir, &download_dir);
        init_trace_log(&data_dir);
        let mut session = None;
        let mut session_mode = Mode::Safe;
        let mut last_err = None;
        for mode in [
            Mode::Full,
            Mode::RandomPort,
            Mode::Ipv4Only,
            Mode::NoDht,
            Mode::Safe,
        ] {
            match Session::new_with_opts(download_dir.clone(), make_opts(mode)).await {
                Ok(s) => {
                    session = Some(s);
                    session_mode = mode;
                    break;
                }
                Err(e) => {
                    eprintln!(
                        "GlassTorrent: session start failed in {} ({e:#}); trying next mode",
                        mode.label()
                    );
                    last_err = Some(e);
                }
            }
        }
        let session = match session {
            Some(s) => s,
            None => {
                return Err(last_err
                    .unwrap_or_else(|| anyhow::anyhow!("session start failed"))
                    .context("starting torrent session"));
            }
        };
        let mut store = Store::load(&data_dir.join("store.json"));
        // Reconcile restored torrents with our meta store. A torrent
        // restored from session persistence without meta was not
        // user-paused through this app (that writes meta), so it must
        // not stay paused forever; give it a queue slot and let the
        // queue manager run it. Also heal added_at=0 (which made
        // stall ages look enormous).
        {
            let handles: Vec<_> = session.with_torrents(|it| it.map(|(_, h)| h.clone()).collect());
            for h in &handles {
                let hash = h.info_hash().as_string();
                if !store.meta.contains_key(&hash) {
                    let pos = store.next_queue_pos;
                    store.next_queue_pos += 1;
                    store.meta.insert(
                        hash,
                        TorrentMeta {
                            added_at: now_secs(),
                            queue_pos: pos,
                            ratio_limit: settings.default_ratio_limit,
                            user_paused: false,
                            ..Default::default()
                        },
                    );
                } else if let Some(m) = store.meta.get_mut(&hash) {
                    if m.added_at == 0 {
                        m.added_at = now_secs();
                    }
                }
            }
            store.save(&data_dir.join("store.json"));
        }
        let engine = Arc::new(Self {
            session,
            settings: Mutex::new(settings),
            store: Mutex::new(store),
            data_dir,
            download_dir,
            progress_seen: Mutex::new(HashMap::new()),
            queue_paused: Mutex::new(HashSet::new()),
            session_mode: session_mode.label().to_string(),
        });
        {
            let st = engine.settings.lock().await.clone();
            let restored = engine.session.with_torrents(|it| it.count());
            engine.log(&format!(
                "engine started version={} platform={} mode={} download_dir={} listen_port={:?} dht={} trackers={} default_trackers={} max_active_downloads={} max_active_seeds={} peer_limit={} restored_torrents={}",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                engine.session_mode,
                engine.download_dir.display(),
                engine.listen_port(),
                st.enable_dht,
                st.enable_trackers,
                DEFAULT_TRACKERS.len(),
                st.max_active_downloads,
                st.max_active_seeds,
                st.peer_limit,
                restored,
            ));
        }
        // Run one queue pass immediately so restored paused torrents
        // that are not user-paused start without waiting for the
        // housekeeping loop's first tick.
        let _ = engine.tick().await;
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
        let settings = settings.sanitize();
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
        let path = settings
            .categories
            .iter()
            .find(|c| c.name == category && !c.path.trim().is_empty())
            .map(|c| c.path.trim().to_string())?;
        // A category folder that cannot be written (e.g. a public
        // Android path under scoped storage) must not silently stall
        // the torrent in initializing: fall back to the default
        // download folder and say so in the log.
        if ensure_writable_dir(Path::new(&path)) {
            Some(path)
        } else {
            self.log(&format!(
                "category {category:?} folder {path:?} is not writable; using default download folder"
            ));
            None
        }
    }

    fn handle_by_hash(&self, hash: &str) -> Option<Arc<librqbit::ManagedTorrent>> {
        let wanted = hash.to_ascii_lowercase();
        self.session.with_torrents(|it| {
            it.filter(|(_, h)| h.info_hash().as_string() == wanted)
                .map(|(_, h)| h.clone())
                .next()
        })
    }

    /// Re-adding a torrent already in the session must not re-resolve
    /// magnet metadata from peers (librqbit resolves before checking
    /// AlreadyManaged, so with no reachable peers it hangs even
    /// though the torrent is right there). Reconcile directly.
    async fn reconcile_existing(
        &self,
        handle: Arc<librqbit::ManagedTorrent>,
        opts: AddOpts,
    ) -> Result<TorrentView> {
        let settings = self.settings.lock().await.clone();
        self.queue_paused
            .lock()
            .await
            .remove(&handle.info_hash().as_string());
        if let Some(files) = &opts.only_files {
            if !files.is_empty() {
                let set: HashSet<usize> = files.iter().copied().collect();
                let _ = self.session.update_only_files(&handle, &set).await;
            }
        }
        if !opts.paused && handle.is_paused() {
            let _ = self.session.unpause(&handle).await;
        }
        if opts.paused && !handle.is_paused() {
            let _ = self.session.pause(&handle).await;
        }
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
            "torrent re-added (already managed, no metadata re-resolve) id={} hash={} state={} paused_requested={}",
            view.id, view.info_hash, view.state, opts.paused
        ));
        Ok(view)
    }

    async fn add_internal(&self, add: AddTorrent<'_>, mut opts: AddOpts) -> Result<TorrentView> {
        // An empty file selection means "no files" to librqbit and the
        // torrent would sit at 0% forever with no error. Treat empty
        // as "all files" (the UI also guards this).
        if let Some(files) = &opts.only_files {
            if files.is_empty() {
                opts.only_files = None;
            } else {
                let mut deduped = files.clone();
                deduped.sort_unstable();
                deduped.dedup();
                opts.only_files = Some(deduped);
            }
        }
        let settings = self.settings.lock().await.clone();
        let add_opts = AddTorrentOptions {
            paused: opts.paused,
            only_files: opts.only_files.clone(),
            overwrite: true,
            output_folder: self.output_for_category(&settings, &opts.category),
            initial_peers: opts.initial_peers.clone(),
            ..Default::default()
        };
        // Magnet metadata resolution happens inside add_torrent in
        // librqbit: with no reachable peers it would otherwise block
        // forever — modal spinning, no torrent row, no error.
        let resp = tokio::time::timeout(
            Duration::from_secs(90),
            self.session.add_torrent(add, Some(add_opts)),
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "Timed out after 90s finding peers for this torrent. No peer could provide its metadata — check the connection, make sure DHT/trackers are enabled in Settings, or try a torrent with more seeders."
            )
        })?
        .context("adding torrent")?;
        let (handle, already_managed) = match resp {
            AddTorrentResponse::Added(_, h) => (h, false),
            AddTorrentResponse::AlreadyManaged(_, h) => (h, true),
            AddTorrentResponse::ListOnly(_) => anyhow::bail!("unexpected list-only response"),
        };
        if already_managed {
            // Re-adding a torrent that is already in the session must
            // honour the new request: if the user asked for it running,
            // unpause it (it may be queue-paused or user-paused from
            // an earlier session) and apply any file selection.
            self.queue_paused
                .lock()
                .await
                .remove(&handle.info_hash().as_string());
            if let Some(files) = &opts.only_files {
                let set: HashSet<usize> = files.iter().copied().collect();
                let _ = self.session.update_only_files(&handle, &set).await;
            }
            if !opts.paused && handle.is_paused() {
                let _ = self.session.unpause(&handle).await;
            }
            if opts.paused && !handle.is_paused() {
                let _ = self.session.pause(&handle).await;
            }
            self.log(&format!(
                "torrent re-added (already managed) hash={} paused_requested={}",
                handle.info_hash().as_string(),
                opts.paused
            ));
        }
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
            "torrent added id={} hash={} name={:?} state={} total={} peers={} paused={} category={:?} only_files={:?} output={}",
            view.id,
            view.info_hash,
            view.name,
            view.state,
            view.total_bytes,
            view.peers,
            opts.paused,
            opts.category,
            opts.only_files,
            view.output_folder
        ));
        Ok(view)
    }

    /// Fetch a .torrent over http(s) ourselves instead of letting
    /// librqbit do it: librqbit's HTTPS client uses
    /// rustls-platform-verifier, which on Android needs JNI context
    /// initialisation we never do — Discover .torrent URL adds hung
    /// forever on Android with no error. Our reqwest uses webpki
    /// roots (works everywhere) and has a hard timeout.
    async fn fetch_torrent_bytes(&self, url: &str) -> Result<Vec<u8>> {
        self.log(&format!("fetching .torrent url={url}"));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(15))
            .user_agent(concat!("GlassTorrent/", env!("CARGO_PKG_VERSION")))
            .build()
            .context("building HTTP client")?;
        let resp = client
            .get(url)
            .send()
            .await
            .with_context(|| format!("downloading .torrent from {url}"))?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("downloading .torrent from {url} failed: HTTP {status}");
        }
        let bytes = resp
            .bytes()
            .await
            .with_context(|| format!("reading .torrent from {url}"))?;
        if bytes.len() > 20 * 1024 * 1024 {
            anyhow::bail!(
                ".torrent from {url} is implausibly large ({} bytes)",
                bytes.len()
            );
        }
        if !bytes.starts_with(b"d") {
            anyhow::bail!(
                "{url} did not return a .torrent file ({} bytes) — it may be a web page; paste a magnet link or a direct .torrent URL instead",
                bytes.len()
            );
        }
        self.log(&format!("fetched .torrent url={url} bytes={}", bytes.len()));
        Ok(bytes.to_vec())
    }

    /// Magnet link, http(s) .torrent URL, bare info-hash, or local .torrent path.
    pub async fn add_source(&self, source: &str, opts: AddOpts) -> Result<TorrentView> {
        let source = source.trim();
        if let Some(problem) = validate_source(source) {
            anyhow::bail!("{problem}");
        }
        // Already-managed magnet/info-hash: reconcile directly
        // instead of re-resolving metadata from peers.
        let magnet_hash = if source.starts_with("magnet:") {
            source
                .split("xt=urn:btih:")
                .nth(1)
                .map(|rest| {
                    rest.chars()
                        .take_while(|c| c.is_ascii_alphanumeric())
                        .collect::<String>()
                })
                .filter(|h| h.len() == 40)
        } else if source.len() == 40 && source.chars().all(|c| c.is_ascii_hexdigit()) {
            Some(source.to_string())
        } else {
            None
        };
        if let Some(hash) = magnet_hash {
            if let Some(handle) = self.handle_by_hash(&hash) {
                return self.reconcile_existing(handle, opts).await;
            }
        }
        if source.starts_with("magnet:") {
            self.add_internal(AddTorrent::from_url(source.to_string()), opts)
                .await
        } else if source.starts_with("http://") || source.starts_with("https://") {
            let bytes = self.fetch_torrent_bytes(source).await?;
            self.add_internal(AddTorrent::from_bytes(bytes), opts).await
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
        let resp = tokio::time::timeout(
            Duration::from_secs(90),
            self.session.add_torrent(
                add,
                Some(AddTorrentOptions {
                    list_only: true,
                    ..Default::default()
                }),
            ),
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "Timed out after 90s inspecting this torrent — no peer could provide its metadata. You can still try adding it directly."
            )
        })?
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
        } else if source.starts_with("http://") || source.starts_with("https://") {
            let bytes = self.fetch_torrent_bytes(source).await?;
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
                if stats.finished {
                    "seeding"
                } else {
                    "downloading"
                }
            }
            TorrentStatsState::Paused => "paused",
            TorrentStatsState::Error => "error",
        };
        let now = now_secs();
        let age = now.saturating_sub(meta.added_at);
        let stall_secs = {
            let mut seen = self.progress_seen.lock().await;
            let entry = seen
                .entry(hash.clone())
                .or_insert((stats.progress_bytes, now));
            if entry.0 != stats.progress_bytes {
                *entry = (stats.progress_bytes, now);
            }
            now.saturating_sub(entry.1)
        };
        let queue_paused = self.queue_paused.lock().await.contains(&hash);
        let selected_files = files.iter().filter(|f| f.selected).count();
        let status_detail = if let Some(e) = &stats.error {
            format!("Error: {e}")
        } else if !files.is_empty() && selected_files == 0 {
            "No files selected — this torrent cannot download until at least one file is selected in Details.".into()
        } else if state_str == "paused" && queue_paused {
            "Queued — waiting for an active download slot. It will start automatically; stalled torrents no longer block the queue.".into()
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
            user_paused: meta.user_paused,
            queue_paused,
            only_files: only,
            selected_files,
            stall_secs,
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
            session_mode: self.session_mode.clone(),
            platform: std::env::consts::OS.into(),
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

    /// One copyable diagnostics report: engine/session state, settings,
    /// every torrent's queue/paused/selection/peer state, and the tails
    /// of both logs. This is what the Copy diagnostics button copies.
    pub async fn diagnostics_text(&self) -> String {
        use std::fmt::Write as _;
        let state = self.state().await;
        let d = &state.diagnostics;
        let st = &state.settings;
        let mut out = String::new();
        let _ = writeln!(out, "GlassTorrent diagnostics");
        let _ = writeln!(out, "version: {}", d.version);
        let _ = writeln!(out, "platform: {}", d.platform);
        let _ = writeln!(out, "session mode: {}", d.session_mode);
        let _ = writeln!(out, "download folder: {}", d.download_dir);
        let _ = writeln!(
            out,
            "download folder writable: {}",
            ensure_writable_dir(Path::new(&d.download_dir))
        );
        let _ = writeln!(out, "listen port: {:?}", d.listen_port);
        let _ = writeln!(
            out,
            "DHT: {} trackers: {} default trackers: {}",
            d.dht_enabled, d.trackers_enabled, d.default_trackers
        );
        let _ = writeln!(
            out,
            "max active downloads: {} max active seeds: {} peer limit: {}",
            st.max_active_downloads, st.max_active_seeds, st.peer_limit
        );
        let _ = writeln!(
            out,
            "speed limits KB/s down={} up={} (0 = unlimited)",
            st.download_limit_kbps, st.upload_limit_kbps
        );
        let _ = writeln!(
            out,
            "categories: {}",
            st.categories
                .iter()
                .map(|c| {
                    if c.path.is_empty() {
                        c.name.clone()
                    } else {
                        format!("{} -> {}", c.name, c.path)
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        );
        let _ = writeln!(out, "torrents: {}", state.torrents.len());
        for t in &state.torrents {
            let _ = writeln!(
                out,
                "- id={} name={:?} hash={} state={} peers={} seeders={} down_bps={} up_bps={} progress={}/{} queue_pos={} user_paused={} queue_paused={} only_files={:?} selected={}/{} stall_secs={} category={:?} output={} error={:?} status={:?}",
                t.id,
                t.name,
                t.info_hash,
                t.state,
                t.peers,
                t.seeders,
                t.down_bps,
                t.up_bps,
                t.progress_bytes,
                t.total_bytes,
                t.queue_pos,
                t.user_paused,
                t.queue_paused,
                t.only_files,
                t.selected_files,
                t.files.len(),
                t.stall_secs,
                t.category,
                t.output_folder,
                t.error,
                t.status_detail,
            );
        }
        for (label, path) in [
            ("glasstorrent.log", self.log_path()),
            (
                "glasstorrent-trace.log",
                self.data_dir.join("glasstorrent-trace.log"),
            ),
        ] {
            let _ = writeln!(out, "\n--- {label} (tail) ---");
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    let lines: Vec<&str> = text.lines().collect();
                    let start = lines.len().saturating_sub(120);
                    for line in &lines[start..] {
                        let _ = writeln!(out, "{line}");
                    }
                    if lines.is_empty() {
                        let _ = writeln!(out, "(empty)");
                    }
                }
                Err(e) => {
                    let _ = writeln!(out, "(unreadable: {e})");
                }
            }
        }
        out
    }

    fn handle(&self, id: usize) -> Result<Arc<librqbit::ManagedTorrent>> {
        self.session.get(id.into()).context("no such torrent")
    }

    pub async fn pause(&self, id: usize) -> Result<()> {
        let h = self.handle(id)?;
        self.queue_paused
            .lock()
            .await
            .remove(&h.info_hash().as_string());
        // Already paused (e.g. by the queue manager) is success:
        // librqbit bails on double-pause, and bailing here meant
        // user_paused was never set, so the queue unpaused it again
        // within seconds and Pause all did not stick.
        if !h.is_paused() {
            self.session.pause(&h).await?;
        }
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
        self.queue_paused
            .lock()
            .await
            .remove(&h.info_hash().as_string());
        // Heal a legacy empty file selection before resuming.
        if h.only_files().is_some_and(|f| f.is_empty()) {
            if let Ok(all) =
                h.with_metadata(|m| (0..m.file_infos.len()).collect::<HashSet<usize>>())
            {
                let _ = self.session.update_only_files(&h, &all).await;
                self.log("healed empty only_files selection on resume (now all files)");
            }
        }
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
        if only_files.is_empty() {
            anyhow::bail!(
                "No files selected — select at least one file, otherwise the torrent can never download."
            );
        }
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
        if view.files.is_empty() {
            return;
        }
        let hash = h.info_hash().as_string();
        if view.files.iter().all(|f| f.priority == "normal") {
            // Priorities returned to normal: if staged priority owned
            // the selection, give all files back instead of leaving a
            // subset stuck forever. Manual deselection (staged not
            // active) is left alone.
            let staged = {
                let store = self.store.lock().await;
                store
                    .meta
                    .get(&hash)
                    .map(|m| m.staged_active)
                    .unwrap_or(false)
            };
            if staged {
                let all: HashSet<usize> = view.files.iter().map(|f| f.index).collect();
                let _ = self.session.update_only_files(h, &all).await;
                let mut store = self.store.lock().await;
                if let Some(m) = store.meta.get_mut(&hash) {
                    m.staged_active = false;
                }
                drop(store);
                self.save_store().await;
            }
            return;
        }
        let incomplete = |p: &str| {
            view.files
                .iter()
                .filter(|f| f.priority == p && f.selected)
                .any(|f| f.progress < f.size)
        };
        let wanted: Vec<usize> = if incomplete("high") {
            view.files
                .iter()
                .filter(|f| f.priority == "high" && f.selected)
                .map(|f| f.index)
                .collect()
        } else if incomplete("normal") {
            view.files
                .iter()
                .filter(|f| (f.priority == "high" || f.priority == "normal") && f.selected)
                .map(|f| f.index)
                .collect()
        } else {
            view.files
                .iter()
                .filter(|f| f.priority != "skip" && f.selected)
                .map(|f| f.index)
                .collect()
        };
        if wanted.is_empty() {
            // Never push an empty selection: that reads as finished
            // with 0 bytes and downloads nothing.
            return;
        }
        let set: HashSet<usize> = wanted.into_iter().collect();
        if self.session.update_only_files(h, &set).await.is_ok() {
            let mut store = self.store.lock().await;
            let meta = store.meta.entry(hash).or_default();
            if !meta.staged_active {
                meta.staged_active = true;
                drop(store);
                self.save_store().await;
            }
        }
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

        // Heal legacy empty file selections (select-none in old UI):
        // a torrent with zero selected files can never move.
        for t in &state.torrents {
            if !t.files.is_empty() && t.selected_files == 0 {
                if let Ok(h) = self.handle(t.id) {
                    let all: HashSet<usize> = t.files.iter().map(|f| f.index).collect();
                    if self.session.update_only_files(&h, &all).await.is_ok() {
                        self.log(&format!(
                            "healed empty only_files for {} (now all {} files)",
                            t.name,
                            all.len()
                        ));
                    }
                }
            }
        }

        // Queue: at most N active downloads / seeds, in queue order.
        // Torrents the user paused stay paused. A download that has
        // had no peers and no progress for over a minute is stalled:
        // it stays live (DHT/trackers keep searching) but stops
        // consuming an active slot, so one dead torrent cannot block
        // every later torrent forever — the "nothing downloads, no
        // error" failure. Total live downloads are still capped.
        let user_paused: HashSet<String> = {
            let store = self.store.lock().await;
            store
                .meta
                .iter()
                .filter(|(_, m)| m.user_paused)
                .map(|(k, _)| k.clone())
                .collect()
        };
        let max_downloads = settings.max_active_downloads.max(1);
        let max_seeds = settings.max_active_seeds.max(1);
        let mut active_downloads = 0usize;
        let mut live_downloads = 0usize;
        let mut active_seeds = 0usize;
        for t in &state.torrents {
            if user_paused.contains(&t.info_hash) || t.state == "error" {
                continue;
            }
            if t.finished {
                if active_seeds < max_seeds {
                    active_seeds += 1;
                    if t.state == "paused" {
                        if let Ok(h) = self.handle(t.id) {
                            self.queue_paused.lock().await.remove(&t.info_hash);
                            let _ = self.session.unpause(&h).await;
                        }
                    }
                } else if t.state == "seeding" {
                    if let Ok(h) = self.handle(t.id) {
                        self.queue_paused.lock().await.insert(t.info_hash.clone());
                        let _ = self.session.pause(&h).await;
                    }
                }
                continue;
            }
            let stalled = t.peers == 0
                && t.down_bps == 0
                && t.stall_secs > 60
                && (t.state == "downloading" || t.state == "initializing");
            if stalled && t.state != "paused" {
                // Keep searching, but do not count against the limit.
                live_downloads += 1;
                continue;
            }
            if active_downloads < max_downloads && live_downloads < max_downloads + 3 {
                active_downloads += 1;
                live_downloads += 1;
                if t.state == "paused" {
                    if let Ok(h) = self.handle(t.id) {
                        self.queue_paused.lock().await.remove(&t.info_hash);
                        match self.session.unpause(&h).await {
                            Ok(()) => self.log(&format!(
                                "queue: started {} (slot {}/{})",
                                t.name, active_downloads, max_downloads
                            )),
                            Err(e) => {
                                self.log(&format!("queue: failed to start {}: {e:#}", t.name))
                            }
                        }
                    }
                }
            } else if t.state == "downloading" || t.state == "initializing" {
                if let Ok(h) = self.handle(t.id) {
                    self.queue_paused.lock().await.insert(t.info_hash.clone());
                    let _ = self.session.pause(&h).await;
                    self.log(&format!(
                        "queue: paused {} (active limit {max_downloads} reached)",
                        t.name
                    ));
                }
            } else if t.state == "paused" {
                self.queue_paused.lock().await.insert(t.info_hash.clone());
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
    fn settings_sanitize_repairs_wedged_queue_values() {
        let s = Settings {
            max_active_downloads: 0,
            max_active_seeds: 0,
            peer_limit: 0,
            categories: Vec::new(),
            ..Default::default()
        }
        .sanitize();
        assert_eq!(s.max_active_downloads, 3);
        assert_eq!(s.max_active_seeds, 5);
        assert_eq!(s.peer_limit, 200);
        assert_eq!(s.categories.len(), 5);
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
