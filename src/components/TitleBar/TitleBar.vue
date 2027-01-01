<script setup lang="ts">
import { ref, computed, nextTick, onMounted, onUnmounted, watch } from 'vue'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { PhysicalPosition } from '@tauri-apps/api/dpi'
import { open, save } from '@tauri-apps/plugin-dialog'
import { readTextFile, writeTextFile } from '@tauri-apps/plugin-fs'
import { useNoteStore, extractTitle } from '@/stores/noteStore'
import { useSettingStore } from '@/stores/settingStore'
import { setNativeDialogOpen } from '@/stores/dialogStore'
import { usePinWindow } from '@/composables/usePinWindow'
import { useDesktopNotes } from '@/composables/useDesktopNotes'

const noteStore = useNoteStore()
const settingStore = useSettingStore()
// 置顶开关：取消置顶时按设置决定窗口显示/隐藏
const { togglePin: applyTogglePin } = usePinWindow()
// 钉到桌面：每一篇打开一个常驻卡片窗口
const desktopNotes = useDesktopNotes()
const onDesktop = computed(() => desktopNotes.isOnDesktop(noteStore.currentNoteId))

async function toggleDesktop() {
  const noteId = noteStore.currentNoteId
  if (!noteId) return
  await desktopNotes.toggle(noteId)
}

// 安全获取 Tauri 窗口，非 Tauri 环境下返回 null
const isTauri = typeof window !== 'undefined' && ('__TAURI__' in window || '__TAURI_INTERNALS__' in window)
const appWindow = isTauri ? getCurrentWindow() : null

// 响应式追踪置顶状态
const isPinned = computed(() => settingStore.settings.alwaysOnTop)

// 当前笔记标题：取正文首个有内容的行，去掉 Markdown 语法只显示文字
// 无实际内容时不显示（extractTitle 兜底返回 'Untitled'，这里视为空）
const noteTitle = computed(() => {
  const content = noteStore.currentNote?.content
  if (!content) return ''
  const title = extractTitle(content)
  return title === 'Untitled' ? '' : title
})

// 标题栏上显示的名字：正文没标题时退回到文件名（空笔记也能点开改）
const displayTitle = computed(() => {
  if (noteTitle.value) return noteTitle.value
  return (noteStore.currentNote?.fileName ?? '').replace(/\.md$/i, '')
})

// 标题栏行为：auto-hide 默认隐藏鼠标悬停时显示，always-show 始终显示
const isVisible = ref(false)

// 点击标题栏文件名可直接重命名（文件名 + 正文标题行一起改）
const renaming = ref(false)
const renameDraft = ref('')
const renameInputRef = ref<HTMLInputElement | null>(null)

function startRename() {
  const note = noteStore.currentNote
  if (!note) return
  renameDraft.value = displayTitle.value || noteTitle.value || note.fileName?.replace(/\.md$/i, '') || ''
  renaming.value = true
  // 编辑期间不要让标题栏因鼠标离开而消失
  isVisible.value = true
  nextTick(() => {
    renameInputRef.value?.focus()
    renameInputRef.value?.select()
  })
}

async function commitRename() {
  if (!renaming.value) return
  const note = noteStore.currentNote
  const name = renameDraft.value.trim()
  renaming.value = false
  if (!note || !name || name === displayTitle.value) return
  await noteStore.renameNoteFile(note.id, name)
}

function cancelRename() {
  if (!renaming.value) return
  renaming.value = false
}

const titleBarVisible = computed(() => isVisible.value || isPinned.value || settingStore.settings.titleBarBehavior === 'always-show')

function showTitleBar() {
  isVisible.value = true
}

function hideTitleBar() {
  if (dragState) return
  if (renaming.value) return
  isVisible.value = false
}

async function minimizeWindow() {
  await appWindow?.minimize()
}

async function toggleFullscreen() {
  await appWindow?.toggleMaximize()
}

async function closeWindow() {
  if (settingStore.settings.closeBehavior === 'quit') {
    // 退出前先把防抖队列里的内容落盘，否则最后一个保存窗口里的编辑会丢
    try {
      await noteStore.flushPendingSave()
    } catch (e) {
      console.error('flushPendingSave before quit failed:', e)
    }
    const { invoke } = await import('@tauri-apps/api/core')
    await invoke('exit_app')
  } else {
    await appWindow?.hide()
  }
}

