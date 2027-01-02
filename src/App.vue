<script setup lang="ts">
import { ref, computed, onMounted, onUnmounted, watch, watchEffect } from 'vue'
import { getCurrentWindow, availableMonitors } from '@tauri-apps/api/window'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { PhysicalPosition } from '@tauri-apps/api/dpi'
import { invoke } from '@tauri-apps/api/core'
import { useNoteStore } from '@/stores/noteStore'
import { useDirectoryStore } from '@/stores/directoryStore'
import { useSettingStore } from '@/stores/settingStore'
import { useWorkspaceStore } from '@/stores/workspaceStore'
import { useShortcuts } from '@/composables/useShortcuts'
import { useGlobalShortcut } from '@/composables/useGlobalShortcut'
import { useTheme } from '@/composables/useTheme'
import { adaptNoteColor } from '@/utils/noteColorTheme'
import { useEditorStyle } from '@/composables/useEditorStyle'
import { useEdgePanel, isMainAutoHideSuppressed } from '@/composables/useEdgePanel'
import { useDesktopNotes } from '@/composables/useDesktopNotes'
import { useVersionCheck } from '@/composables/useVersionCheck'
import { useWebdavSync } from '@/composables/useWebdavSync'
import { syncAppIcon } from '@/composables/useAppIcon'
import { useI18n } from 'vue-i18n'
import { isNativeDialogCurrentlyOpen } from '@/stores/dialogStore'
import TitleBar from '@/components/TitleBar/TitleBar.vue'
import Editor from '@/components/Editor/MilkdownEditor.vue'
import Settings from '@/components/Settings/Settings.vue'
import SearchPage from '@/components/Search/SearchPage.vue'
import FileTree from '@/components/Sidebar/FileTree.vue'
import ConfirmDialog from '@/components/common/ConfirmDialog.vue'
import PrivacyWelcome from '@/components/common/PrivacyWelcome.vue'
import GuidePanel from '@/components/Guide/GuidePanel.vue'
import ShortcutCoach from '@/components/Guide/ShortcutCoach.vue'

// Initialize stores and composables
const noteStore = useNoteStore()
const directoryStore = useDirectoryStore()
const workspaceStore = useWorkspaceStore()
const settingStore = useSettingStore()
useShortcuts(openSettings, openSearchPage)
useGlobalShortcut()
const { currentTheme } = useTheme() // 初始化主题系统，currentTheme 供笔记底色做明暗适配
useEditorStyle() // 初始化编辑器样式预设
useEdgePanel() // 把收藏笔记同步到屏幕边缘面板
const { locale } = useI18n()

// 同步语言设置到 vue-i18n，顺带同步菜单栏图标的菜单文案
watch(() => settingStore.settings.language, (newLang) => {
  locale.value = newLang
  invoke('set_tray_language', { lang: newLang }).catch(() => {
    // 菜单栏图标在某些环境下不存在，忽略
  })
}, { immediate: true })

// 菜单栏图标开关存在前端，挂载时立刻同步给后端（默认开）
watch(() => settingStore.settings.trayIconEnabled, (enabled) => {
  invoke('set_tray_icon_enabled', { enabled, lang: settingStore.settings.language }).catch(() => {
    // 托盘不可用的环境下忽略
  })
}, { immediate: true })

const { latestVersion, updateAvailable, checkForUpdatesIfDue, downloadAndInstall, downloadState, downloadProgress } = useVersionCheck()

// 当前页面：'editor' | 'settings' | 'search'
const currentView = ref<'editor' | 'settings' | 'search'>('editor')
// 标题栏当前是否处于可见状态（常显、置顶或自动隐藏模式下悬停唤出），供侧栏让出顶部空间
const titleBarVisible = ref(false)
// 左侧文件树（侧边栏）显示状态与宽度，持久化到 localStorage
const sidebarVisible = ref(localStorage.getItem('sidebar.visible') !== 'false')
const sidebarWidth = ref(clampSidebarWidth(Number(localStorage.getItem('sidebar.width')) || 216))

function clampSidebarWidth(width: number): number {
  if (!Number.isFinite(width)) return 216
  return Math.min(360, Math.max(160, width))
}

// 桌面笔记卡片（note-widget-<id> 那批窗口）的调度中心
const desktopNotes = useDesktopNotes()

function toggleSidebar() {
  sidebarVisible.value = !sidebarVisible.value
  localStorage.setItem('sidebar.visible', sidebarVisible.value ? 'true' : 'false')
}

/** 首次启动的隐私承诺页：确认后写进设置，以后不再弹 */
function acknowledgePrivacy() {
  settingStore.updateSettings('privacyAcknowledged', true)
}

/** 内置使用教程：第一次启动自动弹一次；设置 → 关于 → 使用教程 可随时再看 */
const showGuide = ref(false)

