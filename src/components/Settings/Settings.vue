<script setup lang="ts">
import { ref, watch, onMounted, onUnmounted, computed, nextTick } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { PhysicalPosition } from '@tauri-apps/api/dpi'
import { useSettingStore, DEFAULT_IP_API_URL, normalizeIpApiUrl, DEFAULT_SHORTCUTS, type ShortcutSettings, type ShortcutScope, type PinOffBehavior, type CodeTheme, type EditorStylePreset, type DesktopNoteLevel, type UpdateCheckFrequency, type UpdateSource } from '@/stores/settingStore'
import { useNoteStore } from '@/stores/noteStore'
import { useWebdavStore } from '@/stores/webdavStore'
import { editorStylePresets } from '@/composables/editorStylePresets'
import { useAssistantsStore, defaultAssistants, type Assistant } from '@/stores/assistantsStore'
import { useVersionCheck } from '@/composables/useVersionCheck'
import { useDesktopNotes } from '@/composables/useDesktopNotes'
import { openUrl } from '@tauri-apps/plugin-opener'
import AssistantEditor from '@/components/Assistant/AssistantEditor.vue'
import PrivacyPledge from '@/components/common/PrivacyPledge.vue'
import PrivacyDialog from '@/components/common/PrivacyDialog.vue'
import WebdavSettings from './WebdavSettings.vue'
import { useI18n } from 'vue-i18n'
import NoteLogo from '@/components/NoteLogo.vue'
import { presetsOfStyle, type NoteLogoStyle } from '@/utils/noteLogoPresets'
import { syncAppIcon, appIconReport, appIconError } from '@/composables/useAppIcon'
import { useTheme } from '@/composables/useTheme'
import { noteColorOptionsFor } from '@/utils/noteColors'
import { SIDEBAR_LIGHT_PRESETS, SIDEBAR_DARK_PRESETS, isCustomSidebarColor } from '@/utils/sidebarColors'
import { fetchAiModels, testAiConnection } from '@/composables/useAiStream'

// 安全获取 Tauri 窗口
const isTauri = typeof window !== 'undefined' && ('__TAURI__' in window || '__TAURI_INTERNALS__' in window)
const appWindow = isTauri ? getCurrentWindow() : null

let dragState = false
let dragWinX = 0
let dragWinY = 0
let dragStartX = 0
let dragStartY = 0
let lastScreenX = 0
let lastScreenY = 0
let rafId = 0

async function startDrag(e: MouseEvent) {
  if ((e.target as HTMLElement).closest('button, input, .back-btn, .settings-nav, .sidebar-search, .sidebar-foot, .about-entry')) {
    return
  }
  if (e.buttons !== 1 || !appWindow) return

  const dpr = window.devicePixelRatio || 1
  const pos = await appWindow.outerPosition()

  dragWinX = pos.x
  dragWinY = pos.y
  dragStartX = e.screenX * dpr
  dragStartY = e.screenY * dpr
  lastScreenX = dragStartX
  lastScreenY = dragStartY
  dragState = true
  rafId = requestAnimationFrame(updateWindowPosition)
}

function updateWindowPosition() {
  if (!dragState || !appWindow) return

  const dx = Math.round(lastScreenX - dragStartX)
  const dy = Math.round(lastScreenY - dragStartY)
  appWindow.setPosition(new PhysicalPosition(dragWinX + dx, dragWinY + dy))
  rafId = requestAnimationFrame(updateWindowPosition)
}

function onDragMove(e: MouseEvent) {
  if (!dragState) return

  const dpr = window.devicePixelRatio || 1
  lastScreenX = e.screenX * dpr
  lastScreenY = e.screenY * dpr
}

function onDragEnd() {
  dragState = false
  if (rafId) {
    cancelAnimationFrame(rafId)
    rafId = 0
  }
}

// Toast 通知
function showToast(message: string, duration = 2000) {
  const toast = document.createElement('div')
  toast.textContent = message
  toast.style.cssText = `
    position: fixed;
    top: 20px;
    left: 50%;
    transform: translateX(-50%);
    background: rgba(0,0,0,0.8);
    color: #fff;
    padding: 10px 20px;
    border-radius: 4px;
    z-index: 10000;
    font-size: 14px;
  `
  document.body.appendChild(toast)
  setTimeout(() => toast.remove(), duration)
}

const { currentVersion, latestVersion, downloadState, downloadProgress, updateAvailable, checkError, checkForUpdates, downloadAndInstall } = useVersionCheck()
const checkLoading = computed(() => downloadState.value === 'checking')
const tagsUrl = 'https://github.com/Aprilming/maiknote/tags'
// IP 助手：查询地址在通用设置里可改（空值/非法值回落到 DEFAULT_IP_API_URL），项目地址是自建部署镜像
const ipProjectUrl = 'https://hub.docker.com/r/aprilming/ipip'

function openExternalUrl(url: string) {
  void openUrl(url).catch((err) => {
    console.error('Failed to open external URL:', url, err)
  })
}

// ---- 关于页：隐私承诺（内容组件化，欢迎页 / 弹窗共用同一份文案） ----
const privacyDialogVisible = ref(false)

const settingStore = useSettingStore()
const noteStore = useNoteStore()
const webdavStore = useWebdavStore()

/** 实际生效的 IP 查询地址：通用设置里填了合法地址就用它，否则用默认 */
const ipApiUrlEffective = computed(() => normalizeIpApiUrl(settingStore.settings.ipApiUrl))
const { currentTheme, isDark } = useTheme()
const assistantsStore = useAssistantsStore()
const { t, locale } = useI18n()

// 模板助手卡片图标（顺序与 defaultAssistants 对齐）
const templateIcons = ['i-mdi-auto-fix', 'i-mdi-playlist-check', 'i-mdi-creation']

// 默认笔记背景色（和编辑器右下角的笔记底色共用同一套色板）
// value 是存进设置的规范底色，swatch 是它在当前主题下显示出来的样子
const noteBgColors = computed(() => noteColorOptionsFor(currentTheme.value))
/** 贴边小白条的预设颜色（白 / 浅灰 / 蓝 / 深灰），其余走自定义取色器 */
const edgeStripPresets = ['#ffffff', '#c8ccd4', '#3b82f6', '#1f2329']
const sidebarLightPresets = SIDEBAR_LIGHT_PRESETS
const sidebarDarkPresets = SIDEBAR_DARK_PRESETS
const defaultNoteBgName = computed(() => {
  const color = settingStore.settings.defaultNoteBackgroundColor
  if (!color) return t('colorPicker.default')
  const preset = noteBgColors.value.find(c => c.value.toLowerCase() === color.toLowerCase())
  return preset ? t(preset.nameKey) : color.toUpperCase()
})

function setDefaultNoteBg(color: string | undefined) {
  settingStore.updateSettings('defaultNoteBackgroundColor', color ?? '')
}

function onDefaultNoteBgInput(e: Event) {
  const value = (e.target as HTMLInputElement).value
  if (value) setDefaultNoteBg(value)
}

/** 当前空间中尚未设置背景色的活跃笔记数量 */
const unsetBgNoteCount = computed(
  () => noteStore.notes.filter(n => !n.trashedAt && !n.backgroundColor?.trim()).length,
)
const syncingDefaultNoteBg = ref(false)
const canSyncDefaultNoteBg = computed(
  () => Boolean(settingStore.settings.defaultNoteBackgroundColor?.trim()) && unsetBgNoteCount.value > 0,
)

async function syncDefaultNoteBgToUnset() {
  const color = settingStore.settings.defaultNoteBackgroundColor?.trim()
  if (!color || syncingDefaultNoteBg.value) return
  syncingDefaultNoteBg.value = true
  try {
    const count = await noteStore.applyBackgroundColorToUnsetNotes(color)
    if (count > 0) {
      showToast(t('settings.defaultNoteBgSyncDone', { count }))
    }
  } finally {
    syncingDefaultNoteBg.value = false
  }
}

// 分类导航（6 个一级分类 + 底部固定关于入口）
type CategoryKey = 'general' | 'appearance' | 'sidebar' | 'ai' | 'sync' | 'shortcuts' | 'about'
const activeCategory = ref<CategoryKey>('general')

const categories = computed(() => [
  { key: 'general' as const, icon: 'i-mdi-tune', label: t('settings.navGeneral'), sub: t('settings.subGeneral') },
  { key: 'appearance' as const, icon: 'i-mdi-palette-outline', label: t('settings.navAppearance'), sub: t('settings.subAppearance') },
  { key: 'sidebar' as const, icon: 'i-mdi-page-layout-sidebar-left', label: t('settings.navSidebar'), sub: t('settings.subSidebar') },
  { key: 'ai' as const, icon: 'i-mdi-robot', label: t('settings.navAi'), sub: t('settings.subAi') },
  { key: 'sync' as const, icon: 'i-mdi-cloud-sync-outline', label: t('settings.navSync'), sub: t('settings.subSync') },
  { key: 'shortcuts' as const, icon: 'i-mdi-keyboard', label: t('settings.navShortcuts'), sub: t('settings.subShortcuts') },
])

const aboutLabel = computed(() => t('settings.navAbout'))

/** 当前分类名（右侧主内容标题） */
const currentCategoryLabel = computed(
  () => categories.value.find(cat => cat.key === activeCategory.value)?.label ?? aboutLabel.value,
)

const currentCategorySub = computed(
  () => categories.value.find(cat => cat.key === activeCategory.value)?.sub ?? t('settings.subAbout'),
)

// ---- 搜索设置项 ----
const searchQuery = ref('')
const contentRef = ref<HTMLElement | null>(null)
const searchActive = computed(() => searchQuery.value.trim().length > 0)

// 折叠面板（低频设置默认收起）
const generalAdvancedOpen = ref(false)
const appIconOpen = ref(false)
const edgeStripOpen = ref(false)
const skillExpanded = ref(false)

// 悬浮提示（统一收起的说明文字）：固定定位并限制在窗口内，避免遮挡或溢出
const tip = ref({ visible: false, text: '', left: 0, top: 0 })

function showTip(e: MouseEvent | FocusEvent, text: string) {
  if (!text) return
  const el = e.currentTarget as HTMLElement
  const rect = el.getBoundingClientRect()
  const width = 232
  const left = Math.max(8, Math.min(rect.left + 20, window.innerWidth - width - 8))
  const top = Math.max(8, Math.min(rect.top + rect.height / 2 - 22, window.innerHeight - 72))
  tip.value = { visible: true, text, left, top }
}

function hideTip() {
  tip.value.visible = false
}

function selectCategory(category: CategoryKey) {
  hideTip()
  activeCategory.value = category
  searchQuery.value = ''
  void nextTick(() => {
    contentRef.value?.scrollTo({ top: 0 })
  })
}

/** 笔记 Logo：当前风格下可选的全部配色 */
const logoPresets = computed(() => presetsOfStyle(settingStore.settings.noteLogoStyle))

const currentLogoPresetName = computed(() => {
  const preset = logoPresets.value.find(p => p.id === settingStore.settings.noteLogoVariant)
  return preset ? t(preset.nameKey) : settingStore.settings.noteLogoVariant
})

/** 切换 Logo 风格（store 会把不属于新风格的配色回落到默认） */
function setLogoStyle(style: NoteLogoStyle) {
  settingStore.updateSettings('noteLogoStyle', style)
  void syncAppIcon(settingStore.settings.noteLogoVariant)
}

/** 选配色：顺手把 macOS 里的 App 图标也换成这一款 */
function pickLogoVariant(variant: string) {
  settingStore.updateSettings('noteLogoVariant', variant)
  void syncAppIcon(settingStore.settings.noteLogoVariant)
}

/** Logo 一栏底部那行状态提示 */
const appIconHint = computed(() => {
  if (appIconError.value) return t('settings.logoAppIconFailed')
  const report = appIconReport.value
  if (!report) return ''
  if (report.bundle_updated) return t('settings.logoAppIconSynced')
  if (report.bundle) return t('settings.logoAppIconAlready')
  return t('settings.logoAppIconDevMode')
})

/** 边缘面板贴边方向选项（左 / 右 / 上 / 下） */
const edgePositionOptions = computed(() => [
  { value: 'left' as const, label: t('settings.edgePosLeft') },
  { value: 'right' as const, label: t('settings.edgePosRight') },
  { value: 'top' as const, label: t('settings.edgePosTop') },
  { value: 'bottom' as const, label: t('settings.edgePosBottom') },
])

/** 自动检查更新频率选项（1天 / 7天 / 永不） */
const updateCheckFrequencyOptions = computed((): Array<{ value: UpdateCheckFrequency; label: string }> => [
  { value: 'daily', label: t('settings.updateFreqDaily') },
  { value: 'weekly', label: t('settings.updateFreqWeekly') },
  { value: 'never', label: t('settings.updateFreqNever') },
])

/** 更新方式选项（直连 / 原本加速域名 github.91kfc.vip / 新增加速域名 gh-proxy.com） */
const updateSourceOptions = computed((): Array<{ value: UpdateSource; label: string; title: string }> => [
  { value: 'direct', label: t('settings.updateSourceDirect'), title: 'https://github.com' },
  { value: '91kfc', label: t('settings.updateSource91kfc'), title: 'https://github.91kfc.vip/' },
  { value: 'gh-proxy', label: t('settings.updateSourceGhProxy'), title: 'https://gh-proxy.com/' },
])

// ---------------- 钉在桌面的笔记卡片 ----------------
const desktopNotes = useDesktopNotes()

function setDesktopNoteLevel(level: DesktopNoteLevel) {
  settingStore.updateSettings('desktopNoteLevel', level)
  // 已经开着的卡片也立刻换层级
  void desktopNotes.applyLevel()
}

watch(activeCategory, (category) => {
  // 只读探测：权限状态 + 各落点状态，不会自动创建链接
  if (category === 'ai') {
    void checkFullDiskAccess()
    void loadSkillSync()
  }
  if (category !== 'ai') {
    stopFdaPolling()
  }
})

// 同步语言设置到 i18n locale
watch(() => settingStore.settings.language, (newLang) => {
  locale.value = newLang
}, { immediate: true })

// 初始化助手数据
onMounted(async () => {
  void webdavStore.initialize()
  await assistantsStore.loadAssistants()
  if (assistantsStore.aiConfigExists) {
    settingStore.settings.aiUrl = assistantsStore.aiUrl
    settingStore.settings.aiKey = assistantsStore.aiKey
    settingStore.settings.aiModel = assistantsStore.aiModel
    settingStore.settings.baiduSearchKey = assistantsStore.baiduSearchKey
    settingStore.saveSettings()
  }
  try {
    const enabled = await invoke('is_autostart_enabled')
    settingStore.updateSettings('autoLaunch', !!enabled)
  } catch (e) {
    console.error('Failed to check autostart status:', e)
  }
})

// 阻止设置页面中的笔记操作快捷键
function matchesShortcut(e: KeyboardEvent, shortcut: string): boolean {
  // 快捷键允许为空（未设置），空值不匹配任何按键
  if (!shortcut) return false

  const parts = shortcut.split('+')
  const key = parts[parts.length - 1].toLowerCase()
  const modifiers = parts.slice(0, -1)

  const ctrlMatch = modifiers.some(m => m.toLowerCase() === 'ctrl') ? e.ctrlKey : !e.ctrlKey
  const altMatch = modifiers.some(m => /^alt|option$/.test(m.toLowerCase())) ? e.altKey : !e.altKey
  const shiftMatch = modifiers.some(m => m.toLowerCase() === 'shift') ? e.shiftKey : !e.shiftKey
  const cmdMatch = modifiers.some(m => m.toLowerCase() === 'cmd') ? e.metaKey : !e.metaKey

  let keyMatch = false
  if (/^[a-z]$/.test(key)) {
    keyMatch = e.code === `Key${key.toUpperCase()}`
  } else if (/^\d$/.test(key)) {
    keyMatch = e.key === key
  } else if (key === 'backspace') {
    keyMatch = e.key === 'Backspace'
  } else if (key === '[') {
    keyMatch = e.code === 'BracketLeft'
  } else if (key === ']') {
    keyMatch = e.code === 'BracketRight'
  } else if (key === '/') {
    keyMatch = e.code === 'Slash'
  } else if (key === '\\') {
    keyMatch = e.code === 'Backslash'
  } else if (key === 'space') {
    keyMatch = e.key === ' '
  } else if (key === 'enter') {
    keyMatch = e.key === 'Enter'
  } else if (key === 'tab') {
    keyMatch = e.key === 'Tab'
  } else if (key === 'esc') {
    keyMatch = e.key === 'Escape'
  }

  return ctrlMatch && altMatch && shiftMatch && cmdMatch && keyMatch
}

function blockNoteShortcuts(e: KeyboardEvent) {
  const shortcuts = settingStore.settings.shortcuts
  const blockedShortcuts = [
    shortcuts.prevNote,
    shortcuts.nextNote,
    shortcuts.prevDirectory,
    shortcuts.nextDirectory,
    shortcuts.prevWorkspace,
    shortcuts.nextWorkspace,
    shortcuts.newNote,
    shortcuts.newNoteBefore,
    shortcuts.deleteNote,
    shortcuts.lock,
    shortcuts.saveSync,
    shortcuts.toggleSource,
  ]

  for (const shortcut of blockedShortcuts) {
    if (matchesShortcut(e, shortcut)) {
      e.stopPropagation()
      break
    }
  }
}

/** Esc 返回主页面：录制快捷键、确认弹窗开着时，Esc 先归它们用 */
function handleExitKeydown(e: KeyboardEvent) {
  if (e.key !== 'Escape') return
  if (recordingKey.value) return
  if (document.querySelector('.confirm-mask')) return
  e.preventDefault()
  goBack()
}

onMounted(() => {
  window.addEventListener('keydown', blockNoteShortcuts, true)
  window.addEventListener('keydown', handleExitKeydown)
  document.addEventListener('mousemove', onDragMove)
  document.addEventListener('mouseup', onDragEnd)
})

onUnmounted(() => {
  window.removeEventListener('keydown', blockNoteShortcuts, true)
  window.removeEventListener('keydown', handleExitKeydown)
  document.removeEventListener('mousemove', onDragMove)
  document.removeEventListener('mouseup', onDragEnd)
  stopFdaPolling()
})

// 切换自启动
async function toggleAutoLaunch() {
  try {
    if (settingStore.settings.autoLaunch) {
      await invoke('disable_autostart')
      settingStore.updateSettings('autoLaunch', false)
    } else {
      await invoke('enable_autostart')
      settingStore.updateSettings('autoLaunch', true)
    }
  } catch (e) {
    console.error('Failed to toggle autostart:', e)
  }
}

// 切换菜单栏图标
async function toggleTrayIcon() {
  const next = !settingStore.settings.trayIconEnabled
  settingStore.updateSettings('trayIconEnabled', next)
  try {
    await invoke('set_tray_icon_enabled', { enabled: next, lang: settingStore.settings.language })
  } catch (e) {
    console.error('Failed to toggle tray icon:', e)
  }
}

// 当前正在录制的快捷键
const recordingKey = ref<keyof ShortcutSettings | null>(null)

// 透明度滑块
async function onAlphaChange(e: Event) {
  const target = e.target as HTMLInputElement
  const alpha = parseFloat(target.value)
  settingStore.updateSettings('windowAlpha', alpha)
  await invoke('set_window_alpha', { alpha })
}

