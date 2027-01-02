<script setup lang="ts">
/**
 * 首次启动交互式多步引导（居中悬浮卡片，不遮挡背后操作，边看边试）。
 *
 * 共 6 步：
 * 1. ⌥⌘A 唤出 / 收起（实操检测）
 * 2. 目录栏隐藏与展开（⌘\ 或按钮实时切换）
 * 3. 搜索页面 & AI 笔记问答（⌘F 或按钮切过去预览）
 * 4. 笔记与侧栏背景配色（内置色块一键预览 + 侧栏跟随开关）
 * 5. 全应用液体玻璃（内置开关 + 强度滑块实时预览）
 * 6. 常用快捷键速览 & 完成引导
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useSettingStore } from '@/stores/settingStore'
import { useNoteStore } from '@/stores/noteStore'
import { noteColorOptionsFor } from '@/utils/noteColors'
import type { NoteThemeName } from '@/utils/noteColorTheme'

const props = defineProps<{
  /** start = 还没按过；hidden = 已按着收起一次；done = 已完整唤出/收起过一次 */
  phase: 'start' | 'hidden' | 'done'
  sidebarVisible: boolean
  isSearchOpen: boolean
  theme: NoteThemeName
}>()

const emit = defineEmits<{
  (e: 'skip'): void
  (e: 'toggle-sidebar'): void
  (e: 'toggle-search'): void
  (e: 'ensure-editor'): void
}>()

const { t } = useI18n()
const settingStore = useSettingStore()
const noteStore = useNoteStore()

const TOTAL_STEPS = 6
const step = ref(0)

// 按了 ⌥⌘A 没反应时的兜底提示
const showTrouble = ref(false)
let troubleTimer: ReturnType<typeof setTimeout> | null = null

// 记录用户在第 2 步是否亲手切换过目录栏
const sidebarTried = ref(false)
watch(() => props.sidebarVisible, () => {
  if (step.value === 1) sidebarTried.value = true
})

// 精选 6 款高颜值纸张底色供引导卡片内一键试色
const quickColors = computed(() => noteColorOptionsFor(props.theme).slice(0, 6))
const currentNoteBg = computed(() => noteStore.currentNote?.backgroundColor ?? '')

function applyNoteBg(color: string) {
  const note = noteStore.currentNote
  if (!note) return
  noteStore.updateNote(note.id, { backgroundColor: color })
}

function toggleSidebarFollow() {
  settingStore.updateSettings(
    'sidebarFollowNoteColor',
    !settingStore.settings.sidebarFollowNoteColor,
  )
}

function toggleLiquidGlass() {
  settingStore.updateSettings('appLiquidGlass', !settingStore.settings.appLiquidGlass)
}

function onGlassIntensityInput(event: Event) {
  const value = Number((event.target as HTMLInputElement).value)
  settingStore.updateSettings('appLiquidGlassIntensity', value)
}

function goToStep(next: number) {
  const clamped = Math.max(0, Math.min(TOTAL_STEPS - 1, next))
  // 离开「搜索页体验」步骤时自动回到编辑页，避免后面几步一直停在搜索页
  if (step.value === 2 && clamped !== 2 && props.isSearchOpen) {
    emit('ensure-editor')
  }
  step.value = clamped
}

function handleNext() {
  if (step.value >= TOTAL_STEPS - 1) {
    emit('skip')
  } else {
    goToStep(step.value + 1)
  }
}

function handlePrev() {
  if (step.value > 0) goToStep(step.value - 1)
}

const stepMeta = computed(() => {
  switch (step.value) {
    case 0:
      return {
        icon: 'i-mdi-keyboard-outline',
        title: t('coach.title'),
        sub: t('coach.sub'),
        keys: ['⌥', '⌘', 'A'],
      }
    case 1:
      return {
        icon: 'i-mdi-page-layout-sidebar-left',
        title: t('coach.sidebarTitle'),
        sub: t('coach.sidebarSub'),
        keys: ['⌘', '\\'],
      }
    case 2:
      return {
        icon: 'i-mdi-magnify',
        title: t('coach.searchTitle'),
        sub: t('coach.searchSub'),
        keys: ['⌘', 'F'],
      }
    case 3:
      return {
        icon: 'i-mdi-palette-outline',
        title: t('coach.bgTitle'),
        sub: t('coach.bgSub'),
        keys: [],
      }
    case 4:
      return {
        icon: 'i-mdi-blur',
        title: t('coach.glassTitle'),
        sub: t('coach.glassSub'),
        keys: [],
      }
    default:
      return {
        icon: 'i-mdi-rocket-launch-outline',
        title: t('coach.readyTitle'),
        sub: t('coach.readySub'),
        keys: [],
      }
  }
})