/**
 * 第一次启动（还没确认隐私承诺 / 还没看完教程）时，窗口一律常显。
 * 否则用户刚把窗口点出来、手指还没落到键盘上，它就自己收走了——
 * 表现为「点了图标什么都没发生」。
 */
const isFirstRun = computed(
  () => !settingStore.settings.privacyAcknowledged || !settingStore.settings.guideSeen,
)

function closeGuide() {
  const wasFirstRun = !settingStore.settings.guideSeen
  showGuide.value = false
  settingStore.updateSettings('guideSeen', true)
  // 教程里写了「⌥⌘A 唤出 / 收起」，光说不练等于没说：
  // 第一次看完，必须真的按一次再按回来，才算走完引导。
  if (wasFirstRun && !settingStore.settings.shortcutTutorialSeen) {
    if (settingStore.settings.globalHotkey.trim()) {
      showShortcutCoach.value = true
    } else {
      settingStore.updateSettings('shortcutTutorialSeen', true)
    }
  }
}

/** 快捷键练习状态：start=等用户收窗口，hidden=已收起，done=已完成一次完整唤出/收起 */
const showShortcutCoach = ref(false)
const coachPhase = ref<'start' | 'hidden' | 'done'>('start')

function finishShortcutCoach() {
  if (!showShortcutCoach.value) return
  showShortcutCoach.value = false
  coachPhase.value = 'start'
  currentView.value = 'editor'
  settingStore.updateSettings('shortcutTutorialSeen', true)
}

function openGuide() {
  showGuide.value = true
}

/** 重置首次启动引导（隐私欢迎页 → 使用教程 → 快捷键练习），回到主页面立即重新走一遍 */
function resetOnboarding() {
  showGuide.value = false
  showShortcutCoach.value = false
  coachPhase.value = 'start'
  settingStore.updateSettings('guideSeen', false)
  settingStore.updateSettings('shortcutTutorialSeen', false)
  settingStore.updateSettings('privacyAcknowledged', false)
  currentView.value = 'editor'
}

// 隐私承诺先看完，再看教程，两个弹层不叠在一起
watch(
  () => settingStore.settings.privacyAcknowledged,
  (acknowledged) => {
    if (acknowledged && !settingStore.settings.guideSeen) showGuide.value = true
  },
  { immediate: true },
)

function handleSidebarResize(width: number) {
  sidebarWidth.value = clampSidebarWidth(width)
  localStorage.setItem('sidebar.width', String(sidebarWidth.value))
}

// 侧栏开关快捷键在设置里可自定义，useShortcuts 匹配到后派发事件
function handleToggleSidebarEvent() {
  toggleSidebar()
}

// 全局快捷键只留这里独有的 Cmd+Shift+D（钉桌面）；
// Cmd+F / Cmd+, / Cmd+W 统一交给 useShortcuts，否则两套逻辑各按各的 setting 走
function handleAppKeydown(event: KeyboardEvent) {
  if (event.metaKey && event.shiftKey && event.code === 'KeyD') {
    event.preventDefault()
    const noteId = noteStore.currentNoteId
    if (noteId) void desktopNotes.toggle(noteId)
  }
}
// 菜单栏图标、设置页都会发「打开教程」：前者走后端 emit，后者走 window 事件
let unlistenTrayGuide: UnlistenFn | null = null
let unlistenMainToggle: UnlistenFn | null = null

onMounted(async () => {
  window.addEventListener('marknote:toggle-sidebar', handleToggleSidebarEvent)
  window.addEventListener('marknote:open-guide', openGuide)
  window.addEventListener('marknote:reset-onboarding', resetOnboarding)
  try {
    unlistenTrayGuide = await listen('marknote:open-guide', () => openGuide())
    // ⌥⌘A 由后端全局快捷键处理，这里靠它回报的状态推进练习进度
    // 上次演练没走完（比如没按就退出了）：这次启动接着练，别让它能被绕过
    if (
      settingStore.settings.privacyAcknowledged
      && settingStore.settings.guideSeen
      && !settingStore.settings.shortcutTutorialSeen
      && settingStore.settings.globalHotkey.trim()
    ) {
      showShortcutCoach.value = true
    }

    unlistenMainToggle = await listen<boolean>('marknote:main-toggled', ({ payload }) => {
      if (!showShortcutCoach.value) return
      if (!payload) {
        if (coachPhase.value === 'start') coachPhase.value = 'hidden'
      } else if (coachPhase.value === 'hidden') {
        coachPhase.value = 'done'
      }
    })
  } catch {
    // 纯浏览器里预览时没有 Tauri 事件总线，忽略
  }
})
onUnmounted(() => {
  window.removeEventListener('marknote:toggle-sidebar', handleToggleSidebarEvent)
  window.removeEventListener('marknote:open-guide', openGuide)
  window.removeEventListener('marknote:reset-onboarding', resetOnboarding)
  unlistenTrayGuide?.()
  unlistenTrayGuide = null
  unlistenMainToggle?.()
  unlistenMainToggle = null
})
// 初始化完成标志，防止开机自启时iCloud未准备好导致空白
const isAppReady = ref(false)

