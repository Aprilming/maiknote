//! 新一代无感同步引擎：后台常驻，本地监听 + 秒级轮询远端。
//!
//! 远端采用完全可读的明文目录布局（类似 iCloud，不使用隐藏文件夹）：
//! - MaikNote/<空间名>/<相对路径>                 所有笔记、子目录、图片与附件明文存放
//! - MaikNote/默认空间/{metadata,directories,assistants}.json
//! - MaikNote/_sync/registry/<dev>--<rev>.json   全局空间列表快照
//! - MaikNote/_sync/state/<wsId>/                空间身份与每台设备的快照清单
//! - MaikNote/_sync/meta/<wsId>/                 自定义空间的索引文件
//! - MaikNote/_sync/history/<wsId>/<hash>/       版本历史（供右键「历史版本」恢复）
//!
//! 本地状态放在 <app_config>/sync-state/。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, oneshot, Mutex as TokioMutex};

use crate::webdav::{self, Dav, DavEntry, SyncProgress, SyncReport};

const STATE_FORMAT: u32 = 3;
const REMOTE_SYNC_ROOT: &str = "MaikNote/_sync";
const MAX_FILES: usize = 20_000;
const MAX_DEPTH: usize = 16;
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_secs(3);
const LOCAL_DEBOUNCE: Duration = Duration::from_millis(650);
const LOCAL_SCAN: Duration = Duration::from_millis(800);
const RESERVED_ROOT_JSON: [&str; 3] = ["metadata.json", "directories.json", "assistants.json"];

// ============================================================
// 数据结构
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceMarker {
    #[serde(default = "state_format")]
    format: u32,
    #[serde(default)]
    workspace_id: String,
    #[serde(default)]
    created_at: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    remote_dir: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
}

fn state_format() -> u32 {
    STATE_FORMAT
}