const shortcutSummary = computed(() => [
  { keys: ['⌥', '⌘', 'A'], label: t('coach.keyShow') },
  { keys: ['⌘', '\\'], label: t('coach.keySidebar') },
  { keys: ['⌘', 'F'], label: t('coach.keySearch') },
  { keys: ['⌘', 'N'], label: t('coach.keyNew') },
  { keys: ['⌘', '[ / ]'], label: t('coach.keyNav') },
  { keys: ['⇧', '⌘', 'P'], label: t('coach.keyPin') },
  { keys: ['⌘', ','], label: t('coach.keySettings') },
])

onMounted(() => {
  troubleTimer = setTimeout(() => {
    showTrouble.value = true
  }, 10000)
})

onBeforeUnmount(() => {
  if (troubleTimer) clearTimeout(troubleTimer)
  troubleTimer = null
})
</script>

<template>
  <div class="coach" role="dialog" aria-live="polite">
    <!-- 顶部进度指示 -->
    <div class="coach-progress">
      <div class="coach-dots" role="tablist">
        <button
          v-for="idx in TOTAL_STEPS"
          :key="idx"
          type="button"
          class="coach-dot"
          :class="{ 'is-active': step === idx - 1, 'is-passed': step > idx - 1 }"
          :aria-label="`${idx} / ${TOTAL_STEPS}`"
          @click="goToStep(idx - 1)"
        ></button>
      </div>
      <span class="coach-counter">{{ step + 1 }} / {{ TOTAL_STEPS }}</span>
    </div>

    <!-- 标题栏 -->
    <div class="coach-head">
      <div class="coach-badge">
        <i :class="stepMeta.icon"></i>
      </div>
      <div class="coach-titles">
        <p class="coach-title">{{ stepMeta.title }}</p>
        <p class="coach-sub">{{ stepMeta.sub }}</p>
      </div>
      <div v-if="stepMeta.keys.length" class="coach-keys" aria-hidden="true">
        <kbd v-for="k in stepMeta.keys" :key="k">{{ k }}</kbd>
      </div>
    </div>

    <!-- 步骤内容区 -->
    <div class="coach-body">
      <!-- 第 1 步：⌥⌘A 唤出 / 收起 -->
      <template v-if="step === 0">
        <ol class="coach-steps">
          <li :class="{ 'is-done': props.phase !== 'start', 'is-active': props.phase === 'start' }">
            <i :class="props.phase === 'start' ? 'i-mdi-circle-outline' : 'i-mdi-check-circle'"></i>
            <span>{{ t('coach.step1') }}</span>
          </li>
          <li :class="{ 'is-done': props.phase === 'done', 'is-active': props.phase === 'hidden' }">
            <i :class="props.phase === 'done' ? 'i-mdi-check-circle' : 'i-mdi-circle-outline'"></i>
            <span>{{ t('coach.step2') }}</span>
          </li>
        </ol>
        <p v-if="props.phase === 'done'" class="coach-success">
          <i class="i-mdi-check-circle"></i>
          <span>{{ t('coach.doneHotkey') }}</span>
        </p>
        <p v-else-if="showTrouble" class="coach-hint">
          {{ t('coach.trouble') }}
        </p>
      </template>

      <!-- 第 2 步：目录栏隐藏与展开 -->
      <template v-else-if="step === 1">
        <div class="coach-action-row">
          <span class="coach-status" :class="{ 'is-on': props.sidebarVisible }">
            <i :class="sidebarTried ? 'i-mdi-check-circle' : 'i-mdi-information-outline'"></i>
            <span>{{ props.sidebarVisible ? t('coach.sidebarStatusOn') : t('coach.sidebarStatusOff') }}</span>
          </span>
          <button type="button" class="coach-try-btn" @click="emit('toggle-sidebar')">
            <i :class="props.sidebarVisible ? 'i-mdi-chevron-double-left' : 'i-mdi-page-layout-sidebar-left'"></i>
            <span>{{ props.sidebarVisible ? t('coach.sidebarHideBtn') : t('coach.sidebarShowBtn') }}</span>
          </button>
        </div>
        <p class="coach-hint">{{ t('coach.sidebarHint') }}</p>
      </template>

      <!-- 第 3 步：搜索页 & AI 问答 -->
      <template v-else-if="step === 2">
        <div class="coach-action-row">
          <button type="button" class="coach-try-btn is-wide" @click="emit('toggle-search')">
            <i :class="props.isSearchOpen ? 'i-mdi-arrow-left' : 'i-mdi-magnify'"></i>
            <span>{{ props.isSearchOpen ? t('coach.searchBackBtn') : t('coach.searchOpenBtn') }}</span>
          </button>
        </div>
        <p class="coach-hint">{{ t('coach.searchHint') }}</p>
      </template>

      <!-- 第 4 步：笔记与侧栏背景配色 -->
      <template v-else-if="step === 3">
        <div class="coach-swatches">
          <button
            type="button"
            class="coach-swatch is-default"
            :class="{ 'is-selected': !currentNoteBg }"
            :title="t('coach.bgDefault')"
            @click="applyNoteBg('')"
          >
            <span>{{ t('coach.bgDefault') }}</span>
          </button>
          <button
            v-for="item in quickColors"
            :key="item.value"
            type="button"
            class="coach-swatch"
            :class="{ 'is-selected': currentNoteBg === item.value }"
            :style="{ background: item.swatch || item.value }"
            :title="t(item.nameKey)"
            @click="applyNoteBg(item.value)"
          ></button>
        </div>

        <button
          v-if="!settingStore.settings.appLiquidGlass"
          type="button"
          class="coach-toggle-row"
          :class="{ 'is-on': settingStore.settings.sidebarFollowNoteColor }"
          @click="toggleSidebarFollow"
        >
          <span>{{ t('coach.bgFollowSidebar') }}</span>
          <span class="coach-switch" :class="{ 'is-on': settingStore.settings.sidebarFollowNoteColor }">
            <span class="coach-switch-knob"></span>
          </span>
        </button>

        <p class="coach-hint">{{ t('coach.bgHint') }}</p>
      </template>

      <!-- 第 5 步：全应用液体玻璃 -->
      <template v-else-if="step === 4">
        <button
          type="button"
          class="coach-toggle-row"
          :class="{ 'is-on': settingStore.settings.appLiquidGlass }"
          @click="toggleLiquidGlass"
        >
          <span>{{ t('coach.glassToggle') }}</span>
          <span class="coach-switch" :class="{ 'is-on': settingStore.settings.appLiquidGlass }">
            <span class="coach-switch-knob"></span>
          </span>
        </button>

        <div v-if="settingStore.settings.appLiquidGlass" class="coach-slider-row">
          <span class="coach-slider-label">{{ t('coach.glassIntensity') }}</span>
          <input
            type="range"
            min="0"
            max="100"
            :value="settingStore.settings.appLiquidGlassIntensity"
            class="coach-slider"
            @input="onGlassIntensityInput"
          />
          <span class="coach-slider-val">{{ settingStore.settings.appLiquidGlassIntensity }}%</span>
        </div>

        <p class="coach-hint">{{ t('coach.glassHint') }}</p>
      </template>

      <!-- 第 6 步：快捷键速览 & 完成 -->
      <template v-else>
        <div class="coach-cheat-grid">
          <div v-for="item in shortcutSummary" :key="item.label" class="coach-cheat-item">
            <span class="coach-cheat-label">{{ item.label }}</span>
            <span class="coach-keys is-sm">
              <kbd v-for="k in item.keys" :key="k">{{ k }}</kbd>
            </span>
          </div>
        </div>
        <p class="coach-hint">{{ t('coach.readyHint') }}</p>
      </template>
    </div>

    <!-- 底部操作栏 -->
    <div class="coach-foot">
      <button type="button" class="coach-skip" @click="emit('skip')">
        {{ t('coach.skip') }}
      </button>
      <div class="coach-nav">
        <button v-if="step > 0" type="button" class="coach-btn-secondary" @click="handlePrev">
          <i class="i-mdi-chevron-left"></i>
          <span>{{ t('coach.prev') }}</span>
        </button>
        <button type="button" class="coach-btn-primary" @click="handleNext">
          <span>{{ step >= TOTAL_STEPS - 1 ? t('coach.finish') : t('coach.next') }}</span>
          <i v-if="step < TOTAL_STEPS - 1" class="i-mdi-chevron-right"></i>
        </button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.coach {
  position: fixed;
  left: 50%;
  top: 50%;
  transform: translate(-50%, -50%);
  z-index: 20020;
  width: 456px;
  max-width: calc(100vw - 32px);
  max-height: calc(100vh - 32px);
  display: flex;
  flex-direction: column;
  padding: 14px 18px 14px;
  border-radius: 16px;
  background: var(--color-background);
  border: 1px solid var(--color-border);
  box-shadow: 0 22px 60px rgba(0, 0, 0, 0.32);
  animation: coach-in 0.22s ease;
  overflow-y: auto;
}