// 更新提示 toast，8秒后自动消失
const showUpdateToast = ref(false)
let updateToastTimer: ReturnType<typeof setTimeout> | null = null

watch(updateAvailable, (val) => {
  if (val) {
    showUpdateToast.value = true
    if (updateToastTimer) clearTimeout(updateToastTimer)
    updateToastTimer = setTimeout(() => {
      showUpdateToast.value = false
    }, 8000)
  }
})

// 监听透明度变化，同步 surface 背景色
watch(() => settingStore.settings.windowAlpha, updateSurfaceColor, { immediate: true })

// 开启全应用液体玻璃时，将原生窗口整体 alpha 保持在 1.0（文字不发虚，仅由玻璃材质控制通透）；
// 关闭后自动恢复用户之前设置的 windowAlpha
watch(() => settingStore.settings.appLiquidGlass, (enabled) => {
  const targetAlpha = enabled ? 1.0 : settingStore.settings.windowAlpha
  invoke('set_window_alpha', { alpha: targetAlpha }).catch(() => {})
})

// 当前笔记的背景色提升成全局变量：编辑器内是局部 --note-bg，侧栏等外围面板拿不到，
// 这里挂到根节点，悬浮面板（文件树卡片）才能跟笔记背景同色。
// 颜色要按当前主题适配，否则暗色主题下会出现「亮纸底 + 浅色文字」
let lastGlobalNoteBg = ''
watchEffect(() => {
  const color = noteStore.currentNote?.backgroundColor
  const next = color ? adaptNoteColor(color, currentTheme.value) : ''
  if (next === lastGlobalNoteBg) return
  lastGlobalNoteBg = next
  const root = document.documentElement
  if (next) root.style.setProperty('--note-bg-global', next)
  else root.style.removeProperty('--note-bg-global')
})

// 全应用液体玻璃：在 :root 注入开关属性与光学强度变量，供整个应用（窗口/编辑区/标题栏/侧栏/设置/搜索/弹窗）共享
watchEffect(() => {
  const root = document.documentElement
  const enabled = settingStore.settings.appLiquidGlass
  if (!enabled) {
    root.removeAttribute('data-liquid-glass')
    const vars = [
      '--app-glass-blur',
      '--app-glass-sat',
      '--app-glass-shell-light',
      '--app-glass-shell-dark',
      '--app-glass-editor-light',
      '--app-glass-editor-dark',
      '--app-glass-card-light',
      '--app-glass-card-dark',
      '--app-glass-sheen',
      '--app-glass-rim',
    ]
    for (const v of vars) root.style.removeProperty(v)
    return
  }
  const k = Math.min(1, Math.max(0, (settingStore.settings.appLiquidGlassIntensity ?? 60) / 100))
  root.setAttribute('data-liquid-glass', 'true')
  root.style.setProperty('--app-glass-blur', `${Math.round(14 + k * 28)}px`)
  root.style.setProperty('--app-glass-sat', `${Math.round(150 + k * 130)}%`)
  root.style.setProperty('--app-glass-shell-light', `${Math.round(46 - k * 34)}%`)
  root.style.setProperty('--app-glass-shell-dark', `${Math.round(42 - k * 30)}%`)
  root.style.setProperty('--app-glass-editor-light', `${Math.round(44 - k * 34)}%`)
  root.style.setProperty('--app-glass-editor-dark', `${Math.round(38 - k * 28)}%`)
  root.style.setProperty('--app-glass-card-light', `${Math.round(52 - k * 34)}%`)
  root.style.setProperty('--app-glass-card-dark', `${Math.round(44 - k * 28)}%`)
  root.style.setProperty('--app-glass-sheen', (0.35 + k * 0.65).toFixed(2))
  root.style.setProperty('--app-glass-rim', (0.4 + k * 0.6).toFixed(2))
})

// 当 windowAlpha = 1.0 且未开全应用液体玻璃时，内容容器使用不透明背景，防止任何透明区域露出毛玻璃
// 当 windowAlpha < 1.0 或开启全应用液体玻璃时，外层透明不叠加实底色，让 macOS 原生 NSVisualEffectView 磨玻璃直接透出
const contentStyle = computed(() => {
  if (settingStore.settings.appLiquidGlass || settingStore.settings.windowAlpha < 1.0) {
    return { background: 'transparent' }
  }
  const useNotePanel = currentView.value === 'editor' && settingStore.settings.noteBorderWidth === 0
  return {
    background: useNotePanel ? 'var(--note-panel)' : 'var(--color-background)',
  }
})

function openSettings() {
  currentView.value = 'settings'
}