// 快捷键显示名称映射
const shortcutLabels = computed((): Record<keyof ShortcutSettings, string> => ({
  showMain: t('shortcut.showMain'),
  prevNote: t('shortcut.prevNote'),
  nextNote: t('shortcut.nextNote'),
  prevDirectory: t('shortcut.prevDirectory'),
  nextDirectory: t('shortcut.nextDirectory'),
  prevWorkspace: t('shortcut.prevWorkspace'),
  nextWorkspace: t('shortcut.nextWorkspace'),
  newNote: t('shortcut.newNote'),
  newNoteBefore: t('shortcut.newNoteBefore'),
  deleteNote: t('shortcut.deleteNote'),
  pin: t('shortcut.pin'),
  lock: t('shortcut.lock'),
  saveSync: t('shortcut.saveSync'),
  toggleSource: t('shortcut.toggleSource'),
  centerWindow: t('shortcut.centerWindow'),
  toggleSidebar: t('shortcut.toggleSidebar'),
  edgePanel: t('shortcut.edgePanel'),
}))

const shortcutDescs = computed((): Record<keyof ShortcutSettings, string> => ({
  showMain: t('shortcut.showMainDesc'),
  prevNote: t('shortcut.prevNoteDesc'),
  nextNote: t('shortcut.nextNoteDesc'),
  prevDirectory: t('shortcut.prevDirectoryDesc'),
  nextDirectory: t('shortcut.nextDirectoryDesc'),
  prevWorkspace: t('shortcut.prevWorkspaceDesc'),
  nextWorkspace: t('shortcut.nextWorkspaceDesc'),
  newNote: t('shortcut.newNoteDesc'),
  newNoteBefore: t('shortcut.newNoteBeforeDesc'),
  deleteNote: t('shortcut.deleteNoteDesc'),
  pin: t('shortcut.pinDesc'),
  lock: t('shortcut.lockDesc'),
  saveSync: t('shortcut.saveSyncDesc'),
  toggleSource: t('shortcut.toggleSourceDesc'),
  centerWindow: t('shortcut.centerWindowDesc'),
  toggleSidebar: t('shortcut.toggleSidebarDesc'),
  edgePanel: t('shortcut.edgePanelDesc'),
}))

/** 快捷键分组：全局与窗口 / 笔记与导航 */
const globalShortcutKeys: (keyof ShortcutSettings)[] = ['showMain', 'edgePanel', 'centerWindow', 'pin']
const noteShortcutKeys: (keyof ShortcutSettings)[] = [
  'prevNote',
  'nextNote',
  'prevDirectory',
  'nextDirectory',
  'prevWorkspace',
  'nextWorkspace',
  'newNote',
  'newNoteBefore',
  'deleteNote',
  'lock',
  'saveSync',
  'toggleSource',
  'toggleSidebar',
]
const allShortcutKeys: (keyof ShortcutSettings)[] = [...globalShortcutKeys, ...noteShortcutKeys]

const shortcutGroups = computed(() => [
  { key: 'global', label: t('settings.groupGlobalWindow'), keys: globalShortcutKeys },
  { key: 'note', label: t('settings.groupNoteNav'), keys: noteShortcutKeys },
])

// ---- 搜索索引：覆盖全部设置项 ----
interface SearchItem {
  id: string
  category: CategoryKey
  labelKey: string
  descKey?: string
}

const searchItems = computed(() => {
  const raw: SearchItem[] = [
    { id: 'language', category: 'general', labelKey: 'settings.language' },
    { id: 'autoLaunch', category: 'general', labelKey: 'settings.autoLaunch' },
    { id: 'trayIcon', category: 'general', labelKey: 'settings.trayIcon', descKey: 'settings.trayIconDesc' },
    { id: 'rememberLastDir', category: 'general', labelKey: 'settings.rememberLastDir', descKey: 'settings.rememberLastDirDesc' },
    { id: 'closeBehavior', category: 'general', labelKey: 'settings.closeBehavior' },
    { id: 'titleBarBehavior', category: 'general', labelKey: 'settings.titleBarBehavior' },
    { id: 'desktopNoteLevel', category: 'general', labelKey: 'settings.desktopNoteLevel', descKey: 'settings.desktopNoteLevelDesc' },
    { id: 'ipApiUrl', category: 'general', labelKey: 'settings.ipApiUrl', descKey: 'settings.ipApiUrlDesc' },

    { id: 'theme', category: 'appearance', labelKey: 'settings.themeMode' },
    { id: 'appLiquidGlass', category: 'appearance', labelKey: 'settings.appLiquidGlass', descKey: 'settings.appLiquidGlassDesc' },
    ...(settingStore.settings.appLiquidGlass
      ? [{ id: 'appLiquidGlassIntensity', category: 'appearance' as CategoryKey, labelKey: 'settings.appLiquidGlassIntensity', descKey: 'settings.appLiquidGlassIntensityDesc' }]
      : [{ id: 'transparency', category: 'appearance' as CategoryKey, labelKey: 'settings.windowTransparency' }]),
    { id: 'defaultNoteBg', category: 'appearance', labelKey: 'settings.defaultNoteBg', descKey: 'settings.defaultNoteBgDesc' },
    { id: 'fontSize', category: 'appearance', labelKey: 'settings.editorFontSize' },
    { id: 'tabSize', category: 'appearance', labelKey: 'settings.tabSize' },
    { id: 'editorStylePreset', category: 'appearance', labelKey: 'settings.editorStylePresetTitle', descKey: 'settings.editorStylePresetDesc' },
    { id: 'codeTheme', category: 'appearance', labelKey: 'settings.codeThemeTitle' },
    { id: 'blockMenu', category: 'appearance', labelKey: 'settings.blockMenu', descKey: 'settings.blockMenuDesc' },
    { id: 'linkPreview', category: 'appearance', labelKey: 'settings.linkPreview', descKey: 'settings.linkPreviewDesc' },
    { id: 'logoStyle', category: 'appearance', labelKey: 'settings.logoStyle', descKey: 'settings.logoStyleDesc' },
    { id: 'logoVariant', category: 'appearance', labelKey: 'settings.logoVariantTitle', descKey: 'settings.logoVariantDesc' },
    { id: 'noteBorderWidth', category: 'appearance', labelKey: 'settings.noteBorderWidthTitle', descKey: 'settings.noteBorderWidthDesc' },

    { id: 'treeOrder', category: 'sidebar', labelKey: 'settings.treeOrder', descKey: 'settings.treeOrderDesc' },
    { id: 'fileTreePinnedSection', category: 'sidebar', labelKey: 'settings.fileTreePinnedSection', descKey: 'settings.fileTreePinnedSectionDesc' },
    { id: 'pathClickAction', category: 'sidebar', labelKey: 'settings.pathClickAction', descKey: 'settings.pathClickActionDesc' },
    { id: 'fileTreeFontSize', category: 'sidebar', labelKey: 'settings.fileTreeFontSize', descKey: 'settings.fileTreeFontSizeDesc' },
    ...(settingStore.settings.appLiquidGlass
      ? []
      : [{ id: 'sidebarFollowNoteColor', category: 'sidebar' as CategoryKey, labelKey: 'settings.sidebarFollowNoteColor', descKey: 'settings.sidebarFollowNoteColorDesc' }]),
    { id: 'sidebarLiquidGlass', category: 'sidebar', labelKey: 'settings.sidebarLiquidGlass', descKey: 'settings.sidebarLiquidGlassDesc' },
    { id: 'sidebarLiquidGlassIntensity', category: 'sidebar', labelKey: 'settings.sidebarLiquidGlassIntensity', descKey: 'settings.sidebarLiquidGlassIntensityDesc' },
    { id: 'sidebarColorLight', category: 'sidebar', labelKey: 'settings.sidebarColorLight', descKey: 'settings.sidebarColorLightDesc' },
    { id: 'sidebarColorDark', category: 'sidebar', labelKey: 'settings.sidebarColorDark', descKey: 'settings.sidebarColorDarkDesc' },
    { id: 'edgeEnabled', category: 'sidebar', labelKey: 'settings.edgePanelEnable', descKey: 'settings.edgeEnabledDesc' },
    { id: 'edgePosition', category: 'sidebar', labelKey: 'settings.edgePositionShort', descKey: 'settings.edgePositionDesc' },
    { id: 'edgeHoverShow', category: 'sidebar', labelKey: 'settings.edgeHoverShow', descKey: 'settings.edgeHoverShowDesc' },
    { id: 'edgeAutoHide', category: 'sidebar', labelKey: 'settings.edgeAutoHideShort', descKey: 'settings.edgeAutoHideDesc' },
    { id: 'edgeCopyOnSelect', category: 'sidebar', labelKey: 'settings.edgeCopyOnSelect', descKey: 'settings.edgeCopyOnSelectDesc' },
    { id: 'edgeWidth', category: 'sidebar', labelKey: 'settings.edgeWidthShort', descKey: 'settings.edgeWidthDesc' },
    { id: 'edgeTriggerSpan', category: 'sidebar', labelKey: 'settings.edgeTriggerSpan', descKey: 'settings.edgeTriggerSpanDesc' },
    { id: 'edgeStripWidth', category: 'sidebar', labelKey: 'settings.edgeStripWidth', descKey: 'settings.edgeStripWidthDesc' },
    { id: 'edgeStripColor', category: 'sidebar', labelKey: 'settings.edgeStripColor', descKey: 'settings.edgeStripColorDesc' },

    { id: 'aiUrl', category: 'ai', labelKey: 'settings.aiUrl' },
    { id: 'aiKey', category: 'ai', labelKey: 'settings.aiKey' },
    { id: 'aiModel', category: 'ai', labelKey: 'settings.aiModel' },
    { id: 'aiTest', category: 'ai', labelKey: 'settings.aiTestTitle' },
    { id: 'aiBaiduKey', category: 'ai', labelKey: 'settings.aiBaiduKey', descKey: 'settings.aiBaiduKeyDesc' },
    { id: 'aiMyAssistants', category: 'ai', labelKey: 'settings.aiMyAssistants', descKey: 'settings.assistantOrderHint' },
    { id: 'fdaTitle', category: 'ai', labelKey: 'settings.fdaTitle', descKey: 'settings.fdaDesc' },
    { id: 'skillSync', category: 'ai', labelKey: 'settings.skillSync', descKey: 'settings.skillSyncDesc' },

    { id: 'wd-master', category: 'sync', labelKey: 'webdav.masterSwitch', descKey: 'webdav.masterSwitchDesc' },
    { id: 'wd-mode', category: 'sync', labelKey: 'webdav.syncMode', descKey: 'webdav.syncModeManualDesc' },
    { id: 'wd-url', category: 'sync', labelKey: 'webdav.serverUrl', descKey: 'webdav.serverUrlDesc' },
    { id: 'wd-username', category: 'sync', labelKey: 'webdav.username' },
    { id: 'wd-password', category: 'sync', labelKey: 'webdav.password', descKey: 'webdav.passwordDesc' },
    { id: 'wd-root', category: 'sync', labelKey: 'webdav.localSyncRoot', descKey: 'webdav.localSyncRootDesc' },
    { id: 'wd-insecure', category: 'sync', labelKey: 'webdav.insecureTls', descKey: 'webdav.insecureTlsDesc' },

    ...allShortcutKeys.map(key => ({
      id: `shortcut-${key}`,
      category: 'shortcuts' as const,
      labelKey: `shortcut.${key}`,
      descKey: `shortcut.${key}Desc`,
    })),
    { id: 'shortcut-pinScope', category: 'shortcuts', labelKey: 'settings.pinScope', descKey: 'settings.pinScopeDesc' },
    { id: 'shortcut-pinOffBehavior', category: 'shortcuts', labelKey: 'settings.pinOffBehavior', descKey: 'settings.pinOffBehaviorDesc' },

    { id: 'checkUpdate', category: 'about', labelKey: 'settings.checkUpdate' },
    { id: 'updateCheckFrequency', category: 'about', labelKey: 'settings.updateCheckFrequency', descKey: 'settings.updateCheckFrequencyDesc' },
    { id: 'updateSource', category: 'about', labelKey: 'settings.updateSource', descKey: 'settings.updateSourceDesc' },
    { id: 'userGuide', category: 'about', labelKey: 'settings.userGuide' },
    { id: 'resetOnboarding', category: 'about', labelKey: 'settings.resetOnboarding', descKey: 'settings.resetOnboardingDesc' },
    { id: 'versionTags', category: 'about', labelKey: 'settings.versionTags' },
    { id: 'privacyTitle', category: 'about', labelKey: 'settings.privacyTitle' },
  ]
  return raw.map((item) => ({
    ...item,
    label: t(item.labelKey),
    desc: item.descKey ? t(item.descKey) : '',
    categoryLabel: item.category === 'about'
      ? aboutLabel.value
      : (categories.value.find(cat => cat.key === item.category)?.label ?? ''),
  }))
})

const searchResults = computed(() => {
  const query = searchQuery.value.trim().toLowerCase()
  if (!query) return []
  const terms = query.split(/\s+/).filter(Boolean)
  return searchItems.value.filter((item) => {
    const haystack = `${item.label} ${item.desc} ${item.categoryLabel} ${item.labelKey}`.toLowerCase()
    return terms.every(term => haystack.includes(term))
  })
})

const panelTitle = computed(() => (searchActive.value ? t('settings.searchResults') : currentCategoryLabel.value))
const panelSub = computed(() => (
  searchActive.value
    ? t('settings.searchCount', { count: searchResults.value.length })
    : currentCategorySub.value
))

async function openSearchResult(item: { id: string; category: CategoryKey }) {
  hideTip()
  if (item.id === 'ipApiUrl') generalAdvancedOpen.value = true
  if (['logoStyle', 'logoVariant', 'noteBorderWidth'].includes(item.id)) appIconOpen.value = true
  if (['edgeTriggerSpan', 'edgeStripWidth', 'edgeStripColor'].includes(item.id)) edgeStripOpen.value = true
  if (item.id === 'skillSync') skillExpanded.value = true
  searchQuery.value = ''
  activeCategory.value = item.category
  await nextTick()
  const el = contentRef.value?.querySelector<HTMLElement>(`[data-setting-id="${item.id}"]`)
  if (!el) return
  el.scrollIntoView({ block: 'center', behavior: 'smooth' })
  el.classList.add('is-search-target')
  window.setTimeout(() => el.classList.remove('is-search-target'), 1800)
}

function startRecording(key: keyof ShortcutSettings) {
  recordingKey.value = key
}

function stopRecording() {
  recordingKey.value = null
}

// 清空某个快捷键（允许快捷键为空，即禁用该项）
function clearShortcut(key: keyof ShortcutSettings, e?: Event) {
  e?.stopPropagation()
  settingStore.updateSettings('shortcuts', {
    ...settingStore.settings.shortcuts,
    [key]: '',
  })
  if (recordingKey.value === key) {
    stopRecording()
  }
}

// 单项恢复默认快捷键
function resetShortcut(key: keyof ShortcutSettings, e?: Event) {
  e?.stopPropagation()
  settingStore.updateSettings('shortcuts', {
    ...settingStore.settings.shortcuts,
    [key]: DEFAULT_SHORTCUTS[key],
  })
  if (recordingKey.value === key) {
    stopRecording()
  }
}

// 全部恢复默认快捷键
function resetAllShortcuts() {
  stopRecording()
  settingStore.updateSettings('shortcuts', { ...DEFAULT_SHORTCUTS })
  showToast(t('toast.shortcutsReset'))
}

// 置顶快捷键作用范围：全局 / 应用内
function setPinScope(scope: ShortcutScope) {
  settingStore.updateSettings('pinShortcutScope', scope)
}

function setPinOffBehavior(behavior: PinOffBehavior) {
  settingStore.updateSettings('pinOffBehavior', behavior)
}

function handleKeydown(e: KeyboardEvent) {
  if (!recordingKey.value) return

  e.preventDefault()
  e.stopPropagation()

  // 录制中按 Backspace / Delete（不带修饰键）：清空该快捷键
  if (
    (e.code === 'Backspace' || e.code === 'Delete') &&
    !e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey
  ) {
    clearShortcut(recordingKey.value)
    return
  }

  if (['ControlLeft', 'ControlRight', 'ShiftLeft', 'ShiftRight', 'AltLeft', 'AltRight', 'MetaLeft', 'MetaRight'].includes(e.code)) {
    return
  }

  const parts: string[] = []
  if (e.ctrlKey) parts.push('Ctrl')
  if (e.altKey) parts.push('Option')
  if (e.shiftKey) parts.push('Shift')
  if (e.metaKey) parts.push('Cmd')

  if (parts.length === 0) return
  if (parts.length > 4) return

  let keyName: string
  if (e.code.startsWith('Key')) {
    keyName = e.code.slice(3)
  } else if (e.code.startsWith('Digit')) {
    keyName = e.code.slice(5)
  } else if (e.code.startsWith('Bracket')) {
    keyName = e.code === 'BracketLeft' ? '[' : ']'
  } else {
    switch (e.code) {
      case 'Space': keyName = 'Space'; break
      case 'Enter': keyName = 'Enter'; break
      case 'Tab': keyName = 'Tab'; break
      case 'Escape': keyName = 'Esc'; break
      case 'Backspace': keyName = 'Backspace'; break
      case 'Slash': keyName = '/'; break
      case 'Backslash': keyName = '\\'; break
      default: keyName = e.code
    }
  }

  parts.push(keyName)
  const shortcut = parts.join('+')

  settingStore.updateSettings('shortcuts', {
    ...settingStore.settings.shortcuts,
    [recordingKey.value]: shortcut,
  })

  stopRecording()
}

function cancelRecording(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    stopRecording()
  }
}

// 代码高亮主题选项
const codeThemeOptions: { value: CodeTheme; label: string; icon: string }[] = [
  { value: 'github', label: 'GitHub', icon: 'i-mdi-github' },
  { value: 'github-dark', label: 'GitHub Dark', icon: 'i-mdi-github' },
  { value: 'xcode', label: 'Xcode', icon: 'i-mdi-apple' },
  { value: 'idea', label: 'IDEA', icon: 'i-mdi-lightbulb-outline' },
  { value: 'vs2015', label: 'VS Code', icon: 'i-mdi-visual-studio' },
  { value: 'atom-one-dark', label: 'Atom One Dark', icon: 'i-mdi-atom' },
  { value: 'monokai', label: 'Monokai', icon: 'i-mdi-palette' },
  { value: 'tokyo-night-dark', label: 'Tokyo Night', icon: 'i-mdi-weather-night' },
  { value: 'dracula', label: 'Dracula', icon: 'i-mdi-bat' },
  { value: 'nord', label: 'Nord', icon: 'i-mdi-snowflake' },
]

// 编辑器样式预设选项
const editorStylePresetOptions = computed(() => {
  const keys = Object.keys(editorStylePresets) as EditorStylePreset[]
  return keys.map((key) => ({
    value: key,
    ...editorStylePresets[key],
  }))
})

// 自定义颜色辅助函数
const CUSTOM_COLOR_KEYS = [
  { key: 'codeBg', label: 'settings.customCodeBg' },
  { key: 'codeBorder', label: 'settings.customCodeBorder' },
  { key: 'codeText', label: 'settings.customCodeText' },
  { key: 'inlineCodeBg', label: 'settings.customInlineCodeBg' },
  { key: 'inlineCodeText', label: 'settings.customInlineCodeText' },
  { key: 'blockquoteBg', label: 'settings.customBlockquoteBg' },
  { key: 'blockquoteBorder', label: 'settings.customBlockquoteBorder' },
  { key: 'blockquoteText', label: 'settings.customBlockquoteText' },
] as const

