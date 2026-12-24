//! 应用自动更新：优先直连 GitHub，无法直连时自动回退到加速域名 github.91kfc.vip；
//! 若加速域名同样无法连接则返回错误。下载安装包时同样支持直连失败自动切镜像，
//! 全程沿用 tauri-plugin-updater 内置的 minisign 签名校验。

use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Url};
use tauri_plugin_updater::{Update, UpdaterExt};

const DIRECT_ENDPOINT: &str = "https://github.com/Aprilming/maiknote/releases/latest/download/latest.json";
const MIRROR_PREFIX: &str = "https://github.91kfc.vip/";
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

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

/// 把 GitHub 直链转成加速域名链接；非 GitHub 链接或已经带前缀的原样返回。
pub(crate) fn to_mirror_url(raw: &str) -> String {
    if raw.starts_with(MIRROR_PREFIX) {
        return raw.to_string();
    }
    if raw.starts_with("https://github.com/")
        || raw.starts_with("https://objects.githubusercontent.com/")
        || raw.starts_with("https://release-assets.githubusercontent.com/")
        || raw.starts_with("https://raw.githubusercontent.com/")
    {
        format!("{MIRROR_PREFIX}{raw}")
    } else {
        raw.to_string()
    }
}

async fn check_endpoint(app: &AppHandle, endpoint: &str) -> Result<Option<Update>, String> {
    let url = Url::parse(endpoint).map_err(|e| format!("更新地址格式错误: {e}"))?;
    let updater = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .endpoints(vec![url])
        .map_err(|e| format!("初始化更新器失败: {e}"))?
        .build()
        .map_err(|e| format!("构建更新器失败: {e}"))?;
    updater.check().await.map_err(|e| e.to_string())
}

/// 先尝试直连 GitHub；失败后自动尝试加速域名 github.91kfc.vip；两者均失败则报错。
async fn check_with_fallback(app: &AppHandle) -> Result<Option<(Update, bool)>, String> {
    match check_endpoint(app, DIRECT_ENDPOINT).await {
        Ok(opt) => Ok(opt.map(|u| (u, false))),
        Err(direct_err) => {
            let mirror = to_mirror_url(DIRECT_ENDPOINT);
            match check_endpoint(app, &mirror).await {
                Ok(opt) => Ok(opt.map(|u| (u, true))),
                Err(mirror_err) => Err(format!(
                    "直连 GitHub 失败（{direct_err}），加速域名同样连接失败（{mirror_err}）"
                )),
            }
        }
    }
}

async fn run_download_and_install(app: &AppHandle, update: &Update) -> Result<(), String> {
    let mut started = false;
    let app_chunk = app.clone();
    let app_done = app.clone();
    update
        .download_and_install(
            move |chunk_length, content_length| {
                if !started {
                    started = true;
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
pub async fn updater_check(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    let Some((update, used_mirror)) = check_with_fallback(&app).await? else {
        return Ok(None);
    };
    Ok(Some(UpdateInfo {
        version: update.version,
        body: update.body,
        used_mirror,
    }))
}

#[tauri::command]
pub async fn updater_download_and_install(app: AppHandle) -> Result<(), String> {
    let Some((mut update, used_mirror)) = check_with_fallback(&app).await? else {
        return Err("未检测到更新".to_string());
    };
    update.timeout = Some(DOWNLOAD_TIMEOUT);

    if used_mirror {
        let mirrored = to_mirror_url(update.download_url.as_str());
        update.download_url = Url::parse(&mirrored).map_err(|e| format!("镜像下载地址不合法: {e}"))?;
        return run_download_and_install(&app, &update).await;
    }

    let original_url = update.download_url.as_str().to_string();
    match run_download_and_install(&app, &update).await {
        Ok(()) => Ok(()),
        Err(direct_err) => {
            let mirrored = to_mirror_url(&original_url);
            if mirrored == original_url {
                return Err(direct_err);
            }
            update.download_url =
                Url::parse(&mirrored).map_err(|e| format!("镜像下载地址不合法: {e}"))?;
            run_download_and_install(&app, &update).await.map_err(|mirror_err| {
                format!("直连下载失败（{direct_err}），加速域名同样失败（{mirror_err}）")
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_url_prefixes_github_links_once() {
        let direct = "https://github.com/Aprilming/maiknote/releases/latest/download/latest.json";
        let mirrored = to_mirror_url(direct);
        assert_eq!(
            mirrored,
            "https://github.91kfc.vip/https://github.com/Aprilming/maiknote/releases/latest/download/latest.json"
        );
        assert_eq!(to_mirror_url(&mirrored), mirrored);
        assert_eq!(
            to_mirror_url("https://example.com/file.tar.gz"),
            "https://example.com/file.tar.gz"
        );
    }
}