.coach-progress {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 12px;
}

.coach-dots {
  display: flex;
  align-items: center;
  gap: 5px;
}

.coach-dot {
  width: 18px;
  height: 4px;
  padding: 0;
  border: none;
  border-radius: 999px;
  background: rgba(127, 127, 127, 0.22);
  cursor: pointer;
  transition: width 0.18s ease, background 0.18s ease;
}

.coach-dot.is-passed {
  background: color-mix(in srgb, var(--color-primary, #007aff) 55%, transparent);
}

.coach-dot.is-active {
  width: 28px;
  background: var(--color-primary, #007aff);
}

.coach-counter {
  font-size: 11px;
  font-variant-numeric: tabular-nums;
  color: var(--color-text-secondary, var(--color-text));
}

.coach-head {
  display: flex;
  align-items: flex-start;
  gap: 11px;
}

.coach-badge {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 34px;
  height: 34px;
  border-radius: 10px;
  background: rgba(0, 122, 255, 0.12);
  color: var(--color-primary, #007aff);
  flex-shrink: 0;
}

.coach-badge i {
  font-size: 19px;
}

.coach-titles {
  flex: 1;
  min-width: 0;
}

.coach-title {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
  color: var(--color-text);
}

.coach-sub {
  margin: 3px 0 0;
  font-size: 12px;
  line-height: 1.55;
  color: var(--color-text-secondary, var(--color-text));
}

.coach-keys {
  display: flex;
  align-items: center;
  gap: 3px;
  flex-shrink: 0;
}

.coach-keys kbd {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 21px;
  height: 21px;
  padding: 0 5px;
  border-radius: 5px;
  border: 1px solid var(--color-border);
  background: rgba(127, 127, 127, 0.1);
  color: var(--color-text);
  font-family: var(--font-mono, 'SF Mono', ui-monospace, Menlo, monospace);
  font-size: 11.5px;
}

.coach-keys.is-sm kbd {
  min-width: 18px;
  height: 18px;
  padding: 0 4px;
  font-size: 10.5px;
}

.coach-body {
  margin-top: 13px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.coach-steps {
  list-style: none;
  margin: 0;
  padding: 10px 12px;
  border-radius: 10px;
  background: rgba(127, 127, 127, 0.07);
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.coach-steps li {
  display: flex;
  align-items: center;
  gap: 7px;
  font-size: 12.5px;
  color: var(--color-text-secondary, var(--color-text));
  transition: color 0.15s ease;
}

.coach-steps li i {
  font-size: 15px;
  flex-shrink: 0;
}

.coach-steps li.is-active {
  color: var(--color-text);
  font-weight: 500;
}

.coach-steps li.is-active i,
.coach-steps li.is-done i {
  color: var(--color-primary, #007aff);
}

.coach-steps li.is-done {
  color: var(--color-text);
}

.coach-success {
  margin: 0;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 7px 10px;
  border-radius: 8px;
  background: rgba(52, 199, 89, 0.12);
  color: #248a3d;
  font-size: 12px;
  font-weight: 500;
}

.coach-action-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 9px 11px;
  border-radius: 10px;
  background: rgba(127, 127, 127, 0.07);
}

.coach-status {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--color-text-secondary, var(--color-text));
}

.coach-status.is-on i {
  color: var(--color-primary, #007aff);
}

.coach-try-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  padding: 6px 12px;
  border: 1px solid color-mix(in srgb, var(--color-primary, #007aff) 38%, transparent);
  border-radius: 8px;
  background: rgba(0, 122, 255, 0.1);
  color: var(--color-primary, #007aff);
  font-size: 12px;
  font-weight: 500;
  cursor: pointer;
  transition: background 0.15s ease, transform 0.12s ease;
}

.coach-try-btn:hover {
  background: rgba(0, 122, 255, 0.18);
}

.coach-try-btn:active {
  transform: scale(0.97);
}

.coach-try-btn.is-wide {
  width: 100%;
  padding: 8px 14px;
}

.coach-swatches {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 9px 11px;
  border-radius: 10px;
  background: rgba(127, 127, 127, 0.07);
  flex-wrap: wrap;
}

.coach-swatch {
  width: 26px;
  height: 26px;
  border-radius: 50%;
  border: 1.5px solid var(--color-border);
  cursor: pointer;
  padding: 0;
  transition: transform 0.14s ease, box-shadow 0.14s ease;
}

.coach-swatch:hover {
  transform: scale(1.1);
}

.coach-swatch.is-selected {
  border-color: var(--color-primary, #007aff);
  box-shadow: 0 0 0 2px rgba(0, 122, 255, 0.28);
}

.coach-swatch.is-default {
  width: auto;
  padding: 0 10px;
  border-radius: 999px;
  background: var(--color-background);
  color: var(--color-text);
  font-size: 11.5px;
}

.coach-toggle-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  width: 100%;
  padding: 9px 12px;
  border: 1px solid var(--color-border);
  border-radius: 10px;
  background: rgba(127, 127, 127, 0.06);
  color: var(--color-text);
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  transition: border-color 0.15s ease, background 0.15s ease;
}

.coach-toggle-row.is-on {
  border-color: color-mix(in srgb, var(--color-primary, #007aff) 45%, transparent);
  background: rgba(0, 122, 255, 0.08);
}

.coach-switch {
  position: relative;
  width: 34px;
  height: 20px;
  border-radius: 999px;
  background: rgba(127, 127, 127, 0.32);
  transition: background 0.18s ease;
  flex-shrink: 0;
}

.coach-switch.is-on {
  background: var(--color-primary, #007aff);
}

.coach-switch-knob {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: #fff;
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.25);
  transition: transform 0.18s ease;
}

.coach-switch.is-on .coach-switch-knob {
  transform: translateX(14px);
}

.coach-slider-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 12px;
  border-radius: 10px;
  background: rgba(127, 127, 127, 0.06);
}

.coach-slider-label {
  font-size: 12px;
  color: var(--color-text-secondary, var(--color-text));
  white-space: nowrap;
}

.coach-slider {
  flex: 1;
  accent-color: var(--color-primary, #007aff);
  cursor: pointer;
}

.coach-slider-val {
  font-size: 12px;
  font-variant-numeric: tabular-nums;
  color: var(--color-text);
  min-width: 34px;
  text-align: right;
}

.coach-cheat-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 6px 12px;
  padding: 10px 12px;
  border-radius: 10px;
  background: rgba(127, 127, 127, 0.07);
}

.coach-cheat-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  min-width: 0;
}

.coach-cheat-label {
  font-size: 11.5px;
  color: var(--color-text-secondary, var(--color-text));
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.coach-hint {
  margin: 0;
  font-size: 11.5px;
  line-height: 1.55;
  color: var(--color-text-secondary, var(--color-text));
}

.coach-foot {
  margin-top: 14px;
  padding-top: 11px;
  border-top: 1px solid var(--color-border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}

.coach-skip {
  padding: 4px 2px;
  border: none;
  background: none;
  color: var(--color-text-secondary, var(--color-text));
  font-size: 12px;
  cursor: pointer;
  transition: color 0.15s ease;
}

.coach-skip:hover {
  color: var(--color-text);
}

.coach-nav {
  display: flex;
  align-items: center;
  gap: 8px;
}

.coach-btn-secondary,
.coach-btn-primary {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 6px 13px;
  border-radius: 8px;
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  transition: filter 0.15s ease, background 0.15s ease;
}

.coach-btn-secondary {
  border: 1px solid var(--color-border);
  background: transparent;
  color: var(--color-text);
}

.coach-btn-secondary:hover {
  background: rgba(127, 127, 127, 0.1);
}

.coach-btn-primary {
  border: none;
  background: var(--color-primary, #007aff);
  color: #fff;
}

.coach-btn-primary:hover {
  filter: brightness(1.06);
}

@keyframes coach-in {
  from {
    opacity: 0;
    transform: translate(-50%, calc(-50% + 8px));
  }
  to {
    opacity: 1;
    transform: translate(-50%, -50%);
  }
}
</style>