type CustomColorKey = (typeof CUSTOM_COLOR_KEYS)[number]['key']

function updateCustomColor(mode: 'light' | 'dark', key: CustomColorKey, value: string) {
  const current = settingStore.settings.customEditorStyle
  const updated = {
    light: { ...current.light },
    dark: { ...current.dark },
  }
  updated[mode][key] = value
  settingStore.updateSettings('customEditorStyle', updated)
}

const emit = defineEmits<{
  (e: 'back'): void
}>()

function goBack() {
  emit('back')
}

// ==================== AI 助手相关 ====================

const assistantEditorVisible = ref(false)
const editingAssistant = ref<Assistant | undefined>(undefined)

const userAssistants = computed(() => {
  return assistantsStore.assistants.filter(a => !a.id.startsWith('template-'))
})

async function handleTemplateClick(template: Assistant) {
  if (assistantsStore.hasUserPrompt(template.prompt)) {
    showToast(t('toast.assistantAlreadyAdded'))
    return
  }
  await assistantsStore.addAssistant(template.name, template.prompt, template.searchEnabled)
  showToast(t('toast.assistantAdded'))
}

function handleAddAssistant() {
  editingAssistant.value = undefined
  assistantEditorVisible.value = true
}

function handleEditAssistant(assistant: Assistant) {
  editingAssistant.value = assistant
  assistantEditorVisible.value = true
}

async function handleDeleteAssistant(assistant: Assistant) {
  await assistantsStore.deleteAssistant(assistant.id)
}

async function handleSaveAssistant(data: { name: string; prompt: string; searchEnabled: boolean }) {
  if (editingAssistant.value) {
    await assistantsStore.updateAssistant(editingAssistant.value.id, data)
  } else {
    await assistantsStore.addAssistant(data.name, data.prompt, data.searchEnabled)
  }
}

// ===== 助手拖拽排序（指针事件，不走 HTML5 DnD）=====
// WKWebView 里 HTML5 拖拽不可靠，这里用 pointerdown/move/up 自己算位置
const draggingAssistantId = ref<string | null>(null)
const dragOverAssistantId = ref<string | null>(null)
const assistantsListRef = ref<HTMLElement | null>(null)
const DRAG_THRESHOLD = 4

let dragPointerId: number | null = null
let assistantDragStartY = 0
let assistantDragStartX = 0
let dragStarted = false

function onAssistantCardPointerDown(e: PointerEvent, assistant: Assistant) {
  if (e.button !== 0 || e.isPrimary === false) return
  const target = e.target as HTMLElement | null
  // 卡片上的按钮保持原行为，不参与拖拽
  if (target?.closest('button, input, textarea')) return

  dragPointerId = e.pointerId
  assistantDragStartX = e.clientX
  assistantDragStartY = e.clientY
  dragStarted = false
  draggingAssistantId.value = assistant.id

  window.addEventListener('pointermove', onAssistantDragMove)
  window.addEventListener('pointerup', onAssistantDragEnd)
  window.addEventListener('pointercancel', onAssistantDragEnd)
}

function assistantIdAtPoint(x: number, y: number): string | null {
  const cards = assistantsListRef.value?.querySelectorAll<HTMLElement>('.assistant-card')
  if (!cards) return null
  for (const card of Array.from(cards)) {
    const rect = card.getBoundingClientRect()
    if (y >= rect.top && y <= rect.bottom && x >= rect.left && x <= rect.right) {
      return card.dataset.assistantId ?? null
    }
  }
  return null
}

function onAssistantDragMove(e: PointerEvent) {
  if (e.pointerId !== dragPointerId || !draggingAssistantId.value) return
  if (!dragStarted) {
    if (Math.abs(e.clientY - assistantDragStartY) < DRAG_THRESHOLD && Math.abs(e.clientX - assistantDragStartX) < DRAG_THRESHOLD) return
    dragStarted = true
    document.body.classList.add('is-dragging-assistant')
  }
  const overId = assistantIdAtPoint(e.clientX, e.clientY)
  dragOverAssistantId.value = overId && overId !== draggingAssistantId.value ? overId : null
}

async function onAssistantDragEnd(e: PointerEvent) {
  if (e.pointerId !== dragPointerId) return
  const fromId = draggingAssistantId.value
  const toId = dragOverAssistantId.value
  const wasDragging = dragStarted

  window.removeEventListener('pointermove', onAssistantDragMove)
  window.removeEventListener('pointerup', onAssistantDragEnd)
  window.removeEventListener('pointercancel', onAssistantDragEnd)
  document.body.classList.remove('is-dragging-assistant')

  dragPointerId = null
  dragStarted = false
  draggingAssistantId.value = null
  dragOverAssistantId.value = null

  if (!wasDragging || !fromId || !toId || fromId === toId) return
  await assistantsStore.moveAssistant(fromId, toId)
}

onUnmounted(() => {
  window.removeEventListener('pointermove', onAssistantDragMove)
  window.removeEventListener('pointerup', onAssistantDragEnd)
  window.removeEventListener('pointercancel', onAssistantDragEnd)
})

async function handleToggleSearch(assistant: Assistant) {
  await assistantsStore.updateAssistant(assistant.id, {
    searchEnabled: !assistant.searchEnabled,
  })
}

function openBaiduKeyPage() {
  openUrl('https://www.mcpworld.com/zh/detail/cKWidcA4kbFuEMzK9HrbP6')
}

// ==================== 模型列表获取 & AI 连接测试 ====================
const aiModels = ref<string[]>([])
const aiModelsLoading = ref(false)
const aiModelsOpen = ref(false)
const aiModelsError = ref('')

const aiTesting = ref(false)
const aiTestResult = ref<{ ok: boolean; message: string } | null>(null)

const filteredAiModels = computed(() => {
  const kw = settingStore.settings.aiModel.trim().toLowerCase()
  if (!kw || aiModels.value.includes(settingStore.settings.aiModel.trim())) {
    return aiModels.value
  }
  return aiModels.value.filter(m => m.toLowerCase().includes(kw))
})

function handleAiModelInput(e: Event) {
  const value = (e.target as HTMLInputElement).value
  settingStore.updateSettings('aiModel', value)
  aiTestResult.value = null
  if (aiModels.value.length > 0) {
    aiModelsOpen.value = true
  }
}

function selectAiModel(model: string) {
  settingStore.updateSettings('aiModel', model)
  aiModelsOpen.value = false
  aiTestResult.value = null
}

async function handleFetchAiModels() {
  const url = settingStore.settings.aiUrl.trim()
  if (!url) {
    aiModelsError.value = t('settings.aiNeedUrl')
    aiModelsOpen.value = false
    return
  }

  aiModelsLoading.value = true
  aiModelsError.value = ''
  try {
    const list = await fetchAiModels(url, settingStore.settings.aiKey)
    aiModels.value = list
    aiModelsOpen.value = true
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    aiModelsError.value = t('settings.aiModelsFetchFailed', { error: msg })
    aiModelsOpen.value = false
  } finally {
    aiModelsLoading.value = false
  }
}

async function handleTestAiConnection() {
  const url = settingStore.settings.aiUrl.trim()
  const apiKey = settingStore.settings.aiKey.trim()
  const model = settingStore.settings.aiModel.trim()
  if (!url || !apiKey || !model) {
    aiTestResult.value = { ok: false, message: t('settings.aiNeedConfig') }
    return
  }

  aiTesting.value = true
  aiTestResult.value = null
  try {
    const { latencyMs } = await testAiConnection({ url, apiKey, model })
    aiTestResult.value = {
      ok: true,
      message: t('settings.aiTestSuccess', { ms: latencyMs }),
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err)
    aiTestResult.value = {
      ok: false,
      message: t('settings.aiTestFailed', { error: msg }),
    }
  } finally {
    aiTesting.value = false
  }
}

watch(
  () => [settingStore.settings.aiUrl, settingStore.settings.aiKey],
  () => {
    aiTestResult.value = null
    aiModelsError.value = ''
  },
)

/** 打开内置使用教程：面板挂在 App.vue 上，这里只派发事件 */
function openUserGuide() {
  window.dispatchEvent(new Event('marknote:open-guide'))
}

/** 重置首次引导状态（隐私承诺 → 使用教程 → 快捷键练习），并回到主页面立即开始 */
function resetOnboarding() {
  window.dispatchEvent(new Event('marknote:reset-onboarding'))
}

function getPromptPreview(prompt: string): string {
  const chars = [...prompt]
  return chars.length > 50 ? chars.slice(0, 50).join('') + '...' : prompt
}

// ==================== 完全磁盘访问 ====================
// 系统不给程序自己授权的口子，这里只做：检测 → 跳系统设置 → 轮询等待用户勾选
interface FdaProbe {
  path: string
  result: 'ok' | 'denied' | 'missing'
}

interface FullDiskAccessInfo {
  granted: boolean
  detectable: boolean
  probes: FdaProbe[]
  appPath: string
  exePath: string
  bundled: boolean
  parentApp: string | null
}

const fdaInfo = ref<FullDiskAccessInfo | null>(null)
const fdaPolling = ref(false)
let fdaTimer: number | undefined

async function checkFullDiskAccess() {
  if (!isTauri) return
  try {
    fdaInfo.value = await invoke<FullDiskAccessInfo>('full_disk_access_status')
  } catch (e) {
    console.error('Failed to check full disk access:', e)
    fdaInfo.value = null
  }
}

function stopFdaPolling() {
  if (fdaTimer !== undefined) {
    window.clearInterval(fdaTimer)
    fdaTimer = undefined
  }
  fdaPolling.value = false
}

function startFdaPolling() {
  stopFdaPolling()
  fdaPolling.value = true
  let ticks = 0
  fdaTimer = window.setInterval(async () => {
    ticks += 1
    await checkFullDiskAccess()
    // 勾上之后系统不用重启进程就能生效，最多等 60 秒
    if (fdaInfo.value?.granted || ticks >= 40) stopFdaPolling()
  }, 1500)
}

async function openFdaSettings() {
  try {
    await invoke('open_full_disk_access_settings')
    startFdaPolling()
  } catch (e) {
    showToast(String(e), 3000)
  }
}

async function revealAppInFinder() {
  try {
    await invoke('reveal_app_in_finder')
  } catch (e) {
    showToast(String(e), 3000)
  }
}

function fdaStateText(): string {
  if (!fdaInfo.value) return t('settings.fdaUnknown')
  if (fdaInfo.value.granted) return t('settings.fdaGranted')
  return fdaPolling.value ? t('settings.fdaWaiting') : t('settings.fdaDenied')
}

// 开发态由 WebStorm / 终端拉起，TCC 会把权限记到那个 App 名下
// 正式包里只有 fdaHint；开发态才提示「权限记在宿主程序名下」
const fdaHintText = computed(() => {
  const info = fdaInfo.value
  if (info && !info.bundled) {
    return info.parentApp
      ? t('settings.fdaHintDev', { app: info.parentApp })
      : t('settings.fdaHintDevGeneric')
  }
  return t('settings.fdaHint')
})

const fdaPathText = computed(() =>
  fdaInfo.value ? prettyPath(fdaInfo.value.bundled ? fdaInfo.value.appPath : fdaInfo.value.exePath) : '',
)

const fdaTipText = computed(() => {
  const parts = [t('settings.fdaDesc'), fdaHintText.value]
  if (fdaPathText.value) parts.push(fdaPathText.value)
  return parts.join(' ')
})

async function restartApp() {
  try {
    await invoke('restart_app')
  } catch (e) {
    showToast(String(e), 3000)
  }
}

// ==================== Skill 软链接同步 ====================
// 只读状态 + 手动点击建链，不在启动或切换分类时写入任何目录
interface SkillTargetInfo {
  key: string
  label: string
  path: string
  state: 'linked' | 'missing' | 'foreign' | 'occupied'
  detail?: string | null
}

interface SkillSyncInfo {
  skillName: string
  source: string
  sourceExists: boolean
  targets: SkillTargetInfo[]
}

const skillSync = ref<SkillSyncInfo | null>(null)
const skillBusyKey = ref('')
const skillLoadError = ref('')

const skillLinkedCount = computed(
  () => skillSync.value?.targets.filter(target => target.state === 'linked').length ?? 0,
)

function prettyPath(path: string): string {
  if (!path) return '—'
  return path.replace(/^\/Users\/[^/]+/, '~')
}

function skillStateLabel(state: string): string {
  switch (state) {
    case 'linked':
      return t('settings.skillStateLinked')
    case 'foreign':
      return t('settings.skillStateForeign')
    case 'occupied':
      return t('settings.skillStateOccupied')
    default:
      return t('settings.skillStateMissing')
  }
}

async function loadSkillSync() {
  if (!isTauri) return
  try {
    skillSync.value = await invoke<SkillSyncInfo>('skill_sync_status')
    skillLoadError.value = ''
  } catch (e) {
    console.error('Failed to read skill sync status:', e)
    skillSync.value = null
    skillLoadError.value = String(e)
  }
}

async function handleSkillLink(target: SkillTargetInfo) {
  if (skillBusyKey.value) return
  skillBusyKey.value = target.key
  try {
    skillSync.value = await invoke<SkillSyncInfo>('skill_sync_link', { key: target.key })
    showToast(t('settings.skillLinked', { name: target.label }))
  } catch (e) {
    console.error('Failed to link skill:', e)
    showToast(String(e), 3000)
    void loadSkillSync()
  } finally {
    skillBusyKey.value = ''
  }
}

async function handleSkillUnlink(target: SkillTargetInfo) {
  if (skillBusyKey.value) return
  skillBusyKey.value = target.key
  try {
    skillSync.value = await invoke<SkillSyncInfo>('skill_sync_unlink', { key: target.key })
    showToast(t('settings.skillUnlinked'))
  } catch (e) {
    console.error('Failed to unlink skill:', e)
    showToast(String(e), 3000)
  } finally {
    skillBusyKey.value = ''
  }
}
</script>