function closeSettings() {
  currentView.value = 'editor'
}

function openSearchPage() {
  currentView.value = 'search'
}

function closeSearchPage() {
  noteStore.searchQuery = '' // 清空搜索关键词
  currentView.value = 'editor'
}

let unlistenFocus: (() => void) | null = null
let themeObserver: MutationObserver | null = null

// 根据 windowAlpha 同步背景层透明度与 --color-surface
// 调低时大幅降低背景层不透明度（12% ~ 90%）以充分展现原生磨玻璃质感，同时文字仍保持 86% ~ 100% 清晰
function updateSurfaceColor() {
  const alpha = Math.min(1, Math.max(0.6, settingStore.settings.windowAlpha))
  const root = document.documentElement
  if (alpha >= 1.0) {
    const isDark = root.getAttribute('data-theme') === 'dark'
    root.style.setProperty('--color-surface', isDark ? '#1e1e1e' : '#ebeef2')
    root.style.setProperty('--window-bg-alpha', '100%')
    root.style.setProperty('--side-panel-alpha', '100%')
  } else {
    const ratio = (alpha - 0.6) / 0.4
    const bgPct = Math.round(12 + ratio * 78)
    const sidePct = Math.round(24 + ratio * 68)
    root.style.setProperty('--color-surface', '')
    root.style.setProperty('--window-bg-alpha', `${bgPct}%`)
    root.style.setProperty('--side-panel-alpha', `${sidePct}%`)
  }
}

// 检查窗口是否在可见显示器内，若不在则居中到主显示器
async function ensureWindowVisible() {
  try {
    const appWindow = getCurrentWindow()
    const pos = await appWindow.innerPosition()
    const size = await appWindow.outerSize()
    const monitors = await availableMonitors()
    if (monitors.length === 0) return
    const isOnScreen = monitors.some(m => (
      pos.x + size.width > m.position.x &&
      pos.x < m.position.x + m.size.width &&
      pos.y + size.height > m.position.y &&
      pos.y < m.position.y + m.size.height
    ))
    if (!isOnScreen) {
      const m = monitors[0]
      const x = Math.round(m.position.x + (m.size.width - size.width) / 2)
      const y = Math.round(m.position.y + (m.size.height - size.height) / 2)
      await appWindow.setPosition(new PhysicalPosition(x, y))
    }
  } catch {
    // 静默处理，不作为核心功能阻塞
  }
}
onMounted(async () => {
  // 先同步加载本地设置，避免已确认隐私的用户在等待 IPC 时闪烁引导页
  settingStore.loadSettings()

  // 获取 Tauri 窗口实例
  const appWindow = getCurrentWindow()

  // 冷启动时强制居中（需尽早执行，避免等待 iCloud 加载等耗时操作）
  await appWindow.center()

  // 启动时把 macOS 应用图标同步成设置里选中的 Logo（后台进行，不阻塞界面）
  void syncAppIcon(settingStore.settings.noteLogoVariant)

  // 应用窗口透明度（全应用液体玻璃开启时由玻璃强度统一控制通透，保持原生窗口 alpha=1.0）
  if (!settingStore.settings.appLiquidGlass && settingStore.settings.windowAlpha < 1.0) {
    await invoke('set_window_alpha', { alpha: settingStore.settings.windowAlpha })
  }

  // 先恢复工作空间：后面所有磁盘读写都要按当前空间解析根目录
  await workspaceStore.initialize()

  // 再加载目录结构：笔记文件名 / 磁盘目录都依赖目录名字链
  await directoryStore.loadDirectories()

  // Load notes from iCloud (will create initial note if none exists)
  await noteStore.initialize()

  // 按设置把钉在桌面上的笔记卡片还原出来（要笔记数据在手才行）
  void desktopNotes.start()

  // 后台挂上 WebDAV 自动同步：开了同步的空间启动时先拉一次，之后保存笔记 30 秒后推送
  void useWebdavSync().startAutoSync()

  // 如果启用了"记忆上次文件夹"，恢复上次选择的目录
  if (settingStore.settings.rememberLastDirectory) {
    const lastDirId = directoryStore.restoreLastDirectory()
    if (lastDirId !== null) {
      noteStore.setFilterDirectory(lastDirId)
    }
  }

  // 同步窗口置顶状态并监听焦点变化
  await appWindow.setAlwaysOnTop(settingStore.settings.alwaysOnTop)

  // 窗口失去焦点时隐藏（置顶时不隐藏，对话框打开时不隐藏）
  unlistenFocus = await appWindow.onFocusChanged(({ payload: focused }) => {
    if (
      !focused
      && !settingStore.settings.alwaysOnTop
      && !isNativeDialogCurrentlyOpen()
      && !isMainAutoHideSuppressed()
      // 首次启动还没走完引导：窗口常显，别让用户对着空桌面发呆
      && !isFirstRun.value
      // 快捷键练习期间窗口也得杵着，等用户亲手收起
      && !showShortcutCoach.value
      // 切换工作空间要重建目录树和笔记索引，期间窗口会短暂抖动一次焦点，
      // 不该被当成「用户点走了」而自动隐藏
      && !workspaceStore.switching
    ) {
      appWindow.hide()
    }
    if (focused) {
      // 窗口获得焦点时检查是否在可见显示器内
      ensureWindowVisible()
      // 按回快捷键把窗口叫回来了 -> 标记第一步快捷键练习完成（不直接关闭整个多步引导）
      if (showShortcutCoach.value && coachPhase.value === 'hidden') coachPhase.value = 'done'
      // 长期常驻不退出时，窗口回到前台顺带按频率检查是否到期
      if (isAppReady.value) {
        void checkForUpdatesIfDue(settingStore.settings.updateCheckFrequency)
      }
    } else if (showShortcutCoach.value && coachPhase.value === 'start') {
      // 后端事件没送到时的兜底：确认窗口是真的被收起了，
      // 而不是用户只是点了别的应用（那样窗口还杵在原地）。
      void appWindow
        .isVisible()
        .then((visible) => {
          if (!visible && showShortcutCoach.value && coachPhase.value === 'start') {
            coachPhase.value = 'hidden'
          }
        })
        .catch(() => {})
    }
  })
  window.addEventListener('keydown', handleAppKeydown)
  // 监听系统主题变化，同步 surface 背景色
  themeObserver = new MutationObserver(() => updateSurfaceColor())
  themeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] })

  // 标记初始化完成
  isAppReady.value = true
  // 冷启动时按设置的检查频率自动检查更新
  await checkForUpdatesIfDue(settingStore.settings.updateCheckFrequency)
})

