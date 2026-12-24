//! 工作空间：空间列表持久化、自定义目录扫描建索引、跨空间复制/移动。
//!
//! 只有 iCloud 空间（默认空间）的内容与索引都在 iCloud 目录里；用户自选文件夹作为自定义空间时，
//! 笔记文件留在用户选定的目录，索引文件（metadata.json / directories.json）放在应用配置目录
//! `<app_config>/workspace-meta/<workspaceId>/`，避免往用户的文件夹里塞私货。

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Manager};

/// 扫描时最多下钻的目录层数
const SCAN_MAX_DEPTH: usize = 8;
/// 扫描时最多收录的 .md 文件数，超过就标记 truncated
const SCAN_MAX_FILES: usize = 5000;
/// 读取每个文件头部多少字节来提取标题
const HEAD_BYTES: usize = 4096;

#[derive(Serialize, Clone)]
pub struct ScannedFile {
    /// 相对内容根目录的路径，统一用 / 分隔
    pub rel_path: String,
    /// 文件头部内容，前端用它提取标题
    pub head: String,
    /// 修改时间（毫秒），0 表示取不到
    pub modified: u64,
}

#[derive(Serialize, Clone)]
pub struct ScanResult {
    pub files: Vec<ScannedFile>,
    pub dirs: Vec<String>,
    pub truncated: bool,
}

fn config_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map_err(|e| format!("取应用配置目录失败: {}", e))
}

fn meta_root(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join("workspace-meta"))
}

fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

fn modified_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn to_slash(p: impl AsRef<Path>) -> String {
    p.as_ref()
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// 把路径规整成绝对路径：路径还不存在时逐级上溯到最近的已存在祖先再拼回来，
/// 这样「新建目录 / 新文件」的落点也能被校验，不会被 canonicalize 直接否掉。
fn normalize_target(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = path.canonicalize() {
        return Some(canonical);
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        let name = cur.file_name()?.to_os_string();
        if name == ".." || name == "." {
            return None;
        }
        tail.push(name);
        let parent = cur.parent()?.to_path_buf();
        if let Ok(canonical) = parent.canonicalize() {
            let mut out = canonical;
            for part in tail.iter().rev() {
                out.push(part);
            }
            return Some(out);
        }
        cur = parent;
    }
}

/// 自定义空间的目录至少要这么深（/Users/<name>/<folder>）：再浅的就是根目录、/Users、家目录，
/// 把它们当根等于没有闸。
const MIN_WORKSPACE_DEPTH: usize = 3;

/// 根目录、/Users、家目录本身都不能当工作空间：它们一旦成为合法根，
/// 所有基于根的校验都会跟着失效。
fn is_root_like(canonical: &Path) -> bool {
    if canonical.components().count() < MIN_WORKSPACE_DEPTH {
        return true;
    }
    if let Ok(home) = std::env::var("HOME") {
        if let Ok(home) = PathBuf::from(home).canonicalize() {
            // 家目录本身，或者家目录的祖先
            if home == canonical || home.starts_with(canonical) {
                return true;
            }
        }
    }
    false
}

/// 落盘前的条目校验：不存在的目录放行（它成不了有效根，留着只是为了让前端能把它删掉），
/// 存在的目录必须过和「手动选目录」同一套检查。
fn validate_saved_workspace_entry(text: &str) -> Result<(), String> {
    let target = expand_home(text.trim());
    if !target.is_absolute() {
        return Err("工作空间必须是绝对路径".to_string());
    }
    let canonical = match target.canonicalize() {
        Ok(c) => c,
        Err(_) => return Ok(()),
    };
    if !canonical.is_dir() {
        return Err("不是文件夹".to_string());
    }
    if is_root_like(&canonical) {
        return Err("根目录 / 主目录不能当工作空间".to_string());
    }
    if to_slash(&canonical).contains("com~apple~CloudDocs") {
        return Err("iCloud 目录只能作为默认空间".to_string());
    }
    let probe = canonical.join(".maiknote-write-probe");
    fs::write(&probe, b"ok").map_err(|_| "没有写入权限".to_string())?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// 允许落盘的根目录：应用配置目录（workspaces.json / workspace-meta）、iCloud 默认空间，
/// 以及用户在配置里登记过的自选空间——自选空间可以在任意位置，只能从配置里读。
fn allowed_roots(app: &AppHandle) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(config) = config_dir(app) {
        if let Ok(text) = fs::read_to_string(config.join("workspaces.json")) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(list) = json.get("workspaces").and_then(|v| v.as_array()) {
                    for item in list {
                        if let Some(path) = item.get("path").and_then(|v| v.as_str()) {
                            let root = expand_home(path);
                            // 配置文件被手改坏（比如 path 写成 "/"）时不认这条：宁可少一个根，
                            // 也不能把根目录变成合法工作空间
                            if root.components().count() >= MIN_WORKSPACE_DEPTH
                                && !is_root_like(&root)
                            {
                                roots.push(root);
                            }
                        }
                    }
                }
            }
        }
        roots.push(config);
    }
    if let Ok(home) = std::env::var("HOME") {
        roots.push(PathBuf::from(home).join("Library/Mobile Documents/com~apple~CloudDocs/MaikNote"));
    }
    roots
}