<template>
  <div class="settings-page" :class="{ 'is-dark': isDark() }" @keydown="handleKeydown" @keyup="cancelRecording" tabindex="0">
    <div class="settings-shell">
      <!-- 左侧竖向导航 -->
      <aside class="settings-sidebar" @mousedown="startDrag">
        <div class="sidebar-top">
          <button class="back-btn" type="button" :title="$t('settings.title')" @click="goBack">
            <i class="i-mdi-arrow-left"></i>
          </button>
          <span class="sidebar-title">{{ $t('settings.title') }}</span>
        </div>

        <div class="sidebar-search">
          <i class="i-mdi-magnify"></i>
          <input
            v-model="searchQuery"
            type="text"
            :placeholder="$t('settings.searchPlaceholder')"
            spellcheck="false"
            autocomplete="off"
            @focus="hideTip"
          />
          <button v-if="searchQuery" class="search-clear" type="button" :title="$t('settings.searchPlaceholder')" @click="searchQuery = ''">
            <i class="i-mdi-close-circle"></i>
          </button>
        </div>

        <nav class="settings-nav">
          <button
            v-for="cat in categories"
            :key="cat.key"
            class="nav-item"
            :class="{ active: activeCategory === cat.key && !searchActive }"
            type="button"
            @click="selectCategory(cat.key)"
          >
            <i :class="cat.icon"></i>
            <span>{{ cat.label }}</span>
            <span v-if="cat.key === 'sync' && webdavStore.isSyncEnabled" class="nav-badge" :title="$t('webdav.statusOn')"></span>
          </button>
        </nav>

        <div class="sidebar-foot">
          <button
            class="about-entry"
            :class="{ active: activeCategory === 'about' && !searchActive }"
            type="button"
            @click="selectCategory('about')"
          >
            <span class="about-entry-main">
              <i class="i-mdi-information-outline"></i>
              <span>{{ $t('settings.aboutAppName') }}</span>
            </span>
            <span class="about-entry-ver">v{{ currentVersion }}</span>
          </button>
        </div>
      </aside>

      <!-- 右侧主内容 -->
      <main class="settings-main">
        <header class="main-head" @mousedown="startDrag">
          <h1 class="main-title">{{ panelTitle }}</h1>
          <span class="main-sub">{{ panelSub }}</span>
        </header>

        <div ref="contentRef" class="settings-content" @scroll="hideTip">
          <!-- 搜索结果 -->
          <div v-if="searchActive" class="settings-groups">
            <div class="group">
              <div class="group-label">
                {{ $t('settings.searchResults') }}
                <span class="search-count">{{ searchResults.length }}</span>
              </div>
              <div v-if="searchResults.length === 0" class="card search-empty">
                {{ $t('settings.searchNoResults') }}
              </div>
              <div v-else class="card search-card">
                <button
                  v-for="item in searchResults"
                  :key="item.id"
                  class="search-result-row"
                  type="button"
                  @click="openSearchResult(item)"
                >
                  <span class="search-result-main">
                    <span class="row-title">{{ item.label }}</span>
                    <span class="search-result-cat">{{ item.categoryLabel }}</span>
                  </span>
                  <i class="i-mdi-chevron-right"></i>
                </button>
              </div>
            </div>
          </div>

          <template v-else>
            <!-- ==================== 通用 ==================== -->
            <div v-if="activeCategory === 'general'" class="settings-groups">
              <div class="group">
                <div class="group-label">{{ $t('settings.groupBasic') }}</div>
                <div class="card">
                  <div class="row" data-setting-id="language">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.language') }}</span>
                    </div>
                    <div class="seg" role="radiogroup" :aria-label="$t('settings.language')">
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.language === 'zh-CN' }"
                        type="button"
                        @click="settingStore.updateSettings('language', 'zh-CN')"
                      >中文</button>
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.language === 'en-US' }"
                        type="button"
                        @click="settingStore.updateSettings('language', 'en-US')"
                      >English</button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="autoLaunch">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.autoLaunch') }}</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.autoLaunch }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.autoLaunch"
                      @click="toggleAutoLaunch"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>

                  <div class="row" data-setting-id="trayIcon">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.trayIcon') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.trayIconDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.trayIconEnabled }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.trayIconEnabled"
                      @click="toggleTrayIcon"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>

                  <div class="row" data-setting-id="rememberLastDir">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.rememberLastDir') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.rememberLastDirDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.rememberLastDirectory }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.rememberLastDirectory"
                      @click="settingStore.updateSettings('rememberLastDirectory', !settingStore.settings.rememberLastDirectory)"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>
                </div>
              </div>

              <div class="group">
                <div class="group-label">{{ $t('settings.groupWindowCards') }}</div>
                <div class="card">
                  <div class="row" data-setting-id="closeBehavior">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.closeBehavior') }}</span>
                    </div>
                    <div class="seg" role="radiogroup" :aria-label="$t('settings.closeBehavior')">
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.closeBehavior === 'hide' }"
                        type="button"
                        @click="settingStore.updateSettings('closeBehavior', 'hide')"
                      >
                        <i class="i-mdi-eye-off-outline"></i>
                        <span>{{ $t('settings.closeBehaviorHide') }}</span>
                      </button>
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.closeBehavior === 'quit' }"
                        type="button"
                        @click="settingStore.updateSettings('closeBehavior', 'quit')"
                      >
                        <i class="i-mdi-exit-to-app"></i>
                        <span>{{ $t('settings.closeBehaviorQuit') }}</span>
                      </button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="titleBarBehavior">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.titleBarBehavior') }}</span>
                    </div>
                    <div class="seg" role="radiogroup" :aria-label="$t('settings.titleBarBehavior')">
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.titleBarBehavior === 'auto-hide' }"
                        type="button"
                        @click="settingStore.updateSettings('titleBarBehavior', 'auto-hide')"
                      >
                        <i class="i-mdi-eye-off-outline"></i>
                        <span>{{ $t('settings.titleBarAutoHide') }}</span>
                      </button>
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.titleBarBehavior === 'always-show' }"
                        type="button"
                        @click="settingStore.updateSettings('titleBarBehavior', 'always-show')"
                      >
                        <i class="i-mdi-eye-outline"></i>
                        <span>{{ $t('settings.titleBarAlwaysShow') }}</span>
                      </button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="desktopNoteLevel">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.desktopNoteLevel') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.desktopNoteLevelDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <select
                      class="select"
                      :value="settingStore.settings.desktopNoteLevel"
                      @change="setDesktopNoteLevel(($event.target as HTMLSelectElement).value as DesktopNoteLevel)"
                    >
                      <option value="top">{{ $t('settings.levelTop') }}</option>
                      <option value="normal">{{ $t('settings.levelNormal') }}</option>
                      <option value="desktop">{{ $t('settings.levelDesktop') }}</option>
                    </select>
                  </div>
                </div>
              </div>

              <div class="group">
                <div class="card">
                  <button class="collapse-head" type="button" @click="generalAdvancedOpen = !generalAdvancedOpen">
                    <span>{{ $t('settings.groupAdvanced') }}</span>
                    <span class="collapse-meta">
                      {{ $t('settings.ipApiUrl') }}
                      <i :class="generalAdvancedOpen ? 'i-mdi-chevron-up' : 'i-mdi-chevron-down'"></i>
                    </span>
                  </button>
                  <div v-if="generalAdvancedOpen" class="collapse-body">
                    <div class="row" data-setting-id="ipApiUrl">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.ipApiUrl') }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, $t('settings.ipApiUrlDesc'))"
                          @mouseleave="hideTip"
                        >?</span>
                        <span v-if="ipApiUrlEffective === DEFAULT_IP_API_URL" class="row-meta">{{ $t('settings.ipApiUrlDefault') }}</span>
                      </div>
                      <div class="row-actions">
                        <input
                          type="text"
                          class="input compact"
                          :value="settingStore.settings.ipApiUrl"
                          :placeholder="DEFAULT_IP_API_URL"
                          spellcheck="false"
                          @change="settingStore.updateSettings('ipApiUrl', ($event.target as HTMLInputElement).value)"
                          @keydown.enter="($event.target as HTMLInputElement).blur()"
                        />
                        <button
                          class="btn"
                          type="button"
                          :disabled="ipApiUrlEffective === DEFAULT_IP_API_URL"
                          @click="settingStore.updateSettings('ipApiUrl', DEFAULT_IP_API_URL)"
                        >
                          <i class="i-mdi-restore"></i>
                          <span>{{ $t('settings.ipApiUrlReset') }}</span>
                        </button>
                      </div>
                    </div>
                  </div>
                </div>
              </div>
            </div>

            <!-- ==================== 外观与编辑 ==================== -->
            <div v-if="activeCategory === 'appearance'" class="settings-groups">
              <div class="group">
                <div class="group-label">{{ $t('settings.groupAppearance') }}</div>
                <div class="card">
                  <div class="row" data-setting-id="theme">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.themeMode') }}</span>
                    </div>
                    <div class="seg" role="radiogroup" :aria-label="$t('settings.themeMode')">
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.theme === 'light' }"
                        type="button"
                        @click="settingStore.updateSettings('theme', 'light')"
                      >
                        <i class="i-mdi-weather-sunny"></i>
                        <span>{{ $t('settings.themeLight') }}</span>
                      </button>
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.theme === 'dark' }"
                        type="button"
                        @click="settingStore.updateSettings('theme', 'dark')"
                      >
                        <i class="i-mdi-weather-night"></i>
                        <span>{{ $t('settings.themeDark') }}</span>
                      </button>
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.theme === 'auto' }"
                        type="button"
                        @click="settingStore.updateSettings('theme', 'auto')"
                      >
                        <i class="i-mdi-theme-light-dark"></i>
                        <span>{{ $t('settings.themeAuto') }}</span>
                      </button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="appLiquidGlass">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.appLiquidGlass') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.appLiquidGlassDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.appLiquidGlass }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.appLiquidGlass"
                      @click="settingStore.updateSettings('appLiquidGlass', !settingStore.settings.appLiquidGlass)"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>

                  <div
                    v-if="settingStore.settings.appLiquidGlass"
                    class="row"
                    data-setting-id="appLiquidGlassIntensity"
                  >
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.appLiquidGlassIntensity') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.appLiquidGlassIntensityDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="slider-wrap">
                      <input
                        class="range"
                        type="range"
                        min="0"
                        max="100"
                        step="1"
                        :value="settingStore.settings.appLiquidGlassIntensity"
                        :style="{ '--fill': `${settingStore.settings.appLiquidGlassIntensity}%` }"
                        @input="settingStore.updateSettings('appLiquidGlassIntensity', Number(($event.target as HTMLInputElement).value))"
                      />
                      <span class="slider-val">{{ settingStore.settings.appLiquidGlassIntensity }}%</span>
                    </div>
                  </div>

                  <div v-else class="row" data-setting-id="transparency">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.windowTransparency') }}</span>
                    </div>
                    <div class="slider-wrap">
                      <input
                        type="range"
                        min="0.6"
                        max="1"
                        step="0.01"
                        :value="settingStore.settings.windowAlpha"
                        class="range"
                        :style="{ '--fill': `${((settingStore.settings.windowAlpha - 0.6) / 0.4) * 100}%` }"
                        @input="onAlphaChange"
                      />
                      <span class="slider-val">{{ Math.round(settingStore.settings.windowAlpha * 100) }}%</span>
                    </div>
                  </div>

                  <div class="row row-note-bg" data-setting-id="defaultNoteBg">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.defaultNoteBg') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.defaultNoteBgDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="note-bg-control">
                      <div class="note-bg-row">
                        <span class="row-value">{{ defaultNoteBgName }}</span>
                        <div class="note-bg-grid">
                          <button
                            class="note-bg-chip note-bg-chip-none"
                            :class="{ active: !settingStore.settings.defaultNoteBackgroundColor }"
                            type="button"
                            :title="$t('colorPicker.default')"
                            @click="setDefaultNoteBg(undefined)"
                          >
                            <i class="i-mdi-close"></i>
                          </button>
                          <button
                            v-for="color in noteBgColors"
                            :key="color.value"
                            class="note-bg-chip"
                            :class="{ active: settingStore.settings.defaultNoteBackgroundColor.toLowerCase() === color.value.toLowerCase() }"
                            type="button"
                            :style="{ background: color.swatch || color.value }"
                            :title="$t(color.nameKey)"
                            @click="setDefaultNoteBg(color.value)"
                          ></button>
                          <label class="note-bg-chip note-bg-chip-custom" :title="$t('colorPicker.customColor')">
                            <i class="i-mdi-palette-outline"></i>
                            <input
                              type="color"
                              class="note-bg-input"
                              :value="settingStore.settings.defaultNoteBackgroundColor || '#fff9e6'"
                              @change="onDefaultNoteBgInput"
                            />
                          </label>
                        </div>
                      </div>
                      <div class="note-bg-actions">
                        <button
                          type="button"
                          class="note-bg-sync-btn"
                          :disabled="!canSyncDefaultNoteBg || syncingDefaultNoteBg"
                          @click="syncDefaultNoteBgToUnset"
                        >
                          <i class="i-mdi-sync"></i>
                          <span>{{ $t('settings.defaultNoteBgSync') }}</span>
                          <span v-if="unsetBgNoteCount > 0" class="note-bg-sync-count">{{ unsetBgNoteCount }}</span>
                        </button>
                        <span v-if="!settingStore.settings.defaultNoteBackgroundColor" class="note-bg-sync-hint">
                          {{ $t('settings.defaultNoteBgSyncNeedColor') }}
                        </span>
                        <span v-else-if="unsetBgNoteCount === 0" class="note-bg-sync-hint">
                          {{ $t('settings.defaultNoteBgSyncAllSet') }}
                        </span>
                      </div>
                    </div>
                  </div>
                </div>
              </div>

              <div class="group">
                <div class="group-label">{{ $t('settings.groupEditor') }}</div>
                <div class="card">
                  <div class="row" data-setting-id="fontSize">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.editorFontSize') }}</span>
                    </div>
                    <div class="slider-wrap">
                      <input
                        type="range"
                        min="10"
                        max="32"
                        step="1"
                        :value="settingStore.settings.fontSize"
                        class="range"
                        :style="{ '--fill': `${((settingStore.settings.fontSize - 10) / 22) * 100}%` }"
                        @input="settingStore.updateSettings('fontSize', parseInt(($event.target as HTMLInputElement).value))"
                      />
                      <span class="slider-val">{{ settingStore.settings.fontSize }}px</span>
                    </div>
                  </div>

                  <div class="row" data-setting-id="tabSize">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.tabSize') }}</span>
                    </div>
                    <div class="slider-wrap">
                      <input
                        type="range"
                        min="1"
                        max="12"
                        step="1"
                        :value="settingStore.settings.tabSize"
                        class="range"
                        :style="{ '--fill': `${((settingStore.settings.tabSize - 1) / 11) * 100}%` }"
                        @input="settingStore.updateSettings('tabSize', parseInt(($event.target as HTMLInputElement).value))"
                      />
                      <span class="slider-val">{{ $t('settings.tabSizeValue', { count: settingStore.settings.tabSize }) }}</span>
                    </div>
                  </div>

                  <div class="row" data-setting-id="editorStylePreset">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.editorStylePresetTitle') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.editorStylePresetDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <select
                      class="select"
                      :value="settingStore.settings.editorStylePreset"
                      @change="settingStore.updateSettings('editorStylePreset', ($event.target as HTMLSelectElement).value as EditorStylePreset)"
                    >
                      <option
                        v-for="preset in editorStylePresetOptions"
                        :key="preset.value"
                        :value="preset.value"
                      >
                        {{ $t('settings.preset_' + preset.value) }}
                      </option>
                      <option value="custom">{{ $t('settings.preset_custom') }}</option>
                    </select>
                  </div>

                  <!-- 自定义颜色面板 -->
                  <div v-if="settingStore.settings.editorStylePreset === 'custom'" class="custom-colors-section">
                    <div class="custom-colors-title">{{ $t('settings.customColors') }}</div>

                    <div class="custom-colors-grid">
                      <div class="custom-colors-header">
                        <span></span>
                        <span class="custom-mode-label">{{ $t('settings.customLight') }}</span>
                        <span class="custom-mode-label">{{ $t('settings.customDark') }}</span>
                      </div>

                      <div class="custom-group-title">{{ $t('settings.customGroupCodeBlock') }}</div>
                      <div v-for="item in CUSTOM_COLOR_KEYS.filter(k => k.key.startsWith('code'))" :key="item.key" class="custom-color-row">
                        <span class="custom-color-label">{{ $t(item.label) }}</span>
                        <input
                          type="color"
                          class="color-input"
                          :value="settingStore.settings.customEditorStyle.light[item.key]"
                          @input="updateCustomColor('light', item.key, ($event.target as HTMLInputElement).value)"
                        />
                        <input
                          type="color"
                          class="color-input"
                          :value="settingStore.settings.customEditorStyle.dark[item.key]"
                          @input="updateCustomColor('dark', item.key, ($event.target as HTMLInputElement).value)"
                        />
                      </div>

                      <div class="custom-group-title">{{ $t('settings.customGroupInlineCode') }}</div>
                      <div v-for="item in CUSTOM_COLOR_KEYS.filter(k => k.key.startsWith('inlineCode'))" :key="item.key" class="custom-color-row">
                        <span class="custom-color-label">{{ $t(item.label) }}</span>
                        <input
                          type="color"
                          class="color-input"
                          :value="settingStore.settings.customEditorStyle.light[item.key]"
                          @input="updateCustomColor('light', item.key, ($event.target as HTMLInputElement).value)"
                        />
                        <input
                          type="color"
                          class="color-input"
                          :value="settingStore.settings.customEditorStyle.dark[item.key]"
                          @input="updateCustomColor('dark', item.key, ($event.target as HTMLInputElement).value)"
                        />
                      </div>

                      <div class="custom-group-title">{{ $t('settings.customGroupBlockquote') }}</div>
                      <div v-for="item in CUSTOM_COLOR_KEYS.filter(k => k.key.startsWith('blockquote'))" :key="item.key" class="custom-color-row">
                        <span class="custom-color-label">{{ $t(item.label) }}</span>
                        <input
                          type="color"
                          class="color-input"
                          :value="settingStore.settings.customEditorStyle.light[item.key]"
                          @input="updateCustomColor('light', item.key, ($event.target as HTMLInputElement).value)"
                        />
                        <input
                          type="color"
                          class="color-input"
                          :value="settingStore.settings.customEditorStyle.dark[item.key]"
                          @input="updateCustomColor('dark', item.key, ($event.target as HTMLInputElement).value)"
                        />
                      </div>
                    </div>
                  </div>

                  <div class="row" data-setting-id="codeTheme">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.codeThemeTitle') }}</span>
                    </div>
                    <select
                      class="select"
                      :value="settingStore.settings.codeTheme"
                      @change="settingStore.updateSettings('codeTheme', ($event.target as HTMLSelectElement).value as CodeTheme)"
                    >
                      <option v-for="theme in codeThemeOptions" :key="theme.value" :value="theme.value">
                        {{ theme.label }}
                      </option>
                    </select>
                  </div>

                  <div class="row" data-setting-id="blockMenu">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.blockMenu') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.blockMenuDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.blockMenuEnabled }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.blockMenuEnabled"
                      @click="settingStore.updateSettings('blockMenuEnabled', !settingStore.settings.blockMenuEnabled)"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>

                  <div class="row" data-setting-id="linkPreview">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.linkPreview') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.linkPreviewDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.linkPreviewEnabled }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.linkPreviewEnabled"
                      @click="settingStore.updateSettings('linkPreviewEnabled', !settingStore.settings.linkPreviewEnabled)"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>
                </div>
              </div>

              <div class="group">
                <div class="card">
                  <button class="collapse-head" type="button" @click="appIconOpen = !appIconOpen">
                    <span>{{ $t('settings.groupAppIcon') }}</span>
                    <span class="collapse-meta">
                      {{ currentLogoPresetName }}
                      <i :class="appIconOpen ? 'i-mdi-chevron-up' : 'i-mdi-chevron-down'"></i>
                    </span>
                  </button>
                  <div v-if="appIconOpen" class="collapse-body">
                    <div class="row" data-setting-id="logoStyle">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.logoStyle') }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, $t('settings.logoStyleDesc'))"
                          @mouseleave="hideTip"
                        >?</span>
                      </div>
                      <div class="seg" role="radiogroup" :aria-label="$t('settings.logoStyle')">
                        <button
                          class="seg-btn"
                          :class="{ active: settingStore.settings.noteLogoStyle === 'standard' }"
                          type="button"
                          @click="setLogoStyle('standard')"
                        >
                          <NoteLogo logo-style="standard" :size="14" />
                          <span>{{ $t('settings.logoStyleStandard') }}</span>
                        </button>
                        <button
                          class="seg-btn"
                          :class="{ active: settingStore.settings.noteLogoStyle === 'meego' }"
                          type="button"
                          @click="setLogoStyle('meego')"
                        >
                          <NoteLogo logo-style="meego" :size="14" />
                          <span>{{ $t('settings.logoStyleMeego') }}</span>
                        </button>
                      </div>
                    </div>

                    <div class="row row-col" data-setting-id="logoVariant">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.logoVariantTitle') }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, $t('settings.logoVariantDesc'))"
                          @mouseleave="hideTip"
                        >?</span>
                      </div>
                      <div class="logo-grid">
                        <button
                          v-for="preset in logoPresets"
                          :key="preset.id"
                          class="logo-option"
                          :class="{ active: settingStore.settings.noteLogoVariant === preset.id }"
                          type="button"
                          :title="$t(preset.descKey)"
                          @click="pickLogoVariant(preset.id)"
                        >
                          <span class="logo-option-art">
                            <NoteLogo :logo-style="preset.style" :variant="preset.id" :size="36" />
                          </span>
                          <span class="logo-option-name">{{ $t(preset.nameKey) }}</span>
                          <span class="logo-option-desc">{{ $t(preset.descKey) }}</span>
                        </button>
                      </div>
                      <p v-if="appIconHint" class="logo-icon-hint">{{ appIconHint }}</p>
                    </div>

                    <div class="row" data-setting-id="noteBorderWidth">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.noteBorderWidthTitle') }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, $t('settings.noteBorderWidthDesc'))"
                          @mouseleave="hideTip"
                        >?</span>
                      </div>
                      <div class="slider-wrap">
                        <input
                          type="range"
                          min="0"
                          max="10"
                          step="1"
                          :value="settingStore.settings.noteBorderWidth"
                          class="range"
                          :style="{ '--fill': `${(settingStore.settings.noteBorderWidth / 10) * 100}%` }"
                          @input="settingStore.updateSettings('noteBorderWidth', parseInt(($event.target as HTMLInputElement).value))"
                        />
                        <span class="slider-val">{{ settingStore.settings.noteBorderWidth }}px</span>
                      </div>
                    </div>
                  </div>
                </div>
              </div>
            </div>

            <!-- ==================== 侧栏与导航 ==================== -->
            <div v-if="activeCategory === 'sidebar'" class="settings-groups">
              <div class="group">
                <div class="group-label">{{ $t('settings.groupFileNav') }}</div>
                <div class="card">
                  <div class="row" data-setting-id="treeOrder">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.treeOrder') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.treeOrderDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="seg" role="radiogroup" :aria-label="$t('settings.treeOrder')">
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.treeOrder === 'folders' }"
                        type="button"
                        @click="settingStore.updateSettings('treeOrder', 'folders')"
                      >
                        <i class="i-mdi-folder-outline"></i>
                        <span>{{ $t('settings.treeOrderFolders') }}</span>
                      </button>
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.treeOrder === 'files' }"
                        type="button"
                        @click="settingStore.updateSettings('treeOrder', 'files')"
                      >
                        <i class="i-mdi-file-document-outline"></i>
                        <span>{{ $t('settings.treeOrderFiles') }}</span>
                      </button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="fileTreePinnedSection">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.fileTreePinnedSection') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.fileTreePinnedSectionDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.fileTreePinnedSection !== false }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.fileTreePinnedSection !== false"
                      @click="settingStore.updateSettings('fileTreePinnedSection', !settingStore.settings.fileTreePinnedSection)"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>

                  <div class="row" data-setting-id="pathClickAction">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.pathClickAction') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.pathClickActionDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="seg" role="radiogroup" :aria-label="$t('settings.pathClickAction')">
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.pathClickAction === 'copy' }"
                        type="button"
                        @click="settingStore.updateSettings('pathClickAction', 'copy')"
                      >
                        <i class="i-mdi-content-copy"></i>
                        <span>{{ $t('settings.pathClickCopy') }}</span>
                      </button>
                      <button
                        class="seg-btn"
                        :class="{ active: settingStore.settings.pathClickAction === 'reveal' }"
                        type="button"
                        @click="settingStore.updateSettings('pathClickAction', 'reveal')"
                      >
                        <i class="i-mdi-folder-open-outline"></i>
                        <span>{{ $t('settings.pathClickReveal') }}</span>
                      </button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="fileTreeFontSize">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.fileTreeFontSize') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.fileTreeFontSizeDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="slider-wrap">
                      <input
                        type="range"
                        min="11"
                        max="18"
                        step="0.5"
                        :value="settingStore.settings.fileTreeFontSize"
                        class="range"
                        :style="{ '--fill': `${((settingStore.settings.fileTreeFontSize - 11) / 7) * 100}%` }"
                        @input="settingStore.updateSettings('fileTreeFontSize', parseFloat(($event.target as HTMLInputElement).value))"
                      />
                      <span class="slider-val">{{ settingStore.settings.fileTreeFontSize }}px</span>
                    </div>
                  </div>

                  <div
                    v-if="!settingStore.settings.appLiquidGlass"
                    class="row"
                    data-setting-id="sidebarFollowNoteColor"
                  >
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.sidebarFollowNoteColor') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.sidebarFollowNoteColorDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.sidebarFollowNoteColor }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.sidebarFollowNoteColor"
                      @click="settingStore.updateSettings('sidebarFollowNoteColor', !settingStore.settings.sidebarFollowNoteColor)"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>

                  <div class="row" data-setting-id="sidebarLiquidGlass">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.sidebarLiquidGlass') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.sidebarLiquidGlassDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.sidebarLiquidGlass }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.sidebarLiquidGlass"
                      @click="settingStore.updateSettings('sidebarLiquidGlass', !settingStore.settings.sidebarLiquidGlass)"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>

                  <div
                    v-if="settingStore.settings.sidebarLiquidGlass"
                    class="row"
                    data-setting-id="sidebarLiquidGlassIntensity"
                  >
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.sidebarLiquidGlassIntensity') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.sidebarLiquidGlassIntensityDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="slider-wrap">
                      <input
                        class="slider"
                        type="range"
                        min="0"
                        max="100"
                        step="1"
                        :value="settingStore.settings.sidebarLiquidGlassIntensity"
                        @input="settingStore.updateSettings('sidebarLiquidGlassIntensity', Number(($event.target as HTMLInputElement).value))"
                      />
                      <span class="slider-val">{{ settingStore.settings.sidebarLiquidGlassIntensity }}%</span>
                    </div>
                  </div>

                  <div class="row" data-setting-id="sidebarColorLight">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.sidebarColorLight') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.sidebarColorLightDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                      <span class="row-value">
                        {{ settingStore.settings.sidebarColorLight ? settingStore.settings.sidebarColorLight.toUpperCase() : $t('colorPicker.default') }}
                      </span>
                    </div>
                    <div class="note-bg-grid">
                      <button
                        class="note-bg-chip note-bg-chip-none"
                        :class="{ active: !settingStore.settings.sidebarColorLight }"
                        type="button"
                        :title="$t('colorPicker.default')"
                        @click="settingStore.updateSettings('sidebarColorLight', '')"
                      >
                        <i class="i-mdi-close"></i>
                      </button>
                      <button
                        v-for="color in sidebarLightPresets"
                        :key="color"
                        class="note-bg-chip"
                        :class="{ active: settingStore.settings.sidebarColorLight.toLowerCase() === color.toLowerCase() }"
                        type="button"
                        :style="{ background: color }"
                        :title="color.toUpperCase()"
                        @click="settingStore.updateSettings('sidebarColorLight', color)"
                      ></button>
                      <label
                        class="note-bg-chip note-bg-chip-custom"
                        :class="{ active: isCustomSidebarColor(settingStore.settings.sidebarColorLight, sidebarLightPresets) }"
                        :title="$t('colorPicker.customColor')"
                      >
                        <i class="i-mdi-palette-outline"></i>
                        <input
                          type="color"
                          class="note-bg-input"
                          :value="settingStore.settings.sidebarColorLight || '#f5f6f8'"
                          @input="settingStore.updateSettings('sidebarColorLight', ($event.target as HTMLInputElement).value)"
                        />
                      </label>
                    </div>
                  </div>

                  <div class="row" data-setting-id="sidebarColorDark">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.sidebarColorDark') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.sidebarColorDarkDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                      <span class="row-value">
                        {{ settingStore.settings.sidebarColorDark ? settingStore.settings.sidebarColorDark.toUpperCase() : $t('colorPicker.default') }}
                      </span>
                    </div>
                    <div class="note-bg-grid">
                      <button
                        class="note-bg-chip note-bg-chip-none"
                        :class="{ active: !settingStore.settings.sidebarColorDark }"
                        type="button"
                        :title="$t('colorPicker.default')"
                        @click="settingStore.updateSettings('sidebarColorDark', '')"
                      >
                        <i class="i-mdi-close"></i>
                      </button>
                      <button
                        v-for="color in sidebarDarkPresets"
                        :key="color"
                        class="note-bg-chip"
                        :class="{ active: settingStore.settings.sidebarColorDark.toLowerCase() === color.toLowerCase() }"
                        type="button"
                        :style="{ background: color }"
                        :title="color.toUpperCase()"
                        @click="settingStore.updateSettings('sidebarColorDark', color)"
                      ></button>
                      <label
                        class="note-bg-chip note-bg-chip-custom"
                        :class="{ active: isCustomSidebarColor(settingStore.settings.sidebarColorDark, sidebarDarkPresets) }"
                        :title="$t('colorPicker.customColor')"
                      >
                        <i class="i-mdi-palette-outline"></i>
                        <input
                          type="color"
                          class="note-bg-input"
                          :value="settingStore.settings.sidebarColorDark || '#25262b'"
                          @input="settingStore.updateSettings('sidebarColorDark', ($event.target as HTMLInputElement).value)"
                        />
                      </label>
                    </div>
                  </div>
                </div>
              </div>

              <div class="group">
                <div class="group-label">{{ $t('settings.groupEdgePanel') }}</div>
                <div class="card">
                  <div class="row" data-setting-id="edgeEnabled">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.edgePanelEnable') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.edgeEnabledDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button
                      class="switch"
                      :class="{ on: settingStore.settings.edgeEnabled }"
                      type="button"
                      role="switch"
                      :aria-checked="settingStore.settings.edgeEnabled"
                      @click="settingStore.updateSettings('edgeEnabled', !settingStore.settings.edgeEnabled)"
                    >
                      <span class="switch-knob"></span>
                    </button>
                  </div>

                  <div class="edge-sub" :class="{ 'is-muted': !settingStore.settings.edgeEnabled }">
                    <div class="row" data-setting-id="edgePosition">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.edgePositionShort') }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, $t('settings.edgePositionDesc'))"
                          @mouseleave="hideTip"
                        >?</span>
                      </div>
                      <div class="seg" role="radiogroup" :aria-label="$t('settings.edgePositionShort')">
                        <button
                          v-for="pos in edgePositionOptions"
                          :key="pos.value"
                          class="seg-btn"
                          :class="{ active: settingStore.settings.edgePosition === pos.value }"
                          type="button"
                          @click="settingStore.updateSettings('edgePosition', pos.value)"
                        >{{ pos.label }}</button>
                      </div>
                    </div>

                    <div class="row" data-setting-id="edgeHoverShow">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.edgeHoverShow') }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, $t('settings.edgeHoverShowDesc'))"
                          @mouseleave="hideTip"
                        >?</span>
                      </div>
                      <button
                        class="switch"
                        :class="{ on: settingStore.settings.edgeHoverShow }"
                        type="button"
                        role="switch"
                        :aria-checked="settingStore.settings.edgeHoverShow"
                        @click="settingStore.updateSettings('edgeHoverShow', !settingStore.settings.edgeHoverShow)"
                      >
                        <span class="switch-knob"></span>
                      </button>
                    </div>

                    <div class="row" data-setting-id="edgeAutoHide">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.edgeAutoHideShort') }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, $t('settings.edgeAutoHideDesc'))"
                          @mouseleave="hideTip"
                        >?</span>
                      </div>
                      <button
                        class="switch"
                        :class="{ on: settingStore.settings.edgeAutoHide }"
                        type="button"
                        role="switch"
                        :aria-checked="settingStore.settings.edgeAutoHide"
                        @click="settingStore.updateSettings('edgeAutoHide', !settingStore.settings.edgeAutoHide)"
                      >
                        <span class="switch-knob"></span>
                      </button>
                    </div>

                    <div class="row" data-setting-id="edgeCopyOnSelect">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.edgeCopyOnSelect') }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, $t('settings.edgeCopyOnSelectDesc'))"
                          @mouseleave="hideTip"
                        >?</span>
                      </div>
                      <button
                        class="switch"
                        :class="{ on: settingStore.settings.edgeCopyOnSelect }"
                        type="button"
                        role="switch"
                        :aria-checked="settingStore.settings.edgeCopyOnSelect"
                        @click="settingStore.updateSettings('edgeCopyOnSelect', !settingStore.settings.edgeCopyOnSelect)"
                      >
                        <span class="switch-knob"></span>
                      </button>
                    </div>

                    <div class="row" data-setting-id="edgeWidth">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.edgeWidthShort') }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, $t('settings.edgeWidthDesc'))"
                          @mouseleave="hideTip"
                        >?</span>
                      </div>
                      <div class="slider-wrap">
                        <input
                          type="range"
                          min="220"
                          max="640"
                          step="10"
                          :value="settingStore.settings.edgeWidth"
                          class="range"
                          :style="{ '--fill': `${((settingStore.settings.edgeWidth - 220) / 420) * 100}%` }"
                          @input="settingStore.updateSettings('edgeWidth', parseInt(($event.target as HTMLInputElement).value))"
                        />
                        <span class="slider-val">{{ settingStore.settings.edgeWidth }}px</span>
                      </div>
                    </div>

                    <div class="edge-strip-panel" :class="{ 'is-muted': !settingStore.settings.edgeHoverShow }">
                      <button class="collapse-head" type="button" @click="edgeStripOpen = !edgeStripOpen">
                        <span>{{ $t('settings.groupEdgeStrip') }}</span>
                        <span class="collapse-meta">
                          <i :class="edgeStripOpen ? 'i-mdi-chevron-up' : 'i-mdi-chevron-down'"></i>
                        </span>
                      </button>
                      <div v-if="edgeStripOpen" class="collapse-body">
                        <div class="row" data-setting-id="edgeTriggerSpan">
                          <div class="row-left">
                            <span class="row-title">{{ $t('settings.edgeTriggerSpan') }}</span>
                            <span
                              class="tip"
                              @mouseenter="showTip($event, $t('settings.edgeTriggerSpanDesc'))"
                              @mouseleave="hideTip"
                            >?</span>
                          </div>
                          <div class="slider-wrap">
                            <input
                              type="range"
                              min="10"
                              max="100"
                              step="5"
                              :value="settingStore.settings.edgeTriggerSpan"
                              class="range"
                              :style="{ '--fill': `${((settingStore.settings.edgeTriggerSpan - 10) / 90) * 100}%` }"
                              @input="settingStore.updateSettings('edgeTriggerSpan', parseInt(($event.target as HTMLInputElement).value))"
                            />
                            <span class="slider-val">{{ settingStore.settings.edgeTriggerSpan }}%</span>
                          </div>
                        </div>

                        <div class="row" data-setting-id="edgeStripWidth">
                          <div class="row-left">
                            <span class="row-title">{{ $t('settings.edgeStripWidth') }}</span>
                            <span
                              class="tip"
                              @mouseenter="showTip($event, $t('settings.edgeStripWidthDesc'))"
                              @mouseleave="hideTip"
                            >?</span>
                          </div>
                          <div class="slider-wrap">
                            <input
                              type="range"
                              min="3"
                              max="16"
                              step="1"
                              :value="settingStore.settings.edgeStripWidth"
                              class="range"
                              :style="{ '--fill': `${((settingStore.settings.edgeStripWidth - 3) / 13) * 100}%` }"
                              @input="settingStore.updateSettings('edgeStripWidth', parseInt(($event.target as HTMLInputElement).value))"
                            />
                            <span class="slider-val">{{ settingStore.settings.edgeStripWidth }}px</span>
                          </div>
                        </div>

                        <div class="row" data-setting-id="edgeStripColor">
                          <div class="row-left">
                            <span class="row-title">{{ $t('settings.edgeStripColor') }}</span>
                            <span
                              class="tip"
                              @mouseenter="showTip($event, $t('settings.edgeStripColorDesc'))"
                              @mouseleave="hideTip"
                            >?</span>
                            <span class="row-value">{{ settingStore.settings.edgeStripColor.toUpperCase() }}</span>
                          </div>
                          <div class="note-bg-grid">
                            <button
                              v-for="color in edgeStripPresets"
                              :key="color"
                              class="note-bg-chip"
                              :class="{ active: settingStore.settings.edgeStripColor.toLowerCase() === color.toLowerCase() }"
                              type="button"
                              :style="{ background: color }"
                              :title="color"
                              @click="settingStore.updateSettings('edgeStripColor', color)"
                            ></button>
                            <label class="note-bg-chip note-bg-chip-custom" :title="$t('colorPicker.customColor')">
                              <i class="i-mdi-palette-outline"></i>
                              <input
                                type="color"
                                class="note-bg-input"
                                :value="settingStore.settings.edgeStripColor"
                                @change="settingStore.updateSettings('edgeStripColor', ($event.target as HTMLInputElement).value)"
                              />
                            </label>
                          </div>
                        </div>
                      </div>
                    </div>
                  </div>
                </div>
              </div>
            </div>

            <!-- ==================== AI 助手 ==================== -->
            <div v-if="activeCategory === 'ai'" class="settings-groups">
              <div class="group">
                <div class="group-label">{{ $t('settings.groupModelApi') }}</div>
                <div class="card">
                  <div class="row" data-setting-id="aiUrl">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.aiUrl') }}</span>
                    </div>
                    <input
                      type="text"
                      class="input compact"
                      :value="settingStore.settings.aiUrl"
                      placeholder="https://api.deepseek.com/chat/completions"
                      spellcheck="false"
                      @change="settingStore.updateSettings('aiUrl', ($event.target as HTMLInputElement).value)"
                    />
                  </div>

                  <div class="row" data-setting-id="aiKey">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.aiKey') }}</span>
                    </div>
                    <input
                      type="password"
                      class="input compact"
                      :value="settingStore.settings.aiKey"
                      placeholder="sk-..."
                      @change="settingStore.updateSettings('aiKey', ($event.target as HTMLInputElement).value)"
                    />
                  </div>

                  <div class="row row-col ai-model-row" data-setting-id="aiModel">
                    <div class="ai-model-top">
                      <div class="row-left">
                        <span class="row-title">{{ $t('settings.aiModel') }}</span>
                        <span v-if="aiModels.length > 0 && !aiModelsError" class="ai-inline-hint">
                          {{ $t('settings.aiModelsCount', { count: aiModels.length }) }}
                        </span>
                      </div>
                      <div class="row-actions">
                        <input
                          type="text"
                          class="input compact"
                          :value="settingStore.settings.aiModel"
                          placeholder="deepseek-v4-flash"
                          spellcheck="false"
                          @focus="aiModels.length > 0 && (aiModelsOpen = true)"
                          @input="handleAiModelInput"
                          @keydown.enter="aiModelsOpen = false"
                          @keydown.escape="aiModelsOpen = false"
                        />
                        <button
                          class="btn"
                          type="button"
                          :disabled="aiModelsLoading"
                          @click="handleFetchAiModels"
                        >
                          <i :class="aiModelsLoading ? 'i-mdi-loading ai-spin' : 'i-mdi-refresh'"></i>
                          <span>{{ aiModelsLoading ? $t('settings.aiFetchingModels') : $t('settings.aiFetchModels') }}</span>
                        </button>
                      </div>
                    </div>

                    <div v-if="aiModelsError" class="ai-feedback is-error">
                      <i class="i-mdi-alert-circle-outline"></i>
                      <span>{{ aiModelsError }}</span>
                    </div>

                    <div v-if="aiModelsOpen && aiModels.length > 0" class="ai-model-picker">
                      <div v-if="filteredAiModels.length === 0" class="ai-model-empty">
                        {{ $t('settings.aiModelsNoMatch') }}
                      </div>
                      <button
                        v-for="modelId in filteredAiModels"
                        :key="modelId"
                        type="button"
                        class="ai-model-option"
                        :class="{ 'is-selected': settingStore.settings.aiModel === modelId }"
                        @click="selectAiModel(modelId)"
                      >
                        <span class="ai-model-option-name">{{ modelId }}</span>
                        <i v-if="settingStore.settings.aiModel === modelId" class="i-mdi-check"></i>
                      </button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="aiTest">
                    <div class="row-left ai-test-left">
                      <span class="row-title">{{ $t('settings.aiTestTitle') }}</span>
                      <span
                        v-if="aiTestResult"
                        class="ai-test-status"
                        :class="aiTestResult.ok ? 'is-ok' : 'is-error'"
                      >
                        <i :class="aiTestResult.ok ? 'i-mdi-check-circle-outline' : 'i-mdi-alert-circle-outline'"></i>
                        <span>{{ aiTestResult.message }}</span>
                      </span>
                    </div>
                    <button
                      class="btn"
                      type="button"
                      :disabled="aiTesting"
                      @click="handleTestAiConnection"
                    >
                      <i :class="aiTesting ? 'i-mdi-loading ai-spin' : 'i-mdi-connection'"></i>
                      <span>{{ aiTesting ? $t('settings.aiTesting') : $t('settings.aiTestBtn') }}</span>
                    </button>
                  </div>

                  <div class="row" data-setting-id="aiBaiduKey">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.aiBaiduKey') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.aiBaiduKeyDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="row-actions">
                      <input
                        type="password"
                        class="input compact"
                        :value="settingStore.settings.baiduSearchKey"
                        :placeholder="$t('settings.aiBaiduKeyPlaceholder')"
                        @change="settingStore.updateSettings('baiduSearchKey', ($event.target as HTMLInputElement).value)"
                      />
                      <button class="link-btn" type="button" @click="openBaiduKeyPage">
                        <i class="i-mdi-open-in-new"></i>
                        <span>{{ $t('settings.aiGetBaiduKey') }}</span>
                      </button>
                    </div>
                  </div>
                </div>
              </div>

              <div class="group">
                <div class="group-label">{{ $t('settings.groupMyAssistants') }}</div>
                <div class="card">
                  <div class="row">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.aiTemplateAssistants') }}</span>
                    </div>
                    <div class="template-assistants">
                      <button
                        v-for="(template, index) in defaultAssistants"
                        :key="template.id"
                        class="template-assistant-chip"
                        type="button"
                        @click="handleTemplateClick(template)"
                      >
                        <i :class="templateIcons[index % templateIcons.length]"></i>
                        <span>{{ template.name }}</span>
                      </button>
                    </div>
                  </div>

                  <div class="row row-col" data-setting-id="aiMyAssistants">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.aiMyAssistants') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.assistantOrderHint'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div ref="assistantsListRef" class="user-assistants">
                      <div
                        v-for="assistant in userAssistants"
                        :key="assistant.id"
                        :data-assistant-id="assistant.id"
                        class="assistant-card"
                        :class="{
                          'is-dragging': draggingAssistantId === assistant.id,
                          'is-drag-over': dragOverAssistantId === assistant.id,
                        }"
                        @pointerdown="onAssistantCardPointerDown($event, assistant)"
                      >
                        <span class="assistant-grip" :title="$t('settings.dragToSort')">
                          <i class="i-mdi-drag-vertical"></i>
                        </span>
                        <div class="assistant-avatar">
                          <i class="i-mdi-face-agent"></i>
                        </div>
                        <div class="assistant-info">
                          <div class="assistant-name">
                            <span class="assistant-name-text">{{ assistant.name }}</span>
                            <span v-if="assistant.searchEnabled" class="assistant-chip">
                              <i class="i-mdi-web"></i>{{ $t('assistant.searchChip') }}
                            </span>
                          </div>
                          <div class="assistant-preview">{{ getPromptPreview(assistant.prompt) }}</div>
                        </div>
                        <div class="assistant-actions">
                          <button
                            class="action-btn search-btn"
                            :class="{ active: assistant.searchEnabled }"
                            type="button"
                            :title="assistant.searchEnabled ? t('assistant.searchOn') : t('assistant.searchOff')"
                            @click="handleToggleSearch(assistant)"
                          >
                            <i class="i-mdi-web"></i>
                          </button>
                          <button class="action-btn edit-btn" type="button" @click="handleEditAssistant(assistant)">
                            <i class="i-mdi-pencil"></i>
                          </button>
                          <button class="action-btn delete-btn" type="button" @click="handleDeleteAssistant(assistant)">
                            <i class="i-mdi-delete"></i>
                          </button>
                        </div>
                      </div>
                      <button class="add-assistant-btn" type="button" @click="handleAddAssistant">
                        <i class="i-mdi-plus"></i>
                        <span>{{ $t('settings.addAssistant') }}</span>
                      </button>
                    </div>
                  </div>
                </div>
              </div>

              <div class="group">
                <div class="group-label">{{ $t('settings.groupSystem') }}</div>
                <div class="card">
                  <div class="row" data-setting-id="fdaTitle">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.fdaTitle') }}</span>
                      <span
                        class="pill fda-badge"
                        :class="{
                          ok: fdaInfo?.granted,
                          warn: fdaPolling && !fdaInfo?.granted,
                        }"
                      >
                        <i :class="fdaInfo?.granted ? 'i-mdi-shield-check' : 'i-mdi-shield-alert-outline'"></i>
                        {{ fdaStateText() }}
                      </span>
                      <span
                        v-if="fdaInfo"
                        class="fda-probes"
                      >
                        <span
                          v-for="p in fdaInfo.probes"
                          :key="p.path"
                          class="fda-probe"
                          :class="`is-${p.result}`"
                          :title="p.path"
                        ></span>
                      </span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, fdaTipText)"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="row-actions">
                      <button class="btn primary" type="button" @click="openFdaSettings">
                        <i class="i-mdi-cog-outline"></i>
                        <span>{{ $t('settings.fdaOpenSettings') }}</span>
                      </button>
                      <button class="btn" type="button" :title="$t('settings.fdaRestart')" @click="restartApp">
                        <i class="i-mdi-restart"></i>
                        <span>{{ $t('settings.fdaRestart') }}</span>
                      </button>
                      <button class="icon-btn" type="button" :title="$t('settings.fdaRecheck')" @click="checkFullDiskAccess">
                        <i class="i-mdi-refresh"></i>
                      </button>
                      <button class="icon-btn" type="button" :title="fdaPathText || $t('settings.fdaReveal')" @click="revealAppInFinder">
                        <i class="i-mdi-apple-finder"></i>
                      </button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="skillSync">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.skillSync') }}</span>
                      <span
                        v-if="skillSync"
                        class="pill"
                        :class="{ ok: skillLinkedCount > 0 }"
                      >{{ skillLinkedCount }}/{{ skillSync.targets.length }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.skillSyncDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <button class="btn" type="button" @click="skillExpanded = !skillExpanded">
                      <i class="i-mdi-link-variant"></i>
                      <span>{{ $t('settings.skillManage', { linked: skillLinkedCount, total: skillSync?.targets.length ?? 0 }) }}</span>
                      <i :class="skillExpanded ? 'i-mdi-chevron-up' : 'i-mdi-chevron-down'"></i>
                    </button>
                  </div>

                  <div v-if="skillExpanded" class="skill-panel">
                    <div v-if="skillSync" class="skill-sync-list">
                      <div v-for="target in skillSync.targets" :key="target.key" class="skill-sync-row">
                        <div class="skill-sync-main">
                          <div class="skill-sync-name">
                            <span>{{ target.label }}</span>
                            <span class="skill-sync-state" :class="`is-${target.state}`">
                              {{ skillStateLabel(target.state) }}
                            </span>
                          </div>
                          <div class="skill-sync-path" :title="target.path">{{ prettyPath(target.path) }}</div>
                          <div v-if="target.state === 'foreign' && target.detail" class="skill-sync-hint">
                            → {{ prettyPath(target.detail) }}
                          </div>
                        </div>
                        <button
                          v-if="target.state === 'linked'"
                          class="skill-sync-btn is-linked"
                          type="button"
                          :disabled="!!skillBusyKey"
                          @click="handleSkillUnlink(target)"
                        >
                          <i class="i-mdi-link-off"></i>
                          <span>{{ skillBusyKey === target.key ? '…' : $t('settings.skillUnlink') }}</span>
                        </button>
                        <button
                          v-else
                          class="skill-sync-btn"
                          type="button"
                          :disabled="!!skillBusyKey || !skillSync.sourceExists"
                          @click="handleSkillLink(target)"
                        >
                          <i class="i-mdi-link-variant"></i>
                          <span>{{ skillBusyKey === target.key ? '…' : $t('settings.skillLink') }}</span>
                        </button>
                      </div>
                    </div>
                    <div v-else class="skill-sync-empty">
                      {{ skillLoadError || $t('settings.skillSyncLoading') }}
                    </div>

                    <div class="skill-sync-source" :class="{ 'is-missing': skillSync && !skillSync.sourceExists }">
                      <i class="i-mdi-file-document-outline"></i>
                      <span>{{ skillSync && !skillSync.sourceExists ? $t('settings.skillSourceMissing') : $t('settings.skillSource') }}</span>
                      <span class="skill-sync-source-path">{{ prettyPath(skillSync?.source || '') }}</span>
                    </div>
                  </div>
                </div>
              </div>
            </div>

            <!-- ==================== 云同步 ==================== -->
            <div v-if="activeCategory === 'sync'" class="settings-groups">
              <WebdavSettings />
            </div>

            <!-- ==================== 快捷键 ==================== -->
            <section v-if="activeCategory === 'shortcuts'" class="settings-groups">
              <div v-for="group in shortcutGroups" :key="group.key" class="group">
                <div class="group-label">{{ group.label }}</div>
                <div class="card">
                  <template v-for="key in group.keys" :key="key">
                    <div
                      class="row shortcut-row"
                      :class="{ recording: recordingKey === key }"
                      :data-setting-id="`shortcut-${key}`"
                      @click="startRecording(key)"
                    >
                      <div class="row-left">
                        <span class="row-title">{{ shortcutLabels[key] }}</span>
                        <span
                          class="tip"
                          @mouseenter="showTip($event, shortcutDescs[key])"
                          @mouseleave="hideTip"
                        >?</span>
                      </div>
                      <div class="shortcut-value">
                        <span v-if="recordingKey === key" class="recording-text">{{ $t('settings.recording') }}</span>
                        <span v-else-if="!settingStore.settings.shortcuts[key]" class="kbd kbd-empty">
                          {{ $t('settings.shortcutEmpty') }}
                        </span>
                        <span v-else class="kbd">{{ settingStore.settings.shortcuts[key] }}</span>
                        <button
                          v-if="recordingKey !== key && settingStore.settings.shortcuts[key] !== DEFAULT_SHORTCUTS[key]"
                          class="icon-btn"
                          type="button"
                          :title="$t('settings.shortcutReset')"
                          @click.stop="resetShortcut(key, $event)"
                        >
                          <i class="i-mdi-restore"></i>
                        </button>
                        <button
                          v-if="recordingKey !== key && settingStore.settings.shortcuts[key]"
                          class="icon-btn"
                          type="button"
                          :title="$t('settings.shortcutClear')"
                          @click.stop="clearShortcut(key, $event)"
                        >
                          <i class="i-mdi-close-circle"></i>
                        </button>
                        <i v-if="recordingKey !== key" class="i-mdi-pencil edit-icon"></i>
                      </div>
                    </div>

                    <template v-if="key === 'pin'">
                      <div class="row shortcut-scope-row" data-setting-id="shortcut-pinScope">
                        <div class="row-left">
                          <span class="row-title">{{ $t('settings.pinScope') }}</span>
                          <span
                            class="tip"
                            @mouseenter="showTip($event, $t('settings.pinScopeDesc'))"
                            @mouseleave="hideTip"
                          >?</span>
                        </div>
                        <div class="seg" role="radiogroup" :aria-label="$t('settings.pinScope')">
                          <button
                            class="seg-btn"
                            :class="{ active: settingStore.settings.pinShortcutScope === 'global' }"
                            type="button"
                            @click="setPinScope('global')"
                          >{{ $t('settings.pinScopeGlobal') }}</button>
                          <button
                            class="seg-btn"
                            :class="{ active: settingStore.settings.pinShortcutScope === 'app' }"
                            type="button"
                            @click="setPinScope('app')"
                          >{{ $t('settings.pinScopeApp') }}</button>
                        </div>
                      </div>
                      <div class="row shortcut-scope-row" data-setting-id="shortcut-pinOffBehavior">
                        <div class="row-left">
                          <span class="row-title">{{ $t('settings.pinOffBehavior') }}</span>
                          <span
                            class="tip"
                            @mouseenter="showTip($event, $t('settings.pinOffBehaviorDesc'))"
                            @mouseleave="hideTip"
                          >?</span>
                        </div>
                        <div class="seg" role="radiogroup" :aria-label="$t('settings.pinOffBehavior')">
                          <button
                            class="seg-btn"
                            :class="{ active: settingStore.settings.pinOffBehavior === 'show' }"
                            type="button"
                            @click="setPinOffBehavior('show')"
                          >{{ $t('settings.pinOffKeepShow') }}</button>
                          <button
                            class="seg-btn"
                            :class="{ active: settingStore.settings.pinOffBehavior === 'hide' }"
                            type="button"
                            @click="setPinOffBehavior('hide')"
                          >{{ $t('settings.pinOffHide') }}</button>
                        </div>
                      </div>
                    </template>
                  </template>
                </div>
              </div>

              <div class="shortcut-footer">
                <p v-if="recordingKey" class="recording-hint">{{ $t('settings.recordingHint') }}</p>
                <button class="btn" type="button" @click="resetAllShortcuts">
                  <i class="i-mdi-restore"></i>
                  <span>{{ $t('settings.shortcutResetAll') }}</span>
                </button>
              </div>
            </section>

            <!-- ==================== 关于 ==================== -->
            <div v-if="activeCategory === 'about'" class="settings-groups">
              <div class="group">
                <div class="card">
                  <div class="row about-hero" data-setting-id="checkUpdate">
                    <div class="about-brand">
                      <NoteLogo
                        :logo-style="settingStore.settings.noteLogoStyle"
                        :variant="settingStore.settings.noteLogoVariant"
                        :size="38"
                      />
                      <div class="about-brand-text">
                        <span class="about-name">MaikNote <span class="about-ver">v{{ currentVersion }}</span></span>
                        <span class="row-meta">{{ $t('settings.appTagline') }}</span>
                      </div>
                    </div>
                    <button class="btn primary" type="button" :disabled="checkLoading" @click="checkForUpdates">
                      <i v-if="checkLoading" class="i-mdi-loading spin"></i>
                      <i v-else class="i-mdi-update"></i>
                      <span>{{ $t('settings.checkUpdate') }}</span>
                    </button>
                  </div>

                  <div v-if="updateAvailable" class="row update-row update-available">
                    <div class="update-info">
                      <i v-if="downloadState === 'downloading'" class="i-mdi-loading spin"></i>
                      <i v-else class="i-mdi-update"></i>
                      <span v-if="downloadState === 'downloading'">{{ $t('settings.downloading', { progress: downloadProgress }) }}</span>
                      <span v-else>{{ $t('settings.updateAvailable', { version: latestVersion }) }}</span>
                    </div>
                    <button class="btn primary" type="button" :disabled="downloadState === 'downloading'" @click="downloadAndInstall">
                      <i v-if="downloadState === 'downloading'" class="i-mdi-loading spin"></i>
                      <i v-else class="i-mdi-download"></i>
                      <span v-if="downloadState === 'downloading'">{{ downloadProgress }}%</span>
                      <span v-else>{{ $t('settings.installUpdate') }}</span>
                    </button>
                  </div>

                  <div v-if="checkError" class="row update-row update-error">
                    <div class="update-info">
                      <i class="i-mdi-alert-circle-outline"></i>
                      <span>{{ checkError }}</span>
                    </div>
                  </div>

                  <div v-if="!updateAvailable && !checkError && latestVersion && !checkLoading" class="row update-row update-latest">
                    <div class="update-info">
                      <i class="i-mdi-check-circle-outline"></i>
                      <span>{{ $t('settings.upToDate', { version: latestVersion }) }}</span>
                    </div>
                  </div>

                  <div class="row" data-setting-id="updateCheckFrequency">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.updateCheckFrequency') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.updateCheckFrequencyDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="seg" role="radiogroup" :aria-label="$t('settings.updateCheckFrequency')">
                      <button
                        v-for="opt in updateCheckFrequencyOptions"
                        :key="opt.value"
                        class="seg-btn"
                        :class="{ active: settingStore.settings.updateCheckFrequency === opt.value }"
                        type="button"
                        @click="settingStore.updateSettings('updateCheckFrequency', opt.value)"
                      >{{ opt.label }}</button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="updateSource">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.updateSource') }}</span>
                      <span
                        class="tip"
                        @mouseenter="showTip($event, $t('settings.updateSourceDesc'))"
                        @mouseleave="hideTip"
                      >?</span>
                    </div>
                    <div class="seg" role="radiogroup" :aria-label="$t('settings.updateSource')">
                      <button
                        v-for="opt in updateSourceOptions"
                        :key="opt.value"
                        class="seg-btn"
                        :class="{ active: settingStore.settings.updateSource === opt.value }"
                        :title="opt.title"
                        type="button"
                        @click="settingStore.updateSettings('updateSource', opt.value)"
                      >{{ opt.label }}</button>
                    </div>
                  </div>

                  <div class="row" data-setting-id="userGuide">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.userGuide') }}</span>
                    </div>
                    <button class="btn" type="button" @click="openUserGuide">
                      <i class="i-mdi-book-open-variant"></i>
                      <span>{{ $t('settings.open') }}</span>
                      <i class="i-mdi-chevron-right"></i>
                    </button>
                  </div>

                  <div class="row" data-setting-id="resetOnboarding">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.resetOnboarding') }}</span>
                      <span class="row-desc">{{ $t('settings.resetOnboardingDesc') }}</span>
                    </div>
                    <button class="btn" type="button" @click="resetOnboarding">
                      <i class="i-mdi-restart"></i>
                      <span>{{ $t('settings.resetOnboardingBtn') }}</span>
                    </button>
                  </div>

                  <div class="row" data-setting-id="versionTags">
                    <div class="row-left">
                      <span class="row-title">{{ $t('settings.versionTags') }}</span>
                    </div>
                    <a
                      :href="tagsUrl"
                      target="_blank"
                      rel="noreferrer"
                      class="btn link-btn-filled"
                      @click.prevent="openExternalUrl(tagsUrl)"
                    >
                      <i class="i-mdi-tag-outline"></i>
                      <span>{{ $t('settings.versionTags') }}</span>
                      <i class="i-mdi-open-in-new"></i>
                    </a>
                  </div>
                </div>
              </div>

              <div class="group">
                <div class="group-label">{{ $t('settings.ipAssistantTitle') }}</div>
                <div class="card ip-card">
                  <p class="ip-card-desc">{{ $t('settings.ipAssistantDesc') }}</p>
                  <div class="ip-card-links">
                    <a
                      class="ip-card-link"
                      :href="ipApiUrlEffective"
                      target="_blank"
                      rel="noreferrer"
                      @click.prevent="openExternalUrl(ipApiUrlEffective)"
                    >
                      <i class="i-mdi-link-variant"></i>
                      <span class="ip-card-label">{{ $t('settings.ipAssistantApi') }}</span>
                      <code class="ip-card-url">{{ ipApiUrlEffective }}</code>
                      <i class="i-mdi-open-in-new ip-card-open"></i>
                    </a>
                    <a
                      class="ip-card-link"
                      :href="ipProjectUrl"
                      target="_blank"
                      rel="noreferrer"
                      @click.prevent="openExternalUrl(ipProjectUrl)"
                    >
                      <i class="i-mdi-docker"></i>
                      <span class="ip-card-label">{{ $t('settings.ipAssistantProject') }}</span>
                      <code class="ip-card-url">{{ ipProjectUrl }}</code>
                      <i class="i-mdi-open-in-new ip-card-open"></i>
                    </a>
                  </div>
                </div>
              </div>

              <div class="group">
                <div class="card privacy-card" data-setting-id="privacyTitle">
                  <div class="privacy-head">
                    <i class="i-mdi-shield-check-outline"></i>
                    <span>{{ $t('settings.privacyTitle') }}</span>
                    <button class="privacy-more" type="button" @click="privacyDialogVisible = true">
                      <span>{{ $t('settings.privacyReadMore') }}</span>
                      <i class="i-mdi-chevron-right"></i>
                    </button>
                  </div>
                  <PrivacyPledge />
                </div>
              </div>
            </div>
          </template>
        </div>
      </main>
    </div>

    <!-- 悬浮提示 -->
    <div
      v-if="tip.visible"
      class="settings-tooltip"
      :style="{ left: `${tip.left}px`, top: `${tip.top}px` }"
    >{{ tip.text }}</div>

    <!-- 隐私说明：关于页里摊开看的完整版 -->
    <PrivacyDialog v-model="privacyDialogVisible" />

    <AssistantEditor
      v-model="assistantEditorVisible"
      :assistant="editingAssistant"
      @save="handleSaveAssistant"
    />
  </div>
</template>

<style scoped>
/* ============================================
   设置页皮肤（左侧竖向导航 + 紧凑 macOS 风格）
   ============================================ */

.settings-page {
  /* ---- 页面级令牌（浅色） ---- */
  --st-bg: #f5f5f7;
  --st-sidebar: #ececef;
  --st-text: #1d1d1f;
  --st-text-dim: rgba(29, 29, 31, 0.62);
  --st-text-soft: rgba(29, 29, 31, 0.42);
  --st-accent: #007aff;
  --st-accent-2: #0a84ff;
  --st-accent-soft: rgba(0, 122, 255, 0.12);
  --st-accent-line: rgba(0, 122, 255, 0.28);
  --st-panel: #ffffff;
  --st-chip: #ffffff;
  --st-panel-border: rgba(0, 0, 0, 0.07);
  --st-divider: rgba(0, 0, 0, 0.065);
  --st-row-line: rgba(0, 0, 0, 0.065);
  --st-sunken: rgba(120, 120, 128, 0.12);
  --st-track: rgba(120, 120, 128, 0.28);
  --st-hover: rgba(0, 0, 0, 0.045);
  --st-danger: #ff3b30;
  --st-danger-soft: rgba(255, 59, 48, 0.12);
  --st-danger-line: rgba(255, 59, 48, 0.32);
  --st-success: #34c759;
  --st-warning: #ff9500;
  --st-shadow: 0 1px 2px rgba(0, 0, 0, 0.05);

  position: relative;
  width: 100%;
  height: 100%;
  border-radius: 16px;
  overflow: hidden;
  outline: none;
  color: var(--st-text);
  background: var(--st-bg);
}

/* ---- 页面级令牌（深色） ---- */
.settings-page.is-dark {
  color-scheme: dark;
  --st-bg: #1e1e20;
  --st-sidebar: #252528;
  --st-text: #f2f2f7;
  --st-text-dim: rgba(235, 235, 245, 0.64);
  --st-text-soft: rgba(235, 235, 245, 0.4);
  --st-accent: #0a84ff;
  --st-accent-2: #409cff;
  --st-accent-soft: rgba(10, 132, 255, 0.2);
  --st-accent-line: rgba(10, 132, 255, 0.34);
  --st-panel: #2c2c30;
  --st-chip: #3a3a3c;
  --st-panel-border: rgba(255, 255, 255, 0.08);
  --st-divider: rgba(255, 255, 255, 0.07);
  --st-row-line: rgba(255, 255, 255, 0.07);
  --st-sunken: rgba(255, 255, 255, 0.09);
  --st-track: rgba(255, 255, 255, 0.22);
  --st-hover: rgba(255, 255, 255, 0.06);
  --st-danger-soft: rgba(255, 69, 58, 0.18);
  --st-danger-line: rgba(255, 69, 58, 0.38);
  --st-shadow: 0 1px 2px rgba(0, 0, 0, 0.35);
}

.settings-shell {
  display: flex;
  width: 100%;
  height: 100%;
}

/* ============ 左侧竖向导航 ============ */
.settings-sidebar {
  width: 192px;
  flex: 0 0 192px;
  display: flex;
  flex-direction: column;
  padding: 12px 10px 10px;
  background: var(--st-sidebar);
  border-right: 1px solid var(--st-divider);
  min-height: 0;
}

.sidebar-top {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 2px 4px 12px;
  min-height: 30px;
}

.back-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  border: none;
  border-radius: 7px;
  background: var(--st-sunken);
  color: var(--st-text-dim);
  cursor: pointer;
  flex-shrink: 0;
  transition: background var(--duration-fast) var(--ease-out), color var(--duration-fast) var(--ease-out);
}