onUnmounted(() => {
  window.removeEventListener('keydown', handleAppKeydown)
  desktopNotes.stop()
  if (unlistenFocus) {
    unlistenFocus()
  }
  if (themeObserver) {
    themeObserver.disconnect()
  }
})
</script>

<template>
  <div
    class="app-container"
    :class="{
      'is-liquid-glass': settingStore.settings.appLiquidGlass,
      'is-dark': currentTheme === 'dark',
    }"
    :style="contentStyle"
  >
    <!-- 全应用 Liquid Glass 独立光学壳层：承载整窗折射底、顶部曲面高光与 1.5px 棱镜描边环 -->
    <div v-if="settingStore.settings.appLiquidGlass" class="app-liquid-glass-bg" aria-hidden="true"></div>
    <div class="app-background" :class="{ 'show-grid': settingStore.settings.showGrid }"></div>
    <!-- 加载遮罩 - 防止开机自启时iCloud未准备好导致空白 -->
    <div v-if="!isAppReady" class="app-loading">
      <div class="app-loading-content">
        <i class="i-mdi-loading animate-spin"></i>
        <span>{{ $t('app.loading') }}</span>
      </div>
    </div>
    <div v-else class="app-content">
      <TitleBar
        v-if="currentView !== 'settings'"
        @open-settings="openSettings"
        @open-search="openSearchPage"
        @visible-change="titleBarVisible = $event"
      />
      <SearchPage v-if="currentView === 'search'" @close="closeSearchPage" />
      <Settings v-else-if="currentView === 'settings'" @back="closeSettings" />
      <div v-else class="editor-view">
        <Transition name="sidebar-slide">
          <FileTree
            v-show="sidebarVisible"
            :visible="sidebarVisible"
            :width="sidebarWidth"
            :title-bar-visible="titleBarVisible"
            @collapse="toggleSidebar"
            @resize="handleSidebarResize"
            @open-settings="openSettings"
          />
        </Transition>
        <!-- 侧栏开关：贴在编辑器左下角、字数统计的上方（原来展开按钮的位置） -->
        <div class="editor-main">
          <Editor />
          <button
            class="sidebar-open-btn"
            :title="sidebarVisible ? $t('fileTree.collapse') : $t('fileTree.expand')"
            @click="toggleSidebar"
          >
            <i :class="sidebarVisible ? 'i-mdi-chevron-double-left' : 'i-mdi-page-layout-sidebar-left'"></i>
          </button>
        </div>
      </div>

      <!-- 更新提示 -->
      <div v-if="showUpdateToast" class="update-toast">
        <div class="update-toast-content">
          <i v-if="downloadState === 'downloading'" class="i-mdi-loading animate-spin"></i>
          <i v-else class="i-mdi-update"></i>
          <span v-if="downloadState === 'downloading'">{{ $t('app.downloading', { progress: downloadProgress }) }}</span>
          <span v-else>{{ $t('app.updateFound', { version: latestVersion }) }}</span>
        </div>
        <button
          class="update-toast-btn"
          :disabled="downloadState === 'downloading'"
          @click="downloadAndInstall"
        >
          <span v-if="downloadState === 'downloading'">{{ downloadProgress }}%</span>
          <span v-else>{{ $t('app.download') }}</span>
        </button>
      </div>
    </div>

    <!-- 首次启动：先把隐私承诺摊在面前，点「我知道了」才进主界面（只弹一次） -->
    <PrivacyWelcome
      v-if="!settingStore.settings.privacyAcknowledged"
      @acknowledge="acknowledgePrivacy"
    />

    <!-- 内置使用教程：第一次启动自动弹一次，关掉后不再自动出现 -->
    <GuidePanel v-if="showGuide" :first-run="isFirstRun" @close="closeGuide" />

    <!-- 首次启动交互式多步引导（居中卡片，涵盖唤出快捷键、目录栏、搜索页、背景配色、液体玻璃等） -->
    <ShortcutCoach
      v-if="showShortcutCoach && !showGuide"
      :phase="coachPhase"
      :sidebar-visible="sidebarVisible"
      :is-search-open="currentView === 'search'"
      :theme="currentTheme"
      @toggle-sidebar="toggleSidebar"
      @toggle-search="currentView === 'search' ? closeSearchPage() : openSearchPage()"
      @ensure-editor="currentView = 'editor'"
      @skip="finishShortcutCoach"
    />

    <!-- 应用内确认框：WKWebView 不支持 window.confirm，统一走这里 -->
    <ConfirmDialog />

    <!-- 全应用 Liquid Glass 顶层棱镜描边 + 曲面高光层（z-index 置于内容之上且不拦截点击，确保玻璃高光与棱镜边缘不被编辑区/设置页遮住） -->
    <div v-if="settingStore.settings.appLiquidGlass" class="app-liquid-glass-rim" aria-hidden="true"></div>
  </div>