async function togglePin() {
  // 调用 Tauri API 设置窗口置顶；取消置顶时的显示/隐藏由设置决定
  try {
    await applyTogglePin()
  } catch (e) {
    console.error('setAlwaysOnTop failed:', e)
  }
}

async function createNoteAfterCurrent() {
  await noteStore.createNoteAfterCurrent()
}

function deleteCurrentNote() {
  window.dispatchEvent(new CustomEvent('marknote:delete-note'))
}

async function importMarkdown() {
  setNativeDialogOpen(true)
  try {
    const file = await open({
      multiple: false,
      filters: [{ name: 'Markdown', extensions: ['md', 'markdown', 'txt'] }]
    })
    if (file) {
      const content = await readTextFile(file)
      const title = file.split('/').pop()?.replace(/\.(md|markdown|txt)$/, '') || 'Imported Note'
      await noteStore.createNoteWithContent(title, content)
    }
  } catch (e) {
    console.error('Import failed:', e)
  } finally {
    setNativeDialogOpen(false)
    // 无论成功、取消还是错误，都要恢复窗口焦点
    await appWindow?.show()
    await appWindow?.setFocus()
  }
}

async function exportMarkdown() {
  const note = noteStore.currentNote
  if (!note) return
  setNativeDialogOpen(true)
  try {
    const file = await save({
      defaultPath: `${note.title}.md`,
      filters: [{ name: 'Markdown', extensions: ['md'] }]
    })
    if (file) {
      await writeTextFile(file, note.content)
    }
  } catch (e) {
    console.error('Export failed:', e)
  } finally {
    setNativeDialogOpen(false)
    // 无论成功、取消还是错误，都要恢复窗口焦点
    await appWindow?.show()
    await appWindow?.setFocus()
  }
}

const emit = defineEmits<{
  (e: 'openSettings'): void
  (e: 'openSearch'): void
  (e: 'visibleChange', visible: boolean): void
}>()

watch(titleBarVisible, (visible) => {
  emit('visibleChange', visible)
}, { immediate: true })

function openSettings() {
  emit('openSettings')
}

let dragState = false
let dragWinX = 0
let dragWinY = 0
let dragStartX = 0
let dragStartY = 0
let lastScreenX = 0
let lastScreenY = 0
let rafId = 0

