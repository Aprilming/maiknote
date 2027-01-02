import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getVersion } from '@tauri-apps/api/app'
import { relaunch } from '@tauri-apps/plugin-process'
import i18n from '../i18n'
import packageJson from '../../package.json'
import { useSettingStore, type UpdateCheckFrequency } from '@/stores/settingStore'

const LAST_UPDATE_CHECK_KEY = 'maiknote-last-update-check'
const DAY_MS = 24 * 60 * 60 * 1000

interface UpdateInfo {
  version: string
  body?: string | null
  usedMirror: boolean
}

interface UpdateProgressEvent {
  event: 'Started' | 'Progress' | 'Finished'
  contentLength?: number | null
  chunkLength?: number | null
}

const currentVersion = ref(packageJson.version)
let versionLoaded = false

async function loadCurrentVersion(): Promise<void> {
  if (versionLoaded) return
  versionLoaded = true

  try {
    currentVersion.value = await getVersion()
  } catch (error) {
    console.warn('Failed to load app version from Tauri runtime:', error)
  }
}

// 最新版本信息
const latestVersion = ref<string | null>(null)
const updateAvailable = ref(false)
const checkError = ref<string | null>(null)

// 下载安装状态
type DownloadState = 'idle' | 'checking' | 'downloading' | 'installing' | 'done' | 'error'
const downloadState = ref<DownloadState>('idle')
const downloadProgress = ref(0)

function readLastCheckTime(): number {
  try {
    const raw = localStorage.getItem(LAST_UPDATE_CHECK_KEY)
    const ts = Number(raw)
    return Number.isFinite(ts) && ts > 0 ? ts : 0
  } catch {
    return 0
  }
}

function saveLastCheckTime(ts = Date.now()): void {
  try {
    localStorage.setItem(LAST_UPDATE_CHECK_KEY, String(ts))
  } catch {
    /* ignore storage error */
  }
}

// 检查更新（按用户选择的更新方式：直连 / github.91kfc.vip / gh-proxy.com）
async function checkForUpdates(): Promise<boolean> {
  if (downloadState.value === 'checking' || downloadState.value === 'downloading' || downloadState.value === 'installing') {
    return false
  }
  const activeSource = useSettingStore().settings.updateSource
  downloadState.value = 'checking'
  checkError.value = null
  updateAvailable.value = false

  try {
    const update = await invoke<UpdateInfo | null>('updater_check', { source: activeSource })
    saveLastCheckTime()
    if (update) {
      latestVersion.value = update.version
      updateAvailable.value = true
      downloadState.value = 'idle'
      return true
    }
    downloadState.value = 'idle'
    return false
  } catch (error) {
    console.error('Update check failed:', error)
    checkError.value = i18n.global.t('version.networkError')
    downloadState.value = 'error'
    return false
  }
}

/** 按用户设定的检查频率决定是否自动检查更新 */
async function checkForUpdatesIfDue(frequency: UpdateCheckFrequency): Promise<boolean> {
  if (frequency === 'never') return false
  const intervalMs = frequency === 'weekly' ? 7 * DAY_MS : DAY_MS
  const lastChecked = readLastCheckTime()
  if (lastChecked > 0 && Date.now() - lastChecked < intervalMs) {
    return false
  }
  return await checkForUpdates()
}

// 下载并安装更新（按用户选择的更新方式下载并通过插件内置 minisign 校验后安装）
async function downloadAndInstall(): Promise<void> {
  const activeSource = useSettingStore().settings.updateSource
  let contentLength = 0
  let downloaded = 0

  downloadState.value = 'downloading'
  downloadProgress.value = 0
  checkError.value = null

  let unlisten: UnlistenFn | null = null
  try {
    unlisten = await listen<UpdateProgressEvent>('updater://progress', ({ payload }) => {
      switch (payload.event) {
        case 'Started':
          contentLength = payload.contentLength ?? 0
          downloaded = 0
          downloadProgress.value = 0
          break
        case 'Progress':
          downloaded += payload.chunkLength ?? 0
          if (contentLength > 0) {
            downloadProgress.value = Math.min(100, Math.round((downloaded / contentLength) * 100))
          }
          break
        case 'Finished':
          downloadState.value = 'installing'
          break
      }
    })

    await invoke('updater_download_and_install', { source: activeSource })
    downloadState.value = 'done'
    await relaunch()
  } catch (error) {
    console.error('Update download/install failed:', error)
    checkError.value = i18n.global.t('version.downloadError')
    downloadState.value = 'error'
  } finally {
    if (unlisten) unlisten()
  }
}

export function useVersionCheck() {
  void loadCurrentVersion()

  return {
    currentVersion,
    latestVersion,
    updateAvailable,
    checkError,
    downloadState,
    downloadProgress,
    checkForUpdates,
    checkForUpdatesIfDue,
    downloadAndInstall,
  }
}
