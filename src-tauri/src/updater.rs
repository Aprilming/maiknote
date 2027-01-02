//! 应用自动更新：支持三种更新方式，由用户在「设置 → 关于 → 更新方式」中指定：
//! - `direct`：直连 GitHub
//! - `91kfc`：通过加速域名 `https://github.91kfc.vip/`
//! - `gh-proxy`：通过加速域名 `https://gh-proxy.com/`
//!
//! 下载阶段采用 `tauri-plugin-updater` 的 `Update::download` + `install` 两步式：
//! `download` 先把整个安装包字节拉到内存并通过插件内置 minisign 校验，确认完整后再
//! `install`，避免半成品覆盖。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Url};
use tauri_plugin_updater::{Update, UpdaterExt};

const DIRECT_ENDPOINT: &str = "https://github.com/Aprilming/maiknote/releases/latest/download/latest.json";
const MIRROR_91KFC_PREFIX: &str = "https://github.91kfc.vip/";
const MIRROR_GHPROXY_PREFIX: &str = "https://gh-proxy.com/";
/// 检查 latest.json 的超时时间。
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// 下载整体超时时间。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateSource {
    Direct,
    Mirror91kfc,
    MirrorGhProxy,
}

impl UpdateSource {
    pub(crate) fn from_opt(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("91kfc") => Self::Mirror91kfc,
            Some("gh-proxy") => Self::MirrorGhProxy,
            _ => Self::Direct,
        }
    }

    pub(crate) fn mirror_prefix(self) -> Option<&'static str> {
        match self {
            Self::Direct => None,
            Self::Mirror91kfc => Some(MIRROR_91KFC_PREFIX),
            Self::MirrorGhProxy => Some(MIRROR_GHPROXY_PREFIX),
        }
    }

    fn endpoint(self) -> String {
        match self.mirror_prefix() {
            Some(prefix) => to_mirror_url(DIRECT_ENDPOINT, prefix),
            None => DIRECT_ENDPOINT.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub body: Option<String>,
    pub used_mirror: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProgressEvent {
    event: String,
    content_length: Option<u64>,
    chunk_length: Option<usize>,
}

/// 把 GitHub 直链转成指定加速域名链接；非 GitHub 链接或已经带该前缀的原样返回。
pub(crate) fn to_mirror_url(raw: &str, mirror_prefix: &str) -> String {
    if raw.starts_with(mirror_prefix) {
        return raw.to_string();
    }
    if raw.starts_with("https://github.com/")
        || raw.starts_with("https://objects.githubusercontent.com/")
        || raw.starts_with("https://release-assets.githubusercontent.com/")
        || raw.starts_with("https://raw.githubusercontent.com/")
    {
        format!("{mirror_prefix}{raw}")
    } else {
        raw.to_string()
    }
}

async fn check_endpoint(app: &AppHandle, endpoint: &str, timeout: Duration) -> Result<Option<Update>, String> {
    let url = Url::parse(endpoint).map_err(|e| format!("更新地址格式错误: {e}"))?;
    let updater = app
        .updater_builder()
        .timeout(timeout)
        .endpoints(vec![url])
        .map_err(|e| format!("初始化更新器失败: {e}"))?
        .build()
        .map_err(|e| format!("构建更新器失败: {e}"))?;
    updater.check().await.map_err(|e| e.to_string())
}

/// 把 `update.download_url` 原地替换为指定镜像地址；非 GitHub 链接时保留原地址。
fn apply_mirror_url(update: &mut Update, original_url: &str, mirror_prefix: &str) -> Result<(), String> {
    let mirrored = to_mirror_url(original_url, mirror_prefix);
    if mirrored == original_url {
        return Ok(());
    }
    update.download_url = Url::parse(&mirrored).map_err(|e| format!("镜像下载地址不合法: {e}"))?;
    Ok(())
}

/// 纯下载（不含安装）：复用插件内置 minisign 校验，返回完整字节缓冲。
async fn download_only(app: &AppHandle, update: &Update) -> Result<Vec<u8>, String> {
    let started = Arc::new(AtomicBool::new(false));
    let app_chunk = app.clone();
    let app_done = app.clone();
    let started_for_cb = started.clone();
    update
        .download(
            move |chunk_length, content_length| {
                if !started_for_cb.load(Ordering::Relaxed)
                    && started_for_cb
                        .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                {
                    let _ = app_chunk.emit(
                        "updater://progress",
                        UpdateProgressEvent {
                            event: "Started".to_string(),
                            content_length,
                            chunk_length: None,
                        },
                    );
                }
                let _ = app_chunk.emit(
                    "updater://progress",
                    UpdateProgressEvent {
                        event: "Progress".to_string(),
                        content_length,
                        chunk_length: Some(chunk_length),
                    },
                );
            },
            move || {
                let _ = app_done.emit(
                    "updater://progress",
                    UpdateProgressEvent {
                        event: "Finished".to_string(),
                        content_length: None,
                        chunk_length: None,
                    },
                );
            },
        )
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn updater_check(app: AppHandle, source: Option<String>) -> Result<Option<UpdateInfo>, String> {
    let source = UpdateSource::from_opt(source.as_deref());
    let endpoint = source.endpoint();
    let Some(update) = check_endpoint(&app, &endpoint, CHECK_TIMEOUT).await? else {
        return Ok(None);
    };
    Ok(Some(UpdateInfo {
        version: update.version,
        body: update.body,
        used_mirror: source.mirror_prefix().is_some(),
    }))
}

#[tauri::command]
pub async fn updater_download_and_install(app: AppHandle, source: Option<String>) -> Result<(), String> {
    let source = UpdateSource::from_opt(source.as_deref());
    let endpoint = source.endpoint();
    let Some(mut update) = check_endpoint(&app, &endpoint, CHECK_TIMEOUT).await? else {
        return Err("未检测到更新".to_string());
    };
    update.timeout = Some(DOWNLOAD_TIMEOUT);

    if let Some(prefix) = source.mirror_prefix() {
        let original = update.download_url.as_str().to_string();
        apply_mirror_url(&mut update, &original, prefix)?;
    }

    let bytes = download_only(&app, &update).await?;
    update.install(&bytes).map_err(|e| format!("安装失败：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_url_prefixes_github_links_once() {
        let direct = "https://github.com/Aprilming/maiknote/releases/latest/download/latest.json";

        let mirrored_91kfc = to_mirror_url(direct, MIRROR_91KFC_PREFIX);
        assert_eq!(
            mirrored_91kfc,
            "https://github.91kfc.vip/https://github.com/Aprilming/maiknote/releases/latest/download/latest.json"
        );
        assert_eq!(to_mirror_url(&mirrored_91kfc, MIRROR_91KFC_PREFIX), mirrored_91kfc);

        let mirrored_ghproxy = to_mirror_url(direct, MIRROR_GHPROXY_PREFIX);
        assert_eq!(
            mirrored_ghproxy,
            "https://gh-proxy.com/https://github.com/Aprilming/maiknote/releases/latest/download/latest.json"
        );
        assert_eq!(to_mirror_url(&mirrored_ghproxy, MIRROR_GHPROXY_PREFIX), mirrored_ghproxy);

        assert_eq!(
            to_mirror_url("https://example.com/file.tar.gz", MIRROR_GHPROXY_PREFIX),
            "https://example.com/file.tar.gz"
        );
    }

    #[test]
    fn parse_update_source() {
        assert_eq!(UpdateSource::from_opt(None), UpdateSource::Direct);
        assert_eq!(UpdateSource::from_opt(Some("direct")), UpdateSource::Direct);
        assert_eq!(UpdateSource::from_opt(Some("91kfc")), UpdateSource::Mirror91kfc);
        assert_eq!(UpdateSource::from_opt(Some("gh-proxy")), UpdateSource::MirrorGhProxy);
        assert_eq!(UpdateSource::from_opt(Some("unknown")), UpdateSource::Direct);
    }
}