.back-btn:hover {
  background: var(--st-hover);
  color: var(--st-text);
}

.back-btn:active {
  transform: scale(0.94);
}

.back-btn i {
  font-size: 16px;
}

.sidebar-title {
  font-size: 13px;
  font-weight: 600;
  color: var(--st-text);
  letter-spacing: 0.01em;
}

.sidebar-search {
  position: relative;
  margin-bottom: 10px;
}

.sidebar-search > i {
  position: absolute;
  left: 8px;
  top: 50%;
  transform: translateY(-50%);
  font-size: 14px;
  color: var(--st-text-soft);
  pointer-events: none;
}

.sidebar-search input {
  width: 100%;
  height: 28px;
  padding: 0 24px 0 27px;
  border-radius: 7px;
  border: 1px solid var(--st-panel-border);
  background: var(--st-panel);
  color: var(--st-text);
  font-size: 12px;
  outline: none;
  transition: border-color var(--duration-fast), box-shadow var(--duration-fast);
}

.sidebar-search input::placeholder {
  color: var(--st-text-soft);
}

.sidebar-search input:focus {
  border-color: var(--st-accent);
  box-shadow: 0 0 0 2px var(--st-accent-soft);
}

.search-clear {
  position: absolute;
  right: 4px;
  top: 50%;
  transform: translateY(-50%);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  padding: 0;
  border: none;
  background: transparent;
  color: var(--st-text-soft);
  cursor: pointer;
}

