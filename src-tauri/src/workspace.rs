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
        // 失效 / 悬空符号链接 canonicalize 会失败，但它仍可能在写文件时把落点带到外面：
        // 遇到 symlink 无法解析就直接拒绝，而不是把它当成普通不存在的文件名拼回去。
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return None;
            }
        }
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

/// 校验拼接后的目标路径（含中间路径段）规范化后仍位于工作空间根目录 base 之内。
/// 中间段或目标本身若是指向工作空间外部的 symlink，规范化结果会落到 base 之外而被拒绝。
pub(crate) fn ensure_within_base(base: &Path, path: &Path) -> Result<PathBuf, String> {
    let root = normalize_target(base)
        .ok_or_else(|| format!("无法解析工作空间根目录: {}", base.display()))?;
    let target = normalize_target(path)
        .ok_or_else(|| format!("无法解析路径: {}", path.display()))?;
    if target == root || target.starts_with(&root) {
        Ok(target)
    } else {
        Err(format!("拒绝访问工作空间之外的路径: {}", path.display()))
    }
}

// ============================================================================
// 实际文件操作的 symlink 竞态收敛：
// ensure_within_base 只做「操作前」的路径规范化与包含校验；从校验完成到真正
// open/rename 之间仍可能被替换成 symlink（TOCTOU）。Unix 侧统一用 O_NOFOLLOW
// 从根目录逐段 openat 目录句柄，再用 *at 系列调用完成读写/改名/删除/复制，
// 把竞态窗口收敛到单次系统调用级别（跨目录 rename 等标准库不便处理的高层操作
// 也改用 renameat + 父目录句柄，同样不再重新解析路径中间段）。
// 非 Unix 平台退化为现有路径操作（路径校验仍由 ensure_within_base 完成）。
// ============================================================================

#[cfg(unix)]
mod safe_fs_impl {
    use std::ffi::{CString, OsStr, OsString};
    use std::fs::{File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, RawFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Component, Path};