</template>

<style scoped>
.app-container {
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  position: relative;
  /* 确保容器真正透明 */
  background: transparent;
  /* 裁剪圆角 - 与原生 NSVisualEffectView 圆角 (16px) 保持一致 */
  overflow: hidden;
  border-radius: 16px;
}

/* ================================================================
   全应用 Liquid Glass 整窗光学壳层：
   - .app-liquid-glass-bg (z-index: 0)：真正高通透的晶莹底膜，让原生 macOS vibrancy 大面积透出
   - .app-liquid-glass-rim (z-index: 90)：顶层曲面反光 + 1px 连续棱镜玻璃描边，不被任何视图遮挡
   ================================================================ */
.app-liquid-glass-bg {
  position: absolute;
  inset: 0;
  border-radius: 16px;
  pointer-events: none;
  z-index: 0;
  overflow: hidden;
  background:
    radial-gradient(70% 50% at 88% 100%, rgba(120, 178, 255, 0.2) 0%, rgba(180, 148, 255, 0.1) 45%, transparent 72%),
    color-mix(in srgb, var(--note-panel, #ffffff) var(--app-glass-shell-light, 18%), transparent);
  backdrop-filter: blur(var(--app-glass-blur, 31px)) saturate(var(--app-glass-sat, 228%)) brightness(1.03);
  -webkit-backdrop-filter: blur(var(--app-glass-blur, 31px)) saturate(var(--app-glass-sat, 228%)) brightness(1.03);
}

.app-container.is-dark .app-liquid-glass-bg {
  background:
    radial-gradient(75% 50% at 85% 100%, rgba(100, 160, 255, 0.14) 0%, rgba(165, 130, 255, 0.08) 45%, transparent 72%),
    color-mix(in srgb, var(--note-panel, #14161e) var(--app-glass-shell-dark, 17%), transparent);
  backdrop-filter: blur(var(--app-glass-blur, 31px)) saturate(var(--app-glass-sat, 228%)) brightness(1.06);
  -webkit-backdrop-filter: blur(var(--app-glass-blur, 31px)) saturate(var(--app-glass-sat, 228%)) brightness(1.06);
}

.app-liquid-glass-rim {
  position: absolute;
  inset: 0;
  border-radius: 16px;
  pointer-events: none;
  z-index: 90;
  overflow: hidden;
  box-shadow:
    inset 0 0 0 0.5px rgba(255, 255, 255, 0.28),
    inset 0 0 14px rgba(255, 255, 255, 0.06);
}

.app-container.is-dark .app-liquid-glass-rim {
  box-shadow:
    inset 0 0 0 0.5px rgba(255, 255, 255, 0.2),
    inset 0 0 18px rgba(130, 185, 255, 0.06);
}

/* 柔和的底部冷蓝/淡紫折射回光，不给顶部拉长白条 */
.app-liquid-glass-rim::before {
  content: '';
  position: absolute;
  inset: 0;
  border-radius: inherit;
  background:
    radial-gradient(85% 16% at 78% 102%, rgba(96, 165, 250, 0.18) 0%, rgba(167, 139, 250, 0.1) 46%, transparent 78%);
  opacity: var(--app-glass-sheen, 0.74);
  pointer-events: none;
}

.app-container.is-dark .app-liquid-glass-rim::before {
  background:
    radial-gradient(85% 16% at 75% 102%, rgba(96, 165, 250, 0.15) 0%, rgba(167, 139, 250, 0.08) 46%, transparent 78%);
  opacity: var(--app-glass-sheen, 0.74);
}

/* 整窗 1px 柔和连续玻璃描边环：四周均匀冷灰蓝/淡紫过渡，上边不发白 */
.app-liquid-glass-rim::after {
  content: '';
  position: absolute;
  inset: 0;
  border-radius: inherit;
  padding: 1px;
  background: linear-gradient(
    145deg,
    rgba(145, 160, 185, 0.36) 0%,
    rgba(120, 165, 225, 0.38) 38%,
    rgba(165, 145, 225, 0.32) 70%,
    rgba(145, 160, 185, 0.36) 100%
  );
  -webkit-mask: linear-gradient(#000 0 0) content-box, linear-gradient(#000 0 0);
  -webkit-mask-composite: xor;
  mask: linear-gradient(#000 0 0) content-box, linear-gradient(#000 0 0);
  mask-composite: exclude;
  opacity: var(--app-glass-rim, 0.76);
  pointer-events: none;
}

.app-container.is-dark .app-liquid-glass-rim::after {
  padding: 1px;
  background: linear-gradient(
    145deg,
    rgba(255, 255, 255, 0.26) 0%,
    rgba(120, 185, 255, 0.24) 36%,
    rgba(170, 145, 255, 0.2) 68%,
    rgba(255, 255, 255, 0.24) 100%
  );
  opacity: var(--app-glass-rim, 0.76);
}

/* 毛玻璃背景层 - 由 macOS 原生 NSVisualEffectView 渲染 */
.app-background {
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  bottom: 0;
  z-index: 0;
  overflow: hidden;
  background: transparent !important;
  /* 圆角 - 与原生 NSVisualEffectView 圆角 (16px) 保持一致 */
  border-radius: 16px;
}

/* 深色模式毛玻璃 - 由 macOS 原生 NSVisualEffectView 渲染 */
@media (prefers-color-scheme: dark) {
  .app-background {
    background: transparent !important;
  }
}

/* Grid background */
.app-background.show-grid::after {
  content: '';
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  bottom: 0;
  background-image:
    linear-gradient(var(--color-border) 1px, transparent 1px),
    linear-gradient(90deg, var(--color-border) 1px, transparent 1px);
  background-size: 20px 20px;
  background-position: -1px -1px;
  opacity: 0.5;
  pointer-events: none;
}

.app-content {
  position: relative;
  z-index: 1;
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  /* 内容区域完全透明，让毛玻璃透出来 */
  background: transparent;
  /* 圆角 - 与原生 NSVisualEffectView 圆角 (16px) 保持一致 */
  border-radius: 16px;
}

/* 加载遮罩 */
.app-loading {
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  bottom: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  background: var(--color-background);
  z-index: 100;
}

.app-loading-content {
  display: flex;
  align-items: center;
  gap: 12px;
  color: var(--color-text-secondary);
  font-size: 14px;
}

.app-loading-content i {
  font-size: 20px;
}

.animate-spin {
  animation: spin 1s linear infinite;
}

/* 编辑器视图：左侧文件树 + 右侧编辑器 */
.editor-view {
  flex: 1;
  display: flex;
  min-height: 0;
  min-width: 0;
  overflow: hidden;
}

.editor-main {
  position: relative;
  flex: 1;
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
}

/* 目录侧栏出现 / 消失动画：3D 折翼弹入 + 景深聚焦，编辑器同步平滑让位 */
.sidebar-slide-enter-active {
  transition:
    margin-left 400ms cubic-bezier(0.22, 1, 0.36, 1),
    opacity 280ms var(--ease-out),
    filter 340ms var(--ease-out),
    transform 420ms cubic-bezier(0.34, 1.32, 0.64, 1) !important;
  transform-origin: left center;
  pointer-events: none;
}

.sidebar-slide-leave-active {
  transition:
    margin-left 280ms cubic-bezier(0.4, 0, 0.2, 1),
    opacity 210ms ease,
    filter 220ms ease,
    transform 280ms cubic-bezier(0.4, 0, 0.2, 1) !important;
  transform-origin: left center;
  pointer-events: none;
}

.sidebar-slide-enter-from {
  margin-left: calc(-1 * var(--sidebar-w, 226px)) !important;
  opacity: 0;
  filter: blur(8px);
  transform: perspective(900px) translateX(-34px) rotateY(-18deg) scale(0.9);
}

.sidebar-slide-enter-to {
  opacity: 1;
  filter: blur(0);
  transform: perspective(900px) translateX(0) rotateY(0deg) scale(1);
}

.sidebar-slide-leave-from {
  opacity: 1;
  filter: blur(0);
  transform: perspective(900px) translateX(0) rotateY(0deg) scale(1);
}

.sidebar-slide-leave-to {
  margin-left: calc(-1 * var(--sidebar-w, 226px)) !important;
  opacity: 0;
  filter: blur(6px);
  transform: perspective(900px) translateX(-26px) rotateY(-12deg) scale(0.92);
}

/* 文件树收起后：展开按钮浮在编辑器左下角、字数统计胶囊的正上方 */
.sidebar-open-btn {
  position: absolute;
  left: 10px;
  bottom: 44px;
  z-index: 20;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  border: none;
  border-radius: 50%;
  background-color: var(--color-surface);
  color: var(--color-text-secondary);
  box-shadow: var(--shadow-xs);
  cursor: pointer;
  opacity: 0.6;
  backdrop-filter: blur(10px);
  -webkit-backdrop-filter: blur(10px);
  transition:
    opacity var(--duration-fast) var(--ease-out),
    background-color var(--duration-fast) var(--ease-out),
    transform 180ms cubic-bezier(0.22, 1, 0.36, 1),
    box-shadow var(--duration-fast) var(--ease-out);
}

.sidebar-open-btn i {
  font-size: 15px;
  transition: transform 200ms cubic-bezier(0.22, 1, 0.36, 1);
}

.sidebar-open-btn:hover {
  opacity: 1;
  background-color: var(--color-popup-bg);
  transform: scale(1.1);
  box-shadow: var(--shadow-sm);
}

.sidebar-open-btn:active {
  transform: scale(0.92);
}

.app-container.is-liquid-glass .sidebar-open-btn {
  opacity: 0.85;
  background: linear-gradient(165deg, rgba(255, 255, 255, 0.78), rgba(235, 244, 255, 0.56));
  border: 1px solid rgba(110, 145, 200, 0.28);
  box-shadow:
    0 4px 12px -2px rgba(30, 52, 94, 0.18),
    inset 0 1px 0 rgba(255, 255, 255, 0.95);
  backdrop-filter: blur(18px) saturate(190%);
  -webkit-backdrop-filter: blur(18px) saturate(190%);
}

.app-container.is-liquid-glass.is-dark .sidebar-open-btn {
  background: linear-gradient(170deg, rgba(44, 48, 60, 0.74), rgba(24, 28, 38, 0.62));
  border-color: rgba(255, 255, 255, 0.16);
  box-shadow:
    0 4px 14px -2px rgba(0, 0, 0, 0.48),
    inset 0 1px 0 rgba(255, 255, 255, 0.22);
}

.app-container.is-liquid-glass .update-toast {
  background: linear-gradient(165deg, rgba(255, 255, 255, 0.82), rgba(236, 244, 255, 0.68));
  border-color: rgba(110, 145, 200, 0.32);
  box-shadow:
    0 12px 32px -6px rgba(30, 52, 94, 0.22),
    inset 0 1.5px 0 rgba(255, 255, 255, 0.96);
  backdrop-filter: blur(24px) saturate(200%);
  -webkit-backdrop-filter: blur(24px) saturate(200%);
}

.app-container.is-liquid-glass.is-dark .update-toast {
  background: linear-gradient(170deg, rgba(38, 42, 54, 0.78), rgba(22, 25, 34, 0.68));
  border-color: rgba(255, 255, 255, 0.16);
  box-shadow:
    0 12px 34px -6px rgba(0, 0, 0, 0.56),
    inset 0 1px 0 rgba(255, 255, 255, 0.22);
}

.update-toast {
  position: absolute;
  bottom: 20px;
  left: 50%;
  transform: translateX(-50%);
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 16px;
  background: var(--color-surface);
  border: 1px solid color-mix(in srgb, var(--color-primary) 40%, transparent);
  border-radius: var(--radius-md);
  box-shadow: var(--shadow-md);
  z-index: 1000;
  backdrop-filter: blur(12px);
  -webkit-backdrop-filter: blur(12px);
}

.update-toast-content {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 14px;
  color: var(--color-primary);
}

.update-toast-content i {
  font-size: 18px;
}

.update-toast-btn {
  padding: 6px 12px;
  background: var(--color-primary);
  border: none;
  border-radius: var(--radius-sm);
  font-size: 13px;
  font-weight: 500;
  color: white;
  cursor: pointer;
  transition: opacity var(--duration-fast) var(--ease-out), transform var(--duration-fast) var(--ease-out);
}

.update-toast-btn:hover {
  opacity: 0.9;
}

.update-toast-btn:active {
  transform: scale(0.97);
}
</style>