.search-clear:hover {
  color: var(--st-text);
}

.settings-nav {
  display: flex;
  flex-direction: column;
  gap: 2px;
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 0;
}

.nav-item {
  display: flex;
  align-items: center;
  gap: 9px;
  width: 100%;
  padding: 7px 10px;
  border: none;
  border-radius: 8px;
  background: transparent;
  color: var(--st-text-dim);
  font-size: 12.5px;
  font-weight: 500;
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out), color var(--duration-fast) var(--ease-out);
}

.nav-item:hover {
  background: var(--st-hover);
  color: var(--st-text);
}

.nav-item.active {
  background: var(--st-accent);
  color: #ffffff;
}

.nav-item i {
  font-size: 15px;
  flex-shrink: 0;
  opacity: 0.88;
}

.nav-item span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.nav-badge {
  margin-left: auto;
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--st-success);
  flex-shrink: 0;
}

.nav-item.active .nav-badge {
  background: #ffffff;
}

.sidebar-foot {
  padding-top: 8px;
  border-top: 1px solid var(--st-divider);
}

.about-entry {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  width: 100%;
  padding: 7px 10px;
  border: none;
  border-radius: 8px;
  background: transparent;
  color: var(--st-text-dim);
  font-size: 12px;
  cursor: pointer;
  text-align: left;
  transition: background var(--duration-fast), color var(--duration-fast);
}