    const DIR_FLAGS: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    const READ_FLAGS: libc::c_int = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    const WRITE_FLAGS: libc::c_int = libc::O_WRONLY | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    fn c_name(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "路径包含非法字符"))
    }

    fn openat_io(dirfd: RawFd, name: &OsStr, flags: libc::c_int, mode: libc::mode_t) -> io::Result<File> {
        let c = c_name(name)?;
        let fd = unsafe { libc::openat(dirfd, c.as_ptr(), flags, mode as libc::c_uint) };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }

    fn open_root_dir() -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC)
            .open("/")
    }

    fn path_components(path: &Path) -> io::Result<Vec<OsString>> {
        if !path.is_absolute() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "路径必须是绝对路径"));
        }
        let mut out = Vec::new();
        for comp in path.components() {
            match comp {
                Component::RootDir => {}
                Component::Normal(name) => out.push(name.to_os_string()),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("路径包含非法段: {}", path.display()),
                    ))
                }
            }
        }
        Ok(out)
    }

    /// 从父目录句柄打开下一级目录：O_NOFOLLOW 保证不会跟随被替换成 symlink 的目录项。
    fn open_or_create_dir_at(parent: &File, name: &OsStr, create: bool) -> io::Result<File> {
        match openat_io(parent.as_raw_fd(), name, DIR_FLAGS, 0) {
            Ok(dir) => Ok(dir),
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                let c = c_name(name)?;
                let rc = unsafe { libc::mkdirat(parent.as_raw_fd(), c.as_ptr(), 0o755) };
                if rc != 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::AlreadyExists {
                        return Err(err);
                    }
                }
                openat_io(parent.as_raw_fd(), name, DIR_FLAGS, 0)
            }
            Err(e) => Err(e),
        }
    }

    fn open_parent_io(path: &Path, create: bool) -> io::Result<(File, OsString)> {
        let comps = path_components(path)?;
        let (name, parent_parts) = comps
            .split_last()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "路径为空"))?;
        let mut dir = open_root_dir()?;
        for part in parent_parts {
            dir = open_or_create_dir_at(&dir, part, create)?;
        }
        Ok((dir, name.clone()))
    }

    fn open_dir_io(path: &Path, create: bool) -> io::Result<File> {
        let comps = path_components(path)?;
        let mut dir = open_root_dir()?;
        for part in &comps {
            dir = open_or_create_dir_at(&dir, part, create)?;
        }
        Ok(dir)
    }

    fn list_dir_names_fd(dir: &File) -> Result<Vec<OsString>, String> {
        let dup_fd = unsafe { libc::dup(dir.as_raw_fd()) };
        if dup_fd < 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        let dirp = unsafe { libc::fdopendir(dup_fd) };
        if dirp.is_null() {
            let err = io::Error::last_os_error();
            unsafe { libc::close(dup_fd) };
            return Err(err.to_string());
        }
        let mut names = Vec::new();
        loop {
            let entry = unsafe { libc::readdir(dirp) };
            if entry.is_null() {
                break;
            }
            let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
            let bytes = name.to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            names.push(OsString::from_vec(bytes.to_vec()));
        }
        unsafe { libc::closedir(dirp) };
        Ok(names)
    }

    fn remove_dir_all_at(parent_fd: RawFd, name: &OsStr) -> io::Result<()> {
        let dir = openat_io(parent_fd, name, DIR_FLAGS, 0)?;
        for entry in list_dir_names_fd(&dir).map_err(|e| io::Error::new(io::ErrorKind::Other, e))? {
            let c = c_name(&entry)?;
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::fstatat(dir.as_raw_fd(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW)
            };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::NotFound {
                    continue;
                }
                return Err(err);
            }
            let file_type = (st.st_mode as libc::mode_t) & libc::S_IFMT;
            if file_type == libc::S_IFDIR {
                remove_dir_all_at(dir.as_raw_fd(), &entry)?;
            } else {
                // unlinkat 只删目录项本身：若期间被换成 symlink 也不会删到外部目标
                let rc = unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0) };
                if rc != 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::NotFound {
                        return Err(err);
                    }
                }
            }
        }
        drop(dir);
        let c = c_name(name)?;
        let rc = unsafe { libc::unlinkat(parent_fd, c.as_ptr(), libc::AT_REMOVEDIR) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::NotFound {
                return Err(err);
            }
        }
        Ok(())
    }

    fn copy_dir_fds(src_dir: &File, dst_dir: &File) -> Result<(), String> {
        for name in list_dir_names_fd(src_dir)? {
            let c = c_name(&name).map_err(|e| e.to_string())?;
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::fstatat(src_dir.as_raw_fd(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW)
            };
            if rc != 0 {
                return Err(io::Error::last_os_error().to_string());
            }
            let file_type = (st.st_mode as libc::mode_t) & libc::S_IFMT;
            if file_type == libc::S_IFLNK {
                // 跳过 symlink，避免跟随到工作空间外读取外部文件
                continue;
            }
            if file_type == libc::S_IFDIR {
                let src_sub = openat_io(src_dir.as_raw_fd(), &name, DIR_FLAGS, 0)
                    .map_err(|e| e.to_string())?;
                let c_dst = c_name(&name).map_err(|e| e.to_string())?;
                if unsafe { libc::mkdirat(dst_dir.as_raw_fd(), c_dst.as_ptr(), 0o755) } != 0 {
                    return Err(format!("创建目录失败: {}", io::Error::last_os_error()));
                }
                let dst_sub = openat_io(dst_dir.as_raw_fd(), &name, DIR_FLAGS, 0)
                    .map_err(|e| e.to_string())?;
                copy_dir_fds(&src_sub, &dst_sub)?;
            } else if file_type == libc::S_IFREG {
                let mut src_file = openat_io(src_dir.as_raw_fd(), &name, READ_FLAGS, 0)
                    .map_err(|e| e.to_string())?;
                let mut dst_file = openat_io(
                    dst_dir.as_raw_fd(),
                    &name,
                    WRITE_FLAGS | libc::O_EXCL,
                    0o644,
                )
                .map_err(|e| e.to_string())?;
                io::copy(&mut src_file, &mut dst_file).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub(crate) fn read_to_string(path: &Path) -> Result<Option<String>, String> {
        let (parent, name) = match open_parent_io(path, false) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let mut file = match openat_io(parent.as_raw_fd(), &name, READ_FLAGS, 0) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.file_type().is_file() {
            return Err(format!("不是普通文件: {}", path.display()));
        }
        let mut content = String::new();
        file.read_to_string(&mut content).map_err(|e| e.to_string())?;
        Ok(Some(content))
    }

    pub(crate) fn write_file(path: &Path, bytes: &[u8], create_parents: bool) -> Result<(), String> {
        let (parent, name) = open_parent_io(path, create_parents).map_err(|e| e.to_string())?;
        let mut file = openat_io(
            parent.as_raw_fd(),
            &name,
            WRITE_FLAGS | libc::O_TRUNC,
            0o644,
        )
        .map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())
    }

    pub(crate) fn create_dir_all(path: &Path) -> Result<(), String> {
        open_dir_io(path, true).map(|_| ()).map_err(|e| e.to_string())
    }

    pub(crate) fn rename(src: &Path, dst: &Path, create_dst_parents: bool) -> Result<(), String> {
        let (src_parent, src_name) = open_parent_io(src, false).map_err(|e| e.to_string())?;
        let (dst_parent, dst_name) = open_parent_io(dst, create_dst_parents).map_err(|e| e.to_string())?;
        let c_src = c_name(&src_name).map_err(|e| e.to_string())?;
        let c_dst = c_name(&dst_name).map_err(|e| e.to_string())?;
        let rc = unsafe {
            libc::renameat(
                src_parent.as_raw_fd(),
                c_src.as_ptr(),
                dst_parent.as_raw_fd(),
                c_dst.as_ptr(),
            )
        };
        if rc != 0 {
            Err(io::Error::last_os_error().to_string())
        } else {
            Ok(())
        }
    }

    pub(crate) fn remove_file(path: &Path) -> Result<(), String> {
        let (parent, name) = open_parent_io(path, false).map_err(|e| e.to_string())?;
        let c = c_name(&name).map_err(|e| e.to_string())?;
        let rc = unsafe { libc::unlinkat(parent.as_raw_fd(), c.as_ptr(), 0) };
        if rc != 0 {
            Err(io::Error::last_os_error().to_string())
        } else {
            Ok(())
        }
    }

    pub(crate) fn remove_dir_all(path: &Path) -> Result<(), String> {
        let (parent, name) = open_parent_io(path, false).map_err(|e| e.to_string())?;
        remove_dir_all_at(parent.as_raw_fd(), &name).map_err(|e| e.to_string())
    }

    pub(crate) fn copy_file(src: &Path, dst: &Path, overwrite: bool) -> Result<(), String> {
        let (src_parent, src_name) = open_parent_io(src, false).map_err(|e| e.to_string())?;
        let mut src_file = openat_io(src_parent.as_raw_fd(), &src_name, READ_FLAGS, 0)
            .map_err(|e| e.to_string())?;
        let src_meta = src_file.metadata().map_err(|e| e.to_string())?;
        if !src_meta.file_type().is_file() {
            return Err("只能复制普通文件".to_string());
        }
        let (dst_parent, dst_name) = open_parent_io(dst, false).map_err(|e| e.to_string())?;
        let mut flags = WRITE_FLAGS;
        if overwrite {
            flags |= libc::O_TRUNC;
        } else {
            flags |= libc::O_EXCL;
        }
        let mut dst_file = openat_io(dst_parent.as_raw_fd(), &dst_name, flags, 0o644)
            .map_err(|e| e.to_string())?;
        io::copy(&mut src_file, &mut dst_file)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
        let (src_parent, src_name) = open_parent_io(src, false).map_err(|e| e.to_string())?;
        let src_dir = openat_io(src_parent.as_raw_fd(), &src_name, DIR_FLAGS, 0)
            .map_err(|e| e.to_string())?;
        let (dst_parent, dst_name) = open_parent_io(dst, false).map_err(|e| e.to_string())?;
        let c_dst = c_name(&dst_name).map_err(|e| e.to_string())?;
        if unsafe { libc::mkdirat(dst_parent.as_raw_fd(), c_dst.as_ptr(), 0o755) } != 0 {
            return Err(format!("创建目录失败: {}", io::Error::last_os_error()));
        }
        let dst_dir = openat_io(dst_parent.as_raw_fd(), &dst_name, DIR_FLAGS, 0)
            .map_err(|e| e.to_string())?;
        copy_dir_fds(&src_dir, &dst_dir)
    }

    pub(crate) fn set_permissions(path: &Path, mode: u32) -> Result<(), String> {
        let (parent, name) = open_parent_io(path, false).map_err(|e| e.to_string())?;
        let file = openat_io(parent.as_raw_fd(), &name, READ_FLAGS, 0).map_err(|e| e.to_string())?;
        let rc = unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) };
        if rc != 0 {
            Err(io::Error::last_os_error().to_string())
        } else {
            Ok(())
        }
    }

    pub(crate) fn list_dir_names(path: &Path) -> Result<Vec<OsString>, String> {
        let (parent, name) = open_parent_io(path, false).map_err(|e| e.to_string())?;
        let dir = openat_io(parent.as_raw_fd(), &name, DIR_FLAGS, 0).map_err(|e| e.to_string())?;
        list_dir_names_fd(&dir)
    }

    pub(crate) fn remove_empty_dir(path: &Path) -> Result<(), String> {
        let (parent, name) = open_parent_io(path, false).map_err(|e| e.to_string())?;
        let c = c_name(&name).map_err(|e| e.to_string())?;
        let rc = unsafe { libc::unlinkat(parent.as_raw_fd(), c.as_ptr(), libc::AT_REMOVEDIR) };
        if rc != 0 {
            Err(io::Error::last_os_error().to_string())
        } else {
            Ok(())
        }
    }

    pub(crate) fn exists(path: &Path) -> bool {
        let Ok((parent, name)) = open_parent_io(path, false) else {
            return false;
        };
        let Ok(c) = c_name(&name) else {
            return false;
        };
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        unsafe {
            libc::fstatat(parent.as_raw_fd(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) == 0
        }
    }
}