/// 路径闸：把前端传来的绝对路径解析成规范路径，并确认它落在某个工作空间之内。
/// 渲染进程一旦被攻破，没有这道闸 write_note(~/.zshrc 之类) 就能直接落地。
/// 返回规范路径，调用方后续 join 都基于它（符号链接已经解开）。
pub(crate) fn ensure_path_allowed(app: &AppHandle, path: &Path) -> Result<PathBuf, String> {
    let target = normalize_target(path)
        .ok_or_else(|| format!("无法解析路径: {}", path.display()))?;
    for root in allowed_roots(app) {
        if let Some(root) = normalize_target(&root) {
            if target == root || target.starts_with(&root) {
                return Ok(target);
            }
        }
    }
    Err(format!("拒绝访问工作空间之外的路径: {}", path.display()))
}

/// 读取工作空间列表文件内容（不存在返回空串，前端按空列表处理）
#[tauri::command]
pub fn read_workspaces(app: AppHandle) -> Result<String, String> {
    let file = config_dir(&app)?.join("workspaces.json");
    if !file.exists() {
        return Ok(String::new());
    }
    fs::read_to_string(&file).map_err(|e| format!("读取工作空间配置失败: {}", e))
}

#[tauri::command]
pub fn write_workspaces(app: AppHandle, content: String) -> Result<(), String> {
    let dir = config_dir(&app)?;
    // 这个文件就是 allowed_roots 的来源：写进去什么，路径闸就认什么。
    // 所以落盘前必须逐条校验，否则一条 path=/ 就能把整个路径安全模型关掉。
    if !content.trim().is_empty() {
        let json: serde_json::Value =
            serde_json::from_str(&content).map_err(|e| format!("工作空间配置不是合法 JSON: {}", e))?;
        let list = json
            .get("workspaces")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "工作空间配置缺少 workspaces 数组".to_string())?;
        for item in list {
            let path = item
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "工作空间条目缺少 path".to_string())?;
            validate_saved_workspace_entry(path)
                .map_err(|e| format!("拒绝保存工作空间 {}: {}", path, e))?;
        }
    }
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {}", e))?;
    fs::write(dir.join("workspaces.json"), content).map_err(|e| format!("保存工作空间配置失败: {}", e))?;
    crate::sync_engine::request_reload();
    Ok(())
}

/// 自定义空间的索引目录根：<app_config>/workspace-meta
#[tauri::command]
pub fn workspace_meta_root(app: AppHandle) -> Result<String, String> {
    Ok(to_slash(meta_root(&app)?))
}

#[tauri::command]
pub fn ensure_dir(app: AppHandle, path: String) -> Result<(), String> {
    let target = ensure_path_allowed(&app, &expand_home(&path))?;
    fs::create_dir_all(target).map_err(|e| format!("创建目录失败: {}", e))
}

/// 删除某个工作空间的索引目录（空间从列表移除时调用，否则 workspace-meta/<id> 会一直留着）
#[tauri::command]
pub fn remove_workspace_meta(app: AppHandle, workspace_id: String) -> Result<(), String> {
    // id 是前端生成的 ws_xxx，只认合法字符，避免 ../ 把删除点挪到配置目录之外
    let valid = !workspace_id.is_empty()
        && workspace_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !valid {
        return Err("非法的工作空间 ID".to_string());
    }
    let dir = meta_root(&app)?.join(&workspace_id);
    if !dir.exists() {
        return Ok(());
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("删除工作空间索引失败: {}", e))
}