impl Default for WorkspaceMarker {
    fn default() -> Self {
        Self {
            format: STATE_FORMAT,
            workspace_id: String::new(),
            created_at: 0,
            remote_dir: String::new(),
            name: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Entry {
    #[serde(default)]
    state: String,
    #[serde(default)]
    hash: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    mtime: u64,
    #[serde(default)]
    updated_at: u64,
    #[serde(default)]
    device: String,
}

impl Entry {
    fn is_live(&self) -> bool {
        self.state == "live"
    }

    fn version(&self) -> (u64, String) {
        (self.updated_at, self.device.clone())
    }

    fn deleted(updated_at: u64, device: &str) -> Self {
        Self {
            state: "deleted".to_string(),
            hash: String::new(),
            size: 0,
            mtime: 0,
            updated_at,
            device: device.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScanCache {
    #[serde(default)]
    size: u64,
    #[serde(default)]
    mtime: u64,
    #[serde(default)]
    hash: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceManifest {
    #[serde(default = "state_format")]
    format: u32,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    rev: u64,
    #[serde(default)]
    published_at: u64,
    #[serde(default)]
    entries: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestCache {
    #[serde(default)]
    file: String,
    #[serde(default)]
    etag: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    mtime: u64,
    #[serde(default)]
    manifest: DeviceManifest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalState {
    #[serde(default = "state_format")]
    format: u32,
    #[serde(default)]
    workspace_id: String,
    #[serde(default)]
    clock: u64,
    #[serde(default)]
    base: BTreeMap<String, Entry>,
    #[serde(default)]
    scan: BTreeMap<String, ScanCache>,
    #[serde(default)]
    manifest_cache: BTreeMap<String, ManifestCache>,
    #[serde(default)]
    known_objects: BTreeSet<String>,
    #[serde(default)]
    my_rev: u64,
    #[serde(default)]
    my_entries: BTreeMap<String, Entry>,
    #[serde(default)]
    paused_after_wipe: bool,
}

impl Default for LocalState {
    fn default() -> Self {
        Self {
            format: STATE_FORMAT,
            workspace_id: String::new(),
            clock: 0,
            base: BTreeMap::new(),
            scan: BTreeMap::new(),
            manifest_cache: BTreeMap::new(),
            known_objects: BTreeSet::new(),
            my_rev: 0,
            my_entries: BTreeMap::new(),
            paused_after_wipe: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryItem {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub saved_at: u64,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub blob: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusPayload {
    pub workspace_id: String,
    pub running: bool,
    pub last_sync_at: u64,
    pub last_error: String,
    pub report: Option<SyncReport>,
}

#[derive(Clone)]
struct RuntimeWorkspace {
    id: String,
    #[allow(dead_code)]
    name: String,
    content_root: PathBuf,
    meta_root: PathBuf,
    remote_dir: String,
    url: String,
    username: String,
    password: String,
    insecure_tls: bool,
}

impl RuntimeWorkspace {
    fn local_path(&self, key: &str) -> Option<PathBuf> {
        if let Some(rel) = key.strip_prefix("c/") {
            safe_join(&self.content_root, rel)
        } else if let Some(rel) = key.strip_prefix("m/") {
            safe_join(&self.meta_root, rel)
        } else {
            None
        }
    }
}

fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') {
        return None;
    }
    let mut out = root.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        out.push(seg);
    }
    Some(out)
}

fn safe_ws_id(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

// ============================================================
// 基础工具
// ============================================================

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut bytes);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target.parent().ok_or_else(|| format!("路径没有父目录: {}", target.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("建目录失败: {e}"))?;
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".mn-sync-{}-{seq}.tmp", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("写临时文件失败: {e}"))?;
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("落盘失败: {e}"));
    }
    Ok(())
}

fn state_dir(app: &AppHandle, ws_id: &str) -> Result<PathBuf, String> {
    Ok(webdav::app_config(app)?.join("sync-state").join(safe_ws_id(ws_id)))
}

fn state_file(app: &AppHandle, ws_id: &str) -> Result<PathBuf, String> {
    Ok(state_dir(app, ws_id)?.join("state.json"))
}

fn load_state(app: &AppHandle, ws_id: &str) -> LocalState {
    let Ok(path) = state_file(app, ws_id) else { return LocalState::default(); };
    let Ok(text) = fs::read_to_string(path) else { return LocalState::default(); };
    match serde_json::from_str::<LocalState>(&text) {
        Ok(s) if s.format == STATE_FORMAT => s,
        _ => LocalState::default(),
    }
}

fn save_state(app: &AppHandle, ws_id: &str, state: &LocalState) -> Result<(), String> {
    let path = state_file(app, ws_id)?;
    let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    write_file_atomic(&path, &bytes)
}

fn get_device_id(app: &AppHandle) -> Result<String, String> {
    let dir = webdav::app_config(app)?.join("sync-state");
    let path = dir.join("device-id");
    if let Ok(text) = fs::read_to_string(&path) {
        let id = text.trim().to_string();
        if !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Ok(id);
        }
    }
    let id = random_hex(12);
    fs::create_dir_all(&dir).map_err(|e| format!("建同步状态目录失败: {e}"))?;
    fs::write(&path, id.as_bytes()).map_err(|e| format!("写设备 ID 失败: {e}"))?;
    Ok(id)
}

fn blob_cache_path(app: &AppHandle, hash: &str) -> Result<PathBuf, String> {
    if !is_sha256(hash) {
        return Err(format!("对象哈希不合法: {hash}"));
    }
    Ok(webdav::app_config(app)?.join("sync-state").join("blobs").join(&hash[..2]).join(hash))
}

fn blob_cache_put(app: &AppHandle, hash: &str, bytes: &[u8]) -> Result<(), String> {
    let path = blob_cache_path(app, hash)?;
    write_file_atomic(&path, bytes)
}

fn blob_cache_get(app: &AppHandle, hash: &str) -> Option<Vec<u8>> {
    let path = blob_cache_path(app, hash).ok()?;
    let bytes = fs::read(path).ok()?;
    if sha256_hex(&bytes) == hash {
        Some(bytes)
    } else {
        None
    }
}

fn display_path(key: &str) -> String {
    if let Some(rel) = key.strip_prefix("c/") {
        rel.to_string()
    } else if let Some(rel) = key.strip_prefix("m/") {
        format!("meta/{rel}")
    } else {
        key.to_string()
    }
}

fn path_hash(key: &str) -> String {
    sha256_hex(key.as_bytes())
}

// ============================================================
// 本地扫描
// ============================================================

#[derive(Debug, Clone)]
struct ScannedFile {
    path: PathBuf,
    size: u64,
    mtime: u64,
    hash: String,
}

fn scan_one_file(key: &str, path: &Path, state: &mut LocalState) -> Result<ScannedFile, String> {
    let meta = fs::metadata(path).map_err(|e| format!("读取文件信息失败 {}: {e}", path.display()))?;
    let size = meta.len();
    let mtime = mtime_ms(&meta);
    if let Some(c) = state.scan.get(key) {
        if c.size == size && c.mtime == mtime && !c.hash.is_empty() {
            return Ok(ScannedFile { path: path.to_path_buf(), size, mtime, hash: c.hash.clone() });
        }
    }
    let bytes = fs::read(path).map_err(|e| format!("读取文件失败 {}: {e}", path.display()))?;
    let hash = sha256_hex(&bytes);
    Ok(ScannedFile { path: path.to_path_buf(), size, mtime, hash })
}

fn scan_content(root: &Path, state: &mut LocalState, out: &mut BTreeMap<String, ScannedFile>, new_scan: &mut BTreeMap<String, ScanCache>) -> Result<(), String> {
    let mut stack: Vec<(PathBuf, String, usize)> = vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((dir, rel, depth)) = stack.pop() {
        let rd = fs::read_dir(&dir).map_err(|e| format!("扫描本地目录失败 {}: {e}", dir.display()))?;
        for item in rd {
            let entry = item.map_err(|e| format!("扫描本地文件失败: {e}"))?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "node_modules" || name.ends_with(".mn-sync-tmp") {
                continue;
            }
            let ft = entry.file_type().map_err(|e| format!("读取文件类型失败: {e}"))?;
            if ft.is_symlink() {
                continue;
            }
            let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if ft.is_dir() {
                if depth >= MAX_DEPTH {
                    continue;
                }
                stack.push((entry.path(), child_rel, depth + 1));
                continue;
            }
            if depth == 0 && RESERVED_ROOT_JSON.contains(&name.as_str()) {
                continue;
            }
            if out.len() >= MAX_FILES {
                return Err(format!("本地文件超过 {MAX_FILES} 个，已跳过这次同步"));
            }
            let key = format!("c/{child_rel}");
            let sc = scan_one_file(&key, &entry.path(), state)?;
            if sc.size > MAX_BYTES {
                continue;
            }
            new_scan.insert(key.clone(), ScanCache { size: sc.size, mtime: sc.mtime, hash: sc.hash.clone() });
            out.insert(key, sc);
        }
    }
    Ok(())
}

fn scan_meta(root: &Path, state: &mut LocalState, out: &mut BTreeMap<String, ScannedFile>, new_scan: &mut BTreeMap<String, ScanCache>) -> Result<(), String> {
    if !root.exists() {
        fs::create_dir_all(root).map_err(|e| format!("建索引目录失败: {e}"))?;
    }
    let rd = fs::read_dir(root).map_err(|e| format!("扫描索引目录失败 {}: {e}", root.display()))?;
    for item in rd {
        let entry = item.map_err(|e| format!("扫描索引文件失败: {e}"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || !name.ends_with(".json") {
            continue;
        }
        let ft = entry.file_type().map_err(|e| format!("读取文件类型失败: {e}"))?;
        if !ft.is_file() {
            continue;
        }
        let meta = entry.metadata().map_err(|e| format!("读取索引信息失败: {e}"))?;
        if meta.len() > MAX_BYTES {
            continue;
        }
        let key = format!("m/{name}");
        let sc = scan_one_file(&key, &entry.path(), state)?;
        new_scan.insert(key.clone(), ScanCache { size: sc.size, mtime: sc.mtime, hash: sc.hash.clone() });
        out.insert(key, sc);
    }
    Ok(())
}

fn scan_local(app: &AppHandle, rt: &RuntimeWorkspace, state: &mut LocalState) -> Result<BTreeMap<String, ScannedFile>, String> {
    if !rt.content_root.is_dir() {
        return Err(format!("本地空间目录不存在: {}", rt.content_root.display()));
    }
    let _ = app;
    let mut out = BTreeMap::new();
    let mut new_scan = BTreeMap::new();
    scan_content(&rt.content_root, state, &mut out, &mut new_scan)?;
    scan_meta(&rt.meta_root, state, &mut out, &mut new_scan)?;
    state.scan = new_scan;
    Ok(out)
}

fn write_local_key(rt: &RuntimeWorkspace, key: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let path = rt.local_path(key).ok_or_else(|| format!("不合法的同步路径: {key}"))?;
    write_file_atomic(&path, bytes)?;
    Ok(path)
}

fn record_written(key: &str, path: &Path, bytes: &[u8], state: &mut LocalState, local_files: &mut BTreeMap<String, ScannedFile>) {
    let meta = fs::metadata(path).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(bytes.len() as u64);
    let mtime = meta.as_ref().map(mtime_ms).unwrap_or_else(webdav::now_ms);
    let hash = sha256_hex(bytes);
    state.scan.insert(key.to_string(), ScanCache { size, mtime, hash: hash.clone() });
    local_files.insert(key.to_string(), ScannedFile { path: path.to_path_buf(), size, mtime, hash });
}

fn cleanup_empty_parents(mut cur: Option<&Path>, root: &Path) {
    while let Some(dir) = cur {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

fn remove_local_key(rt: &RuntimeWorkspace, key: &str, state: &mut LocalState, local_files: &mut BTreeMap<String, ScannedFile>) -> Result<bool, String> {
    let Some(path) = rt.local_path(key) else { return Ok(false); };
    let existed = path.exists();
    if existed {
        fs::remove_file(&path).map_err(|e| format!("删除本地文件失败 {}: {e}", path.display()))?;
    }
    state.scan.remove(key);
    local_files.remove(key);
    if key.starts_with("c/") {
        cleanup_empty_parents(path.parent(), &rt.content_root);
    }
    Ok(existed)
}

// ============================================================
// 远端读写
// ============================================================

async fn ensure_marker(dav: &Dav, state_rel: &str, remote_dir: &str, name: &str) -> Result<WorkspaceMarker, String> {
    let rel = format!("{state_rel}/workspace.json");
    if let Some(bytes) = dav.get_optional(&rel).await? {
        if let Ok(m) = serde_json::from_slice::<WorkspaceMarker>(&bytes) {
            if m.format == STATE_FORMAT && !m.workspace_id.is_empty() {
                return Ok(m);
            }
        }
    }
    dav.ensure_dir_chain(state_rel).await?;
    let marker = WorkspaceMarker {
        format: STATE_FORMAT,
        workspace_id: format!("ws-{}", random_hex(8)),
        created_at: webdav::now_ms(),
        remote_dir: remote_dir.to_string(),
        name: name.to_string(),
    };
    let body = serde_json::to_vec_pretty(&marker).map_err(|e| e.to_string())?;
    // 两台设备同时首次建空间时，以第一次落盘成功的为准
    if let Some(bytes) = dav.get_optional(&rel).await? {
        if let Ok(m) = serde_json::from_slice::<WorkspaceMarker>(&bytes) {
            if m.format == STATE_FORMAT && !m.workspace_id.is_empty() {
                return Ok(m);
            }
        }
    }
    dav.put(&rel, body).await?;
    match dav.get_optional(&rel).await? {
        Some(bytes) => Ok(serde_json::from_slice::<WorkspaceMarker>(&bytes).unwrap_or(marker)),
        None => Ok(marker),
    }
}

struct FetchedRemote {
    merged: BTreeMap<String, Entry>,
    own_max_rev: u64,
    own_files: Vec<String>,
    device_count: usize,
}

fn parse_dev_filename(name: &str) -> Option<(String, u64)> {
    let stem = name.strip_suffix(".json")?;
    let (dev, rev) = stem.rsplit_once("--")?;
    let rev = rev.parse::<u64>().ok()?;
    if dev.is_empty() || !dev.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    Some((dev.to_string(), rev))
}

async fn fetch_remote_manifests(dav: &Dav, state_rel: &str, state: &mut LocalState, device_id: &str) -> Result<FetchedRemote, String> {
    let dev_rel = format!("{state_rel}/devices");
    let entries = match dav.propfind_opt(&dev_rel, "1").await? {
        Some(v) => v,
        None => {
            state.manifest_cache.clear();
            return Ok(FetchedRemote { merged: BTreeMap::new(), own_max_rev: 0, own_files: Vec::new(), device_count: 0 });
        }
    };
    // 每台设备只取 rev 最大的清单
    let mut latest: BTreeMap<String, (u64, String, DavEntry)> = BTreeMap::new();
    let mut own_files: Vec<String> = Vec::new();
    let mut own_max_rev = 0u64;
    for e in entries {
        if e.is_dir {
            continue;
        }
        let Some(name) = e.rel.rsplit('/').next() else { continue; };
        let Some((dev, rev)) = parse_dev_filename(name) else { continue; };
        if dev == device_id {
            own_files.push(name.to_string());
            own_max_rev = own_max_rev.max(rev);
        }
        match latest.get(&dev) {
            Some((cur, _, _)) if *cur >= rev => {}
            _ => { latest.insert(dev, (rev, name.to_string(), e)); }
        }
    }
    let mut new_cache: BTreeMap<String, ManifestCache> = BTreeMap::new();
    let mut merged: BTreeMap<String, Entry> = BTreeMap::new();
    for (dev, (_rev, name, listing)) in &latest {
        let rel = format!("{dev_rel}/{name}");
        let cached = state.manifest_cache.get(dev).cloned().filter(|c| {
            c.file == *name && c.size == listing.size && c.mtime == listing.mtime && c.etag == listing.etag
        });
        let manifest = if let Some(mut c) = cached {
            if c.manifest.device_id.is_empty() {
                c.manifest.device_id = dev.clone();
            }
            c.manifest
        } else {
            let Some(bytes) = dav.get_optional(&rel).await? else { continue; };
            let Ok(mut m) = serde_json::from_slice::<DeviceManifest>(&bytes) else { continue; };
            if m.format != STATE_FORMAT || m.entries.len() > MAX_FILES * 2 {
                continue;
            }
            if m.device_id.is_empty() {
                m.device_id = dev.clone();
            }
            if m.device_id != *dev {
                continue;
            }
            m
        };
        for (key, e) in &manifest.entries {
            if !(e.state == "live" || e.state == "deleted") {
                continue;
            }
            if e.state == "live" && !is_sha256(&e.hash) {
                continue;
            }
            match merged.get(key) {
                Some(cur) if cur.version() >= e.version() => {}
                _ => { merged.insert(key.clone(), e.clone()); }
            }
        }
        let cache_size = listing.size;
        let cache_mtime = listing.mtime;
        let cache_etag = listing.etag.clone();
        let file_name = name.clone();
        // 清单本身记录自己的 rev，优先用清单里的
        let mut manifest_for_cache = manifest;
        if manifest_for_cache.rev == 0 {
            manifest_for_cache.rev = latest.get(dev).map(|v| v.0).unwrap_or(0);
        }
        new_cache.insert(dev.clone(), ManifestCache {
            file: file_name,
            etag: cache_etag,
            size: cache_size,
            mtime: cache_mtime,
            manifest: manifest_for_cache,
        });
        // 注意：上面的 manifest 被移动，循环内已消费完 entries
    }
    state.manifest_cache = new_cache;
    Ok(FetchedRemote {
        merged,
        own_max_rev,
        own_files,
        device_count: latest.len(),
    })
}

fn workspace_state_rel(ws_id: &str) -> String {
    format!("{REMOTE_SYNC_ROOT}/state/{}", safe_ws_id(ws_id))
}

fn workspace_history_rel(ws_id: &str) -> String {
    format!("{REMOTE_SYNC_ROOT}/history/{}", safe_ws_id(ws_id))
}

fn workspace_meta_rel(ws_id: &str) -> String {
    format!("{REMOTE_SYNC_ROOT}/meta/{}", safe_ws_id(ws_id))
}

/// 把同步键映射成 WebDAV 上的真实明文路径：
/// - 内容文件 c/<rel> 直接放在 <root_rel>/<rel>（类似 iCloud，打开网盘就能直接看到笔记和目录）
/// - 默认空间索引 m/<name> 放在 <root_rel>/<name>；自定义空间索引放在 MaikNote/_sync/meta/<wsId>/<name>
fn remote_file_rel(root_rel: &str, ws_id: &str, key: &str) -> Result<String, String> {
    if let Some(rel) = key.strip_prefix("c/") {
        if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') || rel.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
            return Err(format!("不合法的远端路径: {key}"));
        }
        Ok(format!("{root_rel}/{rel}"))
    } else if let Some(name) = key.strip_prefix("m/") {
        if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
            return Err(format!("不合法的远端索引路径: {key}"));
        }
        if ws_id == "icloud" {
            Ok(format!("{root_rel}/{name}"))
        } else {
            Ok(format!("{}/{name}", workspace_meta_rel(ws_id)))
        }
    } else {
        Err(format!("未知的同步键: {key}"))
    }
}

/// 空文件（0 字节）的固定 SHA-256。
/// Nginx < 1.21.4 的 ngx_http_dav_module 对 0 字节 PUT 会直接返回 500（无 temp_file），
/// 清单本身已经记录了 size=0 与该哈希，下载侧可直接还原空文件，上传侧遇 500 时可安全降级。
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

async fn upload_remote_file(
    dav: &Dav,
    root_rel: &str,
    ws_id: &str,
    app: &AppHandle,
    key: &str,
    hash: &str,
    bytes: &[u8],
) -> Result<(), String> {
    if sha256_hex(bytes) != hash {
        return Err("本地文件哈希校验失败".to_string());
    }
    blob_cache_put(app, hash, bytes)?;
    let rel = remote_file_rel(root_rel, ws_id, key)?;
    if let Some((parent, _)) = rel.rsplit_once('/') {
        dav.ensure_dir_chain(parent).await?;
    }
    if let Err(e) = dav.put(&rel, bytes.to_vec()).await {
        if bytes.is_empty() && hash == EMPTY_SHA256 && e.contains("500") {
            eprintln!("[sync_engine] 服务端不支持 0 字节 PUT ({rel})，已按空文件记录到清单: {e}");
            let _ = dav.delete(&rel).await;
            return Ok(());
        }
        return Err(e);
    }
    Ok(())
}

async fn fetch_remote_file(
    dav: &Dav,
    root_rel: &str,
    ws_id: &str,
    app: &AppHandle,
    key: &str,
    expected_hash: &str,
) -> Result<Vec<u8>, String> {
    if expected_hash == EMPTY_SHA256 {
        return Ok(Vec::new());
    }
    if is_sha256(expected_hash) {
        if let Some(bytes) = blob_cache_get(app, expected_hash) {
            return Ok(bytes);
        }
    }
    let rel = remote_file_rel(root_rel, ws_id, key)?;
    let bytes = dav.get(&rel).await?;
    let actual_hash = sha256_hex(&bytes);
    let _ = blob_cache_put(app, &actual_hash, &bytes);
    Ok(bytes)
}

async fn delete_remote_file(dav: &Dav, root_rel: &str, ws_id: &str, key: &str) {
    if let Ok(rel) = remote_file_rel(root_rel, ws_id, key) {
        let _ = dav.delete(&rel).await;
    }
}

async fn save_history(
    dav: &Dav,
    ws_id: &str,
    local_state_dir: &Path,
    app: &AppHandle,
    key: &str,
    hash: &str,
    bytes: Option<&[u8]>,
    reason: &str,
    device_id: &str,
) -> Result<(), String> {
    if !is_sha256(hash) {
        return Ok(());
    }
    let owned: Option<Vec<u8>> = match bytes {
        Some(b) => {
            let _ = blob_cache_put(app, hash, b);
            Some(b.to_vec())
        }
        None => blob_cache_get(app, hash),
    };
    let Some(content) = owned else {
        return Ok(());
    };
    let p_hash = path_hash(key);
    let dir_rel = format!("{}/{p_hash}", workspace_history_rel(ws_id));
    let id = format!("{}-{}", now_nanos(), &hash[..8]);
    let item = HistoryItem {
        id: id.clone(),
        path: display_path(key),
        saved_at: webdav::now_ms(),
        device_id: device_id.to_string(),
        reason: reason.to_string(),
        blob: hash.to_string(),
        size: content.len() as u64,
    };
    let body = serde_json::to_vec_pretty(&item).map_err(|e| e.to_string())?;
    // 先写本地历史镜像，保证即便云端历史上传失败，本机仍有可恢复备份
    let mirror = local_state_dir.join("history").join(&p_hash).join(format!("{id}.json"));
    write_file_atomic(&mirror, &body)?;
    dav.ensure_dir_chain(&dir_rel).await?;
    if !content.is_empty() {
        dav.put(&format!("{dir_rel}/{id}.blob"), content).await?;
    }
    dav.put(&format!("{dir_rel}/{id}.json"), body).await?;
    Ok(())
}

// ============================================================
// 合并算法：文本 diff3 + JSON 结构化合并
// ============================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct Hunk {
    start: usize,
    end: usize,
    lines: Vec<String>,
}

fn split_lines(s: &str) -> Vec<String> {
    s.split_inclusive('\n').map(|x| x.to_string()).collect()
}

fn diff_hunks(base: &[String], target: &[String]) -> Vec<Hunk> {
    if base == target {
        return Vec::new();
    }
    let mut prefix = 0usize;
    while prefix < base.len() && prefix < target.len() && base[prefix] == target[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < base.len() - prefix && suffix < target.len() - prefix
        && base[base.len() - 1 - suffix] == target[target.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mb = &base[prefix..base.len() - suffix];
    let mt = &target[prefix..target.len() - suffix];
    if mb.is_empty() && mt.is_empty() {
        return Vec::new();
    }
    if mb.len().saturating_mul(mt.len()) > 2_000_000 {
        return vec![Hunk { start: prefix, end: prefix + mb.len(), lines: mt.to_vec() }];
    }
    let n = mb.len();
    let m = mt.len();
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if mb[i] == mt[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut cur: Option<Hunk> = None;
    let mut i = 0usize;
    let mut j = 0usize;
    while i < n || j < m {
        if i < n && j < m && mb[i] == mt[j] {
            if let Some(h) = cur.take() {
                hunks.push(h);
            }
            i += 1;
            j += 1;
            continue;
        }
        let take_target = j < m && (i == n || dp[i][j + 1] >= dp[i + 1][j]);
        if take_target {
            let h = cur.get_or_insert_with(|| Hunk { start: prefix + i, end: prefix + i, lines: Vec::new() });
            h.lines.push(mt[j].clone());
            j += 1;
        } else {
            let h = cur.get_or_insert_with(|| Hunk { start: prefix + i, end: prefix + i, lines: Vec::new() });
            h.end = prefix + i + 1;
            i += 1;
        }
    }
    if let Some(h) = cur.take() {
        hunks.push(h);
    }
    hunks
}

fn hunks_conflict(a: &Hunk, b: &Hunk) -> bool {
    if a == b {
        return false;
    }
    let ea = a.start == a.end;
    let eb = b.start == b.end;
    if ea && eb {
        return a.start == b.start;
    }
    if ea {
        return a.start > b.start && a.start < b.end;
    }
    if eb {
        return b.start > a.start && b.start < a.end;
    }
    a.start < b.end && b.start < a.end
}

fn merge3(base: &str, ours: &str, theirs: &str) -> Result<String, String> {
    if ours == theirs {
        return Ok(ours.to_string());
    }
    if ours == base {
        return Ok(theirs.to_string());
    }
    if theirs == base {
        return Ok(ours.to_string());
    }
    let bl = split_lines(base);
    let ol = split_lines(ours);
    let tl = split_lines(theirs);
    let mut hunks = diff_hunks(&bl, &ol);
    hunks.extend(diff_hunks(&bl, &tl));
    hunks.sort_by(|a, b| {
        a.start.cmp(&b.start)
            .then(a.end.cmp(&b.end))
            .then(a.lines.cmp(&b.lines))
    });
    hunks.dedup();
    for i in 0..hunks.len() {
        for j in i + 1..hunks.len() {
            if hunks_conflict(&hunks[i], &hunks[j]) {
                return Err(format!("双方改动了重叠行（{}–{}）", hunks[i].start + 1, hunks[i].end.max(hunks[i].start + 1)));
            }
        }
    }
    let mut out = String::new();
    let mut cursor = 0usize;
    for h in &hunks {
        if h.start < cursor {
            return Err("合并区间重叠".to_string());
        }
        if h.start > cursor {
            for line in &bl[cursor..h.start] {
                out.push_str(line);
            }
        }
        for line in &h.lines {
            out.push_str(line);
        }
        if h.end > cursor {
            cursor = h.end;
        }
    }
    if cursor < bl.len() {
        for line in &bl[cursor..] {
            out.push_str(line);
        }
    }
    Ok(out)
}

fn is_keyed_array(arr: &[Value]) -> bool {
    arr.iter().all(|v| v.as_object().and_then(|o| o.get("id")).and_then(|v| v.as_str()).is_some())
}

fn array_id_map(arr: &[Value]) -> (Vec<String>, BTreeMap<String, &Value>) {
    let mut order = Vec::new();
    let mut map = BTreeMap::new();
    for v in arr {
        if let Some(id) = v.as_object().and_then(|o| o.get("id")).and_then(|v| v.as_str()) {
            if !map.contains_key(id) {
                order.push(id.to_string());
            }
            map.insert(id.to_string(), v);
        }
    }
    (order, map)
}

fn value_updated_at(v: &Value) -> Option<u64> {
    v.as_object()?.get("updatedAt")?.as_u64()
}

fn merge_keyed_arrays(base: Option<&[Value]>, local: &[Value], remote: &[Value]) -> Value {
    let (l_order, l_map) = array_id_map(local);
    let (r_order, r_map) = array_id_map(remote);
    let b_map: BTreeMap<String, &Value> = base.map(array_id_map).map(|(_, m)| m).unwrap_or_default();
    let mut order: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for id in l_order.into_iter().chain(r_order.into_iter()) {
        if seen.insert(id.clone()) {
            order.push(id);
        }
    }
    let mut result: Vec<Value> = Vec::new();
    for id in order {
        let l = l_map.get(&id).copied();
        let r = r_map.get(&id).copied();
        let b = b_map.get(&id).copied();
        let chosen: Option<Value> = match (l, r) {
            (None, None) => None,
            (Some(lv), None) => {
                if let Some(bv) = b {
                    if lv == bv { None } else { Some(lv.clone()) }
                } else {
                    Some(lv.clone())
                }
            }
            (None, Some(rv)) => {
                if let Some(bv) = b {
                    if rv == bv { None } else { Some(rv.clone()) }
                } else {
                    Some(rv.clone())
                }
            }
            (Some(lv), Some(rv)) => {
                if lv == rv {
                    Some(lv.clone())
                } else if let (Some(lu), Some(ru)) = (value_updated_at(lv), value_updated_at(rv)) {
                    if lu > ru { Some(lv.clone()) } else if ru > lu { Some(rv.clone()) } else { Some(merge_json_value(b, lv, rv)) }
                } else {
                    Some(merge_json_value(b, lv, rv))
                }
            }
        };
        if let Some(v) = chosen {
            result.push(v);
        }
    }
    Value::Array(result)
}

fn merge_json_value(base: Option<&Value>, local: &Value, remote: &Value) -> Value {
    if local == remote {
        return local.clone();
    }
    if let Some(b) = base {
        if local == b {
            return remote.clone();
        }
        if remote == b {
            return local.clone();
        }
    }
    match (local, remote) {
        (Value::Object(lo), Value::Object(ro)) => {
            let bo = base.and_then(|b| b.as_object());
            let mut keys: BTreeSet<&str> = BTreeSet::new();
            keys.extend(lo.keys().map(|k| k.as_str()));
            keys.extend(ro.keys().map(|k| k.as_str()));
            if let Some(b) = bo {
                keys.extend(b.keys().map(|k| k.as_str()));
            }
            let mut out = serde_json::Map::new();
            for k in keys {
                let l = lo.get(k);
                let r = ro.get(k);
                let b = bo.and_then(|m| m.get(k));
                match (l, r) {
                    (None, None) => {}
                    (Some(lv), None) => {
                        let keep = match b {
                            Some(bv) => lv != bv,
                            None => true,
                        };
                        if keep {
                            out.insert(k.to_string(), lv.clone());
                        }
                    }
                    (None, Some(rv)) => {
                        let keep = match b {
                            Some(bv) => rv != bv,
                            None => true,
                        };
                        if keep {
                            out.insert(k.to_string(), rv.clone());
                        }
                    }
                    (Some(lv), Some(rv)) => {
                        out.insert(k.to_string(), merge_json_value(b, lv, rv));
                    }
                }
            }
            Value::Object(out)
        }
        (Value::Array(la), Value::Array(ra)) if is_keyed_array(la) && is_keyed_array(ra) => {
            merge_keyed_arrays(base.and_then(|b| b.as_array()).map(|v| v.as_slice()), la, ra)
        }
        _ => local.clone(),
    }
}

fn metadata_notes_count(bytes: &[u8]) -> Option<usize> {
    let val: Value = serde_json::from_slice(bytes).ok()?;
    val.get("notes")?.as_array().map(|a| a.len())
}

/// 判断新索引相对旧索引是否发生「断崖式清空」（旧 >= 5 篇，新 <= 1 篇，且仍有 >= 3 篇 .md 笔记文件）
fn is_metadata_cliff_drop(old_bytes: &[u8], new_bytes: &[u8], md_count: usize) -> bool {
    if md_count < 3 {
        return false;
    }
    let Some(old_n) = metadata_notes_count(old_bytes) else { return false; };
    let Some(new_n) = metadata_notes_count(new_bytes) else { return false; };
    old_n >= 5 && new_n <= 1
}

fn merge_json_documents(base: Option<&[u8]>, local: &[u8], remote: &[u8]) -> Result<Vec<u8>, String> {
    let lv: Value = serde_json::from_slice(local).map_err(|e| format!("本地索引不是合法 JSON: {e}"))?;
    let rv: Value = serde_json::from_slice(remote).map_err(|e| format!("远端索引不是合法 JSON: {e}"))?;
    let bv: Option<Value> = base.and_then(|b| serde_json::from_slice::<Value>(b).ok());
    let merged = merge_json_value(bv.as_ref(), &lv, &rv);
    if merged == lv {
        return Ok(local.to_vec());
    }
    if merged == rv {
        return Ok(remote.to_vec());
    }
    let mut out = serde_json::to_vec_pretty(&merged).map_err(|e| e.to_string())?;
    out.push(b'\n');
    Ok(out)
}

// ============================================================
// 单空间同步流程
// ============================================================

enum LocalDelta {
    None,
    Live(ScannedFile),
    Delete,
}

fn local_delta(base: Option<&Entry>, local: Option<&ScannedFile>) -> LocalDelta {
    match (local, base) {
        (Some(sc), Some(b)) if b.is_live() && b.hash == sc.hash => LocalDelta::None,
        (Some(sc), _) => LocalDelta::Live(sc.clone()),
        (None, Some(b)) if b.is_live() => LocalDelta::Delete,
        _ => LocalDelta::None,
    }
}

fn remote_changed(base: Option<&Entry>, remote: Option<&Entry>) -> bool {
    match (base, remote) {
        (None, None) => false,
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (Some(b), Some(r)) => b != r,
    }
}

fn active_contains(active: &BTreeSet<String>, key: &str) -> bool {
    if let Some(rel) = key.strip_prefix("c/") {
        active.contains(rel) || active.contains(key)
    } else {
        active.contains(key)
    }
}

fn next_clock(state: &mut LocalState, candidate: u64, used: &mut Option<u64>) -> u64 {
    if let Some(c) = *used {
        return c;
    }
    if state.clock < candidate {
        state.clock = candidate;
    }
    let c = state.clock;
    *used = Some(c);
    c
}

fn emit_progress(app: &AppHandle, ws_id: &str, phase: &str, done: u32, total: u32, detail: &str) {
    let _ = app.emit("webdav://progress", SyncProgress {
        workspace_id: ws_id.to_string(),
        phase: phase.to_string(),
        done,
        total,
        detail: detail.to_string(),
    });
}

async fn upload_local_entry(
    app: &AppHandle,
    dav: &Dav,
    root_rel: &str,
    ws_id: &str,
    state: &mut LocalState,
    local_files: &mut BTreeMap<String, ScannedFile>,
    key: &str,
    clock: u64,
    device_id: &str,
) -> Result<Entry, String> {
    let sc = local_files.get(key).cloned().ok_or_else(|| format!("本地文件已不存在: {key}"))?;
    let bytes = fs::read(&sc.path).map_err(|e| format!("读取本地文件失败 {}: {e}", sc.path.display()))?;
    let hash = sha256_hex(&bytes);
    upload_remote_file(dav, root_rel, ws_id, app, key, &hash, &bytes).await?;
    record_written(key, &sc.path, &bytes, state, local_files);
    let meta = fs::metadata(&sc.path).ok();
    let mtime = meta.as_ref().map(mtime_ms).unwrap_or(sc.mtime);
    Ok(Entry {
        state: "live".to_string(),
        hash,
        size: bytes.len() as u64,
        mtime,
        updated_at: clock,
        device: device_id.to_string(),
    })
}

async fn apply_remote_live(
    app: &AppHandle,
    rt: &RuntimeWorkspace,
    dav: &Dav,
    root_rel: &str,
    state: &mut LocalState,
    local_files: &mut BTreeMap<String, ScannedFile>,
    key: &str,
    entry: &Entry,
) -> Result<bool, String> {
    if let Some(sc) = local_files.get(key) {
        if sc.hash == entry.hash {
            return Ok(false);
        }
    }
    let bytes = fetch_remote_file(dav, root_rel, &rt.id, app, key, &entry.hash).await?;
    let path = write_local_key(rt, key, &bytes)?;
    record_written(key, &path, &bytes, state, local_files);
    Ok(true)
}

async fn publish_manifest(
    dav: &Dav,
    state_rel: &str,
    state: &mut LocalState,
    out: &BTreeMap<String, Entry>,
    device_id: &str,
    own_files: &[String],
) -> Result<(), String> {
    if out == &state.my_entries && state.my_rev > 0 {
        return Ok(());
    }
    let rev = state.my_rev + 1;
    let dev_rel = format!("{state_rel}/devices");
    dav.ensure_dir_chain(&dev_rel).await?;
    let file = format!("{device_id}--{rev:020}.json");
    let manifest = DeviceManifest {
        format: STATE_FORMAT,
        device_id: device_id.to_string(),
        rev,
        published_at: webdav::now_ms(),
        entries: out.clone(),
    };
    let body = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    let put = dav.put(&format!("{dev_rel}/{file}"), body).await?;
    state.manifest_cache.insert(device_id.to_string(), ManifestCache {
        file: file.clone(),
        etag: put.etag,
        size: put.size,
        mtime: put.mtime,
        manifest,
    });
    state.my_entries = out.clone();
    state.my_rev = rev;
    // 清理旧版本清单，保留最近两个，减少其他设备刚到列表又下载 404 的窗口
    for old in own_files {
        if let Some((dev, old_rev)) = parse_dev_filename(old) {
            if dev == device_id && old_rev + 1 < rev {
                let _ = dav.delete(&format!("{dev_rel}/{old}")).await;
            }
        }
    }
    Ok(())
}

async fn delete_remote_tree(dav: &Dav, rel: &str) -> u32 {
    let mut deleted = 0u32;
    if let Ok((files, dirs)) = dav.list_tree(rel).await {
        for f in files.keys() {
            if dav.delete(f).await.is_ok() {
                deleted += 1;
            }
        }
        let mut ds: Vec<String> = dirs.into_iter().filter(|d| d != rel).collect();
        ds.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
        for d in ds {
            let _ = dav.delete(&d).await;
        }
    }
    let _ = dav.delete(rel).await;
    deleted
}

/// 删除老格式的 .maiknote 目录：list_tree 会主动跳过这个目录，所以这里直接按 PROPFIND 递归删。
async fn delete_old_state_tree(dav: &Dav, rel: &str) -> u32 {
    let mut deleted = 0u32;
    let mut stack = vec![rel.to_string()];
    let mut files: Vec<String> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = dav.propfind(&dir, "1").await else { continue; };
        for e in entries {
            if e.rel == dir {
                continue;
            }
            if e.is_dir {
                stack.push(e.rel.clone());
                dirs.push(e.rel);
            } else {
                files.push(e.rel);
            }
        }
    }
    for f in files {
        if dav.delete(&f).await.is_ok() {
            deleted += 1;
        }
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
    for d in dirs {
        let _ = dav.delete(&d).await;
    }
    let _ = dav.delete(rel).await;
    deleted
}

async fn force_wipe(dav: &Dav, rt: &RuntimeWorkspace, root_rel: &str, state_rel: &str, state: &mut LocalState) -> Result<u32, String> {
    let mut deleted = delete_remote_tree(dav, state_rel).await;
    deleted += delete_remote_tree(dav, &workspace_meta_rel(&rt.id)).await;
    deleted += delete_remote_tree(dav, &workspace_history_rel(&rt.id)).await;
    // 清理可能遗留的旧隐藏状态目录
    deleted += delete_old_state_tree(dav, &format!("{root_rel}/.maiknote-v2")).await;
    deleted += delete_old_state_tree(dav, &format!("{root_rel}/.maiknote")).await;
    // 清理明文文件与目录
    if let Ok((files, dirs)) = dav.list_tree(root_rel).await {
        for f in files.keys() {
            if dav.delete(f).await.is_ok() {
                deleted += 1;
            }
        }
        let mut ds: Vec<String> = dirs.into_iter().filter(|d| d != root_rel).collect();
        ds.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
        for d in ds {
            let _ = dav.delete(&d).await;
        }
    }
    state.base.clear();
    state.my_entries.clear();
    state.my_rev = 0;
    state.manifest_cache.clear();
    state.known_objects.clear();
    state.workspace_id.clear();
    state.paused_after_wipe = true;
    Ok(deleted)
}

async fn force_push(
    app: &AppHandle,
    rt: &RuntimeWorkspace,
    dav: &Dav,
    root_rel: &str,
    state_rel: &str,
    state: &mut LocalState,
    local_files: &mut BTreeMap<String, ScannedFile>,
    fetched: &FetchedRemote,
    device_id: &str,
    report: &mut SyncReport,
) -> Result<(), String> {
    let remote_max = fetched.merged.values().map(|e| e.updated_at).max().unwrap_or(0);
    let clock = state.clock.max(webdav::now_ms()).max(remote_max) + 1;
    state.clock = clock;
    let mut out: BTreeMap<String, Entry> = BTreeMap::new();
    let keys: Vec<String> = local_files.keys().cloned().collect();
    for key in keys {
        let e = upload_local_entry(app, dav, root_rel, &rt.id, state, local_files, &key, clock, device_id).await?;
        out.insert(key, e);
        report.uploaded += 1;
    }
    let mut old_keys: BTreeSet<String> = state.base.keys().cloned().collect();
    old_keys.extend(fetched.merged.keys().cloned());
    for key in old_keys {
        if !out.contains_key(&key) {
            delete_remote_file(dav, root_rel, &rt.id, &key).await;
            out.insert(key, Entry::deleted(clock, device_id));
            report.deleted += 1;
        }
    }
    publish_manifest(dav, state_rel, state, &out, device_id, &fetched.own_files).await?;
    state.base = out;
    state.paused_after_wipe = false;
    Ok(())
}

fn is_ignored_remote_rel(rel: &str) -> bool {
    let trimmed = rel.trim_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg.starts_with('.') || seg == "node_modules" || seg.ends_with(".mn-sync-tmp") {
            return true;
        }
    }
    false
}

/// 直接扫描云端实际明文目录（含自定义空间的 meta 目录），供「下载覆盖本地」作为唯一真相源。
/// 这样即使云端文件是老版本上传、手工拷入、或新清单里漏记的，也能全部拉回本地。
async fn scan_remote_for_pull(
    dav: &Dav,
    root_rel: &str,
    ws_id: &str,
) -> Result<BTreeMap<String, String>, String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let root_norm = root_rel.trim_matches('/');
    let prefix = format!("{root_norm}/");
    let (files, _) = dav.list_tree(root_norm).await?;
    for (remote_rel, entry) in files {
        if entry.is_dir || entry.size > MAX_BYTES {
            continue;
        }
        let Some(rest) = remote_rel.strip_prefix(&prefix) else { continue; };
        if is_ignored_remote_rel(rest) {
            continue;
        }
        let is_root_file = !rest.contains('/');
        if ws_id == "icloud" && is_root_file && rest.ends_with(".json") {
            map.insert(format!("m/{rest}"), remote_rel);
        } else if is_root_file && RESERVED_ROOT_JSON.contains(&rest) {
            continue;
        } else {
            map.insert(format!("c/{rest}"), remote_rel);
        }
    }
    if ws_id != "icloud" {
        let meta_rel = workspace_meta_rel(ws_id);
        let meta_prefix = format!("{}/", meta_rel.trim_matches('/'));
        if let Some(entries) = dav.propfind_opt(&meta_rel, "1").await? {
            for entry in entries {
                if entry.is_dir || entry.size > MAX_BYTES {
                    continue;
                }
                let Some(name) = entry.rel.strip_prefix(&meta_prefix) else { continue; };
                if name.is_empty() || name.contains('/') || name.starts_with('.') || !name.ends_with(".json") {
                    continue;
                }
                map.insert(format!("m/{name}"), entry.rel);
            }
        }
    }
    Ok(map)
}

async fn force_pull(
    app: &AppHandle,
    rt: &RuntimeWorkspace,
    dav: &Dav,
    root_rel: &str,
    state_rel: &str,
    local_state_dir: &Path,
    state: &mut LocalState,
    local_files: &mut BTreeMap<String, ScannedFile>,
    fetched: &FetchedRemote,
    device_id: &str,
    report: &mut SyncReport,
) -> Result<(), String> {
    emit_progress(app, &rt.id, "remote", 0, 0, "扫描云端目录");
    let remote_actual = scan_remote_for_pull(dav, root_rel, &rt.id).await?;

    // 合并：以云端实际目录为真相；同时保留清单里记录的 0 字节空文件（兼容 Nginx < 1.21.4 无法落空文件的情况）
    let mut targets: BTreeMap<String, Option<String>> = BTreeMap::new();
    for (key, remote_rel) in remote_actual {
        targets.insert(key, Some(remote_rel));
    }
    for (key, entry) in &fetched.merged {
        if entry.is_live() && entry.hash == EMPTY_SHA256 && !targets.contains_key(key) {
            targets.insert(key.clone(), None);
        }
    }
    if targets.is_empty() {
        return Err(format!("远端 {root_rel} 里没有可下载的文件，为免清空本地，已取消本次覆盖"));
    }

    let remote_max = fetched.merged.values().map(|e| e.updated_at).max().unwrap_or(0);
    let clock = state.clock.max(webdav::now_ms()).max(remote_max) + 1;
    state.clock = clock;

    let total = targets.len() as u32;
    let remote_md_count = targets
        .keys()
        .filter(|k| k.starts_with("c/") && k.to_ascii_lowercase().ends_with(".md"))
        .count();
    let mut done = 0u32;
    let mut out: BTreeMap<String, Entry> = BTreeMap::new();
    let mut kept_paths: BTreeSet<PathBuf> = BTreeSet::new();

    for (key, remote_rel_opt) in targets {
        done += 1;
        emit_progress(app, &rt.id, "transfer", done, total, &display_path(&key));

        let mut bytes = match remote_rel_opt {
            Some(remote_rel) => dav.get(&remote_rel).await?,
            None => Vec::new(),
        };
        let mut actual_hash = sha256_hex(&bytes);
        let _ = blob_cache_put(app, &actual_hash, &bytes);

        let existing = local_files.get(&key).cloned();
        let unchanged = existing.as_ref().is_some_and(|sc| sc.hash == actual_hash);
        if unchanged {
            report.skipped += 1;
            if let Some(sc) = &existing {
                kept_paths.insert(sc.path.clone());
            }
        } else {
            let mut blocked_cliff = false;
            if key == "m/metadata.json" {
                if let Some(sc) = &existing {
                    if let Ok(old) = fs::read(&sc.path) {
                        if is_metadata_cliff_drop(&old, &bytes, remote_md_count) {
                            eprintln!("[sync_engine] 强制下载拦截到云端异常残缺 metadata.json，已保留本地索引");
                            let _ = save_history(dav, &rt.id, local_state_dir, app, &key, &actual_hash, Some(&bytes), "强制下载-云端异常索引", device_id).await;
                            let old_hash = sha256_hex(&old);
                            let _ = upload_remote_file(dav, root_rel, &rt.id, app, &key, &old_hash, &old).await;
                            bytes = old;
                            actual_hash = old_hash;
                            kept_paths.insert(sc.path.clone());
                            report.skipped += 1;
                            blocked_cliff = true;
                        }
                    }
                }
            }
            if !blocked_cliff {
                if key.starts_with("c/") || key == "m/metadata.json" {
                    if let Some(sc) = &existing {
                        if let Ok(old) = fs::read(&sc.path) {
                            if sha256_hex(&old) == sc.hash {
                                // 历史备份已先落本地；云端历史上传失败不应阻断「下载覆盖本地」
                                if let Err(e) = save_history(dav, &rt.id, local_state_dir, app, &key, &sc.hash, Some(&old), "强制下载前-本机", device_id).await {
                                    eprintln!("[sync_engine] 强制下载前备份历史到云端失败 ({key}): {e}");
                                }
                            }
                        }
                    }
                }
                let path = write_local_key(rt, &key, &bytes)?;
                record_written(&key, &path, &bytes, state, local_files);
                kept_paths.insert(path);
                report.downloaded += 1;
                if key.starts_with("m/") {
                    report.meta_changed = true;
                } else if let Some(rel) = key.strip_prefix("c/") {
                    report.downloaded_files.push(rel.to_string());
                }
            }
        }

        let mtime = local_files.get(&key).map(|s| s.mtime).unwrap_or_else(webdav::now_ms);
        out.insert(key, Entry {
            state: "live".to_string(),
            hash: actual_hash,
            size: bytes.len() as u64,
            mtime,
            updated_at: clock,
            device: device_id.to_string(),
        });
    }

    // 清理本地多出来的文件（云端实际目录里没有的）
    let local_keys: Vec<String> = local_files.keys().cloned().collect();
    for key in local_keys {
        if out.contains_key(&key) {
            continue;
        }
        // icloud 空间 content_root == meta_root，避免误删已保留的同物理路径文件（如 metadata.bak.json）
        if let Some(sc) = local_files.get(&key).cloned() {
            if kept_paths.contains(&sc.path) {
                state.scan.remove(&key);
                local_files.remove(&key);
                continue;
            }
            if key.starts_with("c/") {
                if let Ok(old) = fs::read(&sc.path) {
                    if sha256_hex(&old) == sc.hash {
                        let _ = save_history(dav, &rt.id, local_state_dir, app, &key, &sc.hash, Some(&old), "强制下载删除前-本机", device_id).await;
                    }
                }
            }
        }
        if remove_local_key(rt, &key, state, local_files)? {
            report.deleted += 1;
            if key.starts_with("m/") {
                report.meta_changed = true;
            }
        }
        out.insert(key, Entry::deleted(clock, device_id));
    }

    // 旧清单里存在、但云端实际目录里已不存在的条目，统一标记为 deleted，避免下次普通同步回流
    for (key, entry) in &fetched.merged {
        if entry.is_live() && !out.contains_key(key) {
            out.insert(key.clone(), Entry::deleted(clock, device_id));
        }
    }

    emit_progress(app, &rt.id, "manifest", total, total, "更新同步清单");
    publish_manifest(dav, state_rel, state, &out, device_id, &fetched.own_files).await?;
    state.base = std::mem::take(&mut out);
    state.paused_after_wipe = false;
    Ok(())
}

async fn sync_space(
    app: &AppHandle,
    rt: &RuntimeWorkspace,
    mode: Option<&str>,
    manual: bool,
    active_paths: &BTreeSet<String>,
) -> Result<SyncReport, String> {
    let mut report = SyncReport { workspace_id: rt.id.clone(), remote_dir: rt.remote_dir.clone(), ..Default::default() };
    let mut state = load_state(app, &rt.id);
    if state.paused_after_wipe && !manual && mode.is_none() {
        report.skipped = 1;
        report.finished_at = webdav::now_ms();
        return Ok(report);
    }
    if manual && mode.is_none() {
        state.paused_after_wipe = false;
    }
    let local_state_dir = state_dir(app, &rt.id)?;
    let device_id = get_device_id(app)?;
    let root_rel = webdav::normalize_remote_dir(&rt.remote_dir)?;
    let state_rel = workspace_state_rel(&rt.id);
    let dav = Dav::new(&rt.url, &rt.username, &rt.password, rt.insecure_tls)?;

    if mode == Some("wipe") {
        if manual { emit_progress(app, &rt.id, "scan", 0, 1, "清空云端空间"); }
        let deleted = force_wipe(&dav, rt, &root_rel, &state_rel, &mut state).await?;
        report.deleted = deleted;
        report.finished_at = webdav::now_ms();
        save_state(app, &rt.id, &state)?;
        if manual { emit_progress(app, &rt.id, "done", 1, 1, "云端已清空"); }
        return Ok(report);
    }

    if manual { emit_progress(app, &rt.id, "scan", 0, 0, "检查云端空间"); }
    let marker = ensure_marker(&dav, &state_rel, &rt.remote_dir, &rt.name).await?;
    if state.workspace_id != marker.workspace_id {
        if !state.workspace_id.is_empty() {
            state.base.clear();
            state.my_entries.clear();
            state.my_rev = 0;
            state.manifest_cache.clear();
            state.known_objects.clear();
        }
        state.workspace_id = marker.workspace_id.clone();
    }

    if manual { emit_progress(app, &rt.id, "scan", 0, 0, "扫描本地文件"); }
    let mut local_files = scan_local(app, rt, &mut state)?;
    let live_base = state.base.values().filter(|e| e.is_live()).count();
    if local_files.is_empty() && live_base > 5 && mode.is_none() && !manual {
        return Err(format!("本地空间暂时读不到文件（基准里有 {live_base} 个），已暂停这次同步以免误删云端"));
    }

    if manual { emit_progress(app, &rt.id, "remote", 0, 0, "读取云端清单"); }
    let mut fetched = fetch_remote_manifests(&dav, &state_rel, &mut state, &device_id).await?;
    if fetched.device_count == 0 && !state.base.is_empty() {
        // 云端清单被清空了：把本地当作唯一真相重新上传
        state.base.clear();
        state.my_entries.clear();
        state.manifest_cache.clear();
        state.my_rev = 0;
        state.known_objects.clear();
        fetched.own_max_rev = 0;
        fetched.own_files.clear();
    }
    state.my_rev = state.my_rev.max(fetched.own_max_rev);
    let remote_max = fetched.merged.values().map(|e| e.updated_at).max().unwrap_or(0);
    state.clock = state.clock.max(remote_max).max(webdav::now_ms());

    if mode == Some("push") {
        force_push(app, rt, &dav, &root_rel, &state_rel, &mut state, &mut local_files, &fetched, &device_id, &mut report).await?;
        report.finished_at = webdav::now_ms();
        save_state(app, &rt.id, &state)?;
        if manual { emit_progress(app, &rt.id, "done", 1, 1, "已强制上传"); }
        return Ok(report);
    }
    if mode == Some("pull") {
        force_pull(app, rt, &dav, &root_rel, &state_rel, &local_state_dir, &mut state, &mut local_files, &fetched, &device_id, &mut report).await?;
        report.finished_at = webdav::now_ms();
        save_state(app, &rt.id, &state)?;
        if manual { emit_progress(app, &rt.id, "done", 1, 1, "已强制下载"); }
        return Ok(report);
    }

    let mut out = fetched.merged.clone();
    let mut deferred: BTreeSet<String> = BTreeSet::new();
    for (k, e) in &state.base {
        out.entry(k.clone()).or_insert_with(|| e.clone());
    }
    let mut keys: BTreeSet<String> = state.base.keys().cloned().collect();
    keys.extend(fetched.merged.keys().cloned());
    keys.extend(local_files.keys().cloned());
    let total = keys.len() as u32;
    let candidate_clock = state.clock.max(remote_max).max(webdav::now_ms()) + 1;
    let mut used_clock: Option<u64> = None;
    let mut done = 0u32;

    if manual { emit_progress(app, &rt.id, "transfer", 0, total, "核对差异"); }
    for key in keys {
        done += 1;
        if done % 200 == 0 {
            if manual { emit_progress(app, &rt.id, "transfer", done, total, ""); }
        }
        let base = state.base.get(&key).cloned();
        let rem = fetched.merged.get(&key).cloned();
        let ld = local_delta(base.as_ref(), local_files.get(&key));
        let rd = remote_changed(base.as_ref(), rem.as_ref());
        let is_active = active_contains(active_paths, &key);

        match (ld, rd) {
            (LocalDelta::None, false) => {}
            (LocalDelta::None, true) => {
                let Some(r) = rem else { continue; };
                if !r.is_live() {
                    if is_active {
                        deferred.insert(key.clone());
                        continue;
                    }
                    let removed = remove_local_key(rt, &key, &mut state, &mut local_files)?;
                    if removed {
                        report.deleted += 1;
                        if key.starts_with("m/") {
                            report.meta_changed = true;
                        }
                    }
                    state.base.insert(key.clone(), r.clone());
                    out.insert(key, r);
                    continue;
                }
                if is_active {
                    deferred.insert(key.clone());
                    continue;
                }
                // 远端覆盖本地前，把本机这一版放进版本历史；并发改同一篇时这就是被覆盖的那一版。
                if key == "m/metadata.json" {
                    if let Some(sc) = local_files.get(&key).cloned() {
                        if sc.hash != r.hash {
                            if let Ok(old) = fs::read(&sc.path) {
                                let local_md_count = local_files
                                    .keys()
                                    .filter(|k| k.starts_with("c/") && k.to_ascii_lowercase().ends_with(".md"))
                                    .count();
                                if let Ok(remote_bytes) = fetch_remote_file(&dav, &root_rel, &rt.id, app, &key, &r.hash).await {
                                    if is_metadata_cliff_drop(&old, &remote_bytes, local_md_count) {
                                        eprintln!("[sync_engine] 拦截到远端异常残缺 metadata.json，已保留并回传本地完整索引");
                                        let rhash = sha256_hex(&remote_bytes);
                                        let _ = save_history(&dav, &rt.id, &local_state_dir, app, &key, &rhash, Some(&remote_bytes), "云端异常索引-已拦截", &device_id).await;
                                        let clock = next_clock(&mut state, candidate_clock, &mut used_clock);
                                        let e = upload_local_entry(app, &dav, &root_rel, &rt.id, &mut state, &mut local_files, &key, clock, &device_id).await?;
                                        state.base.insert(key.clone(), e.clone());
                                        out.insert(key, e);
                                        report.uploaded += 1;
                                        continue;
                                    }
                                }
                                if sha256_hex(&old) == sc.hash {
                                    let _ = save_history(&dav, &rt.id, &local_state_dir, app, &key, &sc.hash, Some(&old), "云端更新前-本机", &device_id).await;
                                }
                            }
                        }
                    }
                } else if key.starts_with("c/") {
                    if let Some(sc) = local_files.get(&key).cloned() {
                        if sc.hash != r.hash {
                            if let Ok(old) = fs::read(&sc.path) {
                                if sha256_hex(&old) == sc.hash {
                                    save_history(&dav, &rt.id, &local_state_dir, app, &key, &sc.hash, Some(&old), "云端更新前-本机", &device_id).await?;
                                }
                            }
                        }
                    }
                }
                let changed = apply_remote_live(app, rt, &dav, &root_rel, &mut state, &mut local_files, &key, &r).await?;
                if changed {
                    report.downloaded += 1;
                    if key.starts_with("m/") {
                        report.meta_changed = true;
                    } else if let Some(rel) = key.strip_prefix("c/") {
                        report.downloaded_files.push(rel.to_string());
                    }
                }
                state.base.insert(key.clone(), r.clone());
                out.insert(key, r);
            }
            (LocalDelta::Delete, false) => {
                delete_remote_file(&dav, &root_rel, &rt.id, &key).await;
                let clock = next_clock(&mut state, candidate_clock, &mut used_clock);
                let e = Entry::deleted(clock, &device_id);
                state.base.insert(key.clone(), e.clone());
                out.insert(key, e);
                report.deleted += 1;
            }
            (LocalDelta::Live(sc), false) => {
                let _ = sc;
                let clock = next_clock(&mut state, candidate_clock, &mut used_clock);
                let e = upload_local_entry(app, &dav, &root_rel, &rt.id, &mut state, &mut local_files, &key, clock, &device_id).await?;
                state.base.insert(key.clone(), e.clone());
                out.insert(key, e);
                report.uploaded += 1;
            }
            (LocalDelta::Delete, true) => {
                let Some(r) = rem else { continue; };
                if !r.is_live() {
                    state.base.insert(key.clone(), r.clone());
                    out.insert(key, r);
                    continue;
                }
                // 本地删除 vs 远端修改：修改胜出
                if is_active {
                    deferred.insert(key.clone());
                    continue;
                }
                let changed = apply_remote_live(app, rt, &dav, &root_rel, &mut state, &mut local_files, &key, &r).await?;
                if changed {
                    report.downloaded += 1;
                    if key.starts_with("m/") {
                        report.meta_changed = true;
                    } else if let Some(rel) = key.strip_prefix("c/") {
                        report.downloaded_files.push(rel.to_string());
                    }
                }
                state.base.insert(key.clone(), r.clone());
                out.insert(key, r);
            }
            (LocalDelta::Live(sc), true) => {
                let Some(r) = rem else { continue; };
                if !r.is_live() {
                    // 本地修改 vs 远端删除：修改胜出
                    let clock = next_clock(&mut state, candidate_clock, &mut used_clock);
                    let e = upload_local_entry(app, &dav, &root_rel, &rt.id, &mut state, &mut local_files, &key, clock, &device_id).await?;
                    state.base.insert(key.clone(), e.clone());
                    out.insert(key, e);
                    report.uploaded += 1;
                    continue;
                }
                if sc.hash == r.hash {
                    state.base.insert(key.clone(), r.clone());
                    out.insert(key, r);
                    continue;
                }
                if is_active {
                    // 正在编辑这篇：先把两边的合并推迟，等切走/空闲后再做
                    deferred.insert(key.clone());
                    continue;
                }
                let local_bytes = match fs::read(&sc.path) {
                    Ok(b) => b,
                    Err(_) => continue,
                };
                let local_hash = sha256_hex(&local_bytes);
                if local_hash == r.hash {
                    state.base.insert(key.clone(), r.clone());
                    out.insert(key, r);
                    continue;
                }
                let remote_bytes = fetch_remote_file(&dav, &root_rel, &rt.id, app, &key, &r.hash).await?;
                let remote_hash = sha256_hex(&remote_bytes);
                let base_bytes: Option<Vec<u8>> = match base.as_ref() {
                    Some(b) if b.is_live() && is_sha256(&b.hash) => blob_cache_get(app, &b.hash),
                    _ => None,
                };
                let is_meta = key.starts_with("m/") && key.ends_with(".json");
                let is_md = key.starts_with("c/") && key.ends_with(".md");
                let mut merged: Result<Vec<u8>, String> = Err("二进制文件".to_string());
                if is_meta {
                    merged = merge_json_documents(base_bytes.as_deref(), &local_bytes, &remote_bytes);
                }
                if is_md {
                    if let (Ok(lt), Ok(rt_text)) = (std::str::from_utf8(&local_bytes), std::str::from_utf8(&remote_bytes)) {
                        let bt = base_bytes.as_deref().and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("");
                        merged = merge3(bt, lt, rt_text).map(|s| s.into_bytes());
                    }
                }
                let clock = next_clock(&mut state, candidate_clock, &mut used_clock);
                match merged {
                    Ok(mbytes) => {
                        let mhash = sha256_hex(&mbytes);
                        save_history(&dav, &rt.id, &local_state_dir, app, &key, &local_hash, Some(&local_bytes), "合并前-本机", &device_id).await?;
                        save_history(&dav, &rt.id, &local_state_dir, app, &key, &remote_hash, Some(&remote_bytes), "合并前-云端", &device_id).await?;
                        let local_changed = mbytes != local_bytes;
                        if local_changed {
                            let path = write_local_key(rt, &key, &mbytes)?;
                            record_written(&key, &path, &mbytes, &mut state, &mut local_files);
                        }
                        upload_remote_file(&dav, &root_rel, &rt.id, app, &key, &mhash, &mbytes).await?;
                        let mtime = local_files.get(&key).map(|s| s.mtime).unwrap_or_else(webdav::now_ms);
                        let entry = Entry {
                            state: "live".to_string(),
                            hash: mhash,
                            size: mbytes.len() as u64,
                            mtime,
                            updated_at: clock,
                            device: device_id.clone(),
                        };
                        state.base.insert(key.clone(), entry.clone());
                        out.insert(key.clone(), entry);
                        report.uploaded += 1;
                        if local_changed {
                            report.downloaded += 1;
                            if key.starts_with("m/") {
                                report.meta_changed = true;
                            } else if let Some(rel) = key.strip_prefix("c/") {
                                report.downloaded_files.push(rel.to_string());
                            }
                        }
                    }
                    Err(_) => {
                        // 合不上：保留本机版，双方原件进版本历史
                        save_history(&dav, &rt.id, &local_state_dir, app, &key, &local_hash, Some(&local_bytes), "冲突-本机", &device_id).await?;
                        save_history(&dav, &rt.id, &local_state_dir, app, &key, &remote_hash, Some(&remote_bytes), "冲突-云端", &device_id).await?;
                        upload_remote_file(&dav, &root_rel, &rt.id, app, &key, &local_hash, &local_bytes).await?;
                        let mtime = fs::metadata(&sc.path).map(|m| mtime_ms(&m)).unwrap_or(sc.mtime);
                        let entry = Entry {
                            state: "live".to_string(),
                            hash: local_hash,
                            size: local_bytes.len() as u64,
                            mtime,
                            updated_at: clock,
                            device: device_id.clone(),
                        };
                        record_written(&key, &sc.path, &local_bytes, &mut state, &mut local_files);
                        state.base.insert(key.clone(), entry.clone());
                        out.insert(key.clone(), entry);
                        report.uploaded += 1;
                        report.conflicts += 1;
                    }
                }
            }
        }
    }

    if manual { emit_progress(app, &rt.id, "manifest", total, total, "保存云端清单"); }
    publish_manifest(&dav, &state_rel, &mut state, &out, &device_id, &fetched.own_files).await?;
    let mut new_base = out.clone();
    for k in &deferred {
        match state.base.get(k) {
            Some(old) => { new_base.insert(k.clone(), old.clone()); }
            None => { new_base.remove(k); }
        }
    }
    state.base = new_base;
    save_state(app, &rt.id, &state)?;
    report.finished_at = webdav::now_ms();
    if manual { emit_progress(app, &rt.id, "done", total, total, ""); }
    Ok(report)
}

// ============================================================
// 全局空间注册表同步（类似 iCloud：自动发现、重命名、移除全部空间）
// ============================================================

const REGISTRY_REMOTE_DIR: &str = "MaikNote/_sync/registry";
const DEFAULT_ICLOUD_REMOTE_DIR: &str = "MaikNote/默认空间";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct SpaceRecord {
    #[serde(default)]
    state: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    remote_dir: String,
    #[serde(default)]
    created_at: u64,
    #[serde(default)]
    updated_at: u64,
    #[serde(default)]
    device: String,
}

impl SpaceRecord {
    fn is_live(&self) -> bool {
        self.state == "live"
    }

    fn version(&self) -> (u64, String) {
        (self.updated_at, self.device.clone())
    }

    fn deleted(updated_at: u64, device: &str, remote_dir: &str) -> Self {
        Self {
            state: "deleted".to_string(),
            name: String::new(),
            kind: "custom".to_string(),
            remote_dir: remote_dir.to_string(),
            created_at: 0,
            updated_at,
            device: device.to_string(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistryManifest {
    #[serde(default = "state_format")]
    format: u32,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    rev: u64,
    #[serde(default)]
    published_at: u64,
    #[serde(default)]
    spaces: BTreeMap<String, SpaceRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistryManifestCache {
    #[serde(default)]
    file: String,
    #[serde(default)]
    etag: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    mtime: u64,
    #[serde(default)]
    manifest: RegistryManifest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistryState {
    #[serde(default = "state_format")]
    format: u32,
    #[serde(default)]
    clock: u64,
    #[serde(default)]
    base: BTreeMap<String, SpaceRecord>,
    #[serde(default)]
    manifest_cache: BTreeMap<String, RegistryManifestCache>,
    #[serde(default)]
    my_rev: u64,
    #[serde(default)]
    my_spaces: BTreeMap<String, SpaceRecord>,
}

impl Default for RegistryState {
    fn default() -> Self {
        Self {
            format: STATE_FORMAT,
            clock: 0,
            base: BTreeMap::new(),
            manifest_cache: BTreeMap::new(),
            my_rev: 0,
            my_spaces: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct LocalSpaceInfo {
    name: String,
    kind: String,
    created_at: u64,
    configured_remote_dir: String,
}

#[derive(Debug, Default)]
struct RegistryReconcileResult {
    out: BTreeMap<String, SpaceRecord>,
    to_create: Vec<(String, SpaceRecord)>,
    to_rename: Vec<(String, String)>,
    to_remove: Vec<String>,
    remote_dir_updates: BTreeMap<String, String>,
    used_clock: Option<u64>,
}

fn safe_space_dir_name(name: &str) -> String {
    let clean: String = name
        .replace(['/', '\\'], "-")
        .trim()
        .trim_matches('.')
        .to_string();
    if clean.is_empty() {
        "workspace".to_string()
    } else {
        clean
    }
}

fn alloc_remote_dir(id: &str, name: &str, kind: &str, preferred: &str, used_lower: &mut BTreeSet<String>) -> String {
    if !preferred.trim().is_empty() {
        let p = preferred.trim().to_string();
        used_lower.insert(p.to_lowercase());
        return p;
    }
    if id == "icloud" || kind == "icloud" {
        let p = DEFAULT_ICLOUD_REMOTE_DIR.to_string();
        used_lower.insert(p.to_lowercase());
        return p;
    }
    let base = format!("MaikNote/{}", safe_space_dir_name(name));
    if !used_lower.contains(&base.to_lowercase()) {
        used_lower.insert(base.to_lowercase());
        return base;
    }
    let suffix: String = safe_ws_id(id).chars().rev().take(6).collect::<String>().chars().rev().collect();
    let with_id = format!("{base}-{suffix}");
    if !used_lower.contains(&with_id.to_lowercase()) {
        used_lower.insert(with_id.to_lowercase());
        return with_id;
    }
    for i in 2..1000 {
        let cand = format!("{base}-{i}");
        if !used_lower.contains(&cand.to_lowercase()) {
            used_lower.insert(cand.to_lowercase());
            return cand;
        }
    }
    base
}

fn reconcile_registry(
    base: &BTreeMap<String, SpaceRecord>,
    local: &BTreeMap<String, LocalSpaceInfo>,
    remote: &BTreeMap<String, SpaceRecord>,
    candidate_clock: u64,
    device_id: &str,
) -> RegistryReconcileResult {
    let mut res = RegistryReconcileResult::default();
    let mut used_lower: BTreeSet<String> = BTreeSet::new();
    for r in remote.values() {
        if r.is_live() && !r.remote_dir.trim().is_empty() {
            used_lower.insert(r.remote_dir.trim().to_lowercase());
        }
    }
    for b in base.values() {
        if b.is_live() && !b.remote_dir.trim().is_empty() {
            used_lower.insert(b.remote_dir.trim().to_lowercase());
        }
    }

    let mut all_ids: BTreeSet<String> = BTreeSet::new();
    all_ids.extend(base.keys().cloned());
    all_ids.extend(local.keys().cloned());
    all_ids.extend(remote.keys().cloned());

    let mut take_clock = || -> u64 {
        let c = res.used_clock.unwrap_or(candidate_clock);
        res.used_clock = Some(c);
        c
    };

    for id in all_ids {
        let b = base.get(&id);
        let l = local.get(&id);
        let r = remote.get(&id);
        let is_icloud = id == "icloud"
            || l.map(|x| x.kind == "icloud").unwrap_or(false)
            || r.map(|x| x.kind == "icloud").unwrap_or(false);

        let r_changed = match (b, r) {
            (None, None) => false,
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(bv), Some(rv)) => bv != rv,
        };

        match (l, b) {
            // 本地存在，且上次基准里也活着
            (Some(loc), Some(bv)) if bv.is_live() => {
                let local_renamed = !is_icloud && loc.name != bv.name;
                if !local_renamed && !r_changed {
                    let keep = bv.clone();
                    if loc.configured_remote_dir != keep.remote_dir {
                        res.remote_dir_updates.insert(id.clone(), keep.remote_dir.clone());
                    }
                    res.out.insert(id, keep);
                } else if local_renamed && !r_changed {
                    let clock = take_clock();
                    let rec = SpaceRecord {
                        state: "live".to_string(),
                        name: loc.name.clone(),
                        kind: loc.kind.clone(),
                        remote_dir: bv.remote_dir.clone(),
                        created_at: loc.created_at,
                        updated_at: clock,
                        device: device_id.to_string(),
                    };
                    res.out.insert(id, rec);
                } else if !local_renamed && r_changed {
                    let Some(rv) = r else {
                        res.out.insert(id, bv.clone());
                        continue;
                    };
                    if !rv.is_live() && !is_icloud {
                        res.to_remove.push(id.clone());
                        res.out.insert(id, rv.clone());
                    } else if rv.is_live() {
                        if !is_icloud && rv.name != loc.name && !rv.name.trim().is_empty() {
                            res.to_rename.push((id.clone(), rv.name.clone()));
                        }
                        if !rv.remote_dir.trim().is_empty() && loc.configured_remote_dir != rv.remote_dir {
                            res.remote_dir_updates.insert(id.clone(), rv.remote_dir.clone());
                        }
                        res.out.insert(id, rv.clone());
                    } else {
                        // icloud 不允许被删
                        let clock = take_clock();
                        let rec = SpaceRecord {
                            state: "live".to_string(),
                            name: loc.name.clone(),
                            kind: "icloud".to_string(),
                            remote_dir: if !bv.remote_dir.is_empty() { bv.remote_dir.clone() } else { DEFAULT_ICLOUD_REMOTE_DIR.to_string() },
                            created_at: 0,
                            updated_at: clock,
                            device: device_id.to_string(),
                        };
                        res.out.insert(id, rec);
                    }
                } else {
                    // 两边都改了：本地改名优先于远端删除；两边都活着则保留远端 remote_dir + 本地新名
                    let clock = take_clock();
                    let chosen_dir = r
                        .filter(|rv| rv.is_live() && !rv.remote_dir.trim().is_empty())
                        .map(|rv| rv.remote_dir.clone())
                        .unwrap_or_else(|| bv.remote_dir.clone());
                    if loc.configured_remote_dir != chosen_dir {
                        res.remote_dir_updates.insert(id.clone(), chosen_dir.clone());
                    }
                    let rec = SpaceRecord {
                        state: "live".to_string(),
                        name: loc.name.clone(),
                        kind: loc.kind.clone(),
                        remote_dir: chosen_dir,
                        created_at: loc.created_at,
                        updated_at: clock,
                        device: device_id.to_string(),
                    };
                    res.out.insert(id, rec);
                }
            }
            // 本地新出现的空间（基准里没有，或曾经是 deleted）
            (Some(loc), _) => {
                if let Some(rv) = r.filter(|rv| rv.is_live()) {
                    let chosen_dir = if !rv.remote_dir.trim().is_empty() {
                        rv.remote_dir.clone()
                    } else {
                        alloc_remote_dir(&id, &loc.name, &loc.kind, &loc.configured_remote_dir, &mut used_lower)
                    };
                    if loc.configured_remote_dir != chosen_dir {
                        res.remote_dir_updates.insert(id.clone(), chosen_dir.clone());
                    }
                    if !is_icloud && !rv.name.trim().is_empty() && rv.name != loc.name {
                        res.to_rename.push((id.clone(), rv.name.clone()));
                    }
                    let mut adopted = rv.clone();
                    adopted.remote_dir = chosen_dir;
                    res.out.insert(id, adopted);
                } else {
                    let clock = take_clock();
                    let remote_dir = alloc_remote_dir(&id, &loc.name, &loc.kind, &loc.configured_remote_dir, &mut used_lower);
                    if loc.configured_remote_dir != remote_dir {
                        res.remote_dir_updates.insert(id.clone(), remote_dir.clone());
                    }
                    let rec = SpaceRecord {
                        state: "live".to_string(),
                        name: loc.name.clone(),
                        kind: loc.kind.clone(),
                        remote_dir,
                        created_at: loc.created_at,
                        updated_at: clock,
                        device: device_id.to_string(),
                    };
                    res.out.insert(id, rec);
                }
            }
            // 本地删掉了（上次基准里活着，现在本地没有了）
            (None, Some(bv)) if bv.is_live() && !is_icloud => {
                if r_changed {
                    if let Some(rv) = r {
                        if rv.is_live() {
                            // 远端改名/更新 vs 本地删除：保留远端修改
                            res.to_create.push((id.clone(), rv.clone()));
                            if !rv.remote_dir.trim().is_empty() {
                                res.remote_dir_updates.insert(id.clone(), rv.remote_dir.clone());
                            }
                            res.out.insert(id, rv.clone());
                        } else {
                            res.out.insert(id, rv.clone());
                        }
                        continue;
                    }
                }
                let clock = take_clock();
                res.out.insert(id, SpaceRecord::deleted(clock, device_id, &bv.remote_dir));
            }
            // 本地不存在、基准里也没活着：检查远端是不是别的设备新建的空间
            (None, _) => {
                if let Some(rv) = r {
                    if rv.is_live() && !is_icloud {
                        res.to_create.push((id.clone(), rv.clone()));
                        if !rv.remote_dir.trim().is_empty() {
                            res.remote_dir_updates.insert(id.clone(), rv.remote_dir.clone());
                        }
                    }
                    res.out.insert(id, rv.clone());
                } else if let Some(bv) = b {
                    res.out.insert(id, bv.clone());
                }
            }
        }
    }

    res
}

fn registry_state_file(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(webdav::app_config(app)?.join("sync-state").join("registry.json"))
}

fn load_registry_state(app: &AppHandle) -> RegistryState {
    let Ok(path) = registry_state_file(app) else { return RegistryState::default(); };
    let Ok(text) = fs::read_to_string(path) else { return RegistryState::default(); };
    match serde_json::from_str::<RegistryState>(&text) {
        Ok(s) if s.format == STATE_FORMAT => s,
        _ => RegistryState::default(),
    }
}

fn save_registry_state(app: &AppHandle, state: &RegistryState) -> Result<(), String> {
    let path = registry_state_file(app)?;
    let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    write_file_atomic(&path, &bytes)
}

struct FetchedRegistry {
    merged: BTreeMap<String, SpaceRecord>,
    own_max_rev: u64,
    own_files: Vec<String>,
    device_count: usize,
}

async fn fetch_remote_registry(dav: &Dav, state: &mut RegistryState, device_id: &str) -> Result<FetchedRegistry, String> {
    let entries = match dav.propfind_opt(REGISTRY_REMOTE_DIR, "1").await? {
        Some(v) => v,
        None => {
            state.manifest_cache.clear();
            return Ok(FetchedRegistry { merged: BTreeMap::new(), own_max_rev: 0, own_files: Vec::new(), device_count: 0 });
        }
    };
    let mut latest: BTreeMap<String, (u64, String, DavEntry)> = BTreeMap::new();
    let mut own_files: Vec<String> = Vec::new();
    let mut own_max_rev = 0u64;
    for e in entries {
        if e.is_dir {
            continue;
        }
        let Some(name) = e.rel.rsplit('/').next() else { continue; };
        let Some((dev, rev)) = parse_dev_filename(name) else { continue; };
        if dev == device_id {
            own_files.push(name.to_string());
            own_max_rev = own_max_rev.max(rev);
        }
        match latest.get(&dev) {
            Some((cur, _, _)) if *cur >= rev => {}
            _ => { latest.insert(dev, (rev, name.to_string(), e)); }
        }
    }
    let mut new_cache: BTreeMap<String, RegistryManifestCache> = BTreeMap::new();
    let mut merged: BTreeMap<String, SpaceRecord> = BTreeMap::new();
    for (dev, (_rev, name, listing)) in &latest {
        let rel = format!("{REGISTRY_REMOTE_DIR}/{name}");
        let cached = state.manifest_cache.get(dev).cloned().filter(|c| {
            c.file == *name && c.size == listing.size && c.mtime == listing.mtime && c.etag == listing.etag
        });
        let manifest = if let Some(mut c) = cached {
            if c.manifest.device_id.is_empty() {
                c.manifest.device_id = dev.clone();
            }
            c.manifest
        } else {
            let Some(bytes) = dav.get_optional(&rel).await? else { continue; };
            let Ok(mut m) = serde_json::from_slice::<RegistryManifest>(&bytes) else { continue; };
            if m.format != STATE_FORMAT || m.spaces.len() > 2000 {
                continue;
            }
            if m.device_id.is_empty() {
                m.device_id = dev.clone();
            }
            if m.device_id != *dev {
                continue;
            }
            m
        };
        for (id, rec) in &manifest.spaces {
            if !(rec.state == "live" || rec.state == "deleted") {
                continue;
            }
            match merged.get(id) {
                Some(cur) if cur.version() >= rec.version() => {}
                _ => { merged.insert(id.clone(), rec.clone()); }
            }
        }
        let mut manifest_for_cache = manifest;
        if manifest_for_cache.rev == 0 {
            manifest_for_cache.rev = latest.get(dev).map(|v| v.0).unwrap_or(0);
        }
        new_cache.insert(dev.clone(), RegistryManifestCache {
            file: name.clone(),
            etag: listing.etag.clone(),
            size: listing.size,
            mtime: listing.mtime,
            manifest: manifest_for_cache,
        });
    }
    state.manifest_cache = new_cache;
    Ok(FetchedRegistry {
        merged,
        own_max_rev,
        own_files,
        device_count: latest.len(),
    })
}

async fn publish_registry_manifest(
    dav: &Dav,
    state: &mut RegistryState,
    out: &BTreeMap<String, SpaceRecord>,
    device_id: &str,
    own_files: &[String],
) -> Result<(), String> {
    if out == &state.my_spaces && state.my_rev > 0 {
        return Ok(());
    }
    let rev = state.my_rev + 1;
    dav.ensure_dir_chain(REGISTRY_REMOTE_DIR).await?;
    let file = format!("{device_id}--{rev:020}.json");
    let manifest = RegistryManifest {
        format: STATE_FORMAT,
        device_id: device_id.to_string(),
        rev,
        published_at: webdav::now_ms(),
        spaces: out.clone(),
    };
    let body = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    let put = dav.put(&format!("{REGISTRY_REMOTE_DIR}/{file}"), body).await?;
    state.manifest_cache.insert(device_id.to_string(), RegistryManifestCache {
        file,
        etag: put.etag,
        size: put.size,
        mtime: put.mtime,
        manifest,
    });
    state.my_spaces = out.clone();
    state.my_rev = rev;
    for old in own_files {
        if let Some((dev, old_rev)) = parse_dev_filename(old) {
            if dev == device_id && old_rev + 1 < rev {
                let _ = dav.delete(&format!("{REGISTRY_REMOTE_DIR}/{old}")).await;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRemoteSpace {
    pub id: String,
    pub name: String,
    pub remote_dir: String,
}

fn prepare_unique_local_space_dir(parent_str: &str, name: &str, used_paths: &BTreeSet<String>) -> Result<String, String> {
    if parent_str.trim().is_empty() {
        return Err("请先选择云端空间的本地存放目录".to_string());
    }
    let parent = expand_home(parent_str.trim());
    if !parent.is_absolute() {
        return Err("本地同步目录必须是绝对路径".to_string());
    }
    let clean = safe_space_dir_name(name);
    for idx in 1..1000 {
        let folder_name = if idx == 1 { clean.clone() } else { format!("{clean} {idx}") };
        let cand = parent.join(&folder_name);
        let cand_str = cand.to_string_lossy().replace('\\', "/");
        if used_paths.contains(&cand_str) {
            continue;
        }
        if let Ok(canon) = fs::canonicalize(&cand) {
            let canon_str = canon.to_string_lossy().replace('\\', "/");
            if used_paths.contains(&canon_str) {
                continue;
            }
        }
        fs::create_dir_all(&cand).map_err(|e| format!("建空间文件夹失败: {e}"))?;
        let canonical = fs::canonicalize(&cand).map_err(|e| format!("读取空间文件夹失败: {e}"))?;
        let text = canonical.to_string_lossy().replace('\\', "/");
        if used_paths.contains(&text) {
            continue;
        }
        if text.contains("com~apple~CloudDocs") {
            return Err("自定义空间不能建在 iCloud 目录里".to_string());
        }
        if canonical.components().count() < 3 {
            return Err("本地同步目录层级太浅".to_string());
        }
        return Ok(text);
    }
    Err("无法为云端空间分配本地目录".to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceFileEntry {
    id: String,
    name: String,
    path: String,
    kind: String,
    #[serde(default)]
    created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceFileDoc {
    #[serde(default = "workspace_file_version")]
    version: u32,
    #[serde(default)]
    workspaces: Vec<WorkspaceFileEntry>,
}

fn workspace_file_version() -> u32 {
    1
}

fn read_workspace_file_doc(app: &AppHandle) -> WorkspaceFileDoc {
    let Ok(cfg_dir) = webdav::app_config(app) else {
        return WorkspaceFileDoc { version: 1, workspaces: Vec::new() };
    };
    let path = cfg_dir.join("workspaces.json");
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<WorkspaceFileDoc>(&t).ok())
        .unwrap_or(WorkspaceFileDoc { version: 1, workspaces: Vec::new() })
}

fn write_workspace_file_doc(app: &AppHandle, doc: &WorkspaceFileDoc) -> Result<(), String> {
    let cfg_dir = webdav::app_config(app)?;
    let path = cfg_dir.join("workspaces.json");
    let bytes = serde_json::to_vec_pretty(doc).map_err(|e| e.to_string())?;
    write_file_atomic(&path, &bytes)
}

async fn peek_state_top_names(dav: &Dav, state_id: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let dev_rel = format!("{REMOTE_SYNC_ROOT}/state/{state_id}/devices");
    let Ok(Some(entries)) = dav.propfind_opt(&dev_rel, "1").await else { return names; };
    let mut latest: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for e in entries {
        if e.is_dir {
            continue;
        }
        let Some(name) = e.rel.rsplit('/').next() else { continue; };
        let Some((dev, rev)) = parse_dev_filename(name) else { continue; };
        match latest.get(&dev) {
            Some((cur, _)) if *cur >= rev => {}
            _ => { latest.insert(dev, (rev, name.to_string())); }
        }
    }
    for (_dev, (_rev, file)) in latest {
        let Ok(Some(bytes)) = dav.get_optional(&format!("{dev_rel}/{file}")).await else { continue; };
        let Ok(m) = serde_json::from_slice::<DeviceManifest>(&bytes) else { continue; };
        for (key, entry) in m.entries {
            if !entry.is_live() {
                continue;
            }
            if let Some(rel) = key.strip_prefix("c/") {
                if let Some(top) = rel.split('/').next() {
                    if !top.is_empty() {
                        names.insert(top.to_string());
                    }
                }
            }
        }
    }
    names
}

/// 扫描 MaikNote/ 一级目录，兜底发现「文件已传上云端但尚未登记进 _sync/registry」的空间
/// （例如旧版本在手动模式下只点过单个空间的「立即同步」）。
/// 已存在于注册表（含已删除墓碑）、基准或本机的目录不会重复发现。
async fn discover_unregistered_remote_spaces(
    dav: &Dav,
    known_dirs_lower: &BTreeSet<String>,
    known_ids_safe: &BTreeSet<String>,
    device_id: &str,
    clock: u64,
) -> Vec<(String, SpaceRecord)> {
    let Ok(Some(root_entries)) = dav.propfind_opt("MaikNote", "1").await else {
        return Vec::new();
    };
    let mut unregistered_dirs: Vec<(String, String)> = Vec::new();
    for e in root_entries {
        if !e.is_dir {
            continue;
        }
        let rel = e.rel.trim_matches('/');
        let Some(dir_name) = rel.strip_prefix("MaikNote/") else { continue; };
        if dir_name.is_empty()
            || dir_name.contains('/')
            || dir_name == "_sync"
            || dir_name.starts_with('.')
            || dir_name == "默认空间"
        {
            continue;
        }
        let remote_dir = format!("MaikNote/{dir_name}");
        if known_dirs_lower.contains(&remote_dir.to_lowercase()) {
            continue;
        }
        unregistered_dirs.push((dir_name.to_string(), remote_dir));
    }
    if unregistered_dirs.is_empty() {
        return Vec::new();
    }

    // 读取 MaikNote/_sync/state/ 下尚未登记的 workspaceId，尽量还原原始 ID，避免另一台设备同步时产生重复空间
    let mut pool: Vec<(String, String)> = Vec::new(); // (state_id, marker_remote_dir)
    if let Ok(Some(state_entries)) = dav.propfind_opt(&format!("{REMOTE_SYNC_ROOT}/state"), "1").await {
        for e in state_entries {
            if !e.is_dir {
                continue;
            }
            let rel = e.rel.trim_matches('/');
            let prefix = format!("{REMOTE_SYNC_ROOT}/state/");
            let Some(state_id) = rel.strip_prefix(&prefix) else { continue; };
            if state_id.is_empty() || state_id.contains('/') || state_id == "icloud" || known_ids_safe.contains(state_id) {
                continue;
            }
            let marker_rel = format!("{REMOTE_SYNC_ROOT}/state/{state_id}/workspace.json");
            let marker_dir = dav
                .get_optional(&marker_rel)
                .await
                .ok()
                .flatten()
                .and_then(|b| serde_json::from_slice::<WorkspaceMarker>(&b).ok())
                .map(|m| m.remote_dir)
                .unwrap_or_default();
            pool.push((state_id.to_string(), marker_dir));
        }
    }

    let mut matched: Vec<(String, String, String)> = Vec::new(); // (ws_id, dir_name, remote_dir)
    let mut unmatched_dirs: Vec<(String, String)> = Vec::new();

    // 第一轮：优先按 workspace.json 里的 remoteDir 精确匹配
    for (dir_name, remote_dir) in unregistered_dirs {
        if let Some(pos) = pool.iter().position(|(_, md)| !md.is_empty() && md.eq_ignore_ascii_case(&remote_dir)) {
            let (state_id, _) = pool.remove(pos);
            matched.push((state_id, dir_name, remote_dir));
        } else {
            unmatched_dirs.push((dir_name, remote_dir));
        }
    }

    // 第二轮：兼容旧 workspace.json（无 remoteDir）：若唯一对应则直接配对，否则按清单顶层文件名重叠度匹配
    if !unmatched_dirs.is_empty() && !pool.is_empty() {
        if unmatched_dirs.len() == 1 && pool.len() == 1 {
            let (dir_name, remote_dir) = unmatched_dirs.remove(0);
            let (state_id, _) = pool.remove(0);
            matched.push((state_id, dir_name, remote_dir));
        } else {
            let mut state_tops: Vec<(String, BTreeSet<String>)> = Vec::new();
            for (state_id, _) in pool.drain(..) {
                let tops = peek_state_top_names(dav, &state_id).await;
                state_tops.push((state_id, tops));
            }
            let mut still_unmatched = Vec::new();
            for (dir_name, remote_dir) in unmatched_dirs {
                let mut dir_tops = BTreeSet::new();
                if let Ok(Some(items)) = dav.propfind_opt(&remote_dir, "1").await {
                    let prefix = format!("{remote_dir}/");
                    for it in items {
                        let r = it.rel.trim_matches('/');
                        if let Some(child) = r.strip_prefix(&prefix) {
                            if !child.is_empty() && !child.contains('/') {
                                dir_tops.insert(child.to_string());
                            }
                        }
                    }
                }
                let best = state_tops
                    .iter()
                    .enumerate()
                    .map(|(i, (_, tops))| (i, tops.intersection(&dir_tops).count()))
                    .filter(|(_, overlap)| *overlap > 0)
                    .max_by_key(|(_, overlap)| *overlap);
                if let Some((idx, _)) = best {
                    let (state_id, _) = state_tops.remove(idx);
                    matched.push((state_id, dir_name, remote_dir));
                } else {
                    still_unmatched.push((dir_name, remote_dir));
                }
            }
            unmatched_dirs = still_unmatched;
        }
    }

    // 第三轮：远端纯手工建的目录（没有对应 _sync/state），生成稳定 ID
    for (dir_name, remote_dir) in unmatched_dirs {
        let digest = sha256_hex(remote_dir.to_lowercase().as_bytes());
        let id = format!("ws_dav_{}", &digest[..12]);
        matched.push((id, dir_name, remote_dir));
    }

    matched
        .into_iter()
        .map(|(id, name, remote_dir)| {
            (
                id,
                SpaceRecord {
                    state: "live".to_string(),
                    name,
                    kind: "custom".to_string(),
                    remote_dir,
                    created_at: clock,
                    updated_at: clock,
                    device: device_id.to_string(),
                },
            )
        })
        .collect()
}

async fn sync_registry(app: &AppHandle, pending_spaces: &PendingSpacesMap) -> Result<bool, String> {
    let mut cfg = webdav::load_config_from_disk(app);
    if !cfg.enabled || cfg.url.trim().is_empty() {
        return Ok(false);
    }
    let password = crate::secrets::secret_get("webdavPassword".to_string()).ok().flatten().unwrap_or_default();
    let dav = Dav::new(&cfg.url, &cfg.username, &password, cfg.insecure_tls)?;
    let device_id = get_device_id(app)?;
    let mut state = load_registry_state(app);

    let mut fetched = fetch_remote_registry(&dav, &mut state, &device_id).await?;
    if fetched.device_count == 0 && !state.base.is_empty() {
        state.base.clear();
        state.my_spaces.clear();
        state.manifest_cache.clear();
        state.my_rev = 0;
        fetched.own_max_rev = 0;
        fetched.own_files.clear();
    }
    state.my_rev = state.my_rev.max(fetched.own_max_rev);
    let remote_max = fetched.merged.values().map(|r| r.updated_at).max().unwrap_or(0);
    state.clock = state.clock.max(remote_max).max(webdav::now_ms());

    let mut doc = read_workspace_file_doc(app);
    let mut local: BTreeMap<String, LocalSpaceInfo> = BTreeMap::new();
    let mut used_paths: BTreeSet<String> = BTreeSet::new();

    if let Ok(home) = std::env::var("HOME") {
        let p = format!("{home}/Library/Mobile Documents/com~apple~CloudDocs/MaikNote");
        used_paths.insert(p.clone());
        let configured = cfg.workspaces.get("icloud").map(|w| w.remote_dir.clone()).unwrap_or_default();
        local.insert("icloud".to_string(), LocalSpaceInfo {
            name: "默认空间".to_string(),
            kind: "icloud".to_string(),
            created_at: 0,
            configured_remote_dir: configured,
        });
    }
    for item in &doc.workspaces {
        if item.kind != "custom" || item.path.trim().is_empty() {
            continue;
        }
        used_paths.insert(item.path.clone());
        let configured = cfg.workspaces.get(&item.id).map(|w| w.remote_dir.clone()).unwrap_or_default();
        local.insert(item.id.clone(), LocalSpaceInfo {
            name: item.name.clone(),
            kind: "custom".to_string(),
            created_at: item.created_at,
            configured_remote_dir: configured,
        });
    }

    let mut known_dirs_lower: BTreeSet<String> = BTreeSet::new();
    known_dirs_lower.insert(DEFAULT_ICLOUD_REMOTE_DIR.to_lowercase());
    let mut known_ids_safe: BTreeSet<String> = BTreeSet::new();
    for (id, rec) in &fetched.merged {
        known_ids_safe.insert(safe_ws_id(id));
        if !rec.remote_dir.trim().is_empty() {
            known_dirs_lower.insert(rec.remote_dir.trim().to_lowercase());
        }
    }
    for (id, rec) in &state.base {
        known_ids_safe.insert(safe_ws_id(id));
        if !rec.remote_dir.trim().is_empty() {
            known_dirs_lower.insert(rec.remote_dir.trim().to_lowercase());
        }
    }
    for (id, loc) in &local {
        known_ids_safe.insert(safe_ws_id(id));
        if !loc.configured_remote_dir.trim().is_empty() {
            known_dirs_lower.insert(loc.configured_remote_dir.trim().to_lowercase());
        } else if loc.kind == "custom" {
            known_dirs_lower.insert(format!("maiknote/{}", safe_space_dir_name(&loc.name).to_lowercase()));
        }
    }

    let candidate_clock = state.clock.max(remote_max).max(webdav::now_ms()) + 1;
    let discovered = discover_unregistered_remote_spaces(
        &dav,
        &known_dirs_lower,
        &known_ids_safe,
        &device_id,
        candidate_clock,
    ).await;
    for (id, rec) in discovered {
        fetched.merged.entry(id).or_insert(rec);
    }

    let mut res = reconcile_registry(&state.base, &local, &fetched.merged, candidate_clock, &device_id);
    if let Some(c) = res.used_clock {
        state.clock = state.clock.max(c);
    }

    let mut workspaces_changed = false;
    let mut cfg_changed = false;
    let mut pending_list: Vec<PendingRemoteSpace> = Vec::new();

    // 1. 应用远端新增的空间：本机必须先选好本地存放目录，否则挂起并通知前端让用户选目录
    for (id, rec) in &res.to_create {
        if doc.workspaces.iter().any(|w| w.id == *id) {
            continue;
        }
        if cfg.local_sync_root.trim().is_empty() {
            res.out.remove(id);
            pending_list.push(PendingRemoteSpace {
                id: id.clone(),
                name: if rec.name.trim().is_empty() { "空间".to_string() } else { rec.name.clone() },
                remote_dir: rec.remote_dir.clone(),
            });
            continue;
        }
        match prepare_unique_local_space_dir(&cfg.local_sync_root, &rec.name, &used_paths) {
            Ok(local_path) => {
                used_paths.insert(local_path.clone());
                doc.workspaces.push(WorkspaceFileEntry {
                    id: id.clone(),
                    name: if rec.name.trim().is_empty() { "空间".to_string() } else { rec.name.clone() },
                    path: local_path,
                    kind: "custom".to_string(),
                    created_at: if rec.created_at > 0 { rec.created_at } else { webdav::now_ms() },
                });
                workspaces_changed = true;
            }
            Err(e) => {
                // 创建本地目录失败时不要把它写进 base，挂起并提示用户重选目录
                res.out.remove(id);
                pending_list.push(PendingRemoteSpace {
                    id: id.clone(),
                    name: if rec.name.trim().is_empty() { "空间".to_string() } else { rec.name.clone() },
                    remote_dir: rec.remote_dir.clone(),
                });
                eprintln!("[sync_registry] 创建本地空间目录失败 ({id}): {e}");
            }
        }
    }

    {
        let mut guard = pending_spaces.lock().unwrap();
        let changed = guard.len() != pending_list.len()
            || guard.iter().zip(pending_list.iter()).any(|(a, b)| a.id != b.id || a.name != b.name);
        *guard = pending_list.clone();
        if changed {
            let _ = app.emit("webdav://pending-spaces", pending_list);
        }
    }

    // 2. 应用远端重命名
    for (id, new_name) in &res.to_rename {
        if let Some(ws) = doc.workspaces.iter_mut().find(|w| w.id == *id && w.kind == "custom") {
            if ws.name != *new_name {
                ws.name = new_name.clone();
                workspaces_changed = true;
            }
        }
    }

    // 3. 应用远端删除（只从列表移除并清 meta，绝不删用户磁盘上的笔记文件夹）
    for id in &res.to_remove {
        let before = doc.workspaces.len();
        doc.workspaces.retain(|w| w.id != *id);
        if doc.workspaces.len() != before {
            workspaces_changed = true;
            if let Ok(cfg_dir) = webdav::app_config(app) {
                let meta_dir = cfg_dir.join("workspace-meta").join(safe_ws_id(id));
                let _ = fs::remove_dir_all(meta_dir);
            }
        }
    }

    // 4. 写回 remote_dir 映射
    for (id, rdir) in &res.remote_dir_updates {
        let entry = cfg.workspaces.entry(id.clone()).or_default();
        if entry.remote_dir != *rdir {
            entry.remote_dir = rdir.clone();
            cfg_changed = true;
        }
    }

    if workspaces_changed {
        write_workspace_file_doc(app, &doc)?;
    }
    if cfg_changed {
        let _ = webdav::save_config_to_disk(app, &cfg);
    }

    publish_registry_manifest(&dav, &mut state, &res.out, &device_id, &fetched.own_files).await?;
    state.base = res.out;
    save_registry_state(app, &state)?;

    if workspaces_changed {
        let _ = app.emit("webdav://workspaces-changed", ());
    }
    Ok(workspaces_changed)
}

// ============================================================
// 运行时配置
// ============================================================

fn read_workspace_entries(app: &AppHandle) -> BTreeMap<String, (String, String, String)> {
    let mut out = BTreeMap::new();
    let Ok(cfg_dir) = webdav::app_config(app) else { return out; };
    let path = cfg_dir.join("workspaces.json");
    if let Ok(text) = fs::read_to_string(path) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(arr) = v.get("workspaces").and_then(|w| w.as_array()) {
                for item in arr {
                    let Some(id) = item.get("id").and_then(|x| x.as_str()) else { continue; };
                    let name = item.get("name").and_then(|x| x.as_str()).unwrap_or("空间").to_string();
                    let path = item.get("path").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let kind = item.get("kind").and_then(|x| x.as_str()).unwrap_or("custom").to_string();
                    if !path.is_empty() {
                        out.insert(id.to_string(), (name, path, kind));
                    }
                }
            }
        }
    }
    if !out.contains_key("icloud") {
        if let Ok(home) = std::env::var("HOME") {
            let p = format!("{home}/Library/Mobile Documents/com~apple~CloudDocs/MaikNote");
            out.insert("icloud".to_string(), ("默认空间".to_string(), p, "icloud".to_string()));
        }
    }
    out
}

fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

fn load_runtime_workspaces(app: &AppHandle, include_disabled: bool) -> Result<Vec<RuntimeWorkspace>, String> {
    let mut cfg = webdav::load_config_from_disk(app);
    if !include_disabled && (!cfg.enabled || cfg.url.trim().is_empty()) {
        return Ok(Vec::new());
    }
    if cfg.url.trim().is_empty() {
        return Ok(Vec::new());
    }
    let infos = read_workspace_entries(app);
    let password = crate::secrets::secret_get("webdavPassword".to_string()).ok().flatten().unwrap_or_default();
    let cfg_dir = webdav::app_config(app)?;

    let mut used_lower: BTreeSet<String> = cfg
        .workspaces
        .values()
        .filter(|w| !w.remote_dir.trim().is_empty())
        .map(|w| w.remote_dir.trim().to_lowercase())
        .collect();
    let mut cfg_dirty = false;
    let mut out = Vec::new();

    for (ws_id, (name, path, kind)) in infos {
        let existing_dir = cfg.workspaces.get(&ws_id).map(|w| w.remote_dir.clone()).unwrap_or_default();
        let remote_dir = if !existing_dir.trim().is_empty() {
            existing_dir
        } else {
            let assigned = alloc_remote_dir(&ws_id, &name, &kind, "", &mut used_lower);
            cfg.workspaces.entry(ws_id.clone()).or_default().remote_dir = assigned.clone();
            cfg_dirty = true;
            assigned
        };
        let content_root = expand_home(&path);
        let meta_root = if kind == "icloud" || ws_id == "icloud" {
            content_root.clone()
        } else {
            cfg_dir.join("workspace-meta").join(safe_ws_id(&ws_id))
        };
        let _ = fs::create_dir_all(&content_root);
        let _ = fs::create_dir_all(&meta_root);
        out.push(RuntimeWorkspace {
            id: ws_id,
            name,
            content_root,
            meta_root,
            remote_dir,
            url: cfg.url.clone(),
            username: cfg.username.clone(),
            password: password.clone(),
            insecure_tls: cfg.insecure_tls,
        });
    }
    if cfg_dirty {
        let _ = webdav::save_config_to_disk(app, &cfg);
    }
    Ok(out)
}

fn runtime_signature(app: &AppHandle, ws: &[RuntimeWorkspace]) -> String {
    let cfg = webdav::load_config_from_disk(app);
    let mut s = format!("{}|{}|{}|{}|{}", cfg.enabled, cfg.url, cfg.username, cfg.insecure_tls, cfg.version);
    for w in ws {
        s.push_str(&format!(
            "#{}|{}|{}|{}|{}|{}|{}|{}",
            w.id, w.remote_dir, w.content_root.display(), w.meta_root.display(), w.url, w.username, w.insecure_tls, sha256_hex(w.password.as_bytes())
        ));
    }
    s
}

fn runtime_for(app: &AppHandle, ws_id: &str) -> Result<RuntimeWorkspace, String> {
    let cfg = webdav::load_config_from_disk(app);
    if cfg.url.trim().is_empty() {
        return Err("请先配置 WebDAV 服务器地址".to_string());
    }
    let list = load_runtime_workspaces(app, true)?;
    list.into_iter().find(|r| r.id == ws_id).ok_or_else(|| "找不到这个工作空间".to_string())
}

// ============================================================
// 常驻引擎
// ============================================================

enum Msg {
    Kick(Option<String>),
    Reload,
    RefreshSpaces { reply: oneshot::Sender<Result<bool, String>> },
    SyncNow { workspace_id: String, reply: oneshot::Sender<Result<SyncReport, String>> },
    SyncAll { reply: oneshot::Sender<Result<Vec<SyncReport>, String>> },
    Force { workspace_id: String, mode: String, reply: oneshot::Sender<Result<SyncReport, String>> },
}

type StatusMap = Arc<Mutex<HashMap<String, SyncStatusPayload>>>;
type ActiveMap = Arc<Mutex<HashMap<String, BTreeSet<String>>>>;
type LockMap = Arc<Mutex<HashMap<String, Arc<TokioMutex<()>>>>>;
type PendingSpacesMap = Arc<Mutex<Vec<PendingRemoteSpace>>>;

struct Engine {
    tx: mpsc::UnboundedSender<Msg>,
    status: StatusMap,
    active: ActiveMap,
    locks: LockMap,
    pending_spaces: PendingSpacesMap,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

fn engine() -> Result<&'static Engine, String> {
    ENGINE.get().ok_or_else(|| "同步引擎还没启动".to_string())
}

fn get_lock(locks: &LockMap, ws_id: &str) -> Arc<TokioMutex<()>> {
    let mut map = locks.lock().unwrap();
    map.entry(ws_id.to_string()).or_insert_with(|| Arc::new(TokioMutex::new(()))).clone()
}

fn set_status(app: &AppHandle, map: &StatusMap, ws_id: &str, running: bool, last_sync_at: u64, last_error: String, report: Option<SyncReport>) {
    let prev = map.lock().unwrap().get(ws_id).cloned();
    let payload = SyncStatusPayload {
        workspace_id: ws_id.to_string(),
        running,
        last_sync_at: if last_sync_at > 0 { last_sync_at } else { prev.as_ref().map(|p| p.last_sync_at).unwrap_or(0) },
        last_error,
        report,
    };
    map.lock().unwrap().insert(ws_id.to_string(), payload.clone());
    let _ = app.emit("webdav://status", payload);
}

fn report_changed(rep: &SyncReport) -> bool {
    rep.uploaded > 0
        || rep.downloaded > 0
        || rep.deleted > 0
        || rep.conflicts > 0
        || rep.meta_changed
        || !rep.downloaded_files.is_empty()
        || !rep.errors.is_empty()
}

async fn execute_workspace(
    app: &AppHandle,
    rt: RuntimeWorkspace,
    mode: Option<String>,
    manual: bool,
    status: &StatusMap,
    active: &ActiveMap,
) -> Result<SyncReport, String> {
    if manual {
        set_status(app, status, &rt.id, true, 0, String::new(), None);
    }
    let active_paths = active.lock().unwrap().get(&rt.id).cloned().unwrap_or_default();
    let result = sync_space(app, &rt, mode.as_deref(), manual, &active_paths).await;
    match &result {
        Ok(rep) => {
            let changed = report_changed(rep);
            let had_error = status
                .lock()
                .unwrap()
                .get(&rt.id)
                .map(|p| !p.last_error.is_empty())
                .unwrap_or(false);
            if manual || changed || had_error {
                webdav::update_workspace_status(app, &rt.id, Some(rep.finished_at), "");
                set_status(app, status, &rt.id, false, rep.finished_at, String::new(), Some(rep.clone()));
            }
            if !rep.errors.is_empty() {
                let _ = app.emit("webdav://synced", rep.clone());
            }
        }
        Err(e) => {
            webdav::update_workspace_status(app, &rt.id, None, e);
            set_status(app, status, &rt.id, false, 0, e.clone(), None);
        }
    }
    result
}

fn spawn_background(app: AppHandle, ws_id: String, status: StatusMap, active: ActiveMap, locks: LockMap, manual: bool) {
    let lock = get_lock(&locks, &ws_id);
    let Ok(guard) = lock.clone().try_lock_owned() else { return; };
    tauri::async_runtime::spawn(async move {
        let _guard = guard;
        let cfg = webdav::load_config_from_disk(&app);
        if !cfg.enabled || !cfg.is_auto_sync() || cfg.url.trim().is_empty() {
            return;
        }
        let Ok(rt) = runtime_for(&app, &ws_id) else { return; };
        let _ = execute_workspace(&app, rt, None, manual, &status, &active).await;
    });
}

fn spawn_manual(
    app: AppHandle,
    ws_id: String,
    mode: Option<String>,
    manual: bool,
    status: StatusMap,
    active: ActiveMap,
    locks: LockMap,
    pending_spaces: PendingSpacesMap,
    reply: oneshot::Sender<Result<SyncReport, String>>,
) {
    tauri::async_runtime::spawn(async move {
        let result = async {
            let cfg = webdav::load_config_from_disk(&app);
            if !cfg.enabled {
                return Err("请先打开云同步总开关".to_string());
            }
            if cfg.url.trim().is_empty() {
                return Err("请先配置 WebDAV 服务器地址".to_string());
            }
            {
                let reg_lock = get_lock(&locks, "__registry__");
                let _reg_guard = reg_lock.lock_owned().await;
                sync_registry(&app, &pending_spaces).await?;
            }
            let lock = get_lock(&locks, &ws_id);
            let _guard = lock.lock_owned().await;
            let rt = runtime_for(&app, &ws_id)?;
            execute_workspace(&app, rt, mode, manual, &status, &active).await
        }.await;
        let _ = reply.send(result);
    });
}

fn spawn_refresh_spaces(
    app: AppHandle,
    locks: LockMap,
    pending_spaces: PendingSpacesMap,
    reply: oneshot::Sender<Result<bool, String>>,
) {
    tauri::async_runtime::spawn(async move {
        let result = async {
            let cfg = webdav::load_config_from_disk(&app);
            if !cfg.enabled {
                return Err("请先打开云同步总开关".to_string());
            }
            if cfg.url.trim().is_empty() {
                return Err("请先配置 WebDAV 服务器地址".to_string());
            }
            let reg_lock = get_lock(&locks, "__registry__");
            let _reg_guard = reg_lock.lock_owned().await;
            sync_registry(&app, &pending_spaces).await
        }.await;
        let _ = reply.send(result);
    });
}

fn spawn_sync_all(
    app: AppHandle,
    status: StatusMap,
    active: ActiveMap,
    locks: LockMap,
    pending_spaces: PendingSpacesMap,
    reply: oneshot::Sender<Result<Vec<SyncReport>, String>>,
) {
    tauri::async_runtime::spawn(async move {
        let result = async {
            let cfg = webdav::load_config_from_disk(&app);
            if !cfg.enabled {
                return Err("请先打开云同步总开关".to_string());
            }
            if cfg.url.trim().is_empty() {
                return Err("请先配置 WebDAV 服务器地址".to_string());
            }
            {
                let reg_lock = get_lock(&locks, "__registry__");
                let _reg_guard = reg_lock.lock_owned().await;
                sync_registry(&app, &pending_spaces).await?;
            }
            let rts = load_runtime_workspaces(&app, false)?;
            let mut reports = Vec::new();
            for rt in rts {
                let lock = get_lock(&locks, &rt.id);
                let _guard = lock.lock_owned().await;
                if let Ok(rep) = execute_workspace(&app, rt, None, true, &status, &active).await {
                    reports.push(rep);
                }
            }
            Ok(reports)
        }.await;
        let _ = reply.send(result);
    });
}

fn collect_local_sig(path: &Path, rel: &str, depth: usize, out: &mut Vec<(String, u64, u64)>) {
    if depth > MAX_DEPTH || out.len() > MAX_FILES {
        return;
    }
    let Ok(rd) = fs::read_dir(path) else { return; };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for ent in entries {
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let Ok(ft) = ent.file_type() else { continue; };
        if ft.is_symlink() {
            continue;
        }
        let child = format!("{}/{}", rel, name);
        if ft.is_dir() {
            collect_local_sig(&ent.path(), &child, depth + 1, out);
        } else if ft.is_file() {
            let Ok(md) = ent.metadata() else { continue; };
            let mtime = md.modified().ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            out.push((child, md.len(), mtime));
        }
    }
}

fn local_signature(rt: &RuntimeWorkspace) -> Vec<(String, u64, u64)> {
    let mut out = Vec::new();
    collect_local_sig(&rt.content_root, "c", 0, &mut out);
    if rt.meta_root != rt.content_root {
        let mut meta = Vec::new();
        collect_local_sig(&rt.meta_root, "m", 0, &mut meta);
        out.extend(meta);
    }
    out.sort();
    out
}

fn spawn_registry_sync(app: AppHandle, locks: LockMap, pending_spaces: PendingSpacesMap, tx: mpsc::UnboundedSender<Msg>) {
    let reg_lock = get_lock(&locks, "__registry__");
    let Ok(guard) = reg_lock.clone().try_lock_owned() else { return; };
    tauri::async_runtime::spawn(async move {
        let _guard = guard;
        if let Ok(true) = sync_registry(&app, &pending_spaces).await {
            let _ = tx.send(Msg::Reload);
        }
    });
}

async fn engine_loop(app: AppHandle, mut rx: mpsc::UnboundedReceiver<Msg>, status: StatusMap, active: ActiveMap, locks: LockMap, pending_spaces: PendingSpacesMap, tx: mpsc::UnboundedSender<Msg>) {
    let mut runtime: Vec<RuntimeWorkspace> = Vec::new();
    let mut local_seen: HashMap<String, Vec<(String, u64, u64)>> = HashMap::new();
    let mut next_local = Instant::now();
    let mut sig = String::new();
    let mut next_poll = Instant::now();
    let mut pending: BTreeMap<String, Instant> = BTreeMap::new();
    loop {
        let cfg = webdav::load_config_from_disk(&app);
        let auto_enabled = cfg.enabled && cfg.is_auto_sync() && !cfg.url.trim().is_empty();
        if !auto_enabled {
            if !runtime.is_empty() {
                runtime.clear();
                local_seen.clear();
                pending.clear();
                sig.clear();
            }
            // 总开关关闭或处于手动同步模式时完全静默休眠，不发后台网络请求、不扫描磁盘；仅响应手动同步指令
            match rx.recv().await {
                Some(Msg::Reload) => {
                    sig.clear();
                    next_poll = Instant::now();
                    next_local = Instant::now();
                    local_seen.clear();
                }
                Some(Msg::Kick(_)) => {}
                Some(Msg::RefreshSpaces { reply }) => {
                    spawn_refresh_spaces(app.clone(), locks.clone(), pending_spaces.clone(), reply);
                }
                Some(Msg::SyncNow { workspace_id, reply }) => {
                    spawn_manual(app.clone(), workspace_id, None, true, status.clone(), active.clone(), locks.clone(), pending_spaces.clone(), reply);
                }
                Some(Msg::SyncAll { reply }) => {
                    spawn_sync_all(app.clone(), status.clone(), active.clone(), locks.clone(), pending_spaces.clone(), reply);
                }
                Some(Msg::Force { workspace_id, mode, reply }) => {
                    spawn_manual(app.clone(), workspace_id, Some(mode), true, status.clone(), active.clone(), locks.clone(), pending_spaces.clone(), reply);
                }
                None => break,
            }
            continue;
        }

        let now = Instant::now();
        let mut wake = next_poll.min(next_local);
        for t in pending.values() {
            if *t < wake {
                wake = *t;
            }
        }
        let dur = wake.saturating_duration_since(now);
        tokio::select! {
            _ = tokio::time::sleep(dur) => {}
            maybe = rx.recv() => {
                match maybe {
                    Some(Msg::Kick(opt)) => {
                        let now = Instant::now();
                        match opt {
                            Some(id) => { pending.insert(id, now + LOCAL_DEBOUNCE); }
                            None => {
                                spawn_registry_sync(app.clone(), locks.clone(), pending_spaces.clone(), tx.clone());
                                for rt in &runtime { pending.insert(rt.id.clone(), now + LOCAL_DEBOUNCE); }
                            }
                        }
                    }
                    Some(Msg::Reload) => { sig.clear(); next_poll = Instant::now(); next_local = Instant::now(); local_seen.clear(); }
                    Some(Msg::RefreshSpaces { reply }) => {
                        spawn_refresh_spaces(app.clone(), locks.clone(), pending_spaces.clone(), reply);
                    }
                    Some(Msg::SyncNow { workspace_id, reply }) => {
                        spawn_manual(app.clone(), workspace_id, None, true, status.clone(), active.clone(), locks.clone(), pending_spaces.clone(), reply);
                    }
                    Some(Msg::SyncAll { reply }) => {
                        spawn_sync_all(app.clone(), status.clone(), active.clone(), locks.clone(), pending_spaces.clone(), reply);
                    }
                    Some(Msg::Force { workspace_id, mode, reply }) => {
                        spawn_manual(app.clone(), workspace_id, Some(mode), true, status.clone(), active.clone(), locks.clone(), pending_spaces.clone(), reply);
                    }
                    None => break,
                }
                continue;
            }
        }
        let now = Instant::now();
        if now >= next_poll {
            spawn_registry_sync(app.clone(), locks.clone(), pending_spaces.clone(), tx.clone());
            if let Ok(rts) = load_runtime_workspaces(&app, false) {
                let new_sig = runtime_signature(&app, &rts);
                if new_sig != sig {
                    sig = new_sig;
                    runtime = rts;
                    local_seen.retain(|k, _| runtime.iter().any(|r| &r.id == k));
                }
            }
            for rt in &runtime {
                spawn_background(app.clone(), rt.id.clone(), status.clone(), active.clone(), locks.clone(), false);
            }
            next_poll = Instant::now() + POLL_INTERVAL;
        }
        if now >= next_local {
            next_local = now + LOCAL_SCAN;
            for rt in &runtime {
                let cur = local_signature(rt);
                let changed = match local_seen.get(&rt.id) {
                    Some(prev) => prev != &cur,
                    None => { local_seen.insert(rt.id.clone(), cur.clone()); false }
                };
                if changed {
                    local_seen.insert(rt.id.clone(), cur);
                    spawn_background(app.clone(), rt.id.clone(), status.clone(), active.clone(), locks.clone(), false);
                }
            }
        }
        let due: Vec<String> = pending.iter().filter(|(_, t)| **t <= now).map(|(k, _)| k.clone()).collect();
        for id in due {
            pending.remove(&id);
            if runtime.iter().any(|r| r.id == id) {
                spawn_background(app.clone(), id, status.clone(), active.clone(), locks.clone(), false);
            }
        }
    }
}

pub fn start(app: AppHandle) {
    if ENGINE.get().is_some() {
        return;
    }
    let (tx, rx) = mpsc::unbounded_channel::<Msg>();
    let status: StatusMap = Arc::new(Mutex::new(HashMap::new()));
    let active: ActiveMap = Arc::new(Mutex::new(HashMap::new()));
    let locks: LockMap = Arc::new(Mutex::new(HashMap::new()));
    let pending_spaces: PendingSpacesMap = Arc::new(Mutex::new(Vec::new()));
    let engine = Engine { tx: tx.clone(), status: status.clone(), active: active.clone(), locks: locks.clone(), pending_spaces: pending_spaces.clone() };
    if ENGINE.set(engine).is_err() {
        return;
    }
    tauri::async_runtime::spawn(engine_loop(app, rx, status, active, locks, pending_spaces, tx));
}

pub fn request_reload() {
    if let Some(e) = ENGINE.get() {
        let _ = e.tx.send(Msg::Reload);
    }
}

// ============================================================
// Tauri 命令
// ============================================================

#[tauri::command]
pub fn sync_engine_kick(workspace_id: Option<String>) -> Result<(), String> {
    let e = engine()?;
    e.tx.send(Msg::Kick(workspace_id)).map_err(|_| "同步引擎已停止".to_string())
}

#[tauri::command]
pub fn sync_engine_reload() -> Result<(), String> {
    let e = engine()?;
    e.tx.send(Msg::Reload).map_err(|_| "同步引擎已停止".to_string())
}

#[tauri::command]
pub fn sync_engine_set_active(workspace_id: String, path: Option<String>) -> Result<(), String> {
    let e = engine()?;
    {
        let mut map = e.active.lock().unwrap();
        let set = map.entry(workspace_id.clone()).or_default();
        set.clear();
        if let Some(p) = path {
            let trimmed = p.trim_start_matches('/');
            if !trimmed.is_empty() {
                set.insert(trimmed.to_string());
            }
        }
    }
    let _ = e.tx.send(Msg::Kick(Some(workspace_id)));
    Ok(())
}

#[tauri::command]
pub fn sync_engine_status() -> Result<Vec<SyncStatusPayload>, String> {
    let e = engine()?;
    let map = e.status.lock().unwrap();
    Ok(map.values().cloned().collect())
}

#[tauri::command]
pub fn sync_engine_pending_spaces() -> Result<Vec<PendingRemoteSpace>, String> {
    let e = engine()?;
    Ok(e.pending_spaces.lock().unwrap().clone())
}

#[tauri::command]
pub async fn sync_engine_refresh_spaces(app: AppHandle) -> Result<bool, String> {
    let e = engine()?;
    let (tx, rx) = oneshot::channel();
    e.tx.send(Msg::RefreshSpaces { reply: tx }).map_err(|_| "同步引擎已停止".to_string())?;
    let _ = app;
    rx.await.map_err(|_| "刷新云端空间被中断".to_string())?
}

#[tauri::command]
pub async fn sync_engine_sync_now(app: AppHandle, workspace_id: String) -> Result<SyncReport, String> {
    let e = engine()?;
    let (tx, rx) = oneshot::channel();
    e.tx.send(Msg::SyncNow { workspace_id, reply: tx }).map_err(|_| "同步引擎已停止".to_string())?;
    let _ = app;
    rx.await.map_err(|_| "同步任务被中断".to_string())?
}

#[tauri::command]
pub async fn sync_engine_sync_all(app: AppHandle) -> Result<Vec<SyncReport>, String> {
    let e = engine()?;
    let (tx, rx) = oneshot::channel();
    e.tx.send(Msg::SyncAll { reply: tx }).map_err(|_| "同步引擎已停止".to_string())?;
    let _ = app;
    rx.await.map_err(|_| "同步任务被中断".to_string())?
}

#[tauri::command]
pub async fn sync_engine_force(app: AppHandle, workspace_id: String, mode: String) -> Result<SyncReport, String> {
    if !["push", "pull", "wipe"].contains(&mode.as_str()) {
        return Err(format!("不支持的同步模式: {mode}"));
    }
    let e = engine()?;
    let (tx, rx) = oneshot::channel();
    e.tx.send(Msg::Force { workspace_id, mode, reply: tx }).map_err(|_| "同步引擎已停止".to_string())?;
    let _ = app;
    rx.await.map_err(|_| "同步任务被中断".to_string())?
}

fn normalize_note_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim().trim_start_matches('/');
    if trimmed.is_empty() || trimmed.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return Err("笔记路径不合法".to_string());
    }
    Ok(trimmed.to_string())
}

#[tauri::command]
pub async fn sync_history_list(app: AppHandle, workspace_id: String, path: String) -> Result<Vec<HistoryItem>, String> {
    let rel = normalize_note_path(&path)?;
    let rt = runtime_for(&app, &workspace_id)?;
    let dav = Dav::new(&rt.url, &rt.username, &rt.password, rt.insecure_tls)?;
    let key = format!("c/{rel}");
    let dir_rel = format!("{}/{}", workspace_history_rel(&rt.id), path_hash(&key));
    let Some(entries) = dav.propfind_opt(&dir_rel, "1").await? else { return Ok(Vec::new()); };
    let mut items = Vec::new();
    for e in entries {
        if e.is_dir || !e.rel.ends_with(".json") {
            continue;
        }
        let Some(bytes) = dav.get_optional(&e.rel).await? else { continue; };
        if let Ok(item) = serde_json::from_slice::<HistoryItem>(&bytes) {
            items.push(item);
        }
    }
    items.sort_by(|a, b| b.saved_at.cmp(&a.saved_at).then(b.id.cmp(&a.id)));
    Ok(items)
}

#[tauri::command]
pub async fn sync_history_restore(app: AppHandle, workspace_id: String, path: String, version_id: String) -> Result<(), String> {
    let rel = normalize_note_path(&path)?;
    if version_id.is_empty() || !version_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("版本号不合法".to_string());
    }
    let e = engine()?;
    let lock = get_lock(&e.locks, &workspace_id);
    let guard = lock.lock_owned().await;
    let rt = runtime_for(&app, &workspace_id)?;
    let dav = Dav::new(&rt.url, &rt.username, &rt.password, rt.insecure_tls)?;
    let key = format!("c/{rel}");
    let dir_rel = format!("{}/{}", workspace_history_rel(&rt.id), path_hash(&key));
    let Some(item_bytes) = dav.get_optional(&format!("{dir_rel}/{version_id}.json")).await? else {
        return Err("这个历史版本已经不存在".to_string());
    };
    let item: HistoryItem = serde_json::from_slice(&item_bytes).map_err(|e| format!("历史记录格式不对: {e}"))?;
    let restore_bytes = if item.blob == EMPTY_SHA256 {
        Vec::new()
    } else {
        dav.get(&format!("{dir_rel}/{version_id}.blob")).await?
    };
    if sha256_hex(&restore_bytes) != item.blob {
        return Err("历史版本内容校验失败".to_string());
    }
    let target = safe_join(&rt.content_root, &rel).ok_or_else(|| "笔记路径不合法".to_string())?;
    let device_id = get_device_id(&app)?;
    let local_state_dir = state_dir(&app, &workspace_id)?;
    let mut state = load_state(&app, &workspace_id);
    // 恢复前先把当前内容存一份，避免恢复本身丢东西
    if let Ok(current) = fs::read(&target) {
        let cur_hash = sha256_hex(&current);
        let _ = save_history(&dav, &rt.id, &local_state_dir, &app, &key, &cur_hash, Some(&current), "恢复前", &device_id).await;
    }
    write_file_atomic(&target, &restore_bytes)?;
    state.scan.remove(&key);
    save_state(&app, &workspace_id, &state)?;
    drop(guard);
    let _ = e.tx.send(Msg::Kick(Some(workspace_id)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merge3_keeps_disjoint_edits() {
        let base = "a\nb\nc\nd\n";
        let ours = "a\nB\nc\nd\n";
        let theirs = "a\nb\nc\nD\n";
        assert_eq!(merge3(base, ours, theirs).unwrap(), "a\nB\nc\nD\n");
    }

    #[test]
    fn merge3_accepts_identical_insertions() {
        let base = "a\nb\n";
        let ours = "a\nx\nb\n";
        let theirs = "a\nx\nb\n";
        assert_eq!(merge3(base, ours, theirs).unwrap(), "a\nx\nb\n");
    }

    #[test]
    fn merge3_rejects_overlapping_edits() {
        let base = "a\nb\nc\n";
        let ours = "a\nB1\nc\n";
        let theirs = "a\nB2\nc\n";
        assert!(merge3(base, ours, theirs).is_err());
    }

    #[test]
    fn merge3_rejects_insert_inside_replaced_block() {
        let base = "a\nb\nc\nd\n";
        let ours = "a\nB\nC\nd\n";
        let theirs = "a\nb\nX\nc\nd\n";
        assert!(merge3(base, ours, theirs).is_err());
    }

    #[test]
    fn merge3_same_line_insertions_conflict() {
        let base = "a\nb\n";
        assert!(merge3(base, "a\nx\nb\n", "a\ny\nb\n").is_err());
    }

    #[test]
    fn json_merges_notes_by_id_and_presence() {
        let base = br#"{"version":2,"notes":[{"id":"a","title":"A","updatedAt":1},{"id":"b","title":"B","updatedAt":1}]}"#;
        let local = br#"{"version":2,"notes":[{"id":"a","title":"A2","updatedAt":3},{"id":"b","title":"B","updatedAt":1}]}"#;
        let remote = br#"{"version":2,"notes":[{"id":"a","title":"A","updatedAt":1},{"id":"c","title":"C","updatedAt":2}]}"#;
        let out = merge_json_documents(Some(base), local, remote).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["notes"], json!([{"id":"a","title":"A2","updatedAt":3},{"id":"c","title":"C","updatedAt":2}]));
    }

    #[test]
    fn json_keeps_local_change_when_remote_deletes() {
        let base = br#"{"notes":[{"id":"a","title":"A","updatedAt":1}]}"#;
        let local = br#"{"notes":[{"id":"a","title":"A2","updatedAt":2}]}"#;
        let remote = br#"{"notes":[]}"#;
        let out = merge_json_documents(Some(base), local, remote).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["notes"][0]["title"], "A2");
    }

    #[test]
    fn json_rejects_corrupted_local() {
        assert!(merge_json_documents(None, b"{bad", b"{}").is_err());
    }

    #[test]
    fn registry_auto_discovers_remote_spaces_and_handles_rename_and_delete() {
        let mut local = BTreeMap::new();
        local.insert("icloud".to_string(), LocalSpaceInfo {
            name: "默认空间".to_string(),
            kind: "icloud".to_string(),
            created_at: 0,
            configured_remote_dir: String::new(),
        });

        let mut remote = BTreeMap::new();
        remote.insert("icloud".to_string(), SpaceRecord {
            state: "live".to_string(),
            name: "默认空间".to_string(),
            kind: "icloud".to_string(),
            remote_dir: "MaikNote/默认空间".to_string(),
            created_at: 0,
            updated_at: 10,
            device: "devA".to_string(),
        });
        remote.insert("ws_work".to_string(), SpaceRecord {
            state: "live".to_string(),
            name: "工作".to_string(),
            kind: "custom".to_string(),
            remote_dir: "MaikNote/工作".to_string(),
            created_at: 100,
            updated_at: 20,
            device: "devA".to_string(),
        });

        // 首次在 B 设备同步：自动发现 ws_work 并给 icloud 采纳远端目录
        let r1 = reconcile_registry(&BTreeMap::new(), &local, &remote, 30, "devB");
        assert_eq!(r1.to_create.len(), 1);
        assert_eq!(r1.to_create[0].0, "ws_work");
        assert_eq!(r1.remote_dir_updates.get("icloud").map(String::as_str), Some("MaikNote/默认空间"));
        assert_eq!(r1.remote_dir_updates.get("ws_work").map(String::as_str), Some("MaikNote/工作"));

        // B 设备落地 ws_work 后，A 设备把 ws_work 重命名为「项目」
        let base = r1.out.clone();
        local.insert("ws_work".to_string(), LocalSpaceInfo {
            name: "工作".to_string(),
            kind: "custom".to_string(),
            created_at: 100,
            configured_remote_dir: "MaikNote/工作".to_string(),
        });
        remote.get_mut("ws_work").unwrap().name = "项目".to_string();
        remote.get_mut("ws_work").unwrap().updated_at = 40;
        let r2 = reconcile_registry(&base, &local, &remote, 50, "devB");
        assert_eq!(r2.to_rename, vec![("ws_work".to_string(), "项目".to_string())]);
        assert_eq!(r2.out.get("ws_work").unwrap().remote_dir, "MaikNote/工作");

        // A 设备移除 ws_work -> B 设备同步移除
        let base2 = r2.out.clone();
        local.get_mut("ws_work").unwrap().name = "项目".to_string();
        remote.insert("ws_work".to_string(), SpaceRecord::deleted(60, "devA", "MaikNote/工作"));
        let r3 = reconcile_registry(&base2, &local, &remote, 70, "devB");
        assert_eq!(r3.to_remove, vec!["ws_work".to_string()]);
        assert!(!r3.out.get("ws_work").unwrap().is_live());
    }

    #[test]
    fn registry_disambiguates_same_name_remote_dirs() {
        let mut used = BTreeSet::new();
        let d1 = alloc_remote_dir("ws_aaa111", "工作", "custom", "", &mut used);
        let d2 = alloc_remote_dir("ws_bbb222", "工作", "custom", "", &mut used);
        assert_eq!(d1, "MaikNote/工作");
        assert_ne!(d1, d2);
        assert!(d2.starts_with("MaikNote/工作-"));
    }

    #[test]
    fn config_v1_migrates_master_switch_from_workspace_flags() {
        let mut v1 = webdav::WebdavConfig {
            version: 1,
            enabled: false,
            sync_mode: webdav::default_sync_mode(),
            url: "https://dav.example.com".to_string(),
            username: "u".to_string(),
            insecure_tls: false,
            local_sync_root: String::new(),
            workspaces: BTreeMap::new(),
        };
        v1.workspaces.insert("icloud".to_string(), webdav::WebdavWorkspaceConfig {
            enabled: true,
            remote_dir: "MaikNote/默认空间".to_string(),
            ..Default::default()
        });
        let v2 = webdav::migrate_config(v1);
        assert_eq!(v2.version, 2);
        assert!(v2.enabled);
        assert_eq!(v2.sync_mode, "manual");
        assert!(!v2.is_auto_sync());
        assert_eq!(v2.local_sync_root, "");
    }

    #[test]
    fn plaintext_remote_layout_uses_no_hidden_dirs() {
        assert_eq!(
            remote_file_rel("MaikNote/默认空间", "icloud", "c/笔记/hello.md").unwrap(),
            "MaikNote/默认空间/笔记/hello.md"
        );
        assert_eq!(
            remote_file_rel("MaikNote/默认空间", "icloud", "m/metadata.json").unwrap(),
            "MaikNote/默认空间/metadata.json"
        );
        assert_eq!(
            remote_file_rel("MaikNote/工作", "ws_123", "c/计划.md").unwrap(),
            "MaikNote/工作/计划.md"
        );
        assert_eq!(
            remote_file_rel("MaikNote/工作", "ws_123", "m/metadata.json").unwrap(),
            "MaikNote/_sync/meta/ws_123/metadata.json"
        );
        assert!(!workspace_state_rel("icloud").contains("/."));
        assert!(!REGISTRY_REMOTE_DIR.contains("/."));
    }

    #[test]
    fn empty_sha256_constant_matches_empty_bytes() {
        assert_eq!(sha256_hex(b""), EMPTY_SHA256);
    }
}
