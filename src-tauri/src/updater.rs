//! 应用自动更新：优先直连 GitHub，无法直连或下载低速/首包超时时自动熔断并切到
//! 加速域名 github.91kfc.vip；若加速域名同样失败则返回错误。
//!
//! 下载阶段采用 `tauri-plugin-updater` 的 `Update::download` + `install` 两步式：
//! `download` 先把整个安装包字节拉到内存并通过插件内置 minisign 校验，确认完整后再
//! `install`。因此熔断取消直连下载 Future 时只会丢弃未完成的字节缓冲，绝不会中断
//! 安装过程或留下半成品。

use std::future::pending;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Url};
use tauri_plugin_updater::{Update, UpdaterExt};

const DIRECT_ENDPOINT: &str = "https://github.com/Aprilming/maiknote/releases/latest/download/latest.json";
const MIRROR_PREFIX: &str = "https://github.91kfc.vip/";
/// 直连检查 latest.json 的超时：国内直连可能卡死，缩短到 5s 以尽快回退。
const DIRECT_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// 加速域名检查超时：镜像一般更稳，给到 10s。
const MIRROR_CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// 下载整体超时（镜像下载沿用，不启用低速熔断）。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
/// 直连下载首包超时：5 秒内未收到任何 chunk 即熔断。
const DIRECT_FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(5);
/// 直连下载预热期：TCP 慢启动爬坡 3 秒，期间不判定低速。
const DIRECT_WARMUP: Duration = Duration::from_secs(3);
/// 直连下载低速阈值：预热后滑动窗口平均速度低于此值即熔断。
const MIN_DIRECT_SPEED_BPS: u64 = 512 * 1024;
/// 低速判定窗口：连续 3 秒平均速度低于阈值即熔断。
const LOW_SPEED_WINDOW: Duration = Duration::from_secs(3);
/// 采样间隔：watchdog 周期性检查首包/空闲超时与低速熔断标志。
const WATCHDOG_TICK: Duration = Duration::from_millis(250);
/// 下载中途长时间无新 chunk 也视为熔断（与首包超时同一机制，复用阈值）。
const DIRECT_IDLE_TIMEOUT: Duration = Duration::from_secs(10);
/// 进度过半后容忍低速的阈值：已下载占比 >= 80% 时不再熔断，避免在即将完成时无意义重下。
const NO_BREAK_PROGRESS_RATIO: f64 = 0.8;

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

/// 先尝试直连 GitHub（5s 超时）；失败后自动尝试加速域名 github.91kfc.vip（10s 超时）；
/// 两者均失败则报错。返回的布尔标记是否使用了镜像。
async fn check_with_fallback(app: &AppHandle) -> Result<Option<(Update, bool)>, String> {
    match check_endpoint(app, DIRECT_ENDPOINT, DIRECT_CHECK_TIMEOUT).await {
        Ok(opt) => Ok(opt.map(|u| (u, false))),
        Err(direct_err) => {
            let mirror = to_mirror_url(DIRECT_ENDPOINT);
            match check_endpoint(app, &mirror, MIRROR_CHECK_TIMEOUT).await {
                Ok(opt) => Ok(opt.map(|u| (u, true))),
                Err(mirror_err) => Err(format!(
                    "直连 GitHub 失败（{direct_err}），加速域名同样连接失败（{mirror_err}）"
                )),
            }
        }
    }
}

/// 把 `update.download_url` 原地替换为镜像地址；失败返回原始错误。
fn apply_mirror_url(update: &mut Update, original_url: &str) -> Result<(), String> {
    let mirrored = to_mirror_url(original_url);
    if mirrored == original_url {
        return Err(format!("无法将下载地址转为镜像：{original_url}"));
    }
    update.download_url = Url::parse(&mirrored).map_err(|e| format!("镜像下载地址不合法: {e}"))?;
    Ok(())
}

/// 纯下载（不含安装）：复用插件内置 minisign 校验，返回完整字节缓冲。
/// 进度事件回调与直连路径共用，确保切换镜像时前端会收到新的 `Started` 事件。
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

