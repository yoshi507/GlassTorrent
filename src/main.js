"use strict";
/* GlassTorrent frontend — vanilla JS, Tauri v2 global API (withGlobalTauri).
   Falls back to a self-contained demo mode when not running inside Tauri,
   so the UI is fully previewable in a plain browser. */

const $ = (sel, root) => (root || document).querySelector(sel);
const $$ = (sel, root) => Array.from((root || document).querySelectorAll(sel));
/* Robust Tauri detection. The injected global differs by platform/webview:
   withGlobalTauri exposes __TAURI__.core.invoke, but the always-present
   bridge is __TAURI_INTERNALS__.invoke. Checking only the former made the
   real Linux app fall back to DEMO MODE with sample data. */
const tauriInvoke = (() => {
  const t = window.__TAURI__;
  if (t && t.core && typeof t.core.invoke === "function") return t.core.invoke.bind(t.core);
  const internals = window.__TAURI_INTERNALS__;
  if (internals && typeof internals.invoke === "function") return internals.invoke.bind(internals);
  if (t && typeof t.invoke === "function") return t.invoke.bind(t);
  return null;
})();
const IS_TAURI = !!tauriInvoke;

function invoke(cmd, args) {
  if (IS_TAURI) return tauriInvoke(cmd, args || {});
  return demoInvoke(cmd, args || {});
}

/* ---------------- formatting helpers ---------------- */
function esc(s) {
  return String(s == null ? "" : s)
    .replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;").replace(/'/g, "&#39;");
}
function fmtBytes(n) {
  n = Number(n) || 0;
  if (n < 1024) return n.toFixed(0) + " B";
  const units = ["KB", "MB", "GB", "TB", "PB"];
  let v = n / 1024, i = 0;
  while (v >= 1024 && i < units.length - 1) { v /= 1024; i++; }
  return (v >= 100 ? v.toFixed(0) : v >= 10 ? v.toFixed(1) : v.toFixed(2)) + " " + units[i];
}
function fmtSpeed(bps) { return fmtBytes(bps) + "/s"; }
function fmtEta(secs, t) {
  if (t && t.finished) return "Done";
  if (secs == null || !isFinite(secs) || secs < 0) return "∞";
  secs = Math.round(secs);
  if (secs < 60) return secs + "s";
  const m = Math.floor(secs / 60), s = secs % 60;
  if (m < 60) return m + "m " + s + "s";
  const h = Math.floor(m / 60);
  if (h < 24) return h + "h " + (m % 60) + "m";
  const d = Math.floor(h / 24);
  if (d < 365) return d + "d " + (h % 24) + "h";
  return Math.floor(d / 365) + "y+";
}
function fmtRatio(t) {
  const down = Number(t.progress_bytes) || 0;
  const up = Number(t.uploaded_bytes) || 0;
  if (down <= 0) return up > 0 ? "∞" : "0.00";
  return (up / down).toFixed(2);
}
function fmtDate(ts) {
  if (!ts) return "Never";
  const d = new Date(typeof ts === "number" && ts < 1e12 ? ts * 1000 : ts);
  if (isNaN(d.getTime())) return String(ts);
  return d.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}
function pct(t) {
  const total = Number(t.total_bytes) || 0;
  if (total <= 0) return t.finished ? 100 : 0;
  return Math.min(100, Math.max(0, ((Number(t.progress_bytes) || 0) / total) * 100));
}
function normState(t) {
  const s = String(t.state || "").toLowerCase();
  if (t.error) return "error";
  if (s.includes("paus")) return "paused";
  if (s.includes("seed")) return "seeding";
  if (s.includes("queue")) return "queued";
  if (s.includes("check")) return "checking";
  if (s.includes("error") || s.includes("fail")) return "error";
  if (t.finished || s.includes("finish") || s.includes("complet") || s.includes("done")) {
    return s.includes("seed") ? "seeding" : "completed";
  }
  if (s.includes("download") || s.includes("active") || s.includes("live") || s === "") return "downloading";
  return "other";
}
function stateLabel(t) {
  const s = normState(t);
  if (s === "other") return String(t.state || "Unknown");
  return s.charAt(0).toUpperCase() + s.slice(1);
}
function parseTags(str) {
  return String(str || "").split(",").map((x) => x.trim()).filter(Boolean);
}
function icon(name, cls) {
  return '<svg class="ic' + (cls ? " " + cls : "") + '" aria-hidden="true"><use href="#i-' + name + '"/></svg>';
}
function errText(e) {
  if (!e) return "Something went wrong";
  if (typeof e === "string") return e;
  return e.message || e.error || JSON.stringify(e);
}
/* Returns a human error string if `source` cannot be a torrent, else null.
   Catches the common mistake of pasting a torrent website / search page
   (e.g. bitsearch.eu) instead of a magnet link or direct .torrent URL. */
