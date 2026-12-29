import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { open } from '@tauri-apps/plugin-dialog'
import type { Workspace } from '@/stores/workspaceStore'
import {
  DEFAULT_LOCAL_SYNC_ROOT,
  emptyWebdavConfig,
  WEBDAV_PASSWORD_ACCOUNT,
  type PendingRemoteSpace,
  type WebdavConfig,
  type WebdavForceMode,
  type WebdavSyncMode,
  type WebdavSyncReport,
  type WebdavWorkspaceConfig,
} from '@/types/webdav'
import { getSecret, setSecret } from '@/composables/useSecrets'
import { setNativeDialogOpen } from '@/stores/dialogStore'
import { suppressMainAutoHide } from '@/composables/useEdgePanel'

function blankOption(): WebdavWorkspaceConfig {
  return { enabled: false, remoteDir: '', lastSyncAt: 0, lastError: '', spaceId: '', rotation: 0 }
}

/** 远端目录里的名字：去掉路径分隔符和首尾空白，避免把空间名写成一串目录 */
function safeName(name: string): string {
  return name.replace(/[/\\]/g, '-').replace(/^[.\s]+|[.\s]+$/g, '') || 'workspace'
}

export const useWebdavStore = defineStore('webdav', () => {
  const config = ref<WebdavConfig>(emptyWebdavConfig())
  const password = ref('')
  const loaded = ref(false)
  const syncingId = ref('')
  const reports = ref<Record<string, WebdavSyncReport>>({})
  const testing = ref(false)
  const testResult = ref('')
  const testOk = ref(true)
  const refreshingSpaces = ref(false)
  const pendingSpaces = ref<PendingRemoteSpace[]>([])

  const hasServer = computed(() => config.value.url.trim().length > 0)
  const hasLocalSyncRoot = computed(() => config.value.localSyncRoot.trim().length > 0)
  /** 总开关已开且已填服务器地址 */
  const isSyncEnabled = computed(() => config.value.enabled && hasServer.value)
  /** 当前是否为自动同步模式 */
  const isAutoSync = computed(() => config.value.syncMode === 'auto')

  function optionOf(workspaceId: string): WebdavWorkspaceConfig {
    return config.value.workspaces[workspaceId] ?? blankOption()
  }

  /** 远端默认目录：MaikNote/<空间名> */
  function defaultRemoteDir(ws?: Workspace | null): string {
    if (!ws || ws.id === 'icloud' || ws.kind === 'icloud') return 'MaikNote/默认空间'
    return `MaikNote/${safeName(ws.name)}`
  }

  async function initialize(force = false): Promise<void> {
    if (loaded.value && !force) return
    try {
      const raw = await invoke<WebdavConfig | null>('read_webdav_config')
      config.value = {
        ...emptyWebdavConfig(),
        ...(raw ?? {}),
        syncMode: raw?.syncMode === 'auto' ? 'auto' : 'manual',
        localSyncRoot: raw?.localSyncRoot?.trim() ?? DEFAULT_LOCAL_SYNC_ROOT,
        workspaces: { ...(raw?.workspaces ?? {}) },
      }
      password.value = await getSecret(WEBDAV_PASSWORD_ACCOUNT)
    } catch (e) {
      console.error('[webdav] 读取同步配置失败:', e)
    }
    loaded.value = true
  }

  async function persist(throwOnError = false): Promise<void> {
    try {
      await invoke('write_webdav_config', { content: JSON.stringify(config.value) })
    } catch (e) {
      console.error('[webdav] 保存同步配置失败:', e)
      if (throwOnError) throw e
    }
  }

  /** 云平台总开关：开启后允许同步，关闭即停止一切同步 */
  async function setMasterEnabled(enabled: boolean): Promise<void> {
    config.value = { ...config.value, enabled }
    await persist()
  }

  /** 切换同步方式：manual 手动同步 / auto 自动同步 */
  async function setSyncMode(syncMode: WebdavSyncMode): Promise<void> {
    if (config.value.syncMode === syncMode) return
    config.value = { ...config.value, syncMode }
    await persist()
  }

  async function setServer(
    patch: Partial<Pick<WebdavConfig, 'url' | 'username' | 'insecureTls' | 'localSyncRoot'>>
  ): Promise<void> {
    config.value = { ...config.value, ...patch }
    await persist()
  }

  function setPendingSpaces(list: PendingRemoteSpace[]): void {
    pendingSpaces.value = list
  }

  /** 弹出系统文件夹选择器，让用户选定云端自定义空间的本地存放根目录并校验可写 */
  async function pickLocalSyncRoot(title?: string): Promise<string | null> {
    setNativeDialogOpen(true)
    suppressMainAutoHide(2500)
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: title || '选择云端工作空间的本地存放目录',
      })
      if (typeof picked !== 'string' || !picked.trim()) return null
      const canonical = await invoke<string>('validate_workspace_dir', { path: picked })
      await setServer({ localSyncRoot: canonical })
      return canonical
    } finally {
      setNativeDialogOpen(false)
      suppressMainAutoHide(1500)
      const appWindow = getCurrentWindow()
      await appWindow.show().catch(() => {})
      await appWindow.setFocus().catch(() => {})
    }
  }

  async function savePassword(value: string): Promise<void> {
    password.value = value
    await setSecret(WEBDAV_PASSWORD_ACCOUNT, value)
    await invoke('sync_engine_reload').catch(() => {})
  }

  /** 一次性保存服务器地址、用户名、密码与自签证书设置，并通知后台同步引擎重新加载 */
  async function saveServerConfig(payload: {
    url: string
    username: string
    password: string
    insecureTls: boolean
  }): Promise<void> {
    const nextUrl = payload.url.trim()
    const nextUsername = payload.username.trim()
    const nextPassword = payload.password
    const nextInsecureTls = payload.insecureTls

    if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
      await invoke('secret_set', { account: WEBDAV_PASSWORD_ACCOUNT, value: nextPassword })
    }
    password.value = nextPassword

    config.value = {
      ...config.value,
      url: nextUrl,
      username: nextUsername,
      insecureTls: nextInsecureTls,
    }
    await persist(true)
    await invoke('sync_engine_reload').catch(() => {})
  }

  function setOption(workspaceId: string, patch: Partial<WebdavWorkspaceConfig>): void {
    config.value = {
      ...config.value,
      workspaces: {
        ...config.value.workspaces,
        [workspaceId]: { ...optionOf(workspaceId), ...patch },
      },
    }
  }

  async function setRemoteDir(workspaceId: string, remoteDir: string): Promise<void> {
    setOption(workspaceId, { remoteDir })
    await persist()
  }

  async function testConnection(override?: {
    url?: string
    username?: string
    password?: string
    insecureTls?: boolean
  }): Promise<string> {
    testing.value = true
    testResult.value = ''
    testOk.value = true
    try {
      const message = await invoke<string>('webdav_test', {
        url: (override?.url ?? config.value.url).trim(),
        username: (override?.username ?? config.value.username).trim(),
        password: override?.password ?? password.value,
        insecureTls: override?.insecureTls ?? config.value.insecureTls,
      })
      testResult.value = message
      testOk.value = true
      return message
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e)
      testResult.value = message
      testOk.value = false
      throw e
    } finally {
      testing.value = false
    }
  }

  /** 仅刷新云端空间列表（同步全局空间注册表 + 兜底发现未登记的远端空间目录），不同步笔记内容 */
  async function refreshRemoteSpaces(): Promise<boolean> {
    await initialize()
    refreshingSpaces.value = true
    try {
      return await invoke<boolean>('sync_engine_refresh_spaces')
    } finally {
      refreshingSpaces.value = false
    }
  }

  async function syncWorkspace(
    ws: Workspace,
    _options: { skipDownload?: string[] } = {}
  ): Promise<WebdavSyncReport> {
    await initialize()
    syncingId.value = ws.id
    try {
      const report = await invoke<WebdavSyncReport>('sync_engine_sync_now', { workspaceId: ws.id })
      reports.value = { ...reports.value, [ws.id]: report }
      setOption(ws.id, {
        lastSyncAt: report.finishedAt,
        lastError: report.cancelled ? '' : report.errors[0] ?? '',
      })
      return report
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e)
      setOption(ws.id, { lastError: message })
      throw e
    } finally {
      if (syncingId.value === ws.id) syncingId.value = ''
    }
  }

  /** 先同步全局空间注册表（发现/更新其他设备的空间），再逐个同步全部空间 */
  async function syncAllWorkspaces(): Promise<WebdavSyncReport[]> {
    await initialize()
    const list = await invoke<WebdavSyncReport[]>('sync_engine_sync_all')
    const nextReports = { ...reports.value }
    for (const report of list) {
      nextReports[report.workspaceId] = report
      setOption(report.workspaceId, {
        lastSyncAt: report.finishedAt,
        lastError: report.cancelled ? '' : report.errors[0] ?? '',
      })
    }
    reports.value = nextReports
    return list
  }

  /**
   * 强制动作：本地盖云端 / 云端盖本地 / 清空云端。
   * 跟普通同步不同，这三件事不做对账，照做。
   */
  async function forceSync(ws: Workspace, mode: WebdavForceMode): Promise<WebdavSyncReport> {
    await initialize()
    syncingId.value = ws.id
    try {
      const report = await invoke<WebdavSyncReport>('sync_engine_force', { workspaceId: ws.id, mode })
      reports.value = { ...reports.value, [ws.id]: report }
      setOption(ws.id, {
        lastSyncAt: report.finishedAt,
        lastError: report.errors[0] ?? '',
      })
      return report
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e)
      setOption(ws.id, { lastError: message })
      throw e
    } finally {
      if (syncingId.value === ws.id) syncingId.value = ''
    }
  }

  return {
    config,
    password,
    loaded,
    syncingId,
    reports,
    testing,
    testResult,
    testOk,
    refreshingSpaces,
    pendingSpaces,
    hasServer,
    hasLocalSyncRoot,
    isSyncEnabled,
    isAutoSync,
    optionOf,
    defaultRemoteDir,
    initialize,
    persist,
    setMasterEnabled,
    setSyncMode,
    setServer,
    saveServerConfig,
    setPendingSpaces,
    pickLocalSyncRoot,
    savePassword,
    setOption,
    setRemoteDir,
    testConnection,
    refreshRemoteSpaces,
    syncWorkspace,
    syncAllWorkspaces,
    forceSync,
  }
})