async function startDrag(e: MouseEvent) {
  if ((e.target as HTMLElement).closest('button, input, .window-controls, .right-actions')) {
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

onMounted(() => {
  document.addEventListener('mousemove', onDragMove)
  document.addEventListener('mouseup', onDragEnd)
})

onUnmounted(() => {
  document.removeEventListener('mousemove', onDragMove)
  document.removeEventListener('mouseup', onDragEnd)
})

</script>

<template>
  <!-- 悬停触发区域 -->
  <div
    class="title-bar-trigger"
    @mouseenter="showTitleBar"
    @mouseleave="hideTitleBar"
  >
    <div
      class="title-bar"
      :class="{ visible: titleBarVisible }"
      @mousedown="startDrag"
    >
    <!-- Window Controls -->
    <div class="window-controls">
      <button class="window-btn close" @click="closeWindow" :title="$t('titlebar.close')">
        <span class="dot"></span>
      </button>
      <button class="window-btn minimize" @click="minimizeWindow" :title="$t('titlebar.minimize')">
        <span class="dot"></span>
      </button>
      <button class="window-btn fullscreen" @click="toggleFullscreen" :title="$t('titlebar.fullscreen')">
        <span class="dot"></span>
      </button>
    </div>

    <!-- 当前笔记标题：点击即可重命名（文件名与正文标题行一起改） -->
    <input
      v-if="renaming"
      ref="renameInputRef"
      v-model="renameDraft"
      class="note-title-input"
      :style="{ width: Math.min(Math.max(renameDraft.length + 2, 8), 40) + 'ch' }"
      spellcheck="false"
      @mousedown.stop
      @click.stop
      @keydown.enter.prevent="commitRename"
      @keydown.esc.prevent="cancelRename"
      @blur="commitRename"
    />
    <div
      v-else-if="displayTitle"
      class="note-title"
      :title="$t('titlebar.renameHint')"
      @mousedown.stop
      @click.stop="startRename"
    >{{ displayTitle }}</div>
    <div class="title-bar-spacer"></div>

    <!-- Right Actions -->
    <div class="right-actions">
      <button
        class="action-btn"
        @click.stop="emit('openSearch')"
        :title="$t('titlebar.search')"
      >
        <i class="i-mdi-magnify"></i>
      </button>
      <button
        class="action-btn"
        @click.stop="createNoteAfterCurrent"
        :title="$t('titlebar.newNote')"
      >
        <i class="i-mdi-plus"></i>
      </button>
      <button
        class="action-btn"
        :class="{ active: isPinned }"
        @click.stop="togglePin"
        :title="isPinned ? $t('titlebar.unpin') : $t('titlebar.pin')"
      >
        <i :class="isPinned ? 'i-mdi-arrow-up-bold-box' : 'i-mdi-arrow-up-bold-box-outline'"></i>
      </button>
      <button
        class="action-btn desktop-btn"
        :class="{ active: onDesktop }"
        @click.stop="toggleDesktop"
        :title="onDesktop ? $t('titlebar.desktopNoteOn') : $t('titlebar.desktopNote')"
      >
        <i :class="onDesktop ? 'i-mdi-pin' : 'i-mdi-pin-outline'"></i>
      </button>
      <button
        class="action-btn"
        @click.stop="deleteCurrentNote"
        :title="$t('titlebar.deleteNote')"
      >
        <i class="i-mdi-delete"></i>
      </button>
      <button
        class="action-btn"
        @click.stop="importMarkdown"
        :title="$t('titlebar.import')"
      >
        <i class="i-mdi-import"></i>
      </button>
      <button
        class="action-btn"
        @click.stop="exportMarkdown"
        :title="$t('titlebar.export')"
      >
        <i class="i-mdi-export"></i>
      </button>
      <button class="action-btn" @click="openSettings" :title="$t('titlebar.settings')">
        <i class="i-mdi-cog"></i>
      </button>
    </div>
  </div>
  </div>
</template>

<style scoped>
/* 悬停触发区域 - 整个上侧；高度控制在 10px，既与下方 margin-top:8px 的标题栏重叠防断触，又避免覆盖侧栏顶部的空间切换按钮 */
.title-bar-trigger {
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  height: 10px;
  z-index: 100;
}

.title-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  height: 40px;
  padding: 0 14px;
  /* 悬浮玻璃条：薄雾底色 + 细描边 + 阴影，不再铺白/灰实底 */
  background: color-mix(in srgb, var(--color-background) 46%, transparent);
  -webkit-backdrop-filter: blur(22px) saturate(180%);
  backdrop-filter: blur(22px) saturate(180%);
  border: 1px solid var(--color-border);
  border-radius: 12px;
  margin: 8px 10px 0;
  box-shadow: var(--shadow-lg);
  user-select: none;
  cursor: pointer;
  gap: 20px;
  /* 默认隐藏（多滑出顶部留白，避免残留一条边） */
  opacity: 0;
  transform: translateY(calc(-100% - 8px));
  transition: opacity var(--duration-normal) var(--ease-out), transform var(--duration-normal) var(--ease-out);
  pointer-events: none;
}

.title-bar.visible {
  opacity: 1;
  transform: translateY(0);
  pointer-events: auto;
}

/* Window Controls - macOS style */
.window-controls {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.window-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 12px;
  height: 12px;
  border-radius: 50%;
  cursor: pointer;
  position: relative;
  transition: opacity var(--duration-fast) var(--ease-out), transform var(--duration-fast) var(--ease-out);
}

.window-btn:hover {
  opacity: 0.8;
  transform: scale(1.15);
}

.window-btn:active {
  transform: scale(0.9);
}

.window-btn .dot {
  display: none;
}

.window-btn.close {
  background-color: #ff5f57;
}

.window-btn.minimize {
  background-color: #febc2e;
}

.window-btn.fullscreen {
  background-color: #28c840;
}

/* 弹性占位，撑开标题与右侧操作区 */
.title-bar-spacer {
  flex: 1;
}

/* 当前笔记标题 - 靠左，超宽省略 */
.note-title {
  max-width: 40%;
  min-width: 0;
  font-size: 15px;
  font-weight: 600;
  color: var(--color-text);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  padding: 1px 6px;
  margin: 0 -6px;
  border-radius: 6px;
  cursor: text;
  transition: background-color 0.15s ease;
}

.note-title:hover {
  background-color: var(--color-hover, rgba(127, 127, 127, 0.14));
}

/* 重命名输入框：跟标题同样的字号字重，原地编辑 */
.note-title-input {
  max-width: 40%;
  min-width: 8ch;
  padding: 1px 6px;
  border: 1px solid var(--color-primary, #3b82f6);
  border-radius: 6px;
  outline: none;
  background-color: var(--color-surface, transparent);
  color: var(--color-text);
  font-family: inherit;
  font-size: 15px;
  font-weight: 600;
  line-height: 1.3;
}

/* Search Container */
.search-container {
  flex: 1;
  display: flex;
  align-items: center;
  max-width: 400px;
  position: relative;
}

.search-icon {
  position: absolute;
  left: 14px;
  color: var(--color-text-secondary);
  pointer-events: none;
  font-size: 18px;
  opacity: 0.6;
}

.search-input {
  width: 100%;
  height: 36px;
  padding: 0 14px 0 44px;
  font-size: 14px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: var(--color-background);
  color: var(--color-text);
  outline: none;
  transition: all var(--duration-fast) var(--ease-out);
}

.search-input:focus {
  border-color: var(--color-primary);
  box-shadow: 0 0 0 2px color-mix(in srgb, var(--color-primary) 20%, transparent);
}

.search-input::placeholder {
  color: var(--color-text-secondary);
  opacity: 0.6;
}

/* Right Actions */
.right-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
  pointer-events: auto !important;
}

.action-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  min-width: 32px;
  height: 32px;
  padding: 0 8px;
  border: none;
  border-radius: var(--radius-md);
  background: transparent;
  color: var(--color-text-secondary);
  cursor: pointer;
  transition: all var(--duration-fast) var(--ease-out);
  font-size: 14px;
  font-weight: 500;
  pointer-events: auto !important;
}