.about-entry:hover {
  background: var(--st-hover);
  color: var(--st-text);
}

.about-entry.active {
  background: var(--st-accent);
  color: #ffffff;
}

.about-entry-main {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.about-entry-main i {
  font-size: 15px;
  flex-shrink: 0;
}

.about-entry-main span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.about-entry-ver {
  font-size: 11px;
  opacity: 0.72;
  flex-shrink: 0;
  font-variant-numeric: tabular-nums;
}

/* ============ 右侧主内容 ============ */
.settings-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  background: var(--st-bg);
}

.main-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 12px;
  padding: 18px 24px 12px;
  flex-shrink: 0;
  user-select: none;
  -webkit-user-select: none;
}

.main-title {
  margin: 0;
  font-size: 17px;
  font-weight: 600;
  letter-spacing: -0.01em;
  color: var(--st-text);
}

.main-sub {
  font-size: 11.5px;
  color: var(--st-text-soft);
}

.settings-content {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  padding: 0 24px 24px;
}

.settings-content::-webkit-scrollbar {
  width: 8px;
}

.settings-content::-webkit-scrollbar-thumb {
  background-color: var(--st-row-line);
  background-clip: content-box;
  border: 2px solid transparent;
  border-radius: 999px;
}

.settings-content::-webkit-scrollbar-thumb:hover {
  background-color: var(--st-track);
}

.settings-groups {
  display: flex;
  flex-direction: column;
  gap: 16px;
}

.group {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.group-label {
  display: flex;
  align-items: center;
  gap: 5px;
  padding-left: 4px;
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.02em;
  color: var(--st-text-soft);
}

.search-count {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 16px;
  height: 16px;
  padding: 0 5px;
  border-radius: 999px;
  background: var(--st-sunken);
  color: var(--st-text-dim);
  font-size: 10.5px;
  font-variant-numeric: tabular-nums;
}

.card {
  background: var(--st-panel);
  border: 1px solid var(--st-panel-border);
  border-radius: 10px;
  box-shadow: var(--st-shadow);
  overflow: hidden;
}

.row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  min-height: 42px;
  padding: 10px 14px;
  transition: background var(--duration-fast) var(--ease-out);
}

.row + .row {
  border-top: 1px solid var(--st-divider);
}

.row-col {
  flex-direction: column;
  align-items: stretch;
  gap: 8px;
}

.row-left {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.row-title {
  font-size: 13px;
  font-weight: 450;
  color: var(--st-text);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.row-meta {
  font-size: 11.5px;
  color: var(--st-text-soft);
  white-space: nowrap;
}

.row-value {
  font-size: 12px;
  color: var(--st-text-dim);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

.row-actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 6px;
  min-width: 0;
}

/* 问号提示 */
.tip {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 15px;
  height: 15px;
  border-radius: 50%;
  background: var(--st-sunken);
  color: var(--st-text-soft);
  font-size: 10px;
  font-weight: 600;
  line-height: 1;
  cursor: help;
  flex-shrink: 0;
  transition: background var(--duration-fast), color var(--duration-fast);
}

.tip:hover {
  background: var(--st-accent-soft);
  color: var(--st-accent);
}

.settings-tooltip {
  position: fixed;
  z-index: 1000;
  width: 232px;
  padding: 7px 10px;
  border-radius: 8px;
  background: #1d1d1f;
  color: #ffffff;
  font-size: 11px;
  font-weight: 400;
  line-height: 1.45;
  white-space: normal;
  box-shadow: 0 8px 22px rgba(0, 0, 0, 0.25);
  pointer-events: none;
}

.settings-page.is-dark .settings-tooltip {
  background: #f2f2f7;
  color: #1d1d1f;
}

/* 统一控件：Switch */
.switch {
  position: relative;
  width: 34px;
  height: 19px;
  padding: 0;
  border: none;
  border-radius: 999px;
  background: var(--st-track);
  cursor: pointer;
  flex-shrink: 0;
  transition: background 0.16s ease;
}

.switch-knob {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 15px;
  height: 15px;
  border-radius: 50%;
  background: #ffffff;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.2);
  transition: transform 0.16s ease;
}

.switch.on {
  background: var(--st-accent);
}

.switch.on .switch-knob {
  transform: translateX(15px);
}

/* 统一控件：Segmented Control */
.seg {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  padding: 2px;
  border-radius: 7px;
  background: var(--st-sunken);
  flex-shrink: 0;
}

.seg-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 4px 10px;
  border: none;
  border-radius: 5px;
  background: transparent;
  color: var(--st-text-dim);
  font-size: 11.5px;
  font-weight: 500;
  white-space: nowrap;
  cursor: pointer;
  transition: background 0.14s, color 0.14s, box-shadow 0.14s;
}

.seg-btn:hover:not(.active) {
  color: var(--st-text);
}

.seg-btn.active {
  background: var(--st-panel);
  color: var(--st-text);
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.1);
}

.seg-btn i {
  font-size: 13px;
}

/* 统一控件：Select / Input */
.select {
  height: 27px;
  max-width: 240px;
  padding: 0 24px 0 9px;
  border-radius: 6px;
  border: 1px solid var(--st-panel-border);
  background: var(--st-sunken);
  color: var(--st-text);
  font-size: 12px;
  outline: none;
  cursor: pointer;
}

.select:focus {
  border-color: var(--st-accent);
}

.input {
  height: 28px;
  padding: 0 9px;
  border-radius: 6px;
  border: 1px solid var(--st-panel-border);
  background: var(--st-bg);
  color: var(--st-text);
  font-size: 12px;
  outline: none;
  min-width: 0;
  transition: border-color var(--duration-fast), box-shadow var(--duration-fast);
}

.input.compact {
  width: 240px;
  max-width: 100%;
}

.input:focus {
  border-color: var(--st-accent);
  box-shadow: 0 0 0 2px var(--st-accent-soft);
}

.input::placeholder {
  color: var(--st-text-soft);
}

/* 统一控件：Inline Slider */
.slider-wrap {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-shrink: 0;
}

.range {
  -webkit-appearance: none;
  appearance: none;
  width: 120px;
  height: 5px;
  border-radius: 999px;
  outline: none;
  cursor: pointer;
  background: linear-gradient(
    90deg,
    var(--st-accent) 0 var(--fill, 0%),
    var(--st-track) var(--fill, 0%) 100%
  );
}

.range::-webkit-slider-thumb {
  -webkit-appearance: none;
  appearance: none;
  width: 14px;
  height: 14px;
  border-radius: 50%;
  background: #ffffff;
  box-shadow: 0 0 0 0.5px rgba(16, 24, 40, 0.2), 0 1px 4px rgba(16, 24, 40, 0.3);
  transition: transform var(--duration-fast) var(--ease-out);
}

.range:hover::-webkit-slider-thumb {
  transform: scale(1.12);
}

.slider-val {
  min-width: 42px;
  text-align: right;
  font-size: 12px;
  color: var(--st-text-dim);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

/* 按钮 */
.btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  height: 27px;
  padding: 0 11px;
  border-radius: 6px;
  border: 1px solid var(--st-panel-border);
  background: var(--st-sunken);
  color: var(--st-text);
  font-size: 12px;
  font-weight: 500;
  white-space: nowrap;
  text-decoration: none;
  cursor: pointer;
  transition: background var(--duration-fast), border-color var(--duration-fast), color var(--duration-fast);
}

.btn:hover:not(:disabled) {
  background: var(--st-hover);
}

.btn:disabled {
  opacity: 0.45;
  cursor: default;
}

.btn.primary {
  background: var(--st-accent);
  border-color: transparent;
  color: #ffffff;
}

.btn.primary:hover:not(:disabled) {
  background: var(--st-accent);
  filter: brightness(1.06);
}

.btn i {
  font-size: 14px;
}

.icon-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  padding: 0;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--st-text-dim);
  cursor: pointer;
  flex-shrink: 0;
  transition: background var(--duration-fast), color var(--duration-fast), opacity var(--duration-fast);
}

.icon-btn:hover {
  background: var(--st-hover);
  color: var(--st-text);
}

.icon-btn i {
  font-size: 15px;
}

.link-btn {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 0;
  border: none;
  background: none;
  font-size: 11px;
  color: var(--st-accent);
  cursor: pointer;
  white-space: nowrap;
}

.link-btn:hover {
  text-decoration: underline;
}

.link-btn i {
  font-size: 12px;
}

.pill {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 2px 8px;
  border-radius: 999px;
  background: var(--st-sunken);
  color: var(--st-text-dim);
  font-size: 11px;
  font-weight: 500;
  line-height: 1.4;
  white-space: nowrap;
}

.pill.ok {
  background: rgba(52, 199, 89, 0.14);
  color: #248a3d;
}

.settings-page.is-dark .pill.ok {
  color: #30d158;
}

.pill.warn {
  background: rgba(255, 149, 0, 0.14);
  color: #b25000;
}

.settings-page.is-dark .pill.warn {
  color: #ff9f0a;
}

.pill i {
  font-size: 12px;
}

/* 折叠区 */
.collapse-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  width: 100%;
  padding: 10px 14px;
  border: none;
  background: transparent;
  color: var(--st-text-dim);
  font-size: 12.5px;
  font-weight: 500;
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast), color var(--duration-fast);
}

.collapse-head:hover {
  background: var(--st-hover);
  color: var(--st-text);
}

.collapse-meta {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: 11.5px;
  font-weight: 400;
  color: var(--st-text-soft);
  flex-shrink: 0;
}

.collapse-meta i {
  font-size: 15px;
}

.collapse-body {
  border-top: 1px solid var(--st-divider);
}

.is-muted {
  opacity: 0.48;
  pointer-events: none;
  transition: opacity var(--duration-fast);
}

.is-search-target {
  background: var(--st-accent-soft) !important;
  box-shadow: inset 3px 0 0 var(--st-accent);
}

/* 笔记底色 */
.row-note-bg {
  align-items: flex-start;
}

.row-note-bg > .row-left {
  padding-top: 4px;
}

.note-bg-control {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 6px;
  min-width: 0;
}

.note-bg-row {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 8px;
}

.note-bg-grid {
  display: flex;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 6px;
}

.note-bg-chip {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  padding: 0;
  border: 1px solid var(--st-row-line);
  border-radius: 50%;
  background: transparent;
  cursor: pointer;
  transition: transform var(--duration-fast) var(--ease-out), box-shadow var(--duration-fast) var(--ease-out);
}

.note-bg-chip:hover {
  transform: translateY(-1px) scale(1.06);
}

.note-bg-chip.active {
  box-shadow: 0 0 0 2px var(--st-panel), 0 0 0 3.5px var(--st-accent);
}

.note-bg-chip i {
  font-size: 12px;
}

.note-bg-chip-none {
  background: var(--st-sunken);
  color: var(--st-text-dim);
}

.note-bg-chip-custom {
  position: relative;
  border: none;
  color: #ffffff;
  text-shadow: 0 1px 2px rgba(0, 0, 0, 0.45);
  background: conic-gradient(from 210deg, #ff8a8a, #ffd48a, #a8e6a1, #8ac6ff, #b79bff, #ff8ad0, #ff8a8a);
}

.note-bg-input {
  position: absolute;
  inset: 0;
  padding: 0;
  border: none;
  opacity: 0;
  cursor: pointer;
}

.note-bg-actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 8px;
}

.note-bg-sync-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 4px 9px;
  border-radius: 6px;
  border: 1px solid var(--st-panel-border);
  background: var(--st-sunken);
  font-size: 11px;
  color: var(--st-text);
  cursor: pointer;
  transition: background var(--duration-fast), border-color var(--duration-fast), color var(--duration-fast);
}

.note-bg-sync-btn:hover:not(:disabled) {
  background: var(--st-accent-soft);
  border-color: var(--st-accent-line);
  color: var(--st-accent);
}

.note-bg-sync-btn:disabled {
  opacity: 0.45;
  cursor: default;
}

.note-bg-sync-btn i {
  font-size: 12px;
}

.note-bg-sync-count {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 16px;
  height: 16px;
  padding: 0 5px;
  border-radius: 999px;
  background: var(--st-accent-soft);
  color: var(--st-accent);
  font-size: 10.5px;
  font-weight: 500;
}

.note-bg-sync-hint {
  font-size: 10.5px;
  color: var(--st-text-soft);
}

/* 自定义配色面板 */
.custom-colors-section {
  padding: 11px 14px 12px;
  border-top: 1px solid var(--st-divider);
  background: color-mix(in srgb, var(--st-sunken) 45%, transparent);
}

.custom-colors-title {
  margin-bottom: 9px;
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.04em;
  color: var(--st-text-dim);
}

.custom-colors-grid {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.custom-colors-header {
  display: grid;
  grid-template-columns: 1fr 52px 52px;
  gap: 8px;
  align-items: center;
  margin-bottom: 2px;
}

.custom-mode-label {
  font-size: 10px;
  color: var(--st-text-soft);
  text-align: center;
}

.custom-group-title {
  margin-top: 6px;
  padding: 7px 0 3px;
  border-top: 1px solid var(--st-row-line);
  font-size: 11px;
  font-weight: 500;
  color: var(--st-text);
}

.custom-color-row {
  display: grid;
  grid-template-columns: 1fr 52px 52px;
  gap: 8px;
  align-items: center;
  padding: 2px 0;
}

.custom-color-label {
  font-size: 10.5px;
  color: var(--st-text-dim);
}

.color-input {
  justify-self: center;
  width: 30px;
  height: 20px;
  padding: 0;
  border: 1px solid var(--st-row-line);
  border-radius: 6px;
  background: none;
  cursor: pointer;
}

.color-input::-webkit-color-swatch-wrapper {
  padding: 0;
}

.color-input::-webkit-color-swatch {
  border: none;
  border-radius: 5px;
}

/* Logo 配色 */
.logo-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(92px, 1fr));
  gap: 8px;
}

.logo-option {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 4px;
  padding: 8px 6px 7px;
  border: 1px solid transparent;
  border-radius: 9px;
  background: var(--st-sunken);
  cursor: pointer;
  transition: background var(--duration-fast), border-color var(--duration-fast), transform var(--duration-fast);
}

.logo-option:hover {
  background: var(--st-hover);
}

.logo-option:active {
  transform: scale(0.98);
}

.logo-option.active {
  background: var(--st-chip);
  border-color: color-mix(in srgb, var(--st-accent) 45%, transparent);
  box-shadow: 0 1px 2px rgba(16, 24, 40, 0.08);
}

.logo-option-art {
  display: flex;
  align-items: center;
  justify-content: center;
  height: 42px;
}

.logo-option-name {
  font-size: 11.5px;
  font-weight: 500;
  color: var(--st-text);
}

.logo-option-desc {
  font-size: 9.5px;
  line-height: 1.35;
  text-align: center;
  color: var(--st-text-soft);
}