/// 校验用户选的文件夹能当工作空间：存在、是目录、不在 iCloud 里、可写。返回规范化绝对路径。
#[tauri::command]
pub fn validate_workspace_dir(path: String) -> Result<String, String> {
    let target = expand_home(&path);
    let canonical = fs::canonicalize(&target).map_err(|_| "文件夹不存在".to_string())?;
    if !canonical.is_dir() {
        return Err("请选择一个文件夹".to_string());
    }
    if is_root_like(&canonical) {
        return Err("请选择更下一层的文件夹，根目录和主目录不能当工作空间".to_string());
    }
    // 自定义空间只接受 iCloud 之外的文件夹（iCloud 里只有默认空间）
    let text = to_slash(&canonical);
    if text.contains("com~apple~CloudDocs") {
        return Err("请选择 iCloud 之外的文件夹".to_string());
    }
    let probe = canonical.join(".maiknote-write-probe");
    fs::write(&probe, b"ok").map_err(|_| "没有写入权限".to_string())?;
    let _ = fs::remove_file(&probe);
    Ok(to_slash(&canonical))
}

fn walk_dir(root: &Path, dir: &Path, depth: usize, head_bytes: usize, out: &mut ScanResult) {
    if depth > SCAN_MAX_DEPTH || out.truncated {
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut children: Vec<fs::DirEntry> = entries.flatten().collect();
    children.sort_by_key(|e| e.file_name());
    for entry in children {
        if out.truncated {
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let path = entry.path();
        let rel = match path.strip_prefix(root) {
            Ok(r) => to_slash(r),
            Err(_) => continue,
        };
        let ft = match entry.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_symlink() {
            continue;
        }
        let meta = entry.metadata().ok();
        if ft.is_dir() {
            out.dirs.push(rel);
            walk_dir(root, &path, depth + 1, head_bytes, out);
        } else if ft.is_file() {
            let lower = name.to_lowercase();
            if !lower.ends_with(".md") {
                continue;
            }
            if out.files.len() >= SCAN_MAX_FILES {
                out.truncated = true;
                return;
            }
            let head = fs::read(&path)
                .map(|bytes| {
                    let end = bytes.len().min(head_bytes);
                    String::from_utf8_lossy(&bytes[..end]).to_string()
                })
                .unwrap_or_default();
            out.files.push(ScannedFile {
                rel_path: rel,
                head,
                modified: meta.as_ref().map(modified_ms).unwrap_or(0),
            });
        }
    }
}

/// 递归扫描一个文件夹，返回里面的 .md 与目录结构（只读，不改动任何文件）
#[tauri::command]
pub fn scan_workspace_dir(path: String, max_head_bytes: Option<usize>) -> Result<ScanResult, String> {
    let canonical = fs::canonicalize(expand_home(&path)).map_err(|_| "文件夹不存在".to_string())?;
    if !canonical.is_dir() {
        return Err("请选择一个文件夹".to_string());
    }
    let head_bytes = max_head_bytes
        .filter(|n| *n > 0)
        .map(|n| n.min(65536))
        .unwrap_or(HEAD_BYTES);
    let mut out = ScanResult {
        files: Vec::new(),
        dirs: Vec::new(),
        truncated: false,
    };
    walk_dir(&canonical, &canonical, 0, head_bytes, &mut out);
    Ok(out)
}

/// 目标位置重名时生成「名字 2.md」/「名字 2」
fn unique_target(dst: &Path) -> PathBuf {
    if !dst.exists() {
        return dst.to_path_buf();
    }
    let parent = dst.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let stem = dst
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = dst
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for i in 2..1000 {
        let candidate = parent.join(format!("{} {}{}", stem, i, ext));
        if !candidate.exists() {
            return candidate;
        }
    }
    dst.to_path_buf()
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("创建目录失败: {}", e))?;
    for entry in fs::read_dir(src).map_err(|e| format!("读取目录失败: {}", e))?.flatten() {
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            fs::copy(&path, &target).map_err(|e| format!("复制失败: {}", e))?;
        }
    }
    Ok(())
}

/// 把一个文件或整个文件夹复制（或移动）到另一个空间，返回落盘后的相对路径
#[tauri::command]
pub fn copy_workspace_entry(
    app: AppHandle,
    src_base: String,
    src_rel: String,
    dst_base: String,
    dst_rel: String,
    move_it: bool,
) -> Result<String, String> {
    // 两个根目录都必须落在工作空间之内：move_it 会连着整棵目录删
    let src_root = ensure_path_allowed(&app, &expand_home(&src_base))?;
    let dst_root = ensure_path_allowed(&app, &expand_home(&dst_base))?;
    copy_entry(&src_root, &src_rel, &dst_root, &dst_rel, move_it)
}