.action-btn:hover {
  background: color-mix(in srgb, var(--color-text) 9%, transparent);
}

.action-btn:active {
  transform: scale(0.93);
}

.action-btn.active {
  background: var(--color-primary);
  color: white;
}

.action-btn.active:hover {
  background: var(--color-primary-hover);
}

.action-btn i {
  font-size: 18px;
}

/* 全应用液体玻璃：悬浮标题栏升级为曲面高光 + 棱镜描边玻璃条 */
:global(html[data-liquid-glass='true'] .title-bar) {
  position: relative;
  background: linear-gradient(
    168deg,
    rgba(255, 255, 255, 0.68) 0%,
    rgba(235, 244, 255, 0.44) 55%,
    rgba(226, 236, 255, 0.48) 100%
  );
  border-color: rgba(110, 145, 200, 0.3);
  backdrop-filter: blur(var(--app-glass-blur, 28px)) saturate(var(--app-glass-sat, 204%)) brightness(1.03);
  -webkit-backdrop-filter: blur(var(--app-glass-blur, 28px)) saturate(var(--app-glass-sat, 204%)) brightness(1.03);
  box-shadow:
    0 12px 30px -8px rgba(30, 52, 94, 0.18),
    0 2px 8px -2px rgba(30, 52, 94, 0.08),
    inset 0 1.5px 0 rgba(255, 255, 255, 0.96),
    inset 0 -1px 0 rgba(100, 130, 180, 0.16);
}

:global(html[data-theme='dark'][data-liquid-glass='true'] .title-bar) {
  background: linear-gradient(
    172deg,
    rgba(44, 48, 60, 0.68) 0%,
    rgba(24, 27, 36, 0.54) 60%,
    rgba(18, 20, 28, 0.62) 100%
  );
  border-color: rgba(255, 255, 255, 0.15);
  box-shadow:
    0 12px 32px -8px rgba(0, 0, 0, 0.54),
    inset 0 1px 0 rgba(255, 255, 255, 0.22),
    inset 0 -1px 0 rgba(0, 0, 0, 0.42);
}

:global(html[data-liquid-glass='true'] .title-bar .action-btn:hover) {
  background: rgba(255, 255, 255, 0.56);
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.9);
}

:global(html[data-theme='dark'][data-liquid-glass='true'] .title-bar .action-btn:hover) {
  background: rgba(255, 255, 255, 0.12);
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.18);
}

:global(html[data-liquid-glass='true'] .title-bar .search-input) {
  background: rgba(255, 255, 255, 0.55);
  border-color: rgba(110, 145, 200, 0.28);
}

:global(html[data-theme='dark'][data-liquid-glass='true'] .title-bar .search-input) {
  background: rgba(255, 255, 255, 0.08);
  border-color: rgba(255, 255, 255, 0.15);
}
</style>