/// 直连下载：在 `tokio::select!` 中并发运行 `download` 与熔断监控（watchdog）。
/// 仅负责下载并返回完整字节缓冲；安装由外层统一执行，避免安装失败被误判为下载失败
/// 而触发镜像重下。
///
/// 熔断（首包超时 / 持续低速 / 长时间无新 chunk）或直连报错时返回带原因的 Err，
/// 由调用方负责切到镜像重试。
async fn download_direct_with_breaker(app: &AppHandle, update: &Update) -> Result<Vec<u8>, String> {
    let started = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    // on_chunk 检测到低速熔断时写入原因，watchdog 在下一个 tick 取走并返回。
    let tripped: Arc<Mutex<Option<&'static str>>> = Arc::new(Mutex::new(None));
    // 共享给 on_chunk 与 watchdog 的熔断状态。
    let breaker = Arc::new(Mutex::new(SpeedBreaker::new(Instant::now())));

    let app_chunk = app.clone();
    let app_done = app.clone();
    let started_for_cb = started.clone();
    let finished_for_cb = finished.clone();
    let breaker_for_cb = breaker.clone();
    let finished_for_cb2 = finished.clone();
    let tripped_for_cb = tripped.clone();

    let download_fut = update.download(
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

            // 下载收尾阶段：停止一切熔断判定，等待 download 正常返回。
            if finished_for_cb2.load(Ordering::Relaxed) {
                return;
            }
            let now = Instant::now();
            let verdict = {
                let mut b = breaker_for_cb.lock().expect("breaker lock poisoned");
                b.observe(now, chunk_length as u64, content_length)
            };
            if let BreakerVerdict::Trip(reason) = verdict {
                if let Ok(mut t) = tripped_for_cb.lock() {
                    if t.is_none() {
                        *t = Some(reason);
                    }
                }
            }
        },
        move || {
            // on_download_finish：缓冲已组装完成、进入验签/收尾阶段。
            finished_for_cb.store(true, Ordering::Relaxed);
            let _ = app_done.emit(
                "updater://progress",
                UpdateProgressEvent {
                    event: "Finished".to_string(),
                    content_length: None,
                    chunk_length: None,
                },
            );
        },
    );

    let watchdog = watchdog_loop(breaker.clone(), finished.clone(), tripped.clone());

    // biased：优先让 download 完成；只有 download 真正挂起时才走 watchdog 分支熔断。
    // watchdog 作为 select! 分支而非 spawn，天然无任务泄漏。
    tokio::select! {
        biased;
        res = download_fut => res.map_err(|e| format!("直连下载失败：{e}")),
        reason = watchdog => Err(format!("直连下载熔断：{reason}")),
    }
}

/// 熔断监控：周期性检查首包/空闲超时，并取走 on_chunk 写入的低速熔断原因。
/// - `finished` 为真（下载已进入收尾）时挂起永不完成，避免误赢 select。
/// - 返回的 `&'static str` 即熔断原因，由 select! 的 watchdog 分支接住。
async fn watchdog_loop(
    breaker: Arc<Mutex<SpeedBreaker>>,
    finished: Arc<AtomicBool>,
    tripped: Arc<Mutex<Option<&'static str>>>,
) -> &'static str {
    let mut ticker = tokio::time::interval(WATCHDOG_TICK);
    ticker.tick().await; // 跳过立即触发的首次
    loop {
        if finished.load(Ordering::Relaxed) {
            // 下载已收尾：永不完成，把决胜权交回 download 分支。
            return pending::<&'static str>().await;
        }
        ticker.tick().await;
        if finished.load(Ordering::Relaxed) {
            return pending::<&'static str>().await;
        }

        // 优先取走 on_chunk 写入的低速熔断原因。
        if let Ok(mut t) = tripped.lock() {
            if let Some(reason) = *t {
                *t = None;
                return reason;
            }
        }

        let now = Instant::now();
        let verdict = {
            let b = breaker.lock().expect("breaker lock poisoned");
            b.check_idle(now)
        };
        if let BreakerVerdict::Trip(reason) = verdict {
            return reason;
        }
    }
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

    // 直连优先：直连下载（含熔断）成功就直接安装一次返回；仅在下载失败/熔断时切镜像重下。
    // 镜像下载同样走 download_only，安装只在外层执行唯一一次，避免安装失败被误判为下载失败。
    if used_mirror {
        let original = update.download_url.as_str().to_string();
        apply_mirror_url(&mut update, &original)?;
        let bytes = download_only(&app, &update).await?;
        return update.install(&bytes).map_err(|e| format!("安装失败：{e}"));
    }

    let original_url = update.download_url.as_str().to_string();
    match download_direct_with_breaker(&app, &update).await {
        Ok(bytes) => update.install(&bytes).map_err(|e| format!("安装失败：{e}")),
        Err(direct_err) => {
            apply_mirror_url(&mut update, &original_url)?;
            // 切镜像后重新发起下载：前端会收到新的 Started 事件并重置进度。
            download_only(&app, &update)
                .await
                .and_then(|bytes| update.install(&bytes).map_err(|e| format!("安装失败：{e}")))
                .map_err(|mirror_err| {
                    format!("直连下载失败（{direct_err}），加速域名同样失败（{mirror_err}）")
                })
        }
    }
}

