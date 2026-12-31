import { computed, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { Workspace } from '@/stores/workspaceStore'
import type { PendingRemoteSpace, WebdavForceMode, WebdavProgress, WebdavSyncReport } from '@/types/webdav'
import { useWebdavStore } from '@/stores/webdavStore'
import { useWorkspaceStore } from '@/stores/workspaceStore'
import { useDirectoryStore } from '@/stores/directoryStore'
import { useNoteStore, onNoteSaved } from '@/stores/noteStore'
import { useAssistantsStore } from '@/stores/assistantsStore'
import { useSettingStore } from '@/stores/settingStore'
import { directoryRelPath, fileNameForTitle } from '@/utils/notePath'

interface EngineStatus {
  workspaceId: string
  running: boolean
  lastSyncAt: number
  lastError: string
  report?: WebdavSyncReport | null
}

/** 模块级单例状态：设置页、启动流程共用同一份，后端引擎常驻负责真正同步 */
const running = ref(false)
const syncingSpaceId = ref('')
const summaries = ref<Record<string, string>>({})
const progress = ref<Record<string, WebdavProgress>>({})
const stopping = ref(false)
let suppressAuto = false
let progressOff: UnlistenFn | null = null
let statusOff: UnlistenFn | null = null
let workspacesOff: UnlistenFn | null = null
let pendingOff: UnlistenFn | null = null
let progressStarting = false
let started = false
let unsubscribe: (() => void) | null = null
const watchStops: (() => void)[] = []
let activeKey = '__init__'
let activeWorkspaceId = ''
let lastKickAt = 0
const reconciledAt = new Map<string, number>()
const runningIds = new Set<string>()

/** 当前笔记的磁盘相对路径：同步时它只上传不下载，免得远端版本盖掉正在编辑的内容 */
function currentNoteRelPath(): string[] {
  const noteStore = useNoteStore()
  const directoryStore = useDirectoryStore()
  const note = noteStore.currentNote
  if (!note) return []
  const name = note.fileName || fileNameForTitle(note.title)
  const dir = note.directoryId
    ? directoryRelPath(directoryStore.directories, note.directoryId)
    : ''
  return [dir ? dir + '/' + name : name]
}

function summarize(report: WebdavSyncReport): string {
  if (report.cancelled) return '已停止'
  const parts: string[] = []
  if (report.uploaded) parts.push('↑' + report.uploaded)
  if (report.downloaded) parts.push('↓' + report.downloaded)
  if (report.deleted) parts.push('−' + report.deleted)
  if (report.conflicts) parts.push('合并 ' + report.conflicts)
  return parts.length ? parts.join('  ') : '—'
}

/** 下下来之后把索引拉齐，否则新笔记只躺在磁盘上，列表里看不见。 */
async function reconcile(ws: Workspace, report: WebdavSyncReport | null): Promise<void> {
  if (!report || !ws) return
  const stamp = report.finishedAt || 0
  if (stamp) {
    const prev = reconciledAt.get(ws.id) ?? 0
    if (stamp <= prev) return
    reconciledAt.set(ws.id, stamp)
  }
  suppressAuto = true
  try {
    await reconcileInner(ws, report)
  } finally {
    setTimeout(() => {
      suppressAuto = false
    }, 1500)
  }
}

async function reconcileInner(ws: Workspace, report: WebdavSyncReport): Promise<void> {
  const wsStore = useWorkspaceStore()
  if (ws.kind === 'icloud' && report.metaChanged) {
    // AI 助手配置存在默认空间的 assistants.json 里，拉取更新后顺手刷新内存状态
    void useAssistantsStore().loadAssistants(true).then(() => {
      const assistants = useAssistantsStore()
      if (!assistants.aiConfigExists) return
      const settingStore = useSettingStore()
      settingStore.settings.aiUrl = assistants.aiUrl
      settingStore.settings.aiKey = assistants.aiKey
      settingStore.settings.aiModel = assistants.aiModel
      settingStore.settings.baiduSearchKey = assistants.baiduSearchKey
      settingStore.saveSettings()
    })
  }
  if (wsStore.currentId !== ws.id) return
  const noteStore = useNoteStore()
  const directoryStore = useDirectoryStore()

  if (report.metaChanged) {
    const keepId = noteStore.currentNoteId
    await noteStore.flushPendingSave()
    await directoryStore.loadDirectories()
    await noteStore.reload()
    if (keepId) noteStore.selectNote(keepId)
  }
  if (report.downloadedFiles.length) {
    const added = await noteStore.adoptSyncedFiles(report.downloadedFiles)
    if (added > 0) console.info('[webdav] 收编了 ' + added + ' 条新增笔记')
    const currentRel = currentNoteRelPath()[0]
    if (currentRel && report.downloadedFiles.includes(currentRel)) {
      const currentId = noteStore.currentNoteId
      await noteStore.reload()
      if (currentId) noteStore.selectNote(currentId)
    }
  }
}

function kick(workspaceId: string | null = null): void {
  const store = useWebdavStore()
  if (!store.isSyncEnabled || !store.isAutoSync) return
  const now = Date.now()
  if (now - lastKickAt < 120 && workspaceId) return
  lastKickAt = now
  void invoke('sync_engine_kick', { workspaceId }).catch(() => {})
}

function kickCurrent(): void {
  const store = useWebdavStore()
  if (!store.isSyncEnabled || !store.isAutoSync) return
  const ws = useWorkspaceStore().current
  kick(ws ? ws.id : null)
}

function pushActiveNote(): void {
  const wsStore = useWorkspaceStore()
  const ws = wsStore.current
  if (!ws) return
  if (activeWorkspaceId && activeWorkspaceId !== ws.id) {
    void invoke('sync_engine_set_active', { workspaceId: activeWorkspaceId, path: null }).catch(() => {})
  }
  activeWorkspaceId = ws.id
  const path = currentNoteRelPath()[0] ?? null
  const key = ws.id + '|' + (path ?? '')
  if (key === activeKey) return
  activeKey = key
  void invoke('sync_engine_set_active', { workspaceId: ws.id, path }).catch(() => {})
}

async function syncSpace(
  ws: Workspace,
  options: { skipDownload?: string[]; silent?: boolean } = {}
): Promise<WebdavSyncReport | null> {
  const store = useWebdavStore()
  await store.initialize()
  if (!store.isSyncEnabled) return null

  pushActiveNote()
  running.value = true
  syncingSpaceId.value = ws.id
  try {
    const report = await store.syncWorkspace(ws, { skipDownload: options.skipDownload })
    summaries.value = { ...summaries.value, [ws.id]: summarize(report) }
    await reconcile(ws, report)
    if (!options.silent) console.info('[webdav] ' + ws.name + ' 同步完成', report)
    return report
  } catch (e) {
    const message = e instanceof Error ? e.message : String(e)
    summaries.value = { ...summaries.value, [ws.id]: message }
    console.error('[webdav] ' + ws.name + ' 同步失败:', e)
    return null
  } finally {
    stopping.value = false
    clearProgress(ws.id)
    syncingSpaceId.value = ''
    running.value = false
  }
}

/** 强制动作：本地盖云端 / 云端盖本地 / 清空云端 */
async function forceSpace(ws: Workspace, mode: WebdavForceMode): Promise<WebdavSyncReport | null> {
  const store = useWebdavStore()
  await store.initialize()
  if (!store.isSyncEnabled) return null
  running.value = true
  syncingSpaceId.value = ws.id
  try {
    if (mode !== 'push') await useNoteStore().flushPendingSave()
    const report = await store.forceSync(ws, mode)
    summaries.value = { ...summaries.value, [ws.id]: summarize(report) }
    await reconcile(ws, report)
    return report
  } catch (e) {
    const message = e instanceof Error ? e.message : String(e)
    summaries.value = { ...summaries.value, [ws.id]: message }
    console.error('[webdav] ' + ws.name + ' 强制' + mode + '失败:', e)
    return null
  } finally {
    stopping.value = false
    clearProgress(ws.id)
    syncingSpaceId.value = ''
    running.value = false
  }
}

/** 常驻引擎在后台持续同步；这里保留停止入口的界面状态收口 */
async function stopSync(): Promise<void> {
  stopping.value = false
}

/** 仅刷新云端工作空间列表（轻量同步注册表 + 兜底发现未登记目录），不拉取笔记内容 */
async function refreshRemoteSpaces(): Promise<boolean> {
  const store = useWebdavStore()
  const wsStore = useWorkspaceStore()
  await store.initialize()
  if (!store.isSyncEnabled) return false
  const changed = await store.refreshRemoteSpaces()
  await wsStore.initialize(true)
  await store.initialize(true)
  return changed
}

/** 同步全部空间（先同步云端空间注册表，再同步所有空间的内容） */
async function syncAll(): Promise<number> {
  const store = useWebdavStore()
  const wsStore = useWorkspaceStore()
  await store.initialize()
  if (!store.isSyncEnabled) return 0
  pushActiveNote()
  running.value = true
  try {
    const list = await store.syncAllWorkspaces()
    await wsStore.initialize(true)
    await store.initialize(true)
    for (const report of list) {
      summaries.value = { ...summaries.value, [report.workspaceId]: summarize(report) }
      const ws = wsStore.workspaces.find(w => w.id === report.workspaceId)
      if (ws) await reconcile(ws, report)
    }
    return list.length
  } catch (e) {
    console.error('[webdav] 全部同步失败:', e)
    return 0
  } finally {
    stopping.value = false
    running.value = false
    syncingSpaceId.value = ''
  }
}

function scheduleAutoSync(): void {
  const store = useWebdavStore()
  if (!store.isSyncEnabled || !store.isAutoSync) return
  const ws = useWorkspaceStore().current
  kick(ws ? ws.id : null)
}

async function initProgressListener(): Promise<void> {
  if (progressOff || progressStarting) return
  progressStarting = true
  try {
    progressOff = await listen<WebdavProgress>('webdav://progress', event => {
      const p = event.payload
      if (!p?.workspaceId) return
      progress.value = { ...progress.value, [p.workspaceId]: p }
    })
  } catch (e) {
    console.error('[webdav] 订阅同步进度失败:', e)
  } finally {
    progressStarting = false
  }
}

async function initStatusListener(): Promise<void> {
  if (statusOff) return
  try {
    statusOff = await listen<EngineStatus>('webdav://status', event => {
      const p = event.payload
      if (!p?.workspaceId) return
      const wsStore = useWorkspaceStore()
      const store = useWebdavStore()
      const ws = wsStore.workspaces.find(w => w.id === p.workspaceId)
      store.setOption(p.workspaceId, {
        ...(p.lastSyncAt ? { lastSyncAt: p.lastSyncAt } : {}),
        lastError: p.lastError ?? '',
      })
      if (p.running) {
        runningIds.add(p.workspaceId)
        running.value = true
        syncingSpaceId.value = p.workspaceId
      } else {
        runningIds.delete(p.workspaceId)
        clearProgress(p.workspaceId)
        running.value = runningIds.size > 0
        if (syncingSpaceId.value === p.workspaceId) {
          syncingSpaceId.value = runningIds.size ? Array.from(runningIds)[runningIds.size - 1] : ''
        }
      }
      if (p.report) {
        summaries.value = { ...summaries.value, [p.workspaceId]: summarize(p.report) }
        if (ws) void reconcile(ws, p.report)
      }
    })
  } catch (e) {
    console.error('[webdav] 订阅同步状态失败:', e)
  }
}

/** 远端空间列表有新增 / 重命名 / 移除时，刷新前端工作空间列表 */
async function initWorkspacesListener(): Promise<void> {
  if (workspacesOff) return
  try {
    workspacesOff = await listen('webdav://workspaces-changed', async () => {
      const wsStore = useWorkspaceStore()
      const store = useWebdavStore()
      const prevId = wsStore.currentId
      await wsStore.initialize(true)
      await store.initialize(true)
      // 如果当前所在的空间在别的设备上被移除了，initialize(true) 已切回默认空间，这里刷新数据
      if (wsStore.currentId !== prevId) {
        const directoryStore = useDirectoryStore()
        const noteStore = useNoteStore()
        await directoryStore.reload()
        await noteStore.reload()
      }
    })
  } catch (e) {
    console.error('[webdav] 订阅空间列表变更失败:', e)
  }
}

/** 远端发现尚未指定本地目录的自定义空间时，通知设置页提示用户选目录 */
async function initPendingSpacesListener(): Promise<void> {
  if (pendingOff) return
  try {
    pendingOff = await listen<PendingRemoteSpace[]>('webdav://pending-spaces', event => {
      useWebdavStore().setPendingSpaces(Array.isArray(event.payload) ? event.payload : [])
    })
    const initial = await invoke<PendingRemoteSpace[]>('sync_engine_pending_spaces').catch(() => [])
    if (Array.isArray(initial)) useWebdavStore().setPendingSpaces(initial)
  } catch (e) {
    console.error('[webdav] 订阅待落地空间失败:', e)
  }
}

function clearProgress(workspaceId: string): void {
  if (!progress.value[workspaceId]) return
  const next = { ...progress.value }
  delete next[workspaceId]
  progress.value = next
}

async function restoreEngineStatus(): Promise<void> {
  try {
    const list = await invoke<EngineStatus[]>('sync_engine_status')
    for (const p of list) {
      if (p.running) runningIds.add(p.workspaceId)
      running.value = running.value || p.running
      if (p.running) syncingSpaceId.value = p.workspaceId
      if (p.lastSyncAt) useWebdavStore().setOption(p.workspaceId, { lastSyncAt: p.lastSyncAt, lastError: p.lastError ?? '' })
    }
  } catch (e) {
    console.error('[webdav] 读取同步状态失败:', e)
  }
}

/** 挂上后端常驻同步的事件桥：本地改动立即通知引擎，页面切回/联网时补一次同步。 */
async function startAutoSync(): Promise<void> {
  if (started) return
  started = true
  const store = useWebdavStore()
  await store.initialize()
  await initProgressListener()
  await initStatusListener()
  await initWorkspacesListener()
  await initPendingSpacesListener()

  if (!unsubscribe) {
    unsubscribe = onNoteSaved(() => {
      if (suppressAuto) return
      kickCurrent()
    })
  }

  if (!watchStops.length) {
    const wsStore = useWorkspaceStore()
    const noteStore = useNoteStore()
    const directoryStore = useDirectoryStore()
    const stopWatch = watch(
      () => [wsStore.currentId, noteStore.currentNoteId, noteStore.currentNote?.title, noteStore.currentNote?.fileName, noteStore.currentNote?.directoryId, directoryStore.directories.length],
      () => pushActiveNote()
    )
    watchStops.push(stopWatch)
  }
  pushActiveNote()

  const onFocus = () => { if (store.isSyncEnabled && store.isAutoSync) kick(null) }
  const onOnline = () => { if (store.isSyncEnabled && store.isAutoSync) kick(null) }
  const onVisible = () => { if (document.visibilityState === 'visible' && store.isSyncEnabled && store.isAutoSync) kick(null) }
  window.addEventListener('focus', onFocus)
  window.addEventListener('online', onOnline)
  document.addEventListener('visibilitychange', onVisible)
  activeListeners.push(() => {
    window.removeEventListener('focus', onFocus)
    window.removeEventListener('online', onOnline)
    document.removeEventListener('visibilitychange', onVisible)
  })

  await restoreEngineStatus()
  if (!store.isSyncEnabled || !store.isAutoSync) return
  kick(null)
}

const activeListeners: (() => void)[] = []

function stopAutoSync(): void {
  if (unsubscribe) {
    unsubscribe()
    unsubscribe = null
  }
  if (progressOff) {
    progressOff()
    progressOff = null
  }
  if (statusOff) {
    statusOff()
    statusOff = null
  }
  if (workspacesOff) {
    workspacesOff()
    workspacesOff = null
  }
  if (pendingOff) {
    pendingOff()
    pendingOff = null
  }
  for (const off of activeListeners.splice(0)) off()
  for (const stop of watchStops.splice(0)) stop()
  started = false
}

export function useWebdavSync() {
  const isSyncEnabled = computed(() => useWebdavStore().isSyncEnabled)

  return {
    running,
    syncingSpaceId,
    summaries,
    progress,
    stopping,
    stopSync,
    initProgressListener,
    isSyncEnabled,
    startAutoSync,
    stopAutoSync,
    scheduleAutoSync,
    syncSpace,
    forceSpace,
    syncAll,
    refreshRemoteSpaces,
    currentNoteRelPath,
  }
}