#[cfg(not(unix))]
mod safe_fs_impl {
    use std::ffi::OsString;
    use std::fs;
    use std::path::Path;

    pub(crate) fn read_to_string(path: &Path) -> Result<Option<String>, String> {
        match fs::read_to_string(path) {
            Ok(content) => Ok(Some(content)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub(crate) fn write_file(path: &Path, bytes: &[u8], create_parents: bool) -> Result<(), String> {
        if create_parents {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        fs::write(path, bytes).map_err(|e| e.to_string())
    }

    pub(crate) fn create_dir_all(path: &Path) -> Result<(), String> {
        fs::create_dir_all(path).map_err(|e| e.to_string())
    }

    pub(crate) fn rename(src: &Path, dst: &Path, create_dst_parents: bool) -> Result<(), String> {
        if create_dst_parents {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        fs::rename(src, dst).map_err(|e| e.to_string())
    }

    pub(crate) fn remove_file(path: &Path) -> Result<(), String> {
        fs::remove_file(path).map_err(|e| e.to_string())
    }

    pub(crate) fn remove_dir_all(path: &Path) -> Result<(), String> {
        fs::remove_dir_all(path).map_err(|e| e.to_string())
    }

    pub(crate) fn copy_file(src: &Path, dst: &Path, overwrite: bool) -> Result<(), String> {
        if !overwrite && dst.exists() {
            return Err("目标已存在".to_string());
        }
        fs::copy(src, dst).map(|_| ()).map_err(|e| e.to_string())
    }

    pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for entry in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            let path = entry.path();
            let target = dst.join(entry.file_name());
            let file_type = fs::symlink_metadata(&path)
                .map_err(|e| e.to_string())?
                .file_type();
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                copy_dir_recursive(&path, &target)?;
            } else if file_type.is_file() {
                fs::copy(&path, &target).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub(crate) fn set_permissions(_path: &Path, _mode: u32) -> Result<(), String> {
        Ok(())
    }

    pub(crate) fn list_dir_names(path: &Path) -> Result<Vec<OsString>, String> {
        let mut names = Vec::new();
        for entry in fs::read_dir(path).map_err(|e| e.to_string())?.flatten() {
            names.push(entry.file_name());
        }
        Ok(names)
    }

    pub(crate) fn remove_empty_dir(path: &Path) -> Result<(), String> {
        fs::remove_dir(path).map_err(|e| e.to_string())
    }

    pub(crate) fn exists(path: &Path) -> bool {
        path.exists()
    }
}

pub(crate) mod safe_fs {
    pub(crate) use super::safe_fs_impl::*;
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
    let src_meta = fs::symlink_metadata(&src).map_err(|e| format!("读取源文件失败: {}", e))?;
    if src_meta.file_type().is_symlink() {
        return Err("不支持复制符号链接".to_string());
    }
    let src_is_dir = src_meta.file_type().is_dir();
    // 源 / 目标都做规范化与根目录包含校验，同时挡住 symlink 越界与「复制到自身内部」的递归
    let norm_src_root = normalize_target(src_root)
        .ok_or_else(|| "无法解析源工作空间根目录".to_string())?;
    let norm_dst_root = normalize_target(&dst_root)
        .ok_or_else(|| "无法解析目标工作空间根目录".to_string())?;
    let norm_src = normalize_target(&src)
        .ok_or_else(|| "无法解析源路径".to_string())?;
    let norm_dst_dir = normalize_target(&dst_dir)
        .ok_or_else(|| "无法解析目标路径".to_string())?;
    if !norm_src.starts_with(&norm_src_root) {
        return Err("拒绝访问工作空间之外的源路径".to_string());
    }
    if !norm_dst_dir.starts_with(&norm_dst_root) {
        return Err("拒绝访问工作空间之外的目标路径".to_string());
    }
    if norm_dst_dir == norm_src || norm_dst_dir.starts_with(&norm_src) {
        return Err("不能把目录复制到自身内部".to_string());
    }
    safe_fs::create_dir_all(&norm_dst_dir).map_err(|e| format!("创建目标目录失败: {}", e))?;
    let name = norm_src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| "源路径没有文件名".to_string())?;
    let final_path = unique_target(&norm_dst_dir.join(&name));

    if src_is_dir {
        safe_fs::copy_dir_recursive(&norm_src, &final_path)?;
        if move_it {
            safe_fs::remove_dir_all(&norm_src).map_err(|e| format!("删除源目录失败: {}", e))?;
        }
    } else {
        safe_fs::copy_file(&norm_src, &final_path, false).map_err(|e| format!("复制失败: {}", e))?;
        if move_it {
            safe_fs::remove_file(&norm_src).map_err(|e| format!("删除源文件失败: {}", e))?;
        }
    }

    Ok(final_path
        .strip_prefix(&norm_dst_root)
        .or_else(|_| final_path.strip_prefix(&dst_root))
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

    #[test]
    fn ensure_within_base_blocks_traversal_and_symlink_escape() {
        let base = tmp("boundary_base");
        let outside = tmp("boundary_outside");
        fs::create_dir_all(base.join("sub")).unwrap();
        fs::write(outside.join("secret.md"), "secret").unwrap();

        // 正常路径与尚不存在的新文件都允许
        assert!(ensure_within_base(&base, &base.join("sub/note.md")).is_ok());
        assert!(ensure_within_base(&base, &base.join("new/deep/note.md")).is_ok());
        // `..` 与越界路径被拒绝
        assert!(ensure_within_base(&base, &base.join("../escape.md")).is_err());
        assert!(ensure_within_base(&base, &outside.join("secret.md")).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // 指向外部的文件 / 目录 / 悬空链接都不能通过
            symlink(outside.join("secret.md"), base.join("link.md")).unwrap();
            symlink(&outside, base.join("linkdir")).unwrap();
            symlink(outside.join("not_exist.md"), base.join("broken.md")).unwrap();
            assert!(ensure_within_base(&base, &base.join("link.md")).is_err());
            assert!(ensure_within_base(&base, &base.join("linkdir/secret.md")).is_err());
            assert!(ensure_within_base(&base, &base.join("linkdir/new.md")).is_err());
            assert!(ensure_within_base(&base, &base.join("broken.md")).is_err());
            // 指向工作空间内部的 symlink 规范化后仍在根内，允许访问
            symlink(base.join("sub"), base.join("inner_link")).unwrap();
            assert!(ensure_within_base(&base, &base.join("inner_link/note.md")).is_ok());
        }

        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn safe_fs_rejects_symlink_even_without_path_precheck() {
        let base = fs::canonicalize(tmp("safe_fs_base")).unwrap();
        let outside = fs::canonicalize(tmp("safe_fs_outside")).unwrap();
        fs::write(outside.join("secret.md"), "secret").unwrap();

        // 正常读写 / 改名 / 权限调整
        let note = base.join("sub/note.md");
        safe_fs::write_file(&note, b"hello", true).unwrap();
        assert_eq!(safe_fs::read_to_string(&note).unwrap().as_deref(), Some("hello"));
        let moved = base.join("sub/moved.md");
        safe_fs::rename(&note, &moved, true).unwrap();
        assert!(!note.exists());
        assert_eq!(safe_fs::read_to_string(&moved).unwrap().as_deref(), Some("hello"));
        safe_fs::set_permissions(&moved, 0o644).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(outside.join("secret.md"), base.join("link.md")).unwrap();
            symlink(&outside, base.join("linkdir")).unwrap();
            symlink(outside.join("created_via_broken.md"), base.join("broken.md")).unwrap();

            // 即使绕过 ensure_within_base，safe_fs 本身也不跟随 symlink
            assert!(safe_fs::read_to_string(&base.join("link.md")).is_err());
            assert!(safe_fs::read_to_string(&base.join("linkdir/secret.md")).is_err());
            assert!(safe_fs::write_file(&base.join("link.md"), b"pwn", false).is_err());
            assert_eq!(fs::read_to_string(outside.join("secret.md")).unwrap(), "secret");
            assert!(safe_fs::write_file(&base.join("broken.md"), b"pwn", false).is_err());
            assert!(!outside.join("created_via_broken.md").exists());
            assert!(safe_fs::write_file(&base.join("linkdir/new.md"), b"pwn", true).is_err());
            assert!(!outside.join("new.md").exists());
            assert!(safe_fs::copy_file(&base.join("link.md"), &base.join("copy.md"), false).is_err());
            assert!(!base.join("copy.md").exists());
            assert!(safe_fs::copy_dir_recursive(&base.join("linkdir"), &base.join("copy_dir")).is_err());
            assert!(safe_fs::rename(&moved, &base.join("linkdir/moved.md"), true).is_err());
            assert!(!outside.join("moved.md").exists());
            assert!(safe_fs::remove_dir_all(&base.join("linkdir")).is_err());
            assert!(outside.join("secret.md").exists());
        }

        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn copy_dir_rejects_self_recursion_and_skips_symlinks() {
        let root = tmp("copy_recursion");
        let outside = tmp("copy_outside");
        fs::create_dir_all(root.join("folder/sub")).unwrap();
        fs::write(root.join("folder/sub/inner.md"), "# inner\n").unwrap();
        fs::write(outside.join("secret.md"), "top secret").unwrap();

        // 复制到自身 / 自身内部都必须在创建目标目录前拒绝
        let err = copy_entry(&root, "folder", &root, "folder", false).unwrap_err();
        assert!(err.contains("自身"), "unexpected: {}", err);
        let err = copy_entry(&root, "folder", &root, "folder/sub", false).unwrap_err();
        assert!(err.contains("自身"), "unexpected: {}", err);
        assert!(!root.join("folder/folder").exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // 目录里的 symlink（文件与目录）应被跳过，不能把外部内容带进目标
            symlink(outside.join("secret.md"), root.join("folder/leak.md")).unwrap();
            symlink(&outside, root.join("folder/leakdir")).unwrap();
            let copied = copy_entry(&root, "folder", &root, "out", false).unwrap();
            assert_eq!(copied, "out/folder");
            assert!(root.join("out/folder/sub/inner.md").exists());
            assert!(!root.join("out/folder/leak.md").exists());
            assert!(!root.join("out/folder/leakdir").exists());

            // 顶层源就是 symlink 时直接拒绝
            let err = copy_entry(&root, "folder/leak.md", &root, "out2", false).unwrap_err();
            assert!(err.contains("符号链接"), "unexpected: {}", err);
        }

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}