// ---------------------------------------------------------------------------
// 熔断判定（纯逻辑，便于单测）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BreakerVerdict {
    /// 继续下载。
    Continue,
    /// 触发熔断，附带原因。
    Trip(&'static str),
}

/// 直连下载的速度/首包熔断判定器。所有判定均为纯函数（基于传入的 `Instant`），
/// 便于单元测试。
struct SpeedBreaker {
    /// 下载开始时间（构造时刻）。
    start: Instant,
    /// 最近一次收到 chunk 的时间。
    last_chunk: Option<Instant>,
    /// 已累计下载字节数。
    downloaded: u64,
    /// 已知总大小（Content-Length），未知则 None。
    content_length: Option<u64>,
    /// 预热期结束时间：收到首包后才开始计时，在此之前不判定低速（仅判定首包超时）。
    warmup_deadline: Option<Instant>,
    /// 滑动窗口起点：低速判定窗口 [window_start, now]。
    window_start: Instant,
    /// 窗口起点处已下载字节数。
    window_start_bytes: u64,
    /// 是否已收到首包。
    got_first_byte: bool,
}

impl SpeedBreaker {
    fn new(now: Instant) -> Self {
        Self {
            start: now,
            last_chunk: None,
            downloaded: 0,
            content_length: None,
            warmup_deadline: None,
            window_start: now,
            window_start_bytes: 0,
            got_first_byte: false,
        }
    }

    /// 记录一次 chunk 到达，并做低速窗口判定（首包超时由 watchdog 的 `check_idle` 负责）。
    fn observe(&mut self, now: Instant, chunk_len: u64, content_length: Option<u64>) -> BreakerVerdict {
        if let Some(cl) = content_length {
            // 一旦拿到 Content-Length 就记录（插件每个 chunk 都带同样的值）。
            self.content_length = Some(cl);
        }

        // 收到首包时才设定预热截止与测速窗口起点，避免连接建立前的等待污染测速。
        if !self.got_first_byte {
            self.warmup_deadline = Some(now + DIRECT_WARMUP);
            self.window_start = now;
            self.window_start_bytes = self.downloaded;
        }
        self.last_chunk = Some(now);
        self.got_first_byte = true;
        self.downloaded += chunk_len;

        // 高进度保护：已知总大小且已下载占比 >= 80% 时不再熔断。
        if let Some(total) = self.content_length {
            if total > 0 && (self.downloaded as f64 / total as f64) >= NO_BREAK_PROGRESS_RATIO {
                return BreakerVerdict::Continue;
            }
        }

        // 预热期内不判定低速，并持续把窗口起点推到当前时刻，确保预热结束后测速窗口干净。
        let warmup_deadline = match self.warmup_deadline {
            Some(d) => d,
            None => return BreakerVerdict::Continue,
        };
        if now < warmup_deadline {
            self.window_start = now;
            self.window_start_bytes = self.downloaded;
            return BreakerVerdict::Continue;
        }

        // 滑动窗口：窗口时长 >= LOW_SPEED_WINDOW 时计算平均速度并重置窗口。
        let window_elapsed = now.duration_since(self.window_start);
        if window_elapsed >= LOW_SPEED_WINDOW {
            let bytes = self.downloaded.saturating_sub(self.window_start_bytes);
            let elapsed_secs = window_elapsed.as_secs_f64();
            // 用浮点秒计算速率，避免整秒截断导致速度被高估。
            let bps = if elapsed_secs > 0.0 {
                bytes as f64 / elapsed_secs
            } else {
                bytes as f64
            };
            if bps < MIN_DIRECT_SPEED_BPS as f64 {
                return BreakerVerdict::Trip("持续低速：滑动窗口平均速度低于阈值");
            }
            // 滑动窗口起点前移，继续观察下一窗口。
            self.window_start = now;
            self.window_start_bytes = self.downloaded;
        }
        BreakerVerdict::Continue
    }