function validateSource(source) {
  const src = String(source || "").trim();
  if (!src) return "Paste a magnet link, a direct .torrent URL, an info-hash, or choose a .torrent file.";
  if (/^magnet:\?/i.test(src)) {
    return /xt=urn:btih:/i.test(src) ? null
      : "That magnet link has no info-hash (xt=urn:btih:…). Copy the full magnet link from the site.";
  }
  if (/^[0-9a-f]{40}$/i.test(src) || /^[a-z2-7]{32}$/i.test(src)) return null; // bare info-hash
  if (/^https?:\/\//i.test(src)) {
    let url;
    try { url = new URL(src); } catch (e) { return "That URL could not be parsed. Paste a magnet link or a direct .torrent file URL."; }
    if (/\.torrent($|[?#])/i.test(url.pathname + url.search)) return null;
    const host = url.hostname.replace(/^www\./, "");
    return "\u201c" + host + "\u201d is a website, not a torrent. " +
      "GlassTorrent cannot add a torrent site or search page. Open the result on " + host +
      ", copy its magnet link (starts with magnet:?xt=urn:btih:) or download its .torrent file, " +
      "then paste or choose it here. For legal torrents, try the Discover tab.";
  }
  if (/^[\w-]+(\.[\w-]+)+(\/\S*)?$/.test(src) && !/\.torrent$/i.test(src)) {
    return "\u201c" + src.split("/")[0] + "\u201d looks like a website address, not a torrent. " +
      "Paste a magnet link (starts with magnet:?xt=urn:btih:) or a direct .torrent file URL instead.";
  }
  return null; // local path etc. — let the backend judge
}

/* ---------------- demo mode ---------------- */
const GB = 1024 * 1024 * 1024, MB = 1024 * 1024;
let demoSeq = 100;
function demoFiles(names) {
  return names.map((f, i) => ({
    index: i, path: f[0], size: f[1],
    progress: f[2] != null ? f[2] : 1,
    selected: f[3] !== false, priority: f[4] || "normal",
  }));
}
const demo = {
  settings: {
    download_dir: "~/Downloads/GlassTorrent", listen_port: 51413,
    download_limit_kbps: 0, upload_limit_kbps: 0,
    max_active_downloads: 5, max_active_seeds: 10,
    enable_dht: true, enable_trackers: true,
    watched_folder: "", notifications: true,
    default_ratio_limit: null, extra_trackers: "", peer_limit: 200,
  },
  categories: [
    { name: "Linux ISOs", path: "~/Downloads/GlassTorrent/isos" },
    { name: "Movies", path: "~/Downloads/GlassTorrent/movies" },
    { name: "Music", path: "~/Downloads/GlassTorrent/music" },
    { name: "Games", path: "~/Downloads/GlassTorrent/games" },
  ],
  rss_feeds: [
    { id: 1, url: "https://example.org/linux-releases.xml", filter: "amd64|arm64", category: "Linux ISOs", last_checked: Date.now() - 42 * 60000, last_error: null },
    { id: 2, url: "https://example.org/podcasts.xml", filter: "", category: "Music", last_checked: Date.now() - 3 * 3600000, last_error: "HTTP 503 from feed host" },
  ],
  torrents: [
    { id: 1, info_hash: "a94a8fe5ccb19ba61c4c0873d391e987982fbbd3", name: "ubuntu-24.04.2-desktop-amd64.iso", state: "downloading",
      progress_bytes: 3.91 * GB, total_bytes: 6.17 * GB, uploaded_bytes: 0.84 * GB,
      down_bps: 18.4 * MB, up_bps: 1.2 * MB, eta_secs: 132, peers: 47, seeders: 312, finished: false,
      category: "Linux ISOs", tags: ["linux", "iso"], queue_pos: 0, ratio_limit: null,
      output_folder: "~/Downloads/GlassTorrent/isos", error: null,
      files: demoFiles([["ubuntu-24.04.2-desktop-amd64.iso", 6.17 * GB, 0.634], ["SHA256SUMS", 184, 1], ["README.txt", 2048, 1]]) },
    { id: 2, info_hash: "b17c4d02f6a94e5b8c1d3f7a209e5b6c8d1f4a72", name: "Debian 12.9 netinst + firmware bundle", state: "seeding",
      progress_bytes: 4.02 * GB, total_bytes: 4.02 * GB, uploaded_bytes: 9.65 * GB,
      down_bps: 0, up_bps: 3.8 * MB, eta_secs: null, peers: 23, seeders: 141, finished: true,
      category: "Linux ISOs", tags: ["linux", "debian"], queue_pos: 1, ratio_limit: 3,
      output_folder: "~/Downloads/GlassTorrent/isos", error: null,
      files: demoFiles([["debian-12.9.0-amd64-netinst.iso", 659 * MB], ["firmware-12.9.tar.gz", 3.36 * GB], ["SHA512SUMS", 512]]) },
    { id: 3, info_hash: "c83f19a2d5e647b09c3a81f4e6d207b95a1c38e4", name: "Big Buck Bunny 4K (CC-BY, Blender Foundation)", state: "paused",
      progress_bytes: 812 * MB, total_bytes: 2.31 * GB, uploaded_bytes: 96 * MB,
      down_bps: 0, up_bps: 0, eta_secs: null, peers: 0, seeders: 58, finished: false,
      category: "Movies", tags: ["4k", "open-movie"], queue_pos: 2, ratio_limit: null,
      output_folder: "~/Downloads/GlassTorrent/movies", error: null,
      files: demoFiles([["big_buck_bunny_2160p.mp4", 2.28 * GB, 0.35], ["poster.jpg", 1.4 * MB, 1], ["subtitles/en.srt", 84 * 1024, 1, true, "high"], ["subtitles/fr.srt", 88 * 1024, 0, false, "low"]]) },
    { id: 4, info_hash: "d2046b8e91f3a5c7d0e2b49681f3a5c7d0e2b496", name: "Sintel — open movie, 1080p FLAC edition", state: "downloading",
      progress_bytes: 1.44 * GB, total_bytes: 1.52 * GB, uploaded_bytes: 1.91 * GB,
      down_bps: 6.1 * MB, up_bps: 940 * 1024, eta_secs: 14, peers: 18, seeders: 96, finished: false,
      category: "Movies", tags: ["open-movie"], queue_pos: 3, ratio_limit: 2,
      output_folder: "~/Downloads/GlassTorrent/movies", error: null,
      files: demoFiles([["sintel-1080p.mkv", 1.48 * GB, 0.95], ["sintel-soundtrack.flac", 41 * MB, 0.6]]) },
    { id: 5, info_hash: "e5a71c3f8092b4d6e8f1a3c5b7d902e4f6a8c1b3", name: "Creative Commons music pack Vol. 4 (FLAC)", state: "completed",
      progress_bytes: 924 * MB, total_bytes: 924 * MB, uploaded_bytes: 412 * MB,
      down_bps: 0, up_bps: 0, eta_secs: null, peers: 0, seeders: 34, finished: true,
      category: "Music", tags: ["flac", "cc"], queue_pos: 4, ratio_limit: 1,
      output_folder: "~/Downloads/GlassTorrent/music", error: null,
      files: demoFiles([["01 - Morning Circuit.flac", 38 * MB], ["02 - Glass Horizon.flac", 44 * MB], ["cover.png", 2.1 * MB], ["licence.txt", 1024]]) },
    { id: 6, info_hash: "f09d2b5a7c1e4f6083a5b7d9c2e4f6a8b1d3c5e7", name: "OpenArena 0.8.8 — full game data", state: "queued",
      progress_bytes: 0, total_bytes: 612 * MB, uploaded_bytes: 0,
      down_bps: 0, up_bps: 0, eta_secs: null, peers: 0, seeders: 12, finished: false,
      category: "Games", tags: ["fps"], queue_pos: 5, ratio_limit: null,
      output_folder: "~/Downloads/GlassTorrent/games", error: null,
      files: demoFiles([["openarena-0.8.8.zip", 612 * MB, 0]]) },
  ],
};
function demoTick() {
  demo.torrents.forEach((t) => {
    const s = normState(t);
    if (s === "downloading") {
      t.down_bps = Math.max(0.4 * MB, t.down_bps * (0.82 + Math.random() * 0.4));
      t.up_bps = Math.max(40 * 1024, t.up_bps * (0.85 + Math.random() * 0.35));
      t.progress_bytes = Math.min(t.total_bytes, t.progress_bytes + t.down_bps * 1.5);
      t.uploaded_bytes += t.up_bps * 1.5;
      t.peers = Math.max(2, t.peers + Math.round(Math.random() * 4 - 2));
      const left = t.total_bytes - t.progress_bytes;
      t.eta_secs = t.down_bps > 0 ? Math.round(left / t.down_bps) : null;
      if (left <= 0) { t.finished = true; t.state = "seeding"; t.down_bps = 0; t.eta_secs = null; }
      const ratio = t.total_bytes ? t.progress_bytes / t.total_bytes : 1;
      t.files.forEach((f) => { if (f.selected && f.progress < 1) f.progress = Math.min(1, Math.max(f.progress, ratio)); });
    } else if (s === "seeding") {
      t.up_bps = Math.max(0.2 * MB, t.up_bps * (0.8 + Math.random() * 0.45));
      t.uploaded_bytes += t.up_bps * 1.5;
      t.peers = Math.max(1, t.peers + Math.round(Math.random() * 4 - 2));
    }
  });
}
function demoState() {
  demoTick();
  const stats = { down_bps: 0, up_bps: 0, peers: 0, seeders: 0 };
  demo.torrents.forEach((t) => {
    stats.down_bps += t.down_bps || 0; stats.up_bps += t.up_bps || 0;
    stats.peers += t.peers || 0; stats.seeders += t.seeders || 0;
  });
  return JSON.parse(JSON.stringify({
    torrents: demo.torrents, settings: demo.settings,
    rss_feeds: demo.rss_feeds, stats, categories: demo.categories,
  }));
}
function demoFind(id) { return demo.torrents.find((t) => String(t.id) === String(id)); }
function demoInspect(name) {
  const clean = String(name || "demo-torrent").replace(/^magnet:\?[^ ]*$/, "Magnet torrent (demo)").slice(0, 90);
  return {
    name: clean, info_hash: "0123456789abcdef0123456789abcdef01234567",
    total_bytes: 1.86 * GB,
    files: [
      { index: 0, path: "main-content.mkv", size: 1.72 * GB },
      { index: 1, path: "extras/behind-the-scenes.mp4", size: 132 * MB },
      { index: 2, path: "README.txt", size: 4096 },
      { index: 3, path: "cover.jpg", size: 890 * 1024 },
    ],
  };
}
function demoAdd(name, args, inspectedFiles) {
  const total = inspectedFiles
    ? inspectedFiles.reduce((a, f) => a + f.size, 0)
    : 1.86 * GB;
  const only = args.only_files;
  const files = (inspectedFiles || demoInspect(name).files).map((f) => ({
    index: f.index, path: f.path, size: f.size, progress: 0,
    selected: !only || only.includes(f.index), priority: "normal",
  }));
  const t = {
    id: ++demoSeq, info_hash: Math.random().toString(16).slice(2, 42).padEnd(40, "0"),
    name: name || "New torrent", state: args.paused ? "paused" : "downloading",
    progress_bytes: 0, total_bytes: total, uploaded_bytes: 0,
    down_bps: args.paused ? 0 : 2.4 * MB, up_bps: 0, eta_secs: null,
    peers: args.paused ? 0 : 14, seeders: 42, finished: false,
    category: args.category || "", tags: args.tags || [],
    queue_pos: demo.torrents.length, ratio_limit: demo.settings.default_ratio_limit,
    output_folder: demo.settings.download_dir, error: null, files,
  };
  demo.torrents.push(t);
  return t;
}
let demoLastInspect = null;
function demoInvoke(cmd, args) {
  return new Promise((resolve, reject) => {
    setTimeout(() => {
      try {
        switch (cmd) {
          case "get_state": return resolve(demoState());
          case "add_torrent": {
            const src = String(args.source || "");
            const problem = validateSource(src);
            if (problem) return reject(new Error(problem));
            let name = src.startsWith("magnet:")
              ? decodeURIComponent((src.match(/[?&]dn=([^&]+)/) || [])[1] || "Magnet torrent").replace(/\+/g, " ")
              : src.split(/[\\/]/).pop().replace(/\.torrent$/i, "") || "New torrent";
            demoAdd(name, args, demoLastInspect && demoLastInspect.files);
            demoLastInspect = null;
            return resolve(null);
          }
          case "add_torrent_bytes":
            demoAdd(String(args.name || "torrent").replace(/\.torrent$/i, ""), args, demoLastInspect && demoLastInspect.files);
            demoLastInspect = null;
            return resolve(null);
          case "inspect_torrent": {
            const src = String(args.source || "");
            const problem = validateSource(src);
            if (problem) return reject(new Error(problem));
            const name = src.startsWith("magnet:")
              ? decodeURIComponent((src.match(/[?&]dn=([^&]+)/) || [])[1] || "Magnet torrent (demo)").replace(/\+/g, " ")
              : src.split(/[\\/]/).pop().replace(/\.torrent$/i, "");
            demoLastInspect = demoInspect(name);
            return resolve(JSON.parse(JSON.stringify(demoLastInspect)));
          }
          case "inspect_bytes":
            demoLastInspect = demoInspect("Torrent file (demo)");
            return resolve(JSON.parse(JSON.stringify(demoLastInspect)));
          case "pause_torrent": { const t = demoFind(args.id); if (t) { t.state = "paused"; t.down_bps = 0; t.up_bps = 0; } return resolve(null); }
          case "resume_torrent": { const t = demoFind(args.id); if (t) { t.state = t.finished ? "seeding" : "downloading"; if (!t.finished) t.down_bps = 3 * MB; else t.up_bps = 1.4 * MB; } return resolve(null); }
          case "pause_all": demo.torrents.forEach((t) => { if (normState(t) !== "completed") { t.state = "paused"; t.down_bps = 0; t.up_bps = 0; } }); return resolve(null);
          case "resume_all": demo.torrents.forEach((t) => { if (normState(t) === "paused") { t.state = t.finished ? "seeding" : "downloading"; if (!t.finished) t.down_bps = 2.5 * MB; } }); return resolve(null);
          case "remove_torrent":
            demo.torrents = demo.torrents.filter((t) => String(t.id) !== String(args.id));
            demo.torrents.forEach((t, i) => { t.queue_pos = i; });
            return resolve(null);
          case "set_only_files": { const t = demoFind(args.id); if (t) t.files.forEach((f) => { f.selected = !args.only_files || args.only_files.includes(f.index); }); return resolve(null); }
          case "set_file_priorities": { const t = demoFind(args.id); if (t) (args.priorities || []).forEach(([idx, p]) => { const f = t.files.find((x) => x.index === idx); if (f) f.priority = p; }); return resolve(null); }
          case "set_torrent_meta": { const t = demoFind(args.id); if (t) { t.category = args.category; t.tags = args.tags; t.ratio_limit = args.ratio_limit; } return resolve(null); }
          case "move_queue": {
            const sorted = demo.torrents.slice().sort((a, b) => a.queue_pos - b.queue_pos);
            const i = sorted.findIndex((t) => String(t.id) === String(args.id));
            const j = args.direction === "up" ? i - 1 : i + 1;
            if (i >= 0 && j >= 0 && j < sorted.length) {
              const tmp = sorted[i].queue_pos; sorted[i].queue_pos = sorted[j].queue_pos; sorted[j].queue_pos = tmp;
            }
            return resolve(null);
          }
          case "save_settings": demo.settings = Object.assign({}, demo.settings, args.settings); return resolve(null);
          case "add_rss":
            demo.rss_feeds.push({ id: ++demoSeq, url: args.url, filter: args.filter || "", category: args.category || "", last_checked: null, last_error: null });
            return resolve(null);
          case "remove_rss": demo.rss_feeds = demo.rss_feeds.filter((f) => String(f.id) !== String(args.id)); return resolve(null);
          case "check_rss_now":
            demo.rss_feeds.forEach((f) => { f.last_checked = Date.now(); f.last_error = null; });
            return resolve(null);
          case "create_torrent": {
            const base = String(args.path || "shared").split(/[\\/]/).filter(Boolean).pop() || "shared";
            const hash = Math.random().toString(16).slice(2, 42).padEnd(40, "0");
            if (args.seed) {
              const t = demoAdd(base, { paused: false, category: "", tags: ["created"] }, null);
              t.finished = true; t.state = "seeding"; t.progress_bytes = t.total_bytes; t.up_bps = 800 * 1024; t.info_hash = hash;
              t.files.forEach((f) => { f.progress = 1; });
            }
            return resolve({ info_hash: hash, magnet: "magnet:?xt=urn:btih:" + hash + "&dn=" + encodeURIComponent(base), torrent_path: "~/Downloads/GlassTorrent/" + base + ".torrent" });
          }
          case "open_folder": return resolve(null);
          default: return reject(new Error("Unknown command: " + cmd));
        }
      } catch (e) { reject(e); }
    }, 60);
  });
}

/* ---------------- app state ---------------- */
const FILTERS = [
  { key: "all", label: "All torrents", icon: "layers" },
  { key: "downloading", label: "Downloading", icon: "down" },
  { key: "seeding", label: "Seeding", icon: "seed" },
  { key: "paused", label: "Paused", icon: "pause" },
  { key: "completed", label: "Completed", icon: "check" },
];
const app = {
  torrents: [], settings: {}, rss_feeds: [], categories: [],
  stats: { down_bps: 0, up_bps: 0, peers: 0, seeders: 0 },
  filter: "all", category: null, tag: null, search: "", sort: "queue",
  view: localStorage.getItem("glasstorrent-view") || "cards",
  selectedId: null, removeId: null,
  history: [], // {down, up}
  page: "library", // library | discover
  discoverCat: "All", discoverSearch: "",
  pendingBytes: null, // {name, base64}
  inspected: null, // inspect result
  pollTimer: null, polling: false,
};
const HISTORY_MAX = 80;

function toast(message, type, detail) {
  const icons = { success: "check", error: "alert", info: "info" };
  const el = document.createElement("div");
  el.className = "toast " + (type || "info");
  el.innerHTML = icon(icons[type] || "info") +
    "<div>" + esc(message) + (detail ? "<small>" + esc(detail) + "</small>" : "") + "</div>";
  $("#toasts").appendChild(el);
  setTimeout(() => {
    el.classList.add("leaving");
    setTimeout(() => el.remove(), 320);
  }, type === "error" ? 6500 : 4200);
}
async function act(cmd, args, successMsg) {
  try {
    const r = await invoke(cmd, args);
    if (successMsg) toast(successMsg, "success");
    await refresh();
    return r;
  } catch (e) {
    toast("Failed: " + cmd.replace(/_/g, " "), "error", errText(e));
    throw e;
  }
}

/* ---------------- filtering / sorting ---------------- */
function matchesFilter(t, key) {
  const s = normState(t);
  switch (key) {
    case "all": return true;
    case "downloading": return s === "downloading" || s === "queued" || s === "checking";
    case "seeding": return s === "seeding";
    case "paused": return s === "paused";
    case "completed": return !!t.finished || s === "completed" || s === "seeding";
    default: return true;
  }
}
function visibleTorrents() {
  const q = app.search.trim().toLowerCase();
  let list = app.torrents.filter((t) => {
    if (!matchesFilter(t, app.filter)) return false;
    if (app.category && (t.category || "") !== app.category) return false;
    if (app.tag && !(t.tags || []).includes(app.tag)) return false;
    if (q) {
      const hay = [t.name, t.category, (t.tags || []).join(" "), t.info_hash, stateLabel(t)]
        .join(" ").toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });
  const by = {
    queue: (a, b) => (a.queue_pos ?? 0) - (b.queue_pos ?? 0),
    name: (a, b) => String(a.name).localeCompare(String(b.name)),
    progress: (a, b) => pct(b) - pct(a),
    down: (a, b) => (b.down_bps || 0) - (a.down_bps || 0),
    up: (a, b) => (b.up_bps || 0) - (a.up_bps || 0),
    size: (a, b) => (b.total_bytes || 0) - (a.total_bytes || 0),
    eta: (a, b) => (a.eta_secs == null ? Infinity : a.eta_secs) - (b.eta_secs == null ? Infinity : b.eta_secs),
    ratio: (a, b) => parseFloat(fmtRatio(b) === "∞" ? 999 : fmtRatio(b)) - parseFloat(fmtRatio(a) === "∞" ? 999 : fmtRatio(a)),
    peers: (a, b) => (b.peers || 0) - (a.peers || 0),
  };
  return list.sort(by[app.sort] || by.queue);
}
function allCategories() {
  const names = new Map();
  (app.categories || []).forEach((c) => { if (c && c.name) names.set(c.name, c.path || ""); });
  app.torrents.forEach((t) => { if (t.category && !names.has(t.category)) names.set(t.category, ""); });
  return Array.from(names.entries()).map(([name, path]) => ({ name, path }))
    .sort((a, b) => a.name.localeCompare(b.name));
}
function allTags() {
  const counts = new Map();
  app.torrents.forEach((t) => (t.tags || []).forEach((tag) => counts.set(tag, (counts.get(tag) || 0) + 1)));
  return Array.from(counts.entries()).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
}

/* ---------------- rendering ---------------- */
function renderHeader() {
  $("#stat-down").textContent = fmtSpeed(app.stats.down_bps);
  $("#stat-up").textContent = fmtSpeed(app.stats.up_bps);
  $("#stat-peers").textContent = app.stats.peers || 0;
  $("#stat-seeders").textContent = app.stats.seeders || 0;
  $("#legend-down").textContent = fmtSpeed(app.stats.down_bps);
  $("#legend-up").textContent = fmtSpeed(app.stats.up_bps);
}
function renderSidebar() {
  $("#filter-nav").innerHTML = FILTERS.map((f) => {
    const n = app.torrents.filter((t) => matchesFilter(t, f.key)).length;
    return '<button class="filter-btn' + (app.filter === f.key ? " active" : "") +
      '" data-filter="' + f.key + '">' + icon(f.icon) +
      '<span class="fname">' + f.label + '</span><span class="count">' + n + "</span></button>";
  }).join("");

  const cats = allCategories();
  $("#cat-section").style.display = cats.length ? "" : "none";
  $("#category-nav").innerHTML =
    '<button class="filter-btn' + (!app.category ? " active" : "") + '" data-category="">' +
    icon("folder") + '<span class="fname">All categories</span></button>' +
    cats.map((c) => {
      const n = app.torrents.filter((t) => (t.category || "") === c.name).length;
      return '<button class="filter-btn' + (app.category === c.name ? " active" : "") +
        '" data-category="' + esc(c.name) + '" title="' + esc(c.path || c.name) + '">' + icon("folder") +
        '<span class="fname">' + esc(c.name) + '</span><span class="count">' + n + "</span></button>";
    }).join("");

  const tags = allTags();
  $("#tag-section").style.display = tags.length ? "" : "none";
  $("#tag-cloud").innerHTML = tags.map(([tag, n]) =>
    '<button class="tag-chip-btn' + (app.tag === tag ? " active" : "") + '" data-tag="' + esc(tag) + '">' +
    esc(tag) + " · " + n + "</button>").join("");

  $("#category-list").innerHTML = cats.map((c) => '<option value="' + esc(c.name) + '">').join("");

  const bn = { all: "layers", downloading: "down", seeding: "seed", paused: "pause", completed: "check" };
  $("#bottom-nav").innerHTML = FILTERS.map((f) => {
    const n = app.torrents.filter((t) => matchesFilter(t, f.key)).length;
    const label = f.key === "all" ? "All" : f.label;
    return '<button data-filter="' + f.key + '" class="' + (app.filter === f.key ? "active" : "") + '">' +
      icon(bn[f.key]) + "<span>" + label + "</span>" +
      (n ? '<span class="bn-count">' + n + "</span>" : "") + "</button>";
  }).join("");
}
function chipsHtml(t) {
  let h = '<span class="chip state-chip">' + esc(stateLabel(t)) + "</span>";
  if (t.queue_pos != null) h += '<span class="chip queue">#' + (Number(t.queue_pos) + 1) + " in queue</span>";
  if (t.category) h += '<span class="chip cat">' + icon("folder") + esc(t.category) + "</span>";
  (t.tags || []).forEach((tag) => { h += '<span class="chip">' + icon("tag") + esc(tag) + "</span>"; });
  return h;
}
function actionsHtml(t, compact) {
  const s = normState(t);
  const id = esc(t.id);
  let h = "";
  if (s === "paused") {
    h += '<button class="act-btn" data-action="resume" data-id="' + id + '" title="Resume">' + icon("play") + (compact ? "" : "Resume") + "</button>";
  } else {
    h += '<button class="act-btn" data-action="pause" data-id="' + id + '" title="Pause">' + icon("pause") + (compact ? "" : "Pause") + "</button>";
  }
  h += '<button class="act-btn icon" data-action="queue-up" data-id="' + id + '" title="Move up in queue" aria-label="Move up in queue">' + icon("chev-up") + "</button>";
  h += '<button class="act-btn icon" data-action="queue-down" data-id="' + id + '" title="Move down in queue" aria-label="Move down in queue">' + icon("chev-down") + "</button>";
  if (!compact) h += '<button class="act-btn" data-action="details" data-id="' + id + '">' + icon("info") + "Details</button>";
  h += '<button class="act-btn icon danger" data-action="remove" data-id="' + id + '" title="Remove torrent" aria-label="Remove torrent">' + icon("trash") + "</button>";
  return h;
}
function cardHtml(t) {
  const s = normState(t), p = pct(t);
  const fillCls = s === "seeding" || s === "completed" ? "seeding" : s === "paused" ? "paused" : "";
  return '<article class="glass torrent-card' + (t.error ? " error-card" : "") + '" data-card-id="' + esc(t.id) + '">' +
    '<div class="card-top"><span class="state-dot state-' + s + '"></span>' +
    '<div class="card-title-wrap"><h3 class="card-title" data-action="details" data-id="' + esc(t.id) + '" title="' + esc(t.name) + '">' + esc(t.name) + "</h3>" +
    '<div class="card-sub">' + chipsHtml(t) + "</div></div></div>" +
    '<div class="progress-row"><div class="progress-track"><div class="progress-fill ' + fillCls + '" style="width:' + p.toFixed(1) + '%"></div></div>' +
    '<span class="progress-pct">' + p.toFixed(p >= 99.95 || p === 0 ? 0 : 1) + "%</span></div>" +
    '<div class="card-stats">' +
      '<div class="cstat"><span>Size</span><b>' + fmtBytes(t.progress_bytes) + " / " + fmtBytes(t.total_bytes) + "</b></div>" +
      '<div class="cstat"><span>ETA</span><b>' + fmtEta(t.eta_secs, t) + "</b></div>" +
      '<div class="cstat"><span>Down</span><b class="down">' + fmtSpeed(t.down_bps) + "</b></div>" +
      '<div class="cstat"><span>Up</span><b class="up">' + fmtSpeed(t.up_bps) + "</b></div>" +
      '<div class="cstat"><span>Peers / Seeds</span><b>' + (t.peers || 0) + " / " + (t.seeders || 0) + "</b></div>" +
      '<div class="cstat"><span>Ratio</span><b>' + fmtRatio(t) + (t.ratio_limit != null ? " / " + t.ratio_limit : "") + "</b></div>" +
      '<div class="cstat"><span>Uploaded</span><b>' + fmtBytes(t.uploaded_bytes) + "</b></div>" +
      '<div class="cstat"><span>Files</span><b>' + ((t.files || []).filter((f) => f.selected !== false).length) + " / " + (t.files || []).length + "</b></div>" +
    "</div>" +
    (t.error ? '<div class="card-error">' + icon("alert") + "<span>" + esc(t.error) + "</span></div>" : "") +
    '<div class="card-actions">' + actionsHtml(t, false) + "</div></article>";
}
function tableHtml(list) {
  const rows = list.map((t) => {
    const s = normState(t), p = pct(t);
    const fillCls = s === "seeding" || s === "completed" ? "seeding" : s === "paused" ? "paused" : "";
    return "<tr data-card-id=\"" + esc(t.id) + "\">" +
      '<td><span class="state-dot state-' + s + '" style="display:inline-block;margin:0"></span></td>' +
      '<td class="td-name"><span class="card-title" data-action="details" data-id="' + esc(t.id) + '" title="' + esc(t.name) + '">' + esc(t.name) + "</span>" +
      '<div class="card-sub">' + chipsHtml(t) + "</div>" +
      (t.error ? '<div class="card-error">' + icon("alert") + "<span>" + esc(t.error) + "</span></div>" : "") + "</td>" +
      '<td class="td-progress"><div class="progress-track"><div class="progress-fill ' + fillCls + '" style="width:' + p.toFixed(1) + '%"></div></div>' +
      '<span class="muted">' + p.toFixed(1) + "% · " + fmtBytes(t.progress_bytes) + " / " + fmtBytes(t.total_bytes) + "</span></td>" +
      "<td>" + fmtSpeed(t.down_bps) + "</td><td>" + fmtSpeed(t.up_bps) + "</td>" +
      "<td>" + fmtEta(t.eta_secs, t) + "</td>" +
      "<td>" + (t.peers || 0) + " / " + (t.seeders || 0) + "</td>" +
      "<td>" + fmtRatio(t) + "</td>" +
      '<td class="td-actions">' + actionsHtml(t, true) + "</td></tr>";
  }).join("");
  return '<div class="glass table-wrap"><table class="torrents"><thead><tr>' +
    "<th></th><th>Name</th><th>Progress</th><th>Down</th><th>Up</th><th>ETA</th><th>Peers/Seeds</th><th>Ratio</th><th>Actions</th>" +
    "</tr></thead><tbody>" + rows + "</tbody></table></div>";
}
function renderList() {
  const list = visibleTorrents();
  const wrap = $("#torrent-list");
  wrap.className = "torrent-list " + app.view;
  wrap.innerHTML = !list.length ? "" :
    app.view === "table" ? tableHtml(list) : list.map(cardHtml).join("");

  const empty = $("#empty-state");
  empty.hidden = list.length > 0;
  if (app.page === "discover") empty.style.display = "none"; else empty.style.display = "";
  if (!list.length) {
    const filtering = app.search || app.filter !== "all" || app.category || app.tag;
    $("#empty-title").textContent = filtering ? "Nothing matches" : "No torrents yet";
    $("#empty-text").textContent = filtering
      ? "No torrents match the current filter and search. Try clearing them."
      : "Add a magnet link, a .torrent file, or a URL to get started. You can also drag & drop a .torrent file anywhere.";
    $("#empty-add").style.display = filtering ? "none" : "";
  }
  const totalDown = app.torrents.reduce((a, t) => a + (t.down_bps || 0), 0);
  $("#list-summary").textContent =
    list.length + " of " + app.torrents.length + " torrent" + (app.torrents.length === 1 ? "" : "s") +
    " · " + fmtBytes(app.torrents.reduce((a, t) => a + (t.total_bytes || 0), 0)) + " total" +
    (totalDown > 0 ? " · " + fmtSpeed(totalDown) + " down" : "");
  const bits = [];
  if (app.filter !== "all") bits.push(FILTERS.find((f) => f.key === app.filter).label);
  if (app.category) bits.push("Category: " + app.category);
  if (app.tag) bits.push("Tag: " + app.tag);
  if (app.search) bits.push('Search: "' + app.search + '"');
  $("#active-filter-label").textContent = bits.join("  ·  ");
  $("#view-cards").classList.toggle("active", app.view === "cards");
  $("#view-table").classList.toggle("active", app.view === "table");
}

/* ---------------- speed graph ---------------- */
function drawGraph() {
  const canvas = $("#speed-graph");
  if (!canvas) return;
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth, h = canvas.clientHeight || 96;
  if (!w) return;
  if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
    canvas.width = Math.round(w * dpr); canvas.height = Math.round(h * dpr);
  }
  const ctx = canvas.getContext("2d");
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const hist = app.history;
  const max = Math.max(1024, ...hist.map((p) => Math.max(p.down, p.up))) * 1.15;
  $("#graph-max").textContent = "peak " + fmtSpeed(max / 1.15);
  // grid
  ctx.strokeStyle = "rgba(255,255,255,0.09)"; ctx.lineWidth = 1;
  for (let i = 1; i <= 3; i++) {
    const y = (h / 4) * i;
    ctx.beginPath(); ctx.moveTo(0, y); ctx.lineTo(w, y); ctx.stroke();
  }
  if (hist.length < 2) return;
  const series = [
    { key: "down", line: "#38e1ff", fill: "rgba(56,225,255,0.28)" },
    { key: "up", line: "#ff7ad9", fill: "rgba(255,122,217,0.20)" },
  ];
  series.forEach(({ key, line, fill }) => {
    const pts = hist.map((p, i) => [
      (i / (HISTORY_MAX - 1)) * w + (w - ((hist.length - 1) / (HISTORY_MAX - 1)) * w),
      h - 3 - (p[key] / max) * (h - 10),
    ]);
    const grad = ctx.createLinearGradient(0, 0, 0, h);
    grad.addColorStop(0, fill); grad.addColorStop(1, "rgba(0,0,0,0)");
    ctx.beginPath();
    pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
    ctx.lineTo(pts[pts.length - 1][0], h); ctx.lineTo(pts[0][0], h); ctx.closePath();
    ctx.fillStyle = grad; ctx.fill();
    ctx.beginPath();
    pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
    ctx.strokeStyle = line; ctx.lineWidth = 2; ctx.lineJoin = "round";
    ctx.stroke();
    const [lx, ly] = pts[pts.length - 1];
    ctx.beginPath(); ctx.arc(lx - 1, ly, 3, 0, Math.PI * 2);
    ctx.fillStyle = line; ctx.fill();
    ctx.strokeStyle = "rgba(255,255,255,0.85)"; ctx.lineWidth = 1.2; ctx.stroke();
  });
}

/* ---------------- detail drawer ---------------- */
function selectedTorrent() {
  return app.torrents.find((t) => String(t.id) === String(app.selectedId)) || null;
}
function openDrawer(id) {
  app.selectedId = id;
  $("#drawer").hidden = false;
  $("#drawer-scrim").hidden = false;
  renderDrawer(true);
}
function closeDrawer() {
  app.selectedId = null;
  $("#drawer").hidden = true;
  $("#drawer-scrim").hidden = true;
}
function renderDrawer(force) {
  if (app.selectedId == null || $("#drawer").hidden) return;
  const active = document.activeElement;
  if (!force && active && $("#drawer").contains(active) &&
      ["INPUT", "SELECT", "TEXTAREA"].includes(active.tagName)) return; // don't yank focus mid-edit
  const t = selectedTorrent();
  if (!t) { closeDrawer(); return; }
  const s = normState(t), p = pct(t);
  $("#drawer-title").textContent = t.name;
  const files = t.files || [];
  const fileRows = files.length ? files.map((f) => {
    const fp = f.size ? Math.min(100, Math.max(0, ((Number(f.progress) || 0) / f.size) * 100)) : 0;
    return '<div class="file-row' + (f.selected === false ? " unselected" : "") + '">' +
      '<input type="checkbox" class="drawer-file-check" data-index="' + f.index + '"' + (f.selected !== false ? " checked" : "") +
      ' aria-label="Download ' + esc(f.path) + '" />' +
      '<div class="file-main"><div class="file-path" title="' + esc(f.path) + '">' + esc(f.path) + "</div>" +
      '<div class="file-meta">' + fmtBytes(f.size) + " · " + fp.toFixed(0) + "%</div></div>" +
      '<div class="file-progress"><div class="progress-track"><div class="progress-fill" style="width:' + fp + '%"></div></div></div>' +
      '<select class="drawer-file-priority" data-index="' + f.index + '" aria-label="Priority for ' + esc(f.path) + '">' +
        ["high", "normal", "low"].map((pr) =>
          '<option value="' + pr + '"' + ((f.priority || "normal") === pr ? " selected" : "") + ">" +
          pr.charAt(0).toUpperCase() + pr.slice(1) + "</option>").join("") +
      "</select></div>";
  }).join("") : '<p class="muted" style="padding:10px">No file information yet (metadata may still be loading).</p>';

  $("#drawer-body").innerHTML =
    '<div><div class="card-sub" style="margin:0 0 10px">' + chipsHtml(t) + "</div>" +
    '<div class="progress-row" style="margin:0"><div class="progress-track"><div class="progress-fill ' +
      (s === "seeding" || s === "completed" ? "seeding" : s === "paused" ? "paused" : "") +
      '" style="width:' + p.toFixed(1) + '%"></div></div><span class="progress-pct">' + p.toFixed(1) + "%</span></div>" +
    (t.error ? '<div class="card-error">' + icon("alert") + "<span>" + esc(t.error) + "</span></div>" : "") + "</div>" +

    '<section class="drawer-section"><h3>Transfer</h3><div class="kv-grid">' +
      '<div class="kv glass-inset"><span>Downloaded</span><b>' + fmtBytes(t.progress_bytes) + " / " + fmtBytes(t.total_bytes) + "</b></div>" +
      '<div class="kv glass-inset"><span>Uploaded</span><b>' + fmtBytes(t.uploaded_bytes) + "</b></div>" +
      '<div class="kv glass-inset"><span>Down / Up</span><b>' + fmtSpeed(t.down_bps) + " · " + fmtSpeed(t.up_bps) + "</b></div>" +
      '<div class="kv glass-inset"><span>ETA</span><b>' + fmtEta(t.eta_secs, t) + "</b></div>" +
      '<div class="kv glass-inset"><span>Peers / Seeders</span><b>' + (t.peers || 0) + " / " + (t.seeders || 0) + "</b></div>" +
      '<div class="kv glass-inset"><span>Ratio</span><b>' + fmtRatio(t) + (t.ratio_limit != null ? " (limit " + t.ratio_limit + ")" : "") + "</b></div>" +
    "</div></section>" +

    '<section class="drawer-section"><h3>Info</h3><div class="kv-grid">' +
      '<div class="kv glass-inset span2"><span>Info hash</span><div class="hash-row"><code>' + esc(t.info_hash || "—") + "</code>" +
        '<button class="act-btn icon" id="drawer-copy-hash" title="Copy info hash" aria-label="Copy info hash">' + icon("copy") + "</button></div></div>" +
      '<div class="kv glass-inset span2"><span>Output folder</span><b>' + esc(t.output_folder || "—") + "</b></div>" +
    "</div>" +
    '<div class="drawer-actions" style="margin-top:12px">' +
      (s === "paused"
        ? '<button class="btn primary" data-action="resume" data-id="' + esc(t.id) + '">' + icon("play") + "Resume</button>"
        : '<button class="btn ghost" data-action="pause" data-id="' + esc(t.id) + '">' + icon("pause") + "Pause</button>") +
      '<button class="btn ghost" id="drawer-open-folder">' + icon("folder") + "Open folder</button>" +
      '<button class="btn ghost" data-action="remove" data-id="' + esc(t.id) + '">' + icon("trash") + "Remove</button>" +
    "</div></section>" +

    '<section class="drawer-section"><h3>Files (' + files.filter((f) => f.selected !== false).length + " of " + files.length + ' selected)</h3>' +
      '<div class="file-tools"><button class="btn ghost sm" id="drawer-files-all">Select all</button>' +
      '<button class="btn ghost sm" id="drawer-files-none">Select none</button>' +
      '<span class="muted">Changes apply immediately. Priority: high downloads first.</span></div>' +
      '<div class="file-list glass-inset" style="max-height:340px">' + fileRows + "</div></section>" +

    '<section class="drawer-section"><h3>Organisation</h3>' +
      '<div class="form-grid">' +
        '<label class="field"><span>Category</span><input id="drawer-category" list="category-list" value="' + esc(t.category || "") + '" autocomplete="off" /></label>' +
        '<label class="field"><span>Tags <small>(comma separated)</small></span><input id="drawer-tags" value="' + esc((t.tags || []).join(", ")) + '" autocomplete="off" /></label>' +
        '<label class="field"><span>Ratio limit <small>(blank = no limit)</small></span>' +
          '<input id="drawer-ratio" type="number" min="0" step="0.1" placeholder="∞" value="' + (t.ratio_limit != null ? t.ratio_limit : "") + '" /></label>' +
      "</div>" +
      '<div class="drawer-actions" style="margin-top:12px"><button class="btn primary" id="drawer-save-meta">' + icon("check") + "Save changes</button></div>" +
    "</section>";

  // drawer-local wiring (re-bound each render)
  const copyBtn = $("#drawer-copy-hash");
  if (copyBtn) copyBtn.addEventListener("click", () => copyText(t.info_hash || "", "Info hash copied"));
  $("#drawer-open-folder").addEventListener("click", () =>
    act("open_folder", { id: t.id }).catch(() => {}));
  $$(".drawer-file-check").forEach((cb) => cb.addEventListener("change", () => {
    const only = $$(".drawer-file-check").filter((c) => c.checked).map((c) => Number(c.dataset.index));
    act("set_only_files", { id: t.id, only_files: only },
      only.length === files.length ? "All files selected" : only.length + " file(s) selected").catch(() => {});
  }));
  $$(".drawer-file-priority").forEach((sel) => sel.addEventListener("change", () => {
    act("set_file_priorities", { id: t.id, priorities: [[Number(sel.dataset.index), sel.value]] },
      "Priority set to " + sel.value).catch(() => {});
  }));
  const setAll = (checked) => {
    const only = checked ? files.map((f) => f.index) : [];
    act("set_only_files", { id: t.id, only_files: only },
      checked ? "All files selected" : "No files selected").catch(() => {});
  };
  const allBtn = $("#drawer-files-all"), noneBtn = $("#drawer-files-none");
  if (allBtn) allBtn.addEventListener("click", () => setAll(true));
  if (noneBtn) noneBtn.addEventListener("click", () => setAll(false));
  $("#drawer-save-meta").addEventListener("click", () => {
    const ratioRaw = $("#drawer-ratio").value.trim();
    act("set_torrent_meta", {
      id: t.id,
      category: $("#drawer-category").value.trim(),
      tags: parseTags($("#drawer-tags").value),
      ratio_limit: ratioRaw === "" ? null : Number(ratioRaw),
    }, "Torrent updated").then(() => renderDrawer(true)).catch(() => {});
  });
}
async function copyText(text, msg) {
  try { await navigator.clipboard.writeText(text); toast(msg, "success"); }
  catch (e) {
    const ta = document.createElement("textarea");
    ta.value = text; document.body.appendChild(ta); ta.select();
    try { document.execCommand("copy"); toast(msg, "success"); }
    catch (e2) { toast("Copy failed", "error", text); }
    ta.remove();
  }
}

/* ---------------- modals ---------------- */
function openModal(id) { $("#" + id).hidden = false; }
function closeModal(id) { $("#" + id).hidden = true; }

/* --- add torrent --- */
function resetAddForm() {
  $("#add-source").value = "";
  $("#add-category").value = "";
  $("#add-tags").value = "";
  $("#add-paused").checked = false;
  $("#add-file").value = "";
  app.pendingBytes = null;
  app.inspected = null;
  $("#add-file-name").textContent = "No file chosen";
  $("#add-file-clear").hidden = true;
  $("#inspect-result").hidden = true;
  $("#inspect-status").textContent = "Optional — preview contents and choose which files to download.";
}
function openAdd() { resetAddForm(); openModal("add-modal"); setTimeout(() => $("#add-source").focus(), 60); }
function arrayBufferToBase64(buf) {
  const bytes = new Uint8Array(buf);
  let bin = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    bin += String.fromCharCode.apply(null, bytes.subarray(i, i + CHUNK));
  }
  return btoa(bin);
}
async function setPendingFile(file) {
  if (!file) return;
  const buf = await file.arrayBuffer();
  app.pendingBytes = { name: file.name, base64: arrayBufferToBase64(buf) };
  app.inspected = null;
  $("#inspect-result").hidden = true;
  $("#add-file-name").textContent = file.name + " (" + fmtBytes(file.size) + ")";
  $("#add-file-clear").hidden = false;
  $("#add-source").value = "";
}
function renderInspect() {
  const r = app.inspected;
  const box = $("#inspect-result");
  if (!r) { box.hidden = true; return; }
  box.hidden = false;
  $("#inspect-name").textContent = r.name || "Torrent";
  $("#inspect-meta").textContent =
    fmtBytes(r.total_bytes) + " · " + (r.files || []).length + " file(s)" +
    (r.info_hash ? " · " + r.info_hash.slice(0, 12) + "…" : "");
  $("#inspect-files").innerHTML = (r.files || []).map((f) =>
    '<div class="file-row"><input type="checkbox" class="inspect-check" data-index="' + f.index + '" checked ' +
    'aria-label="Download ' + esc(f.path) + '" />' +
    '<div class="file-main"><div class="file-path" title="' + esc(f.path) + '">' + esc(f.path) + "</div>" +
    '<div class="file-meta">' + fmtBytes(f.size) + "</div></div></div>").join("");
  $$(".inspect-check").forEach((cb) => cb.addEventListener("change", updateInspectSelected));
  updateInspectSelected();
}
function updateInspectSelected() {
  if (!app.inspected) return;
  const checks = $$(".inspect-check");
  const sel = checks.filter((c) => c.checked);
  const size = (app.inspected.files || [])
    .filter((f) => sel.some((c) => Number(c.dataset.index) === f.index))
    .reduce((a, f) => a + (f.size || 0), 0);
  $("#inspect-selected").textContent =
    sel.length + " of " + checks.length + " selected · " + fmtBytes(size);
  checks.forEach((c) => c.closest(".file-row").classList.toggle("unselected", !c.checked));
}
async function doInspect() {
  const source = $("#add-source").value.trim();
  if (!app.pendingBytes) {
    const problem = validateSource(source);
    if (problem) { toast("That is not a torrent", "error", problem); $("#inspect-status").textContent = problem; return; }
  }
  const btn = $("#btn-inspect");
  btn.disabled = true;
  $("#inspect-status").textContent = "Inspecting…";
  try {
    app.inspected = app.pendingBytes
      ? await invoke("inspect_bytes", { bytes_base64: app.pendingBytes.base64 })
      : await invoke("inspect_torrent", { source });
    renderInspect();
    $("#inspect-status").textContent = "Pick the files you want, then add the torrent.";
  } catch (e) {
    app.inspected = null;
    renderInspect();
    $("#inspect-status").textContent = "Inspect failed — you can still add it directly.";
    toast("Could not inspect torrent", "error", errText(e));
  } finally { btn.disabled = false; }
}
async function doAdd() {
  const source = $("#add-source").value.trim();
  if (!app.pendingBytes) {
    const problem = validateSource(source);
    if (problem) { toast("That is not a torrent", "error", problem); return; }
  }
  let onlyFiles = null;
  if (app.inspected) {
    onlyFiles = $$(".inspect-check").filter((c) => c.checked).map((c) => Number(c.dataset.index));
    if (!onlyFiles.length) {
      toast("No files selected", "error", "Select at least one file, or clear the inspection.");
      return;
    }
  }
  const common = {
    category: $("#add-category").value.trim(),
    tags: parseTags($("#add-tags").value),
    paused: $("#add-paused").checked,
    only_files: onlyFiles,
  };
  const btn = $("#btn-add-confirm");
  btn.disabled = true;
  try {
    if (app.pendingBytes) {
      await invoke("add_torrent_bytes", Object.assign(
        { name: app.pendingBytes.name, bytes_base64: app.pendingBytes.base64 }, common));
    } else {
      await invoke("add_torrent", Object.assign({ source }, common));
    }
    closeModal("add-modal");
    toast(common.paused ? "Torrent added (paused)" : "Torrent added", "success",
      app.inspected ? app.inspected.name : undefined);
    await refresh();
  } catch (e) {
    toast("Could not add torrent", "error", errText(e));
  } finally { btn.disabled = false; }
}

/* --- remove --- */
function openRemove(id) {
  const t = app.torrents.find((x) => String(x.id) === String(id));
  if (!t) return;
  app.removeId = id;
  $("#remove-name").textContent = t.name;
  $("#remove-delete-files").checked = false;
  openModal("remove-modal");
}

/* --- settings --- */
function fillSettings() {
  const s = app.settings || {};
  $("#set-download-dir").value = s.download_dir || "";
  $("#set-watched-folder").value = s.watched_folder || "";
  $("#set-listen-port").value = s.listen_port ?? "";
  $("#set-peer-limit").value = s.peer_limit ?? "";
  $("#set-down-limit").value = s.download_limit_kbps ?? 0;
  $("#set-up-limit").value = s.upload_limit_kbps ?? 0;
  $("#set-max-downloads").value = s.max_active_downloads ?? "";
  $("#set-max-seeds").value = s.max_active_seeds ?? "";
  $("#set-default-ratio").value = s.default_ratio_limit != null ? s.default_ratio_limit : "";
  $("#set-dht").checked = !!s.enable_dht;
  $("#set-trackers").checked = !!s.enable_trackers;
  $("#set-notifications").checked = !!s.notifications;
  $("#set-extra-trackers").value = s.extra_trackers || "";
}
function numVal(sel, fallback) {
  const v = $(sel).value.trim();
  if (v === "") return fallback;
  const n = Number(v);
  return isNaN(n) ? fallback : n;
}
async function saveSettings() {
  const ratioRaw = $("#set-default-ratio").value.trim();
  const settings = {
    download_dir: $("#set-download-dir").value.trim(),
    watched_folder: $("#set-watched-folder").value.trim(),
    listen_port: numVal("#set-listen-port", 51413),
    peer_limit: numVal("#set-peer-limit", 200),
    download_limit_kbps: numVal("#set-down-limit", 0),
    upload_limit_kbps: numVal("#set-up-limit", 0),
    max_active_downloads: numVal("#set-max-downloads", 5),
    max_active_seeds: numVal("#set-max-seeds", 10),
    default_ratio_limit: ratioRaw === "" ? null : Number(ratioRaw),
    enable_dht: $("#set-dht").checked,
    enable_trackers: $("#set-trackers").checked,
    notifications: $("#set-notifications").checked,
    extra_trackers: $("#set-extra-trackers").value.trim(),
  };
  try {
    await invoke("save_settings", { settings });
    app.settings = settings;
    closeModal("settings-modal");
    toast("Settings saved", "success");
    await refresh();
  } catch (e) { toast("Could not save settings", "error", errText(e)); }
}

/* --- RSS --- */
function renderRss() {
  const list = $("#rss-list");
  if (!app.rss_feeds.length) {
    list.innerHTML = '<p class="muted">No RSS feeds yet. Add one above and matching torrents will be downloaded automatically.</p>';
    return;
  }
  list.innerHTML = app.rss_feeds.map((f) =>
    '<div class="rss-item glass-inset"><div class="rss-main">' +
    '<div class="rss-url">' + esc(f.url) + "</div>" +
    '<div class="rss-meta">' +
      (f.filter ? '<span class="chip">' + icon("search") + esc(f.filter) + "</span>" : "") +
      (f.category ? '<span class="chip cat">' + icon("folder") + esc(f.category) + "</span>" : "") +
      "<span>Last checked: " + esc(fmtDate(f.last_checked)) + "</span>" +
      (f.last_error ? '<span class="rss-error">' + esc(f.last_error) + "</span>" : "") +
    "</div></div>" +
    '<button class="act-btn icon danger" data-rss-remove="' + esc(f.id) + '" title="Remove feed" aria-label="Remove feed">' + icon("trash") + "</button>" +
    "</div>").join("");
  $$("[data-rss-remove]").forEach((btn) => btn.addEventListener("click", () =>
    act("remove_rss", { id: isNaN(Number(btn.dataset.rssRemove)) ? btn.dataset.rssRemove : Number(btn.dataset.rssRemove) },
      "RSS feed removed").then(renderRss).catch(() => {})));
}

/* --- create torrent --- */
async function doCreate() {
  const path = $("#create-path").value.trim();
  if (!path) { toast("Enter a file or folder path", "error"); return; }
  const trackers = $("#create-trackers").value.split("\n").map((x) => x.trim()).filter(Boolean);
  const btn = $("#btn-create-confirm");
  btn.disabled = true;
  try {
    const r = await invoke("create_torrent", { path, trackers, seed: $("#create-seed").checked });
    const box = $("#create-result");
    box.hidden = false;
    box.innerHTML =
      "<strong>Torrent created" + ($("#create-seed").checked ? " and seeding" : "") + "</strong>" +
      '<div class="row"><code>' + esc(r.magnet || "") + '</code>' +
      '<button class="act-btn" id="create-copy-magnet">' + icon("copy") + "Copy magnet</button></div>" +
      "<div>Info hash<br><code>" + esc(r.info_hash || "") + "</code></div>" +
      "<div>.torrent file<br><code>" + esc(r.torrent_path || "") + "</code></div>";
    const cb = $("#create-copy-magnet");
    if (cb) cb.addEventListener("click", () => copyText(r.magnet || "", "Magnet link copied"));
    toast("Torrent created", "success", r.torrent_path || undefined);
    await refresh();
  } catch (e) {
    toast("Could not create torrent", "error", errText(e));
  } finally { btn.disabled = false; }
}


/* ---------------- Discover catalogue ----------------
   Built-in legal torrents from official sources only: Linux installers,
   public-domain / Creative Commons media, open-source software.
   `source` is a direct official .torrent URL or magnet link.
   Entries verified against official project pages, December 2026. */
const CATALOG = [
  {"name": "Ubuntu 26.10 Desktop (amd64)", "category": "Linux ISOs", "size": "6.2 GiB", "licence": "Free / open source", "description": "Latest interim Ubuntu desktop release for 64-bit PCs. Verify SHA256SUMS from releases.ubuntu.com.", "source": "https://releases.ubuntu.com/26.10/ubuntu-26.10-desktop-amd64.iso.torrent"},
  {"name": "Ubuntu 26.10 Server (amd64)", "category": "Linux ISOs", "size": "2.7 GiB", "licence": "Free / open source", "description": "Ubuntu live server installer for 64-bit PCs.", "source": "https://releases.ubuntu.com/26.10/ubuntu-26.10-live-server-amd64.iso.torrent"},
  {"name": "Ubuntu 26.04.1 LTS Desktop (amd64)", "category": "Linux ISOs", "size": "6.0 GiB", "licence": "Free / open source", "description": "Current long-term support Ubuntu desktop installer.", "source": "https://releases.ubuntu.com/26.04/ubuntu-26.04.1-desktop-amd64.iso.torrent"},
  {"name": "Ubuntu 26.04.1 LTS Server (amd64)", "category": "Linux ISOs", "size": "2.7 GiB", "licence": "Free / open source", "description": "Current LTS Ubuntu live server installer.", "source": "https://releases.ubuntu.com/26.04/ubuntu-26.04.1-live-server-amd64.iso.torrent"},
  {"name": "Kubuntu 26.10 Desktop (amd64)", "category": "Linux ISOs", "size": "4.8 GiB", "licence": "Free / open source", "description": "Ubuntu flavour with the KDE Plasma desktop.", "source": "https://cdimages.ubuntu.com/kubuntu/releases/26.10/release/kubuntu-26.10-desktop-amd64.iso.torrent"},
  {"name": "Lubuntu 26.10 Desktop (amd64)", "category": "Linux ISOs", "size": "3.7 GiB", "licence": "Free / open source", "description": "Lightweight Ubuntu flavour with LXQt.", "source": "https://cdimages.ubuntu.com/lubuntu/releases/26.10/release/lubuntu-26.10-desktop-amd64.iso.torrent"},
  {"name": "Xubuntu 26.10 Desktop (amd64)", "category": "Linux ISOs", "size": "4.92 GiB", "licence": "Free / open source", "description": "Ubuntu flavour with the Xfce desktop.", "source": "https://cdimages.ubuntu.com/xubuntu/releases/26.10/release/xubuntu-26.10-desktop-amd64.iso.torrent"},
  {"name": "Xubuntu 26.10 Minimal (amd64)", "category": "Linux ISOs", "size": "3.09 GiB", "licence": "Free / open source", "description": "Minimal Xfce install.", "source": "https://cdimages.ubuntu.com/xubuntu/releases/26.10/release/xubuntu-26.10-minimal-amd64.iso.torrent"},
  {"name": "Debian 13.8.0 netinst (amd64)", "category": "Linux ISOs", "size": "758 MiB", "licence": "Free software", "description": "Small Debian network installer, current stable.", "source": "https://cdimage.debian.org/debian-cd/current/amd64/bt-cd/debian-13.8.0-amd64-netinst.iso.torrent"},
  {"name": "Debian Edu 13.8.0 netinst (amd64)", "category": "Linux ISOs", "size": "767 MiB", "licence": "Free software", "description": "Education-focused Debian blend installer.", "source": "https://cdimage.debian.org/debian-cd/current/amd64/bt-cd/debian-edu-13.8.0-amd64-netinst.iso.torrent"},
  {"name": "Debian Mac 13.8.0 netinst (amd64)", "category": "Linux ISOs", "size": "760 MiB", "licence": "Free software", "description": "Debian netinst for Intel Macs.", "source": "https://cdimage.debian.org/debian-cd/current/amd64/bt-cd/debian-mac-13.8.0-amd64-netinst.iso.torrent"},
  {"name": "Debian 13.8.0 Live GNOME (amd64)", "category": "Linux ISOs", "size": "3.6 GiB", "licence": "Free software", "description": "Try Debian with GNOME from USB, install if you like it.", "source": "https://cdimage.debian.org/debian-cd/current-live/amd64/bt-hybrid/debian-live-13.8.0-amd64-gnome.iso.torrent"},
  {"name": "Debian 13.8.0 Live KDE Plasma (amd64)", "category": "Linux ISOs", "size": "3.9 GiB", "licence": "Free software", "description": "Debian live image with KDE Plasma.", "source": "https://cdimage.debian.org/debian-cd/current-live/amd64/bt-hybrid/debian-live-13.8.0-amd64-kde.iso.torrent"},
  {"name": "Debian 13.8.0 Live Cinnamon (amd64)", "category": "Linux ISOs", "size": "3.9 GiB", "licence": "Free software", "description": "Debian live image with Cinnamon.", "source": "https://cdimage.debian.org/debian-cd/current-live/amd64/bt-hybrid/debian-live-13.8.0-amd64-cinnamon.iso.torrent"},
  {"name": "Debian 13.8.0 Live Xfce (amd64)", "category": "Linux ISOs", "size": "", "licence": "Free software", "description": "Lightweight Debian live image — good for older laptops.", "source": "https://cdimage.debian.org/debian-cd/current-live/amd64/bt-hybrid/debian-live-13.8.0-amd64-xfce.iso.torrent"},
  {"name": "Debian 13.8.0 Live LXDE (amd64)", "category": "Linux ISOs", "size": "", "licence": "Free software", "description": "Very lightweight Debian live image for old hardware.", "source": "https://cdimage.debian.org/debian-cd/current-live/amd64/bt-hybrid/debian-live-13.8.0-amd64-lxde.iso.torrent"},
  {"name": "Debian 13.8.0 Live Standard (amd64)", "category": "Linux ISOs", "size": "", "licence": "Free software", "description": "Text-only Debian live image, no desktop.", "source": "https://cdimage.debian.org/debian-cd/current-live/amd64/bt-hybrid/debian-live-13.8.0-amd64-standard.iso.torrent"},
  {"name": "Fedora Workstation 45 Live (x86_64)", "category": "Linux ISOs", "size": "2.72 GB", "licence": "Free / open source", "description": "Fedora's flagship GNOME desktop, official Fedora Project torrent.", "source": "https://torrent.fedoraproject.org/torrents/Fedora-Workstation-Live-x86_64-45.torrent"},
  {"name": "Fedora Workstation 45 Live (aarch64)", "category": "Linux ISOs", "size": "2.78 GB", "licence": "Free / open source", "description": "Fedora Workstation for ARM64 machines and VMs.", "source": "https://torrent.fedoraproject.org/torrents/Fedora-Workstation-Live-aarch64-45.torrent"},
  {"name": "Fedora Xfce 45 Live (x86_64)", "category": "Linux ISOs", "size": "2.80 GB", "licence": "Free / open source", "description": "Fedora spin with the Xfce desktop.", "source": "https://torrent.fedoraproject.org/torrents/Fedora-Xfce-Live-x86_64-45.torrent"},
  {"name": "Fedora LXDE 45 Live (x86_64)", "category": "Linux ISOs", "size": "2.47 GB", "licence": "Free / open source", "description": "Lightweight Fedora spin with LXDE.", "source": "https://torrent.fedoraproject.org/torrents/Fedora-LXDE-Live-x86_64-45.torrent"},
  {"name": "Fedora MATE-Compiz 45 Live (x86_64)", "category": "Linux ISOs", "size": "3.13 GB", "licence": "Free / open source", "description": "Fedora spin with the MATE desktop.", "source": "https://torrent.fedoraproject.org/torrents/Fedora-MATE_Compiz-Live-x86_64-45.torrent"},
  {"name": "Fedora Security Lab 45 Live (x86_64)", "category": "Linux ISOs", "size": "3.64 GB", "licence": "Free / open source", "description": "Fedora spin with security auditing and forensics tools.", "source": "https://torrent.fedoraproject.org/torrents/Fedora-Security-Live-x86_64-45.torrent"},
  {"name": "Arch Linux 2026.12.01 (x86_64)", "category": "Linux ISOs", "size": "1.2 GiB", "licence": "Free / open source", "description": "Monthly Arch installer ISO; BitTorrent is Arch's recommended download. Verify SHA256 and PGP signature.", "source": "https://archlinux.cs.nycu.edu.tw/iso/2026.12.01/archlinux-2026.12.01-x86_64.iso.torrent"},
  {"name": "Linux Mint 27 Cinnamon (64-bit)", "category": "Linux ISOs", "size": "", "licence": "Free / open source", "description": "Flagship Linux Mint, LTS supported until 2031. Verify at linuxmint.com/verify.php.", "source": "https://linuxmint.com/torrents/linuxmint-27-cinnamon-64bit.iso.torrent"},
  {"name": "Linux Mint 27 Xfce (64-bit)", "category": "Linux ISOs", "size": "", "licence": "Free / open source", "description": "Lightweight Linux Mint edition — great on older laptops.", "source": "https://linuxmint.com/torrents/linuxmint-27-xfce-64bit.iso.torrent"},
  {"name": "Linux Mint 27 MATE (64-bit)", "category": "Linux ISOs", "size": "", "licence": "Free / open source", "description": "Linux Mint with the classic MATE desktop.", "source": "https://linuxmint.com/torrents/linuxmint-27-mate-64bit.iso.torrent"},
  {"name": "LMDE 7 Cinnamon (64-bit)", "category": "Linux ISOs", "size": "~3 GB", "licence": "Free / open source", "description": "Linux Mint Debian Edition with Cinnamon.", "source": "https://www.linuxmint.com/torrents/lmde-7-cinnamon-64bit.iso.torrent"},
  {"name": "Kali Linux 2026.3 Installer (amd64)", "category": "Linux ISOs", "size": "4.70 GiB", "licence": "Free / open source", "description": "Penetration-testing distro installer. Only test systems you own or have permission for.", "source": "https://cdimage.kali.org/current/kali-linux-2026.3-installer-amd64.iso.torrent"},
  {"name": "Kali Linux 2026.3 NetInstaller (amd64)", "category": "Linux ISOs", "size": "712 MiB", "licence": "Free / open source", "description": "Small Kali network installer.", "source": "https://cdimage.kali.org/current/kali-linux-2026.3-installer-netinst-amd64.iso.torrent"},
  {"name": "Kali Linux 2026.3 Live (amd64)", "category": "Linux ISOs", "size": "", "licence": "Free / open source", "description": "Boot Kali from USB without installing.", "source": "https://cdimage.kali.org/current/kali-linux-2026.3-live-amd64.iso.torrent"},
  {"name": "Kali Linux 2026.3 Live Everything (amd64)", "category": "Linux ISOs", "size": "", "licence": "Free / open source", "description": "Live Kali with nearly all tools included.", "source": "https://cdimage.kali.org/current/kali-linux-2026.3-live-everything-amd64.iso.torrent"},
  {"name": "Manjaro GNOME 26.1.3 (full)", "category": "Linux ISOs", "size": "", "licence": "Free / open source", "description": "Arch-based Manjaro with GNOME.", "source": "https://download.manjaro.org/gnome/26.1.3/manjaro-gnome-26.1.3-261028-linux72.iso.torrent"},
  {"name": "Manjaro KDE Plasma 26.1.3 (full)", "category": "Linux ISOs", "size": "", "licence": "Free / open source", "description": "Arch-based Manjaro with KDE Plasma.", "source": "https://download.manjaro.org/kde/26.1.3/manjaro-kde-26.1.3-261028-linux72.iso.torrent"},
  {"name": "Manjaro Xfce 26.1.3 (full)", "category": "Linux ISOs", "size": "", "licence": "Free / open source", "description": "Arch-based Manjaro with Xfce.", "source": "https://download.manjaro.org/xfce/26.1.3/manjaro-xfce-26.1.3-261028-linux72.iso.torrent"},
  {"name": "openSUSE Leap 16.1 Offline Installer (x86_64)", "category": "Linux ISOs", "size": "4.2 GiB", "licence": "Free / open source", "description": "Stable Leap installer that works offline. Needs x86-64-v2 CPU (2008 or later).", "source": "https://download.opensuse.org/distribution/leap/16.1/offline/Leap-16.1-offline-installer-x86_64.install.iso.torrent"},
  {"name": "Big Buck Bunny — Blender open movie", "category": "Films & media", "size": "", "licence": "CC BY 3.0", "description": "Blender Foundation open animated short (2008). Free to share and remix with credit.", "source": "https://webtorrent.io/torrents/bigBuckBunny.torrent"},
  {"name": "Sintel — Blender open movie", "category": "Films & media", "size": "", "licence": "CC BY 3.0", "description": "Blender Foundation fantasy open movie (2010). Free to share with credit.", "source": "https://webtorrent.io/torrents/sintel.torrent"},
  {"name": "Tears of Steel — Blender open movie", "category": "Films & media", "size": "", "licence": "CC BY 3.0", "description": "Blender Foundation sci-fi open movie (2012).", "source": "https://webtorrent.io/torrents/tearsOfSteel.torrent"},
  {"name": "Cosmos Laundromat — Blender open movie", "category": "Films & media", "size": "", "licence": "CC BY 4.0", "description": "Blender Studio open movie (2015).", "source": "https://webtorrent.io/torrents/cosmosLaundromat.torrent"},
  {"name": "Night of the Living Dead (1968)", "category": "Films & media", "size": "", "licence": "Public domain (US)", "description": "Romero horror classic from the Internet Archive. Torrent contains the item's files — use file selection to pick just the film.", "source": "https://archive.org/download/night-of-the-living-dead-1968/night-of-the-living-dead-1968_archive.torrent"},
  {"name": "Nosferatu (1922)", "category": "Films & media", "size": "", "licence": "Public domain (US)", "description": "Murnau silent horror classic from the Internet Archive.", "source": "https://archive.org/download/nosferatu/nosferatu_archive.torrent"},
];
function discoverCategories() {
  return ["All"].concat(Array.from(new Set(CATALOG.map((c) => c.category))));
}
function renderDiscover() {
  const cats = discoverCategories();
  $("#discover-cats").innerHTML = cats.map((c) => {
    const n = c === "All" ? CATALOG.length : CATALOG.filter((x) => x.category === c).length;
    return '<button class="tag-chip-btn' + (app.discoverCat === c ? " active" : "") +
      '" data-discover-cat="' + esc(c) + '">' + esc(c) + " · " + n + "</button>";
  }).join("");
  const q = app.discoverSearch.trim().toLowerCase();
  const list = CATALOG.filter((c) =>
    (app.discoverCat === "All" || c.category === app.discoverCat) &&
    (!q || [c.name, c.category, c.description, c.licence].join(" ").toLowerCase().includes(q)));
  $("#discover-summary").textContent =
    list.length + " of " + CATALOG.length + " legal torrents" +
    (app.discoverCat !== "All" ? " in " + app.discoverCat : "") +
    (q ? ' matching "' + app.discoverSearch + '"' : "") + ".";
  $("#discover-grid").innerHTML = list.length ? list.map((c) => {
    const idx = CATALOG.indexOf(c);
    let host = "";
    try { host = new URL(c.source).hostname; } catch (e) { host = "magnet link"; }
    return '<article class="glass discover-card">' +
      "<h3>" + esc(c.name) + "</h3>" +
      '<div class="discover-meta"><span class="chip cat">' + esc(c.category) + "</span>" +
      (c.size ? '<span class="chip">' + esc(c.size) + "</span>" : "") +
      (c.licence ? '<span class="chip">' + esc(c.licence) + "</span>" : "") + "</div>" +
      "<p>" + esc(c.description) + "</p>" +
      '<div class="discover-actions">' +
      '<button class="btn primary sm" data-discover-add="' + idx + '">' + icon("plus") + "Add torrent</button>" +
      '<button class="btn ghost sm" data-discover-copy="' + idx + '">' + icon("copy") + "Copy link</button>" +
      "</div>" +
      '<div class="discover-source">Official source: ' + esc(host) + "</div></article>";
  }).join("") : '<div class="glass empty" style="grid-column:1/-1"><h2>Nothing matches</h2><p>Try a different search or category.</p></div>';
}
function setPage(page) {
  app.page = page;
  const discover = page === "discover";
  $("#discover").hidden = !discover;
  $("#torrent-list").style.display = discover ? "none" : "";
  $("#empty-state").style.display = discover ? "none" : "";
  $("#list-meta").style.display = discover ? "none" : "";
  $("#library-search-box").style.display = discover ? "none" : "";
  $("#sort").closest(".sort-box").style.display = discover ? "none" : "";
  $(".view-toggle").style.display = discover ? "none" : "";
  $("#tab-library").classList.toggle("active", !discover);
  $("#tab-discover").classList.toggle("active", discover);
  $("#tab-library").setAttribute("aria-selected", String(!discover));
  $("#tab-discover").setAttribute("aria-selected", String(discover));
  if (discover) renderDiscover(); else renderList();
}
async function addFromCatalog(idx, btn) {
  const c = CATALOG[idx];
  if (!c) return;
  if (btn) btn.disabled = true;
  try {
    await invoke("add_torrent", {
      source: c.source, category: c.category, tags: ["discover"],
      paused: false, only_files: null,
    });
    toast("Added: " + c.name, "success", "Downloading from the official source. Verify ISO checksums after it finishes.");
    setPage("library");
    await refresh();
  } catch (e) {
    toast("Could not add " + c.name, "error", errText(e));
  } finally { if (btn) btn.disabled = false; }
}

/* ---------------- refresh / polling ---------------- */
async function refresh() {
  if (app.polling) return;
  app.polling = true;
  try {
    const state = await invoke("get_state");
    app.torrents = state.torrents || [];
    app.settings = state.settings || {};
    app.rss_feeds = state.rss_feeds || [];
    app.categories = state.categories || [];
    app.stats = state.stats || { down_bps: 0, up_bps: 0, peers: 0, seeders: 0 };
    app.history.push({ down: app.stats.down_bps || 0, up: app.stats.up_bps || 0 });
    if (app.history.length > HISTORY_MAX) app.history.shift();
    renderHeader();
    renderSidebar();
    renderList();
    drawGraph();
    renderDrawer(false);
    if (!$("#rss-modal").hidden) renderRss();
  } catch (e) {
    // Keep the last good UI; surface once in a while via console + summary line.
    console.error("get_state failed:", e);
    $("#list-summary").textContent = "Connection problem — retrying… (" + errText(e) + ")";
  } finally {
    app.polling = false;
  }
}

/* ---------------- wiring ---------------- */
function setFilter(key) {
  app.filter = key;
  renderSidebar();
  renderList();
}
function wire() {
  $("#tab-library").addEventListener("click", () => setPage("library"));
  $("#tab-discover").addEventListener("click", () => setPage("discover"));
  $("#empty-discover").addEventListener("click", () => setPage("discover"));
  $("#discover-search").addEventListener("input", (e) => { app.discoverSearch = e.target.value; renderDiscover(); });
  document.addEventListener("click", (e) => {
    const catBtn = e.target.closest("[data-discover-cat]");
    if (catBtn) { app.discoverCat = catBtn.dataset.discoverCat; renderDiscover(); return; }
    const addBtn = e.target.closest("[data-discover-add]");
    if (addBtn) { addFromCatalog(Number(addBtn.dataset.discoverAdd), addBtn); return; }
    const copyBtn = e.target.closest("[data-discover-copy]");
    if (copyBtn) {
      const c = CATALOG[Number(copyBtn.dataset.discoverCopy)];
      if (c) copyText(c.source, "Torrent link copied");
    }
  });
  $("#btn-add").addEventListener("click", openAdd);
  $("#fab-add").addEventListener("click", openAdd);
  $("#empty-add").addEventListener("click", openAdd);
  $("#btn-pause-all").addEventListener("click", () => act("pause_all", {}, "All torrents paused").catch(() => {}));
  $("#btn-resume-all").addEventListener("click", () => act("resume_all", {}, "All torrents resumed").catch(() => {}));
  $("#btn-settings").addEventListener("click", () => { fillSettings(); openModal("settings-modal"); });
  $("#btn-settings-save").addEventListener("click", saveSettings);
  $("#btn-rss").addEventListener("click", () => { renderRss(); openModal("rss-modal"); });
  $("#btn-create").addEventListener("click", () => {
    $("#create-result").hidden = true;
    openModal("create-modal");
    setTimeout(() => $("#create-path").focus(), 60);
  });
  $("#btn-create-confirm").addEventListener("click", doCreate);

  // add modal
  $("#btn-add-confirm").addEventListener("click", doAdd);
  $("#btn-inspect").addEventListener("click", doInspect);
  $("#add-file").addEventListener("change", (e) => setPendingFile(e.target.files[0]));
  $("#add-file-clear").addEventListener("click", () => {
    app.pendingBytes = null; app.inspected = null;
    $("#add-file").value = "";
    $("#add-file-name").textContent = "No file chosen";
    $("#add-file-clear").hidden = true;
    renderInspect();
  });
  $("#add-source").addEventListener("input", () => {
    if (app.pendingBytes && $("#add-source").value.trim()) {
      app.pendingBytes = null;
      $("#add-file-name").textContent = "No file chosen";
      $("#add-file-clear").hidden = true;
    }
    app.inspected = null;
    renderInspect();
  });
  $("#inspect-all").addEventListener("click", () => {
    $$(".inspect-check").forEach((c) => { c.checked = true; });
    updateInspectSelected();
  });
  $("#inspect-none").addEventListener("click", () => {
    $$(".inspect-check").forEach((c) => { c.checked = false; });
    updateInspectSelected();
  });

  // remove modal
  $("#btn-remove-confirm").addEventListener("click", async () => {
    const deleteFiles = $("#remove-delete-files").checked;
    const id = app.removeId;
    closeModal("remove-modal");
    if (String(app.selectedId) === String(id)) closeDrawer();
    await act("remove_torrent", { id, delete_files: deleteFiles },
      deleteFiles ? "Torrent and files deleted" : "Torrent removed").catch(() => {});
  });

  // RSS
  $("#btn-rss-add").addEventListener("click", async () => {
    const url = $("#rss-url").value.trim();
    if (!url) { toast("Enter a feed URL", "error"); return; }
    try {
      await invoke("add_rss", {
        url, filter: $("#rss-filter").value.trim(), category: $("#rss-category").value.trim(),
      });
      $("#rss-url").value = ""; $("#rss-filter").value = ""; $("#rss-category").value = "";
      toast("RSS feed added", "success");
      await refresh(); renderRss();
    } catch (e) { toast("Could not add RSS feed", "error", errText(e)); }
  });
  $("#btn-rss-check").addEventListener("click", () =>
    act("check_rss_now", {}, "RSS feeds checked").then(renderRss).catch(() => {}));

  // modal close buttons + scrim click
  $$("[data-close]").forEach((btn) =>
    btn.addEventListener("click", () => closeModal(btn.dataset.close)));
  $$(".modal-scrim").forEach((scrim) =>
    scrim.addEventListener("mousedown", (e) => { if (e.target === scrim) scrim.hidden = true; }));

  // drawer
  $("#drawer-close").addEventListener("click", closeDrawer);
  $("#drawer-scrim").addEventListener("click", closeDrawer);

  // sidebar + bottom nav (delegated; re-rendered every poll)
  document.addEventListener("click", (e) => {
    const filterBtn = e.target.closest("[data-filter]");
    if (filterBtn) { setFilter(filterBtn.dataset.filter); return; }
    const catBtn = e.target.closest("[data-category]");
    if (catBtn) {
      app.category = catBtn.dataset.category || null;
      renderSidebar(); renderList(); return;
    }
    const tagBtn = e.target.closest("[data-tag]");
    if (tagBtn) {
      app.tag = app.tag === tagBtn.dataset.tag ? null : tagBtn.dataset.tag;
      renderSidebar(); renderList(); return;
    }
    const actionEl = e.target.closest("[data-action]");
    if (!actionEl) return;
    const rawId = actionEl.dataset.id;
    const t = app.torrents.find((x) => String(x.id) === String(rawId));
    const id = t ? t.id : rawId;
    switch (actionEl.dataset.action) {
      case "details": openDrawer(id); break;
      case "pause": act("pause_torrent", { id }, "Paused" + (t ? ": " + t.name : "")).catch(() => {}); break;
      case "resume": act("resume_torrent", { id }, "Resumed" + (t ? ": " + t.name : "")).catch(() => {}); break;
      case "remove": openRemove(id); break;
      case "queue-up": act("move_queue", { id, direction: "up" }).catch(() => {}); break;
      case "queue-down": act("move_queue", { id, direction: "down" }).catch(() => {}); break;
    }
  });

  // search / sort / view
  $("#search").addEventListener("input", (e) => { app.search = e.target.value; renderList(); });
  $("#sort").addEventListener("change", (e) => { app.sort = e.target.value; renderList(); });
  const setView = (v) => {
    app.view = v;
    localStorage.setItem("glasstorrent-view", v);
    renderList();
  };
  $("#view-cards").addEventListener("click", () => setView("cards"));
  $("#view-table").addEventListener("click", () => setView("table"));

  // keyboard
  document.addEventListener("keydown", (e) => {
    const typing = ["INPUT", "TEXTAREA", "SELECT"].includes(document.activeElement.tagName);
    if (e.key === "Escape") {
      $$(".modal-scrim").forEach((m) => { m.hidden = true; });
      closeDrawer();
    } else if ((e.key === "/" && !typing) || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k")) {
      e.preventDefault();
      $("#search").focus(); $("#search").select();
    } else if (e.key === "Enter" && !$("#add-modal").hidden &&
               document.activeElement === $("#add-source") && (e.ctrlKey || e.metaKey)) {
      doAdd();
    }
  });

  // drag & drop .torrent files
  let dragDepth = 0;
  window.addEventListener("dragenter", (e) => {
    if (e.dataTransfer && Array.from(e.dataTransfer.types || []).includes("Files")) {
      dragDepth++; $("#drop-overlay").hidden = false;
    }
  });
  window.addEventListener("dragleave", () => {
    if (--dragDepth <= 0) { dragDepth = 0; $("#drop-overlay").hidden = true; }
  });
  window.addEventListener("dragover", (e) => e.preventDefault());
  window.addEventListener("drop", async (e) => {
    e.preventDefault();
    dragDepth = 0; $("#drop-overlay").hidden = true;
    const file = e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files[0];
    if (!file) return;
    if (!/\.torrent$/i.test(file.name)) {
      toast("That doesn't look like a .torrent file", "error", file.name);
      return;
    }
    openAdd();
    await setPendingFile(file);
    doInspect();
  });

  window.addEventListener("resize", drawGraph);
}

/* ---------------- init ---------------- */
async function init() {
  if (!IS_TAURI) $("#demo-badge").hidden = false;
  wire();
  await refresh();
  app.pollTimer = setInterval(refresh, 1500);

  // Backend push events (Tauri only)
  if (window.__TAURI__ && window.__TAURI__.event &&
      typeof window.__TAURI__.event.listen === "function") {
    try {
      await window.__TAURI__.event.listen("torrent-event", (event) => {
        const p = event && event.payload;
        let msg = null, type = "info", detail;
        if (typeof p === "string") msg = p;
        else if (p && typeof p === "object") {
          msg = p.message || p.title || p.name ||
            (p.kind ? String(p.kind).replace(/_/g, " ") : null) ||
            (p.type ? String(p.type).replace(/_/g, " ") : null);
          detail = p.detail || p.error || (p.name && p.message ? p.name : undefined);
          const kind = String(p.kind || p.type || "").toLowerCase();
          if (kind.includes("error") || kind.includes("fail") || p.error) type = "error";
          else if (kind.includes("finish") || kind.includes("complet") || kind.includes("added")) type = "success";
        }
        if (msg) toast(msg.charAt(0).toUpperCase() + msg.slice(1), type, detail);
        refresh();
      });
    } catch (e) {
      console.warn("torrent-event listen failed:", e);
    }
  }
  if (!IS_TAURI) {
    toast("Demo mode", "info", "Not running inside Tauri — showing sample data. All actions are simulated.");
  }
}
document.addEventListener("DOMContentLoaded", init);