/// copy_workspace_entry 的实现部分（不校验路径，调用方保证两个根目录已过闸）
fn copy_entry(
    src_root: &Path,
    src_rel: &str,
    dst_root: &Path,
    dst_rel: &str,
    move_it: bool,
) -> Result<String, String> {
    // 相对路径来自前端，逐段清洗，避免 ../ 把复制/移动的目标挪出工作空间
    let safe_src_rel = crate::sanitize_rel_dir(src_rel)
        .ok_or_else(|| "非法源路径".to_string())?;
    let src = src_root.join(safe_src_rel);
    let dst_root = dst_root.to_path_buf();
    let dst_dir = if dst_rel.trim().is_empty() {
        dst_root.clone()
    } else {
        let safe_dst_rel = crate::sanitize_rel_dir(dst_rel)
            .ok_or_else(|| "非法目标路径".to_string())?;
        dst_root.join(safe_dst_rel)
    };
    if !src.exists() {
        return Err("源文件不存在".to_string());
    }
    fs::create_dir_all(&dst_dir).map_err(|e| format!("创建目标目录失败: {}", e))?;
    let name = src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| "源路径没有文件名".to_string())?;
    let final_path = unique_target(&dst_dir.join(&name));

    if src.is_dir() {
        copy_dir_recursive(&src, &final_path)?;
        if move_it {
            fs::remove_dir_all(&src).map_err(|e| format!("删除源目录失败: {}", e))?;
        }
    } else {
        fs::copy(&src, &final_path).map_err(|e| format!("复制失败: {}", e))?;
        if move_it {
            fs::remove_file(&src).map_err(|e| format!("删除源文件失败: {}", e))?;
        }
    }

    Ok(final_path
        .strip_prefix(&dst_root)
        .map(to_slash)
        .unwrap_or_else(|_| to_slash(&final_path)))
}
#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maiknote_ws_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn s(p: &PathBuf) -> String {
        p.to_string_lossy().to_string()
    }

    #[test]
    fn scan_finds_nested_markdown_and_skips_noise() {
        let root = tmp("scan");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        fs::write(root.join("root.md"), "# 根笔记\n").unwrap();
        fs::write(root.join("a/b/deep.md"), "# 深层\n").unwrap();
        fs::write(root.join(".hidden/x.md"), "# 隐藏\n").unwrap();
        fs::write(root.join("node_modules/y.md"), "# 依赖\n").unwrap();
        fs::write(root.join("note.txt"), "x").unwrap();

        let res = scan_workspace_dir(s(&root), None).unwrap();
        let mut rels: Vec<String> = res.files.iter().map(|f| f.rel_path.clone()).collect();
        rels.sort();
        assert_eq!(rels, vec!["a/b/deep.md".to_string(), "root.md".to_string()]);
        assert!(res.dirs.contains(&"a".to_string()));
        assert!(res.dirs.contains(&"a/b".to_string()));
        assert!(!res.truncated);
        let head = &res.files.iter().find(|f| f.rel_path == "root.md").unwrap().head;
        assert!(head.contains("根笔记"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_renames_duplicates_and_moves() {
        let src = tmp("src");
        let dst = tmp("dst");
        fs::create_dir_all(src.join("folder/sub")).unwrap();
        fs::write(src.join("note.md"), "# n\n").unwrap();
        fs::write(src.join("folder/sub/inner.md"), "# i\n").unwrap();

        let p1 = copy_entry(&src, "note.md", &dst, "", false).unwrap();
        assert_eq!(p1, "note.md");
        let p2 = copy_entry(&src, "note.md", &dst, "", false).unwrap();
        assert_eq!(p2, "note 2.md");

        let d1 = copy_entry(&src, "folder", &dst, "target/deep", false).unwrap();
        assert_eq!(d1, "target/deep/folder");
        assert!(dst.join("target/deep/folder/sub/inner.md").exists());

        let m1 = copy_entry(&src, "note.md", &dst, "", true).unwrap();
        assert_eq!(m1, "note 3.md");
        assert!(!src.join("note.md").exists());
        assert!(src.join("folder/sub/inner.md").exists());

        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
    }

    #[test]
    fn validate_rejects_icloud_and_accepts_normal_folder() {
        let icloud = std::env::temp_dir().join("com~apple~CloudDocs_probe");
        let _ = fs::remove_dir_all(&icloud);
        fs::create_dir_all(&icloud).unwrap();
        let err = validate_workspace_dir(s(&icloud)).unwrap_err();
        assert!(err.contains("iCloud"), "unexpected: {}", err);
        let _ = fs::remove_dir_all(&icloud);

        let ok = tmp("validate_ok");
        let canonical = fs::canonicalize(&ok).unwrap();
        assert_eq!(validate_workspace_dir(s(&ok)).unwrap(), to_slash(&canonical));
        assert!(!ok.join(".maiknote-write-probe").exists());
        let _ = fs::remove_dir_all(&ok);
    }
}