.logo-icon-hint {
  margin: 0;
  font-size: 10.5px;
  line-height: 1.45;
  color: var(--st-text-soft);
}

/* 贴边白条折叠 */
.edge-sub {
  transition: opacity var(--duration-fast);
}

.edge-strip-panel {
  border-top: 1px solid var(--st-divider);
  transition: opacity var(--duration-fast);
}

/* 模板助手 */
.template-assistants {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 6px;
}

.template-assistant-chip {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 4px 9px;
  border: 1px solid var(--st-panel-border);
  border-radius: 7px;
  background: var(--st-sunken);
  color: var(--st-text-dim);
  font-size: 11.5px;
  font-weight: 500;
  cursor: pointer;
  transition: background var(--duration-fast), border-color var(--duration-fast), color var(--duration-fast);
}

.template-assistant-chip:hover {
  background: var(--st-accent-soft);
  border-color: var(--st-accent-line);
  color: var(--st-accent);
}

.template-assistant-chip:active {
  transform: scale(0.98);
}

.template-assistant-chip i {
  font-size: 13px;
}

/* 我的助手 */
.user-assistants {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.assistant-card {
  position: relative;
  display: flex;
  align-items: center;
  gap: 9px;
  padding: 7px 9px;
  border: 1px solid transparent;
  border-radius: 9px;
  background: var(--st-sunken);
  cursor: grab;
  transition: background var(--duration-fast), border-color var(--duration-fast), box-shadow var(--duration-fast);
}

.assistant-card:hover {
  background: var(--st-chip);
  border-color: var(--st-panel-border);
  box-shadow: var(--st-shadow);
}

.assistant-card.is-dragging {
  cursor: grabbing;
  opacity: 0.45;
}

:global(body.is-dragging-assistant) {
  cursor: grabbing;
  user-select: none;
}

.assistant-card.is-drag-over {
  background: var(--st-accent-soft);
  border-color: var(--st-accent-line);
}

.assistant-card.is-drag-over::after {
  content: '';
  position: absolute;
  left: 8px;
  right: 8px;
  top: -3px;
  height: 2px;
  border-radius: 2px;
  background: var(--st-accent);
}

.assistant-grip {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 12px;
  flex-shrink: 0;
  margin-left: -4px;
  color: var(--st-text-dim);
  opacity: 0;
  transition: opacity var(--duration-fast);
}

.assistant-grip i {
  font-size: 13px;
}

.assistant-card:hover .assistant-grip {
  opacity: 0.75;
}

.assistant-avatar {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 25px;
  height: 25px;
  flex-shrink: 0;
  border-radius: 8px;
  color: #ffffff;
  background: linear-gradient(158deg, #4fb0ff 0%, var(--st-accent) 82%);
  box-shadow: 0 4px 10px -6px var(--st-accent), inset 0 1px 0 rgba(255, 255, 255, 0.32);
}

.assistant-avatar i {
  font-size: 15px;
}

.assistant-info {
  display: flex;
  flex-direction: column;
  gap: 1px;
  flex: 1;
  min-width: 0;
}

.assistant-name {
  display: flex;
  align-items: center;
  gap: 5px;
  min-width: 0;
  font-size: 12.5px;
  font-weight: 500;
  color: var(--st-text);
}

.assistant-name-text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.assistant-chip {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  flex-shrink: 0;
  padding: 1px 5px;
  border-radius: 5px;
  background: var(--st-accent-soft);
  color: var(--st-accent);
  font-size: 10px;
  font-weight: 500;
  line-height: 1.5;
}

.assistant-chip i {
  font-size: 10px;
}

.assistant-preview {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11px;
  line-height: 1.4;
  color: var(--st-text-soft);
}

.assistant-actions {
  display: flex;
  gap: 2px;
  margin-left: 4px;
  opacity: 0.6;
  transition: opacity var(--duration-fast);
}

.assistant-card:hover .assistant-actions {
  opacity: 1;
}

.action-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--st-text-dim);
  cursor: pointer;
  transition: background var(--duration-fast), color var(--duration-fast), transform var(--duration-fast);
}

.action-btn i {
  font-size: 13px;
}

.action-btn:active {
  transform: scale(0.9);
}

.edit-btn:hover,
.search-btn:hover {
  background: var(--st-accent-soft);
  color: var(--st-accent);
}

.search-btn.active {
  background: var(--st-accent-soft);
  color: var(--st-accent);
}

.delete-btn:hover {
  background: var(--st-danger-soft);
  color: var(--st-danger);
}

.add-assistant-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  padding: 7px;
  border: 1px dashed var(--st-row-line);
  border-radius: 9px;
  background: transparent;
  color: var(--st-text-dim);
  font-family: inherit;
  font-size: 12px;
  cursor: pointer;
  transition: border-color var(--duration-fast), color var(--duration-fast), background var(--duration-fast);
}

.add-assistant-btn:hover {
  border-color: var(--st-accent-line);
  background: var(--st-accent-soft);
  color: var(--st-accent);
}

.add-assistant-btn:active {
  transform: scale(0.99);
}

.add-assistant-btn i {
  font-size: 15px;
}

/* 完全磁盘访问 */
.fda-badge {
  flex-shrink: 0;
}

.fda-probes {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  flex-shrink: 0;
}

.fda-probe {
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: var(--st-row-line);
}

.fda-probe.is-ok {
  background: var(--st-success);
}

.fda-probe.is-denied {
  background: var(--st-danger);
}

.fda-probe.is-missing {
  opacity: 0.4;
}

/* Skill 同步 */
.skill-panel {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 14px 12px;
  border-top: 1px solid var(--st-divider);
  background: color-mix(in srgb, var(--st-sunken) 45%, transparent);
}

.skill-sync-list {
  display: flex;
  flex-direction: column;
  border-radius: 9px;
  background: var(--st-panel);
  border: 1px solid var(--st-panel-border);
  overflow: hidden;
}

.skill-sync-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 10px;
  border-bottom: 1px solid var(--st-divider);
}

.skill-sync-row:last-child {
  border-bottom: none;
}

.skill-sync-main {
  flex: 1;
  min-width: 0;
}

.skill-sync-name {
  display: flex;
  align-items: center;
  gap: 7px;
  font-size: 12px;
  font-weight: 500;
  color: var(--st-text);
}

.skill-sync-state {
  padding: 1px 6px;
  border-radius: 5px;
  border: 1px solid var(--st-row-line);
  color: var(--st-text-soft);
  font-size: 10px;
  font-weight: 500;
}

.skill-sync-state.is-linked {
  color: var(--st-accent);
  border-color: var(--st-accent-line);
  background: var(--st-accent-soft);
}

.skill-sync-state.is-foreign,
.skill-sync-state.is-occupied {
  color: var(--st-text);
  border-color: var(--st-row-line);
  background: var(--st-hover);
}

.skill-sync-path,
.skill-sync-hint {
  margin-top: 2px;
  font-size: 10.5px;
  line-height: 1.35;
  color: var(--st-text-soft);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.skill-sync-hint {
  color: var(--st-text);
  opacity: 0.7;
}

.skill-sync-btn {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 4px 9px;
  font-size: 11px;
  font-weight: 500;
  border-radius: 6px;
  border: 1px solid var(--st-panel-border);
  background: var(--st-sunken);
  color: var(--st-text);
  cursor: pointer;
  transition: background var(--duration-fast), border-color var(--duration-fast), color var(--duration-fast);
}

.skill-sync-btn:hover:not(:disabled) {
  background: var(--st-accent-soft);
  border-color: var(--st-accent-line);
  color: var(--st-accent);
}

.skill-sync-btn:active:not(:disabled) {
  transform: scale(0.97);
}

.skill-sync-btn:disabled {
  opacity: 0.45;
  cursor: default;
}

.skill-sync-btn.is-linked:hover:not(:disabled) {
  background: var(--st-danger-soft);
  border-color: var(--st-danger-line);
  color: var(--st-danger);
}

.skill-sync-btn i {
  font-size: 12px;
}

.skill-sync-empty {
  padding: 10px 11px;
  font-size: 11px;
  color: var(--st-text-soft);
}

.skill-sync-source {
  display: flex;
  align-items: center;
  gap: 5px;
  font-size: 10.5px;
  color: var(--st-text-soft);
  min-width: 0;
}

.skill-sync-source.is-missing {
  color: var(--st-danger);
}

.skill-sync-source-path {
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* 快捷键 */
.shortcut-row {
  cursor: pointer;
}

.shortcut-row:hover {
  background: var(--st-hover);
}

.shortcut-row.recording {
  background: var(--st-accent-soft);
  box-shadow: inset 0 0 0 1px var(--st-accent-line);
}

.shortcut-scope-row {
  padding: 8px 14px;
  background: color-mix(in srgb, var(--st-sunken) 55%, transparent);
  cursor: default;
}

.shortcut-value {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-shrink: 0;
}

.kbd {
  display: inline-flex;
  align-items: center;
  padding: 2px 8px;
  border-radius: 5px;
  background: var(--st-sunken);
  border: 1px solid var(--st-panel-border);
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
  font-size: 11.5px;
  color: var(--st-text);
  white-space: nowrap;
}

.kbd-empty {
  border-style: dashed;
  background: transparent;
  font-family: inherit;
  font-style: italic;
  color: var(--st-text-soft);
}

.shortcut-row .icon-btn {
  width: 22px;
  height: 22px;
  opacity: 0;
}

.shortcut-row:hover .icon-btn,
.shortcut-row.recording .icon-btn {
  opacity: 1;
}

.shortcut-row .icon-btn i {
  font-size: 13px;
}

.edit-icon {
  font-size: 13px;
  color: var(--st-text-soft);
  opacity: 0;
  transition: opacity var(--duration-fast);
}

.shortcut-row:hover .edit-icon {
  opacity: 1;
}

.recording-text {
  font-size: 11.5px;
  color: var(--st-accent);
  animation: pulse 1s infinite;
}

@keyframes pulse {
  0%, 100% { opacity: 1; }
  50% { opacity: 0.45; }
}

.shortcut-footer {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 12px;
  margin-top: 2px;
}

.recording-hint {
  margin: 0 auto 0 0;
  font-size: 11px;
  color: var(--st-text-soft);
}

/* 搜索结果 */
.search-empty {
  padding: 26px 16px;
  text-align: center;
  font-size: 12px;
  color: var(--st-text-soft);
}

.search-card {
  display: flex;
  flex-direction: column;
}

.search-result-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  width: 100%;
  padding: 10px 14px;
  border: none;
  background: transparent;
  color: var(--st-text);
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast);
}

.search-result-row + .search-result-row {
  border-top: 1px solid var(--st-divider);
}

.search-result-row:hover {
  background: var(--st-hover);
}

.search-result-row > i {
  font-size: 15px;
  color: var(--st-text-soft);
  flex-shrink: 0;
}

.search-result-main {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.search-result-cat {
  padding: 1px 6px;
  border-radius: 5px;
  background: var(--st-sunken);
  color: var(--st-text-soft);
  font-size: 10.5px;
  white-space: nowrap;
  flex-shrink: 0;
}

/* 关于 */
.about-hero {
  padding: 13px 14px;
}

.about-brand {
  display: flex;
  align-items: center;
  gap: 11px;
  min-width: 0;
}

.about-brand-text {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.about-name {
  font-size: 14px;
  font-weight: 600;
  color: var(--st-text);
}

.about-ver {
  margin-left: 4px;
  font-size: 11.5px;
  font-weight: 500;
  color: var(--st-text-soft);
  font-variant-numeric: tabular-nums;
}

.update-row {
  gap: 10px;
}

.update-available {
  background: color-mix(in srgb, var(--st-accent) 8%, transparent);
  box-shadow: inset 2px 0 0 var(--st-accent);
}

.update-info {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--st-accent);
  min-width: 0;
}

.update-info i {
  font-size: 15px;
}

.update-error {
  background: color-mix(in srgb, var(--st-warning) 8%, transparent);
  box-shadow: inset 2px 0 0 var(--st-warning);
}

.update-error .update-info {
  color: var(--st-warning);
}

.update-latest {
  background: color-mix(in srgb, var(--st-success) 8%, transparent);
  box-shadow: inset 2px 0 0 var(--st-success);
}

.update-latest .update-info {
  color: var(--st-success);
}

.link-btn-filled {
  font-weight: 500;
}

.ip-card {
  padding: 12px 14px;
}

.ip-card-desc {
  margin: 0 0 8px;
  font-size: 11.5px;
  line-height: 1.55;
  color: var(--st-text-dim);
}

.ip-card-links {
  display: flex;
  flex-direction: column;
  gap: 1px;
  margin: 0 -6px;
}

.ip-card-link {
  display: flex;
  align-items: center;
  gap: 7px;
  min-width: 0;
  padding: 6px;
  border-radius: 7px;
  font-size: 12px;
  color: var(--st-text);
  text-decoration: none;
  transition: background var(--duration-fast), color var(--duration-fast);
}

.ip-card-link:hover {
  background: var(--st-sunken);
  color: var(--st-accent);
}

.ip-card-link > i:first-child {
  flex-shrink: 0;
  font-size: 14px;
  color: var(--st-text-dim);
}

.ip-card-link:hover > i:first-child {
  color: var(--st-accent);
}

.ip-card-label {
  flex-shrink: 0;
}

.ip-card-url {
  min-width: 0;
  overflow: hidden;
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, monospace);
  font-size: 11px;
  color: var(--st-text-soft);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ip-card-open {
  margin-left: auto;
  flex-shrink: 0;
  font-size: 12px;
  opacity: 0.5;
}

.privacy-card {
  padding: 13px 14px;
}

.privacy-head {
  display: flex;
  align-items: center;
  gap: 6px;
  margin-bottom: 9px;
  font-size: 13px;
  font-weight: 600;
  color: var(--st-text);
}

.privacy-head > i {
  font-size: 15px;
  color: var(--st-accent);
}

.privacy-more {
  display: inline-flex;
  align-items: center;
  gap: 1px;
  margin-left: auto;
  padding: 2px 7px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--st-text-soft);
  font-size: 11.5px;
  cursor: pointer;
  transition: background var(--duration-fast), color var(--duration-fast);
}

.privacy-more:hover {
  background: var(--st-sunken);
  color: var(--st-accent);
}

.privacy-more i {
  font-size: 13px;
}

.spin {
  animation: spin 1s linear infinite;
}

@keyframes spin {
  from { transform: rotate(0deg); }
  to { transform: rotate(360deg); }
}

/* ================================================================
   全应用 Liquid Glass 下的设置页皮肤
   底壳完全透明露出整窗原生 vibrancy + 棱镜壳层，左侧栏与设置卡片转为高通透晶莹玻璃
   ================================================================ */
:global(html[data-liquid-glass='true'] .settings-page) {
  --st-bg: transparent;
  --st-sidebar: linear-gradient(
    170deg,
    rgba(255, 255, 255, 0.28) 0%,
    color-mix(in srgb, #f0f5ff var(--app-glass-card-light, 32%), transparent) 100%
  );
  --st-panel: color-mix(in srgb, #ffffff var(--app-glass-card-light, 32%), transparent);
  --st-chip: rgba(255, 255, 255, 0.52);
  --st-panel-border: rgba(110, 150, 215, 0.3);
  --st-divider: rgba(110, 150, 215, 0.24);
  --st-row-line: rgba(110, 150, 215, 0.16);
  --st-sunken: rgba(110, 150, 215, 0.14);
  --st-hover: rgba(255, 255, 255, 0.38);
  --st-shadow:
    0 10px 28px -8px rgba(30, 52, 94, 0.16),
    inset 0 1.5px 0 rgba(255, 255, 255, 0.92);
  background: transparent;
}

:global(html[data-theme='dark'][data-liquid-glass='true'] .settings-page.is-dark) {
  --st-bg: transparent;
  --st-sidebar: linear-gradient(
    172deg,
    rgba(255, 255, 255, 0.08) 0%,
    color-mix(in srgb, #181c28 var(--app-glass-card-dark, 27%), transparent) 100%
  );
  --st-panel: color-mix(in srgb, #242836 var(--app-glass-card-dark, 27%), transparent);
  --st-chip: rgba(255, 255, 255, 0.12);
  --st-panel-border: rgba(255, 255, 255, 0.18);
  --st-divider: rgba(255, 255, 255, 0.12);
  --st-row-line: rgba(255, 255, 255, 0.09);
  --st-sunken: rgba(255, 255, 255, 0.1);
  --st-hover: rgba(255, 255, 255, 0.1);
  --st-shadow:
    0 12px 30px -8px rgba(0, 0, 0, 0.48),
    inset 0 1.5px 0 rgba(255, 255, 255, 0.24);
  background: transparent;
}

:global(html[data-liquid-glass='true'] .settings-sidebar) {
  backdrop-filter: blur(var(--app-glass-blur, 26px)) saturate(var(--app-glass-sat, 195%));
  -webkit-backdrop-filter: blur(var(--app-glass-blur, 26px)) saturate(var(--app-glass-sat, 195%));
  box-shadow: inset -1px 0 0 rgba(255, 255, 255, 0.45);
}

:global(html[data-theme='dark'][data-liquid-glass='true'] .settings-sidebar) {
  box-shadow: inset -1px 0 0 rgba(255, 255, 255, 0.08);
}

:global(html[data-liquid-glass='true'] .settings-page .card) {
  backdrop-filter: blur(18px) saturate(185%);
  -webkit-backdrop-filter: blur(18px) saturate(185%);
}

:global(html[data-liquid-glass='true'] .settings-content) {
  background: transparent;
}

/* ---- AI 模型选择与连接测试 ---- */
.ai-model-row {
  gap: 8px;
}

.ai-model-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  width: 100%;
}

.ai-inline-hint {
  font-size: 11.5px;
  color: var(--color-text-secondary);
  opacity: 0.85;
}

.ai-feedback {
  display: flex;
  align-items: center;
  gap: 6px;
  width: 100%;
  font-size: 12px;
  line-height: 1.4;
}

.ai-feedback.is-error {
  color: #ef4444;
}

.ai-model-picker {
  width: 100%;
  max-height: 180px;
  overflow-y: auto;
  padding: 4px;
  border-radius: 8px;
  border: 1px solid var(--st-line);
  background: var(--st-sunken);
  display: flex;
  flex-direction: column;
  gap: 2px;
  box-sizing: border-box;
}

.ai-model-option {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  width: 100%;
  padding: 6px 10px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--color-text);
  font-size: 12.5px;
  font-family: var(--font-sans);
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out);
}

.ai-model-option:hover {
  background: var(--st-hover);
}

.ai-model-option.is-selected {
  background: color-mix(in srgb, var(--color-primary) 14%, transparent);
  color: var(--color-primary);
  font-weight: 500;
}

.ai-model-option-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ai-model-empty {
  padding: 8px 10px;
  font-size: 12px;
  color: var(--color-text-secondary);
}

.ai-test-left {
  flex-wrap: wrap;
  gap: 8px;
}

.ai-test-status {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: 12px;
  line-height: 1.3;
  word-break: break-word;
}

.ai-test-status.is-ok {
  color: #16a34a;
}

:global([data-theme='dark'] .ai-test-status.is-ok) {
  color: #4ade80;
}

.ai-test-status.is-error {
  color: #ef4444;
}

.ai-spin {
  display: inline-block;
  animation: ai-spin 0.9s linear infinite;
}

@keyframes ai-spin {
  from {
    transform: rotate(0deg);
  }
  to {
    transform: rotate(360deg);
  }
}
</style>