    /// watchdog 周期调用：判定首包超时与下载中途长时间无新 chunk。
    fn check_idle(&self, now: Instant) -> BreakerVerdict {
        if !self.got_first_byte {
            // 尚未收到首包：检查首包超时（自构造时刻起计）。
            if now.duration_since(self.start) >= DIRECT_FIRST_BYTE_TIMEOUT {
                return BreakerVerdict::Trip("首包超时：未收到任何数据");
            }
            return BreakerVerdict::Continue;
        }
        // 已收到首包：检查下载中途是否长时间无新 chunk。
        if let Some(last) = self.last_chunk {
            if now.duration_since(last) >= DIRECT_IDLE_TIMEOUT {
                return BreakerVerdict::Trip("下载停滞：长时间未收到新数据");
            }
        }
        BreakerVerdict::Continue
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

    // ---- SpeedBreaker 同步单测 ----

    fn breaker_at(secs: f64) -> SpeedBreaker {
        SpeedBreaker::new(Instant::now() - Duration::from_secs_f64(secs))
    }

    /// 首包超时：构造后超过 DIRECT_FIRST_BYTE_TIMEOUT 仍无任何 chunk。
    #[test]
    fn first_byte_timeout_trips() {
        let b = breaker_at(6.0); // 已过 6s > 5s
        // 不调用 observe，模拟没有任何 chunk。
        let now = Instant::now();
        assert_eq!(
            b.check_idle(now),
            BreakerVerdict::Trip("首包超时：未收到任何数据")
        );
    }

    /// 首包未超时前不应触发熔断。
    #[test]
    fn first_byte_within_timeout_continues() {
        let b = breaker_at(2.0); // 仅过 2s
        let now = Instant::now();
        assert_eq!(b.check_idle(now), BreakerVerdict::Continue);
    }

    /// 收到首包后，首包超时不再适用；改为判定中途停滞。
    #[test]
    fn first_byte_received_disables_first_byte_timeout() {
        let mut b = breaker_at(6.0);
        let now = Instant::now();
        b.observe(now, 1024, None);
        // 已收到首包，即使距 start > 5s 也不应因“首包超时”熔断。
        assert_ne!(b.check_idle(now), BreakerVerdict::Trip("首包超时：未收到任何数据"));
    }

    /// 预热期内（< 3s）即使速度很低也不应触发低速熔断。
    #[test]
    fn warmup_period_does_not_trip_low_speed() {
        let t0 = Instant::now();
        let mut b = SpeedBreaker::new(t0);
        // 收到首包，预热期开始；t0+1s 仍在预热期内。
        let t1 = t0 + Duration::from_secs(1);
        b.observe(t1, 100, Some(10 * 1024 * 1024));
        assert_eq!(b.observe(t1, 100, Some(10 * 1024 * 1024)), BreakerVerdict::Continue);
    }

    /// 预热期后持续低速（窗口平均速度 < 512 KB/s）应触发熔断。
    #[test]
    fn sustained_low_speed_trips() {
        let t0 = Instant::now();
        let mut b = SpeedBreaker::new(t0);
        // t0+100ms 收首包，预热期从此时起算 3s。
        let first_byte = t0 + Duration::from_millis(100);
        b.observe(first_byte, 64 * 1024, Some(10 * 1024 * 1024));
        // 预热结束后进入低速：3 秒窗口内仅 100 KB（< 512 KB/s）。
        let after_warmup = first_byte + DIRECT_WARMUP + Duration::from_millis(50);
        b.observe(after_warmup, 50 * 1024, Some(10 * 1024 * 1024));
        // 窗口起点在预热末被推到 after_warmup；再过 >= 3s 触发判定。
        let window_end = after_warmup + LOW_SPEED_WINDOW + Duration::from_millis(10);
        let verdict = b.observe(window_end, 50 * 1024, Some(10 * 1024 * 1024));
        assert!(matches!(verdict, BreakerVerdict::Trip(_)));
    }

    /// 高速正常下载不应触发熔断。
    #[test]
    fn high_speed_passes() {
        let t0 = Instant::now();
        let mut b = SpeedBreaker::new(t0);
        let first_byte = t0 + Duration::from_millis(100);
        b.observe(first_byte, 2 * 1024 * 1024, Some(20 * 1024 * 1024));
        // 预热结束后持续高速：每秒 ~2MB，连续 3s 窗口平均速度远超 512KB/s。
        let after_warmup = first_byte + DIRECT_WARMUP + Duration::from_millis(10);
        b.observe(after_warmup, 2 * 1024 * 1024, Some(20 * 1024 * 1024));
        // 之后每隔 1s 收一个 2MB chunk；3s 窗口内 ~6MB > 512KB/s。
        let t1 = after_warmup + Duration::from_secs(1);
        let t2 = after_warmup + Duration::from_secs(2);
        let t3 = after_warmup + LOW_SPEED_WINDOW;
        assert_eq!(b.observe(t1, 2 * 1024 * 1024, Some(20 * 1024 * 1024)), BreakerVerdict::Continue);
        assert_eq!(b.observe(t2, 2 * 1024 * 1024, Some(20 * 1024 * 1024)), BreakerVerdict::Continue);
        let verdict = b.observe(t3, 2 * 1024 * 1024, Some(20 * 1024 * 1024));
        assert_eq!(verdict, BreakerVerdict::Continue);
    }

    /// 已下载占比 >= 80% 时即使速度低也不再熔断。
    #[test]
    fn high_progress_does_not_trip() {
        let t0 = Instant::now();
        let mut b = SpeedBreaker::new(t0);
        let total: u64 = 10 * 1024 * 1024;
        // 先把进度推到 85%。
        b.observe(t0 + Duration::from_millis(50), (total as f64 * 0.85) as u64, Some(total));
        // 预热期后，即便窗口低速也不熔断。
        let after_warmup = t0 + DIRECT_WARMUP + Duration::from_millis(10);
        let window_end = after_warmup + LOW_SPEED_WINDOW;
        let verdict = b.observe(window_end, 1024, Some(total));
        assert_eq!(verdict, BreakerVerdict::Continue);
    }

    /// 下载中途长时间无新 chunk（>= DIRECT_IDLE_TIMEOUT）应触发熔断。
    #[test]
    fn mid_download_stall_trips() {
        let t0 = Instant::now();
        let mut b = SpeedBreaker::new(t0);
        let chunk_time = t0 + Duration::from_millis(100);
        b.observe(chunk_time, 64 * 1024, Some(10 * 1024 * 1024));
        // 之后超过 DIRECT_IDLE_TIMEOUT 无新 chunk。
        let stalled = chunk_time + DIRECT_IDLE_TIMEOUT + Duration::from_millis(50);
        assert_eq!(
            b.check_idle(stalled),
            BreakerVerdict::Trip("下载停滞：长时间未收到新数据")
        );
    }

    /// 收到新 chunk 后空闲计时应重置。
    #[test]
    fn new_chunk_resets_idle_timer() {
        let t0 = Instant::now();
        let mut b = SpeedBreaker::new(t0);
        let first = t0 + Duration::from_millis(100);
        b.observe(first, 64 * 1024, Some(10 * 1024 * 1024));
        // 在超时前再收到一个 chunk。
        let second = first + Duration::from_secs(5);
        b.observe(second, 64 * 1024, Some(10 * 1024 * 1024));
        // 距 second 仅 1s，未超 IDLE。
        let check = second + Duration::from_secs(1);
        assert_eq!(b.check_idle(check), BreakerVerdict::Continue);
    }

    /// content_length 未知时不应因高进度保护而错误跳过判定，但仍可低速熔断。
    #[test]
    fn unknown_content_length_allows_low_speed_trip() {
        let t0 = Instant::now();
        let mut b = SpeedBreaker::new(t0);
        b.observe(t0 + Duration::from_millis(100), 64 * 1024, None);
        let first_byte = t0 + Duration::from_millis(100);
        let after_warmup = first_byte + DIRECT_WARMUP + Duration::from_millis(10);
        let window_end = after_warmup + LOW_SPEED_WINDOW;
        // 3s 窗口内仅 64KB，无 Content-Length，应触发低速熔断。
        let verdict = b.observe(window_end, 0, None);
        assert!(matches!(verdict, BreakerVerdict::Trip(_)));
    }

    /// 连接建立前有较长延迟（2s 才收到首包）不应污染测速窗口，预热从首包起算。
    #[test]
    fn slow_connect_does_not_pollute_window() {
        let t0 = Instant::now();
        let mut b = SpeedBreaker::new(t0);
        // 连接耗时 2s 才收到首包。
        let first_byte = t0 + Duration::from_secs(2);
        b.observe(first_byte, 64 * 1024, Some(10 * 1024 * 1024));
        // 预热从首包起算 3s，即 t0+5s 才结束；此处仍在预热期内。
        let in_warmup = first_byte + Duration::from_secs(1);
        assert_eq!(b.observe(in_warmup, 1, Some(10 * 1024 * 1024)), BreakerVerdict::Continue);
        // 预热结束后高速下载：每秒 ~2MB，连续 3s 窗口平均速度远超 512KB/s，
        // 不应因首包前的 2s 连接等待而误熔断。
        let after_warmup = first_byte + DIRECT_WARMUP + Duration::from_millis(10);
        b.observe(after_warmup, 2 * 1024 * 1024, Some(20 * 1024 * 1024));
        b.observe(after_warmup + Duration::from_secs(1), 2 * 1024 * 1024, Some(20 * 1024 * 1024));
        b.observe(after_warmup + Duration::from_secs(2), 2 * 1024 * 1024, Some(20 * 1024 * 1024));
        let verdict = b.observe(after_warmup + LOW_SPEED_WINDOW, 2 * 1024 * 1024, Some(20 * 1024 * 1024));
        assert_eq!(verdict, BreakerVerdict::Continue);
    }

    /// 浮点秒计算：3.9s 窗口下载 1.5MB 不应被整秒截断误判为高速（1.5MB/3s=500KB/s < 512KB/s，
    /// 但 1.5MB/3.9s≈384KB/s，均低于阈值，应熔断）。
    #[test]
    fn fractional_seconds_not_truncated() {
        let t0 = Instant::now();
        let mut b = SpeedBreaker::new(t0);
        let first_byte = t0 + Duration::from_millis(50);
        b.observe(first_byte, 0, Some(10 * 1024 * 1024));
        let after_warmup = first_byte + DIRECT_WARMUP + Duration::from_millis(10);
        // 窗口时长 3.9s，下载 1.5MB。
        let window_end = after_warmup + Duration::from_millis(3900);
        let verdict = b.observe(window_end, 1536 * 1024, Some(10 * 1024 * 1024));
        assert!(matches!(verdict, BreakerVerdict::Trip(_)));
    }

    // ---- watchdog 异步单测：真实验证 select! 中首包超时能实际触发熔断 ----

    /// 模拟一个永不产生 chunk 的“挂起下载”，验证 watchdog 在首包超时后实际赢 select!
    /// 并返回熔断错误。
    #[tokio::test(start_paused = true)]
    async fn watchdog_trips_on_first_byte_timeout_in_select() {
        let breaker = Arc::new(Mutex::new(SpeedBreaker::new(Instant::now())));
        let finished = Arc::new(AtomicBool::new(false));
        let tripped: Arc<Mutex<Option<&'static str>>> = Arc::new(Mutex::new(None));

        // 模拟直连下载：永不返回（模拟首包迟迟不到）。
        let download_fut = std::future::pending::<Result<Vec<u8>, String>>();
        let watchdog = watchdog_loop(breaker, finished, tripped);

        // biased select 与生产代码结构一致；watchdog 必须在 DIRECT_FIRST_BYTE_TIMEOUT 后赢。
        let start = Instant::now();
        let result: Result<Vec<u8>, String> = tokio::select! {
            biased;
            res = download_fut => res,
            reason = watchdog => Err(format!("直连下载熔断：{reason}")),
        };

        // 首包超时为 5s；paused 时间应在 5s~5.25s（首个 tick 之后）之间。
        let elapsed = start.elapsed();
        assert!(
            elapsed >= DIRECT_FIRST_BYTE_TIMEOUT,
            "watchdog 应在首包超时后触发，实际 elapsed={elapsed:?}"
        );
        assert!(elapsed < DIRECT_FIRST_BYTE_TIMEOUT + Duration::from_millis(500));
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.contains("首包超时"), "错误信息应包含首包超时，实际：{err}");
    }

    /// 模拟下载很快完成：watchdog 不应误赢 select，download 分支应先返回。
    #[tokio::test(start_paused = true)]
    async fn watchdog_does_not_win_when_download_completes() {
        let breaker = Arc::new(Mutex::new(SpeedBreaker::new(Instant::now())));
        let finished = Arc::new(AtomicBool::new(false));
        let tripped: Arc<Mutex<Option<&'static str>>> = Arc::new(Mutex::new(None));

        // 模拟直连下载：立即成功返回字节。
        let download_fut = async move { Ok(vec![1u8, 2, 3]) };
        let watchdog = watchdog_loop(breaker, finished, tripped);

        let result: Result<Vec<u8>, String> = tokio::select! {
            biased;
            res = download_fut => res,
            reason = watchdog => Err(format!("直连下载熔断：{reason}")),
        };

        assert_eq!(result.unwrap(), vec![1u8, 2, 3]);
    }
}
