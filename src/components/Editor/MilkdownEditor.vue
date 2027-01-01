<script setup lang="ts">
import { ref, computed, watch, watchEffect, onMounted, onUnmounted, nextTick } from 'vue'
import TiptapEditor from './TiptapEditor.vue'
import { useNoteStore, extractTitle } from '@/stores/noteStore'
import { useDirectoryStore } from '@/stores/directoryStore'
import { useSettingStore } from '@/stores/settingStore'
import { useLinkStore } from '@/stores/linkStore'
import { useAutoSave } from '@/composables/useAutoSave'
import { useFileSystem } from '@/composables/useFileSystem'
import { useSourceMode } from '@/composables/useSourceMode'
import { useTheme } from '@/composables/useTheme'
import NoteColorPicker from '@/components/NoteColorPicker.vue'
import { createSourceTabInsertText } from './tabInsert'
import { revealItemInDir } from '@tauri-apps/plugin-opener'
import { copyText } from '@/utils/clipboard'
import { sanitizePathSegment, fileNameForTitle } from '@/utils/notePath'
import { noteColorOptionsFor } from '@/utils/noteColors'
import { adaptNoteColor } from '@/utils/noteColorTheme'
import { createWheelSwipeNavigator } from '@/utils/wheelSwipeNav'

const noteStore = useNoteStore()
const directoryStore = useDirectoryStore()
const settingStore = useSettingStore()
const linkStore = useLinkStore()

// 当前笔记的反向链接（谁引用了我）
const backlinks = computed(() => linkStore.backlinksOf(currentNote.value?.id))
const backlinksExpanded = ref(false)

function openBacklink(noteId: string) {
  if (noteId && noteId !== currentNote.value?.id) {
    noteStore.selectNote(noteId)
  }
}

// 笔记增删后立刻重算反链；编辑中的内容变化走防抖
watch(
  () => noteStore.notes.length,
  () => linkStore.refreshNow(),
)

const { getICloudPath } = useFileSystem()
const { isSourceMode, toggleSourceMode } = useSourceMode()

const { currentTheme } = useTheme()

// 色板按主题换算观感，笔记里存的仍是同一份规范底色（切换主题不迁移数据）
const NOTE_COLORS = computed(() => noteColorOptionsFor(currentTheme.value))

// 笔记边框：笔记背景与窗口边界之间的留白宽度，0 时背景铺满且仍保留圆角（外侧四角由窗口 12px 圆角裁切）
const noteFrameStyle = computed(() => {
  const width = settingStore.settings.noteBorderWidth
  return {
    '--note-border-width': `${width}px`,
    '--note-radius': '8px',
    '--note-frame-ring': width > 0 ? '0 0 0 1px color-mix(in srgb, var(--color-text) 7%, transparent)' : 'none',
  }
})

const colorPickerVisible = ref(false)

function toggleColorPicker() {
  colorPickerVisible.value = !colorPickerVisible.value
}

function handleColorSelect(color: string | undefined) {
  if (currentNote.value) {
    noteStore.updateNote(currentNote.value.id, { backgroundColor: color })
  }
}

const localContent = ref('')
const sourceTextareaRef = ref<HTMLTextAreaElement | null>(null)

// 删除动画状态
const vortexDeleting = ref(false)
// 删除动画的 WAAPI 句柄：fill:'forwards' 会在动画结束后持续把 wrapper 钉在透明态，
// 必须显式 cancel，否则复用的 wrapper 在切换笔记后仍是 opacity:0（正文看起来空白）
let vortexWrapperAnim: Animation | null = null
let vortexWrapperEl: HTMLElement | null = null

function cleanupVortexWrapper() {
  if (vortexWrapperAnim) {
    vortexWrapperAnim.cancel()
    vortexWrapperAnim = null
  }
  if (vortexWrapperEl) {
    vortexWrapperEl.style.transformOrigin = ''
    vortexWrapperEl = null
  }
}

function handleVortexDelete() {
  if (vortexDeleting.value) return
  const note = noteStore.currentNote
  if (!note || note.isLocked) return
  const id = note.id

  const container = document.querySelector('.editor-container') as HTMLElement | null
  if (!container) {
    noteStore.deleteNote(id)
    return
  }

  // 尊重系统「减少动态效果」设置：快速淡出后直接删除
  if (window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) {
    noteStore.deleteNote(id)
    return
  }

  vortexDeleting.value = true
  noteStore.setDeletingNoteId(id)

  const DURATION = 980
  const wrapper = container.querySelector('.editor-content-wrapper') as HTMLElement | null
  const host = wrapper?.parentElement ?? container
  if (getComputedStyle(host).position === 'static') {
    host.style.position = 'relative'
  }

  // 1) 正文纸面：前段轻微蓄力，随后向左下角回收站出口加速坍缩淡出（纯 GPU 合成不掉帧）
  cancelNoteSwitchAnimation(true)
  cleanupVortexWrapper()
  if (wrapper) {
    wrapper.style.transformOrigin = '5% 95%'
    vortexWrapperEl = wrapper
    vortexWrapperAnim = wrapper.animate([
      { transform: 'translate3d(0, 0, 0) scale(1) rotate(0deg)', opacity: 1, offset: 0 },
      { transform: 'translate3d(-3px, 3px, 0) scale(0.99) rotate(-0.4deg)', opacity: 0.94, offset: 0.34 },
      { transform: 'translate3d(-18px, 18px, 0) scale(0.9) rotate(-2deg)', opacity: 0.65, offset: 0.58 },
      { transform: 'translate3d(-44px, 44px, 0) scale(0.76) rotate(-4deg)', opacity: 0.2, offset: 0.82 },
      { transform: 'translate3d(-68px, 68px, 0) scale(0.62) rotate(-5.5deg)', opacity: 0, offset: 1 },
    ], { duration: DURATION, easing: 'linear', fill: 'forwards' })
  }

  // 2) 卷曲涡流沙云 + 左下角回收站漏斗虹吸（预烘焙 32x24 涡流场 O(1) 查表，满帧丝滑）
  const dpr = Math.min(window.devicePixelRatio || 1, 2)
  const rect = host.getBoundingClientRect()
  const width = rect.width
  const height = rect.height

  const canvas = document.createElement('canvas')
  canvas.className = 'vortex-canvas'
  canvas.width = Math.max(1, Math.round(width * dpr))
  canvas.height = Math.max(1, Math.round(height * dpr))
  canvas.style.width = `${width}px`
  canvas.style.height = `${height}px`
  host.appendChild(canvas)

  const ctx = canvas.getContext('2d')
  if (!ctx) {
    canvas.remove()
    cleanupVortexWrapper()
    vortexDeleting.value = false
    noteStore.setDeletingNoteId(null)
    return
  }
  ctx.scale(dpr, dpr)

  const srcRect = wrapper ? wrapper.getBoundingClientRect() : rect
  const box = {
    x: Math.max(0, srcRect.left - rect.left),
    y: Math.max(0, srcRect.top - rect.top),
    w: Math.min(width, srcRect.width),
    h: Math.min(height, srcRect.height),
  }

  // 漏斗出口：左下角内侧（指向回收站按钮）
  const apex = { x: width * 0.05, y: height * 0.95 }
  const isDarkTheme = currentTheme.value === 'dark'

  // 一次性噪声函数：驱动岛屿诞生次序 + 32x24 卷曲涡流查找表
  const seedOffset = Math.random() * 100
  const hash2 = (ix: number, iy: number) => {
    const h = Math.sin(ix * 127.1 + iy * 311.7 + seedOffset) * 43758.5453123
    return h - Math.floor(h)
  }
  const noise2 = (x: number, y: number) => {
    const ix = Math.floor(x)
    const iy = Math.floor(y)
    const fx = x - ix
    const fy = y - iy
    const ux = fx * fx * (3 - 2 * fx)
    const uy = fy * fy * (3 - 2 * fy)
    const a = hash2(ix, iy)
    const b = hash2(ix + 1, iy)
    const c = hash2(ix, iy + 1)
    const d = hash2(ix + 1, iy + 1)
    return a + (b - a) * ux + (c - a) * uy + (a - b - c + d) * ux * uy
  }
  const fbm2 = (x: number, y: number) =>
    noise2(x, y) * 0.68 + noise2(x * 2.05 + 11.4, y * 2.05 + 5.7) * 0.32

  // 预计算 32x24 卷曲涡流速度场（Float32Array，每帧 O(1) 查表零开销）
  const GRID_W = 32
  const GRID_H = 24
  const fieldVx = new Float32Array(GRID_W * GRID_H)
  const fieldVy = new Float32Array(GRID_W * GRID_H)
  for (let gy = 0; gy < GRID_H; gy++) {
    for (let gx = 0; gx < GRID_W; gx++) {
      const angle = (fbm2(gx * 0.22, gy * 0.22) - 0.5) * Math.PI * 4.2
      const idx = gy * GRID_W + gx
      fieldVx[idx] = Math.cos(angle) * 145
      fieldVy[idx] = Math.sin(angle) * 145
    }
  }
  const invW = (GRID_W - 1) / Math.max(1, width)
  const invH = (GRID_H - 1) / Math.max(1, height)

  const PALETTE = isDarkTheme
    ? ['#818cf8', '#a78bfa', '#e879f9', '#f472b6', '#fb7185', '#fbbf24', '#34d399', '#38bdf8']
    : ['#6366f1', '#8b5cf6', '#d946ef', '#ec4899', '#fb7185', '#f59e0b', '#10b981', '#0ea5e9']

  const COUNT = Math.round(Math.min(860, Math.max(560, (box.w * box.h) / 700)))
  type SandGrain = {
    x: number
    y: number
    tx: number
    ty: number
    vx: number
    vy: number
    sx: number
    sy: number
    cx: number
    cy: number
    neck: number
    birth: number
    size: number
    color: string
    twinkle: boolean
    phase: number
  }

  const grains: SandGrain[] = []
  for (let i = 0; i < COUNT; i++) {
    const inContent = i < COUNT * 0.72
    const rx = inContent ? 0.03 + Math.random() * 0.88 : Math.random()
    const ry = inContent ? 0.03 + Math.random() * 0.86 : Math.random()
    const sx = box.x + rx * box.w
    const sy = box.y + ry * box.h

    // 预计算指向左下角出口的弧线控制点（92% 同向卷入，形成漏斗弧度）
    const dx = apex.x - sx
    const dy = apex.y - sy
    const len = Math.hypot(dx, dy) || 1
    const nx = -dy / len
    const ny = dx / len
    const bow = (0.2 + Math.random() * 0.3) * (Math.random() < 0.92 ? 1 : -0.6)
    const cx = sx + dx * 0.5 + nx * len * bow
    const cy = sy + dy * 0.5 + ny * len * bow

    // 按噪声岛屿分布错峰启程，兼顾有机起势与连绵漏斗流
    const islandNoise = fbm2(rx * 3.8, ry * 3.8)
    const birth = Math.max(0, Math.min(0.26, islandNoise * 0.22 + Math.random() * 0.06))

    const hueBand = (rx * 0.65 + ry * 0.35 + (Math.random() - 0.5) * 0.34 + 1) % 1
    const color = PALETTE[Math.floor(hueBand * PALETTE.length) % PALETTE.length]
    const twinkle = Math.random() < 0.28

    grains.push({
      x: sx,
      y: sy,
      tx: sx,
      ty: sy,
      vx: 0,
      vy: 0,
      sx,
      sy,
      cx,
      cy,
      neck: 1.5 + Math.random() * 8,
      birth,
      size: twinkle ? 1.8 + Math.random() * 1.4 : 1.3 + Math.random() * 1.4,
      color,
      twinkle,
      phase: Math.random() * Math.PI * 2,
    })
  }

  // 非线性虹吸曲线：前 34% 在卷曲涡流中舒展扰动，之后猛烈加速沿着漏斗弧线冲进左下角出口
  const easeOf = (t: number) => {
    const HOLD = 0.34
    if (t <= HOLD) return 0.06 * Math.pow(t / HOLD, 2.0)
    return 0.06 + 0.94 * Math.pow((t - HOLD) / (1 - HOLD), 2.5)
  }

  let rafId = 0
  const startedAt = performance.now()
  let lastTime = startedAt

  const tick = (now: number) => {
    const dt = Math.min(0.04, Math.max(0.004, (now - lastTime) / 1000))
    lastTime = now
    const elapsed = now - startedAt
    const p = Math.min(1, elapsed / DURATION)

    ctx.clearRect(0, 0, width, height)
    ctx.lineCap = 'round'

    const trailFollow = 1 - Math.exp(-18 * dt)
    const shiftX = Math.floor(p * 8)

    for (let i = 0; i < grains.length; i++) {
      const pt = grains[i]
      if (p < pt.birth) {
        // 启程前在原地轻微扰动，预告即将被吸走
        if (p > 0.01) {
          ctx.globalAlpha = 0.38
          ctx.fillStyle = pt.color
          ctx.fillRect(
            pt.sx + Math.sin(p * 12 + pt.phase) * 1.4,
            pt.sy + Math.cos(p * 11 + pt.phase) * 1.4,
            pt.size,
            pt.size
          )
        }
        continue
      }

      const t = Math.min(1, (p - pt.birth) / (1 - pt.birth))
      const u = easeOf(t)
      const inv = 1 - u

      // 1) 左下角漏斗贝塞尔主轨迹
      const funnelX = inv * inv * pt.sx + 2 * inv * u * pt.cx + u * u * apex.x
      const funnelY = inv * inv * pt.sy + 2 * inv * u * pt.cy + u * u * apex.y

      // 2) 叠加 2D 卷曲涡流偏移：前中段沙云在卷曲涡流中成团翻卷，接近左下角出口时迅速收束归零
      const gx = (Math.max(0, Math.min(GRID_W - 1, Math.floor(pt.x * invW))) + shiftX) & (GRID_W - 1)
      const gy = Math.max(0, Math.min(GRID_H - 1, Math.floor(pt.y * invH)))
      const idx = gy * GRID_W + gx
      const curlEnvelope = Math.sin(t * Math.PI) * inv * 0.38
      pt.vx += (fieldVx[idx] - pt.vx) * 0.14
      pt.vy += (fieldVy[idx] - pt.vy) * 0.14

      const nextX = funnelX + pt.vx * curlEnvelope + pt.neck * inv * inv
      const nextY = funnelY + pt.vy * curlEnvelope

      pt.x = nextX
      pt.y = nextY
      // 拖尾平滑追随头部：前段细密星砂，冲刺段自动拉出凌厉的漏斗流光拖尾
      pt.tx += (pt.x - pt.tx) * trailFollow
      pt.ty += (pt.y - pt.ty) * trailFollow

      const fadeIn = t < 0.08 ? t / 0.08 : 1
      const fadeOut = t > 0.88 ? Math.max(0, 1 - (t - 0.88) / 0.12) : 1
      const brightness = 0.55 + 0.45 * u
      const spark = pt.twinkle ? 0.6 + 0.4 * Math.sin(t * 24 + pt.phase) : 1
      const alpha = fadeIn * fadeOut * brightness * spark
      if (alpha <= 0.02) continue

      const s = pt.size * (1 - t * 0.4)
      if (s <= 0.28) continue

      // 纤细流光拖尾
      ctx.globalAlpha = alpha * 0.68
      ctx.strokeStyle = pt.color
      ctx.lineWidth = s * 0.85
      ctx.beginPath()
      ctx.moveTo(pt.tx, pt.ty)
      ctx.lineTo(pt.x, pt.y)
      ctx.stroke()

      // 亮核粒子头（闪烁星砂带白光芯）
      ctx.globalAlpha = alpha
      ctx.fillStyle = pt.twinkle ? '#ffffff' : pt.color
      ctx.fillRect(pt.x - s * 0.55, pt.y - s * 0.55, s * 1.1, s * 1.1)
    }

    ctx.globalAlpha = 1
    if (p < 1) {
      rafId = requestAnimationFrame(tick)
    } else {
      ctx.clearRect(0, 0, width, height)
    }
  }
  rafId = requestAnimationFrame(tick)

  setTimeout(() => {
    cancelAnimationFrame(rafId)
    canvas.remove()
  }, DURATION + 80)

  // --- 动画结束后执行实际删除 ---
  setTimeout(async () => {
    vortexDeleting.value = false
    if (noteStore.currentNoteId === id) {
      await noteStore.deleteNote(id)
    } else {
      noteStore.setDeletingNoteId(null)
    }
    // 兜底：如果删除后没有切换笔记（失败/未切走），也要把 wrapper 从透明态恢复
    if (noteStore.currentNoteId === id) cleanupVortexWrapper()
  }, DURATION + 30)
}

// 当前笔记是否锁定
const isLocked = computed(() => currentNote.value?.isLocked ?? false)

// 切换锁定状态
function toggleLock() {
  if (currentNote.value) {
    noteStore.toggleLock(currentNote.value.id)
  }
}

// 计算当前笔记字数
// 空行在 .md 源码里靠零宽空格占位（见 emptyLine.ts），它不是用户写的字，不能算进字数：
// 否则一篇只写了几个字的笔记，因为多留了空行就显示成几十字
const wordCount = computed(() => {
  const text = (localContent.value || '').replace(/[\u200b\ufeff]/g, '')
  return text.trim().length
})

// get current note
const currentNote = computed(() => noteStore.currentNote)

// 笔记底色在当前主题下的实际取值（暗色主题下压暗，亮色主题下提亮）
const adaptedNoteBg = computed(() => {
  const color = currentNote.value?.backgroundColor
  return color ? adaptNoteColor(color, currentTheme.value) : ''
})

// ============================================
// 底部路径：根目录就是 /，末段显示笔记标题
// ============================================
// 当前笔记所在的目录链（从根目录往下，只用可读的目录名）
const noteDirNames = computed<string[]>(() => {
  const names: string[] = []
  let dirId = currentNote.value?.directoryId ?? null
  let guard = 0
  while (dirId && guard < 32) {
    const dir = directoryStore.getDirectory(dirId)
    if (!dir) break
    names.unshift(sanitizePathSegment(dir.name))
    dirId = dir.parentId ?? null
    guard++
  }
  return names
})

// 末段：磁盘上的真实文件名（就是标题，重名时带序号）
const noteDisplayName = computed(() => {
  const note = currentNote.value
  if (!note) return ''
  if (note.fileName) return note.fileName
  const content = note.content
  if (!content) return ''
  const title = extractTitle(content)
  return title === 'Untitled' ? '未命名.md' : fileNameForTitle(title)
})

// 路径前半部分：/ 或 /目录/目录/
const notePathHead = computed(() => {
  if (!currentNote.value) return ''
  const names = noteDirNames.value
  return names.length ? `/${names.join('/')}/` : '/'
})

// ============================================
// 点击路径：复制完整路径 / 在文件管理器中打开
// ============================================
/** 笔记在磁盘上的完整路径（目录按名字嵌套，文件名就是标题） */
async function resolveFullNotePath(): Promise<string> {
  const note = currentNote.value
  if (!note) return ''
  const base = await getICloudPath()
  const dirs = noteDirNames.value
  const fileName = note.fileName || fileNameForTitle(extractTitle(note.content || ''))
  return dirs.length ? `${base}/${dirs.join('/')}/${fileName}` : `${base}/${fileName}`
}

// 点击后的短暂反馈：copied / failed
const pathFeedback = ref<'' | 'copied' | 'failed'>('')
let pathFeedbackTimer: ReturnType<typeof setTimeout> | null = null

function showPathFeedback(kind: 'copied' | 'failed') {
  pathFeedback.value = kind
  if (pathFeedbackTimer) clearTimeout(pathFeedbackTimer)
  pathFeedbackTimer = setTimeout(() => {
    pathFeedback.value = ''
    pathFeedbackTimer = null
  }, 1400)
}

async function handlePathClick() {
  if (!currentNote.value) return
  const action = settingStore.settings.pathClickAction
  try {
    const fullPath = await resolveFullNotePath()
    if (!fullPath) return
    if (action === 'reveal') {
      await revealItemInDir(fullPath)
      return
    }
    const ok = await copyText(fullPath)
    showPathFeedback(ok ? 'copied' : 'failed')
  } catch (err) {
    console.error('[file-path] 路径操作失败:', err)
    showPathFeedback('failed')
  }
}

onUnmounted(() => {
  cleanupVortexWrapper()
  cancelNoteSwitchAnimation()
  if (pathFeedbackTimer) clearTimeout(pathFeedbackTimer)
})

// 外部改了正文（顶部标题栏重命名会改正文首行）时，通知 TiptapEditor 原地重置文档
const editorResetKey = ref(0)

watch(
  () => currentNote.value?.content,
  (content) => {
    if (typeof content !== 'string') return
    if (content === localContent.value) return
    localContent.value = content
    editorResetKey.value++
  }
)

// 重试读取成功：强制同步 store 恢复后的正文并重置编辑器状态，避免残留空串写回原文件
watch(
  () => noteStore.noteReloadToken,
  () => {
    localContent.value = currentNote.value?.content ?? ''
    editorResetKey.value++
  }
)


// 导航方向由 store 统一维护（noteStore.navDirection），用于切页微动效
// 追踪目录切换，用于决定垂直滑动方向
let pendingDirChange: 'up' | 'down' | null = null
const editorContentWrapperRef = ref<HTMLElement | null>(null)
let switchRaf: number | null = null
let switchCleanupTimer: ReturnType<typeof setTimeout> | null = null

const SWITCH_ANIM_CLASSES = ['switch-in-right', 'switch-in-left', 'switch-in-down', 'switch-in-up'] as const
const SWITCH_OFFSETS: Record<'left' | 'right' | 'up' | 'down', string> = {
  right: 'translate3d(32px, 0, 0)',
  left: 'translate3d(-32px, 0, 0)',
  down: 'translate3d(0, 22px, 0)',
  up: 'translate3d(0, -22px, 0)',
}

function cancelNoteSwitchAnimation(resetVisual = false) {
  if (switchRaf !== null) {
    cancelAnimationFrame(switchRaf)
    switchRaf = null
  }
  if (switchCleanupTimer !== null) {
    clearTimeout(switchCleanupTimer)
    switchCleanupTimer = null
  }
  if (resetVisual) {
    const el = editorContentWrapperRef.value
    if (el) {
      el.classList.remove(...SWITCH_ANIM_CLASSES)
      el.style.opacity = ''
      el.style.transform = ''
    }
  }
}

/**
 * Prep 帧 + 单 rAF @keyframes 切页动画：
 * 1) 切笔记当帧先清旧动画并将容器隐藏在起点，让浏览器在该帧完成新文档的 Layout/Paint/GPU 纹理上传；
 * 2) 下一帧挂上 @keyframes class（不受 WKWebView 同 tick 吞 transition 的问题影响），
 *    由 CoreAnimation 合成器从第 0ms 满帧滑入终点。
 */
function playNoteSwitchAnimation(dir: 'left' | 'right' | 'up' | 'down') {
  if (vortexDeleting.value) return
  if (window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) return
  const el = editorContentWrapperRef.value
  if (!el) return

  cancelNoteSwitchAnimation()

  // 阶段 1：摆到起点，等待本帧完成新文档布局与绘制
  el.classList.remove(...SWITCH_ANIM_CLASSES)
  el.style.opacity = '0'
  el.style.transform = SWITCH_OFFSETS[dir]

  // 阶段 2：下一帧启动原生 CSS @keyframes，0 Layout / 0 Paint 纯合成滑入
  switchRaf = requestAnimationFrame(() => {
    switchRaf = null
    const target = editorContentWrapperRef.value
    if (!target) return
    target.style.opacity = ''
    target.style.transform = ''
    target.classList.add(`switch-in-${dir}`)
    switchCleanupTimer = setTimeout(() => {
      switchCleanupTimer = null
      finishNoteSwitchAnimation()
    }, 300)
  })
}

function finishNoteSwitchAnimation() {
  if (switchCleanupTimer !== null) {
    clearTimeout(switchCleanupTimer)
    switchCleanupTimer = null
  }
  const el = editorContentWrapperRef.value
  if (!el) return
  el.classList.remove(...SWITCH_ANIM_CLASSES)
  el.style.opacity = ''
  el.style.transform = ''
}

function handleSwitchAnimationEnd(e: AnimationEvent) {
  if (e.target === editorContentWrapperRef.value) {
    finishNoteSwitchAnimation()
  }
}

watch(() => noteStore.filterDirectoryId, (newId, oldId) => {
  if (oldId === undefined || newId === oldId) return
  const ids = directoryStore.getFlattenedDirectoryIds()
  const oldIdx = ids.findIndex(id => id === oldId)
  const newIdx = ids.findIndex(id => id === newId)
  pendingDirChange = newIdx > oldIdx ? 'down' : 'up'
})

// update local content when current note changes
watch(
  () => currentNote.value?.id,
  async (newId, oldId) => {
    // 目录切换方向（up/down）：由组件根据目录位置推断并覆盖 store 方向
    if (pendingDirChange) {
      noteStore.navDirection = pendingDirChange
      pendingDirChange = null
    }
    const switchedNote = Boolean(oldId && newId && newId !== oldId)

    // 如果是从源码模式切换笔记，需要先同步保存当前笔记的编辑内容
    if (isSourceMode.value && switchedNote && oldId) {
      // 确保 textarea 的内容完全同步到 localContent
      if (sourceTextareaRef.value) {
        // 手动同步 textarea 的值到 localContent
        localContent.value = sourceTextareaRef.value.value
      }
      // 直接落盘同步保存，不依赖防抖机制
      noteStore.updateNote(oldId, { content: localContent.value })
      await noteStore.persistNoteNow(oldId)
    }
    // 切到新笔记前清掉删除动画残留，避免 wrapper 仍停在 opacity:0 / 缩放的 forwards 终态
    cleanupVortexWrapper()
    localContent.value = currentNote.value?.content || ''
    if (switchedNote) {
      playNoteSwitchAnimation(noteStore.navDirection)
      if (searchVisible.value && searchQuery.value) {
        nextTick(() => applySearchQuery(searchQuery.value))
      }
    }
    // 切换笔记时保持源码模式状态，不强制重置
    // isSourceMode.value = false
  },
  { immediate: true }
)

// 监听源码模式切换，确保 textarea 内容同步
watch(isSourceMode, (newVal, oldVal) => {
  if (newVal) {
    // 源码模式激活时，等待 DOM 更新后聚焦
    setTimeout(() => {
      sourceTextareaRef.value?.focus()
      if (searchVisible.value && searchQuery.value) {
        updateSourceSearchState()
      }
    }, 50)
  } else if (oldVal && !newVal) {
    // 从源码模式切换到普通模式时，确保内容已同步
    // 这里不需要额外处理，因为 handleSourceInput 已经实时同步了内容
    nextTick(() => {
      if (searchVisible.value && searchQuery.value) {
        applySearchQuery(searchQuery.value)
      }
    })
  }
})


// auto-save
const { isSaving, saveError: autoSaveError, clearSaveError } = useAutoSave(
  () => currentNote.value?.id || null,
  () => localContent.value,
  // 只负责把 noteStore 里挂起的改动立刻落盘：
  // 内容写入和防抖都在 noteStore.updateNote 里，这里再 updateNote + persistNoteNow
  // 会和它自己的定时器并发写同一个文件
  async () => {
    await noteStore.flushPendingSave()
    // flushPendingSave 内部已把失败改动重新排队，这里把失败原因同步给 useAutoSave
    if (noteStore.saveError) throw new Error(noteStore.saveError)
  },
  settingStore.settings.autoSaveInterval
)

const saveErrorMessage = computed(() => noteStore.saveError || autoSaveError.value?.message || null)
const retryingSave = ref(false)

// 后台自动重试成功后，store 的错误态清空，同步清掉 useAutoSave 上次抛出的错误
watch(
  () => [noteStore.saveError, noteStore.saveRetryPending] as const,
  ([err, pending]) => {
    if (!err && !pending) clearSaveError()
  }
)

async function handleRetrySave() {
  if (retryingSave.value) return
  retryingSave.value = true
  try {
    await noteStore.retryPendingSave()
    if (!noteStore.saveError) clearSaveError()
  } finally {
    retryingSave.value = false
  }
}

const isLoadFailed = computed(() => !!currentNote.value?.loadError)
const retryingLoad = ref(false)

async function handleRetryLoad() {
  const id = currentNote.value?.id
  if (!id || retryingLoad.value) return
  retryingLoad.value = true
  try {
    await noteStore.retryLoadNote(id)
  } finally {
    retryingLoad.value = false
  }
}

const wheelSwipeNavigator = createWheelSwipeNavigator()

function isInsideHorizontalScroller(
  target: EventTarget | null,
  boundary: Element | null,
  deltaX: number
): boolean {
  let el = target instanceof HTMLElement ? target : null
  while (el && el !== boundary) {
    if (el.scrollWidth > el.clientWidth + 1) {
      const style = window.getComputedStyle(el)
      if (style.overflowX === 'auto' || style.overflowX === 'scroll') {
        const canScrollRight = deltaX > 0 && el.scrollLeft + el.clientWidth < el.scrollWidth - 1
        const canScrollLeft = deltaX < 0 && el.scrollLeft > 1
        if (canScrollRight || canScrollLeft) {
          return true
        }
      }
    }
    el = el.parentElement
  }
  return false
}

function handleWheel(e: WheelEvent) {
  // 纯垂直滚动不做水平滚动容器检测：避免每个 wheel 事件都读 scrollWidth/clientWidth
  // 与 getComputedStyle 触发布局计算（长笔记滚动时容易掉帧）
  if (Math.abs(e.deltaX) < 2) {
    wheelSwipeNavigator.handleWheel(e.deltaX, e.deltaY)
    return
  }

  const editor = e.currentTarget instanceof Element ? e.currentTarget : null
  if (isInsideHorizontalScroller(e.target, editor, e.deltaX)) {
    wheelSwipeNavigator.reset()
    return
  }

  const { preventDefault, direction } = wheelSwipeNavigator.handleWheel(e.deltaX, e.deltaY)
  if (!preventDefault) {
    return
  }

  e.preventDefault()
  e.stopPropagation()

  if (direction === 'next') {
    noteStore.navigateNextOrCreate()
  } else if (direction === 'prev') {
    noteStore.navigatePrevOrCreate()
  }
}

onMounted(() => {
  window.addEventListener('marknote:delete-note', handleVortexDelete)
  const editor = document.querySelector('.editor-container')
  if (editor) {
    editor.addEventListener('wheel', handleWheel as EventListener, { passive: false })
  }

  // 直接监听背景色变化并设置DOM样式（同时依赖 currentTheme，主题切换后要重算）
  // 只维护 --note-bg 变量：正文与源码模式都通过 color-mix 叠加 --window-bg-alpha，
  // 不要直接写 textarea 的 background（否则会绕过透明度设置）
  watchEffect(() => {
    const color = adaptedNoteBg.value
    const wrapper = document.querySelector('.editor-wrapper') as HTMLElement | null
    if (wrapper) {
      if (color) {
        wrapper.style.setProperty('--note-bg', color)
      } else {
        wrapper.style.removeProperty('--note-bg')
      }
    }
  })
})

onUnmounted(() => {
  window.removeEventListener('marknote:delete-note', handleVortexDelete)
  // 在组件卸载前同步源码模式下的内容
  if (isSourceMode.value && sourceTextareaRef.value && currentNote.value) {
    // 确保 textarea 的内容同步到 localContent 和 store
    localContent.value = sourceTextareaRef.value.value
    noteStore.updateNote(currentNote.value.id, { content: sourceTextareaRef.value.value })
  }

  const editor = document.querySelector('.editor-container')
  if (editor) {
    editor.removeEventListener('wheel', handleWheel as EventListener)
  }
  wheelSwipeNavigator.reset()
})

const editorRef = ref<InstanceType<typeof TiptapEditor> | null>(null)
const searchVisible = ref(false)
const searchQuery = ref('')
const searchMatchCount = ref(0)
const searchCurrentIndex = ref(0)
const sourceSearchMatches = ref<Array<{ start: number; end: number }>>([])
const sourceSearchCurrentIndex = ref(0)
const markdownScrollRatios = new Map<string, number>()
const sourceScrollRatios = new Map<string, number>()

function getTextareaScrollRatio() {
  const textarea = sourceTextareaRef.value
  if (!textarea) return 0
  const maxScroll = textarea.scrollHeight - textarea.clientHeight
  return maxScroll > 0 ? textarea.scrollTop / maxScroll : 0
}

function setTextareaScrollRatio(ratio: number) {
  const textarea = sourceTextareaRef.value
  if (!textarea) return
  const maxScroll = textarea.scrollHeight - textarea.clientHeight
  textarea.scrollTop = Math.max(0, Math.min(1, ratio)) * Math.max(0, maxScroll)
}

function getCurrentNoteId() {
  return currentNote.value?.id || ''
}

function saveCurrentModeScrollRatio() {
  const noteId = getCurrentNoteId()
  if (!noteId) return

  if (isSourceMode.value) {
    sourceScrollRatios.set(noteId, getTextareaScrollRatio())
  } else {
    markdownScrollRatios.set(noteId, editorRef.value?.getScrollRatio() ?? 0)
  }
}

function getSavedScrollRatio(targetSourceMode: boolean) {
  const noteId = getCurrentNoteId()
  if (!noteId) return 0

  return (targetSourceMode ? sourceScrollRatios : markdownScrollRatios).get(noteId) ?? 0
}

function restoreScrollAfterModeSwitch(targetSourceMode: boolean) {
  const ratio = getSavedScrollRatio(targetSourceMode)

  nextTick(() => {
    requestAnimationFrame(() => {
      if (targetSourceMode) {
        setTextareaScrollRatio(ratio)
      } else {
        editorRef.value?.setScrollRatio(ratio)
      }
    })
  })
}

function openSearch() {
  searchVisible.value = true
  searchQuery.value = ''
  searchMatchCount.value = 0
  searchCurrentIndex.value = 0
  sourceSearchMatches.value = []
  sourceSearchCurrentIndex.value = 0
  nextTick(() => {
    document.querySelector<HTMLInputElement>('.search-input')?.focus()
  })
}

function closeSearch() {
  searchVisible.value = false
  searchQuery.value = ''
  searchMatchCount.value = 0
  searchCurrentIndex.value = 0
  sourceSearchMatches.value = []
  sourceSearchCurrentIndex.value = 0
  editorRef.value?.clearSearch()
}

function findSourceMatches(query: string) {
  if (!query.trim()) return []

  const content = sourceTextareaRef.value?.value ?? localContent.value
  const lowerContent = content.toLowerCase()
  const lowerQuery = query.toLowerCase()
  const matches: Array<{ start: number; end: number }> = []
  let index = 0

  while (true) {
    index = lowerContent.indexOf(lowerQuery, index)
    if (index === -1) break
    matches.push({ start: index, end: index + query.length })
    index += 1
  }

  return matches
}

function updateSourceSearchState(query = searchQuery.value) {
  sourceSearchMatches.value = findSourceMatches(query)
  sourceSearchCurrentIndex.value = sourceSearchMatches.value.length > 0
    ? Math.min(sourceSearchCurrentIndex.value, sourceSearchMatches.value.length - 1)
    : 0
  searchMatchCount.value = sourceSearchMatches.value.length
  searchCurrentIndex.value = searchMatchCount.value > 0 ? sourceSearchCurrentIndex.value + 1 : 0
}

function selectSourceMatch(index: number) {
  const textarea = sourceTextareaRef.value
  const match = sourceSearchMatches.value[index]
  if (!textarea || !match) return

  nextTick(() => {
    textarea.focus()
    textarea.setSelectionRange(match.start, match.end)
    const beforeMatch = textarea.value.slice(0, match.start)
    const lineHeight = Number.parseFloat(getComputedStyle(textarea).lineHeight) || settingStore.settings.fontSize * 1.6
    const lineIndex = beforeMatch.split('\n').length - 1
    const centered = lineIndex * lineHeight - textarea.clientHeight / 3
    textarea.scrollTop = Math.max(0, centered)
  })
}

function applySearchQuery(query: string) {
  if (isSourceMode.value) {
    updateSourceSearchState(query)
  } else {
    editorRef.value?.setSearchQuery(query)
    const state = editorRef.value?.getSearchState()
    if (state) {
      searchMatchCount.value = state.matches
      searchCurrentIndex.value = state.matches > 0 ? state.currentIndex + 1 : 0
    }
  }
}

function handleSearchInput(e: Event) {
  const query = (e.target as HTMLInputElement).value
  searchQuery.value = query
  sourceSearchCurrentIndex.value = 0
  applySearchQuery(query)
}

function handleSearchPrev() {
  if (searchMatchCount.value === 0) return

  if (isSourceMode.value) {
    sourceSearchCurrentIndex.value = (sourceSearchCurrentIndex.value - 1 + sourceSearchMatches.value.length) % sourceSearchMatches.value.length
    searchCurrentIndex.value = sourceSearchCurrentIndex.value + 1
    selectSourceMatch(sourceSearchCurrentIndex.value)
  } else {
    editorRef.value?.searchPrev()
    const state = editorRef.value?.getSearchState()
    if (state) {
      searchCurrentIndex.value = state.currentIndex + 1
    }
  }
}

function handleSearchNext() {
  if (searchMatchCount.value === 0) return

  if (isSourceMode.value) {
    sourceSearchCurrentIndex.value = (sourceSearchCurrentIndex.value + 1) % sourceSearchMatches.value.length
    searchCurrentIndex.value = sourceSearchCurrentIndex.value + 1
    selectSourceMatch(sourceSearchCurrentIndex.value)
  } else {
    editorRef.value?.searchNext()
    const state = editorRef.value?.getSearchState()
    if (state) {
      searchCurrentIndex.value = state.currentIndex + 1
    }
  }
}

function handleSearchKeydown(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    closeSearch()
  } else if (e.key === 'Enter') {
    if (e.shiftKey) {
      handleSearchPrev()
    } else {
      handleSearchNext()
    }
    e.preventDefault()
  }
}

function handleEditorUpdate(md: string) {
  // 读取失败的笔记处于只读错误态，禁止编辑器把内容写回 store
  if (!currentNote.value || currentNote.value.loadError) return
  localContent.value = md
  noteStore.updateNote(currentNote.value.id, { content: md })
  // 内容一变，反链和 [[ ]] 指向可能就变了，防抖重算
  linkStore.refreshSoon()
}

// 处理源码模式下的输入事件，确保内容实时同步
function handleSourceInput(e: Event) {
  if (currentNote.value?.loadError) return
  const target = e.target as HTMLTextAreaElement
  localContent.value = target.value
  if (currentNote.value) {
    noteStore.updateNote(currentNote.value.id, { content: target.value })
    linkStore.refreshSoon()
  }
  if (searchVisible.value) {
    updateSourceSearchState()
  }
}

function handleSourceKeydown(e: KeyboardEvent) {
  if (currentNote.value?.loadError) return
  if (searchVisible.value) {
    if (e.key === 'Escape') {
      e.preventDefault()
      closeSearch()
      return
    }

    if (e.key === 'Enter') {
      e.preventDefault()
      if (e.shiftKey) {
        handleSearchPrev()
      } else {
        handleSearchNext()
      }
      return
    }
  }

  if (e.key !== 'Tab' || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return

  const textarea = e.target as HTMLTextAreaElement
  if (textarea.readOnly) return

  e.preventDefault()
  textarea.setRangeText(createSourceTabInsertText(settingStore.settings.tabSize), textarea.selectionStart, textarea.selectionEnd, 'end')
  localContent.value = textarea.value
  if (currentNote.value) {
    noteStore.updateNote(currentNote.value.id, { content: textarea.value })
  }
}

// 自定义切换源码模式函数，确保内容同步
function handleToggleSourceMode() {
  saveCurrentModeScrollRatio()
  const targetSourceMode = !isSourceMode.value

  // 如果当前是源码模式，切换到普通模式前确保内容同步
  if (isSourceMode.value && sourceTextareaRef.value) {
    // 手动同步 textarea 的内容到 localContent
    localContent.value = sourceTextareaRef.value.value
    if (currentNote.value) {
      noteStore.updateNote(currentNote.value.id, { content: sourceTextareaRef.value.value })
    }
  }
  // 切换模式
  toggleSourceMode()
  restoreScrollAfterModeSwitch(targetSourceMode)
}
</script>

<template>
  <div class="editor-container" :style="noteFrameStyle">
    <!-- navigation hint toast - 顶部悬浮胶囊轻提示 -->
    <Transition name="hint-fade">
      <div v-if="noteStore.navigationHint.visible" class="navigation-hint">
        <span class="hint-dot" aria-hidden="true"></span>
        <span class="hint-text">{{ noteStore.navigationHint.message }}</span>
      </div>
    </Transition>

    <div class="editor-wrapper">
      <div
        ref="editorContentWrapperRef"
        class="editor-content-wrapper"
        :class="{ 'vortex-deleting': vortexDeleting }"
        @animationend="handleSwitchAnimationEnd"
      >
        <!-- 读取失败：不渲染编辑器，避免把空正文当有效内容编辑 / 写回 -->
        <div v-if="isLoadFailed" class="load-error-state" @click.stop>
          <i class="i-mdi-file-alert-outline load-error-icon"></i>
          <div class="load-error-title">{{ $t('editor.loadErrorTitle') }}</div>
          <div class="load-error-desc">{{ $t('editor.loadErrorDesc') }}</div>
          <div v-if="currentNote?.loadError" class="load-error-reason" :title="currentNote.loadError">
            {{ currentNote.loadError }}
          </div>
          <button class="load-error-retry" :disabled="retryingLoad" @click="handleRetryLoad">
            <i :class="retryingLoad ? 'i-mdi-loading spinning' : 'i-mdi-refresh'"></i>
            {{ $t('editor.retry') }}
          </button>
        </div>

        <!-- 源码模式编辑 -->
        <textarea
          v-else-if="isSourceMode"
          ref="sourceTextareaRef"
          :value="localContent"
          @input="handleSourceInput"
          @keydown="handleSourceKeydown"
          class="source-textarea"
          :readonly="isLocked"
          :placeholder="$t('editor.sourcePlaceholder')"
        ></textarea>

        <!-- 正常 Markdown 编辑模式（切换笔记时复用同一实例，仅原地替换 EditorState） -->
        <TiptapEditor
          v-else
          ref="editorRef"
          :note-id="currentNote?.id"
          :reload-token="editorResetKey"
          :initial-content="localContent"
          :font-size="settingStore.settings.fontSize"
          :font-family="settingStore.settings.fontFamily"
          :is-locked="isLocked"
          :note-bg-color="adaptedNoteBg"
          @update="handleEditorUpdate"
        />
      </div>

      <!-- 反向链接：内容下方一条可折叠面板，列出引用当前笔记的其他笔记 -->
      <div
        v-if="currentNote && backlinks.length"
        class="backlinks-panel"
        :class="{ 'is-open': backlinksExpanded }"
        @click.stop
      >
        <button class="backlinks-toggle" @click="backlinksExpanded = !backlinksExpanded">
          <i v-if="backlinksExpanded" class="i-mdi-chevron-down"></i>
          <i v-else class="i-mdi-chevron-right"></i>
          <span class="backlinks-title">{{ $t('backlinks.title') }}</span>
          <span class="backlinks-count">{{ $t('backlinks.count', { count: backlinks.length }) }}</span>
        </button>

        <div v-if="backlinksExpanded" class="backlinks-list">
          <template v-if="backlinks.length">
            <button
              v-for="item in backlinks"
              :key="item.sourceId"
              class="backlink-item"
              @click="openBacklink(item.sourceId)"
            >
              <span class="backlink-source">
                <i class="i-mdi-note-text-outline"></i>
                {{ item.sourceTitle }}
              </span>
              <span v-if="item.snippet" class="backlink-snippet">{{ item.snippet }}</span>
            </button>
          </template>
          <div v-else class="backlinks-empty">
            <span>{{ $t('backlinks.empty') }}</span>
            <span class="backlinks-hint">{{ $t('backlinks.hint') }}</span>
          </div>
        </div>
      </div>

      <!-- navigation hints -->
      <div v-if="noteStore.activeIndex > 0" class="nav-hint left-hint" @click.stop="noteStore.selectPrev()">
        <i class="i-mdi-chevron-left"></i>
      </div>
      <div v-if="noteStore.activeIndex < noteStore.activeNoteList.length - 1" class="nav-hint right-hint" @click.stop="noteStore.selectNext()">
        <i class="i-mdi-chevron-right"></i>
      </div>

      <div class="right-bottom-controls">
        <!-- source mode toggle button -->
        <button
          class="source-mode-button"
          :class="{ 'is-active': isSourceMode }"
          @click.stop="handleToggleSourceMode"
          :title="isSourceMode ? $t('editor.switchMarkdown') : $t('editor.switchSource')"
        >
          <i v-if="isSourceMode" class="i-mdi-markdown"></i>
          <i v-else class="i-mdi-code-tags"></i>
        </button>

        <!-- lock button -->
        <button
          class="lock-button"
          :class="{ 'is-locked': isLocked }"
          @click.stop="toggleLock"
          :title="isLocked ? $t('editor.unlockNote') : $t('editor.lockNote')"
        >
          <i v-if="isLocked" class="i-mdi-lock"></i>
          <i v-else class="i-mdi-lock-open-variant"></i>
        </button>

        <!-- note indicator -->
        <div class="note-indicator" @click.stop>
          {{ $t('editor.noteIndicator', { index: noteStore.activeIndex + 1, total: noteStore.activeNoteList.length }) }}
        </div>
      </div>

      <!-- bottom bar: word count, color, search -->
      <div class="bottom-bar">
        <div v-show="!searchVisible" class="word-count" @click.stop>
          {{ $t('editor.wordCount', { count: wordCount }) }}
        </div>
        <button
          class="color-btn"
          :class="{ 'has-color': currentNote?.backgroundColor }"
          @click.stop="toggleColorPicker"
          :title="$t('editor.noteBgColor')"
        >
          <i class="i-mdi-palette-outline"></i>
        </button>
        <button
          v-if="!searchVisible"
          class="search-toggle-btn"
          @click.stop="openSearch"
          :title="$t('editor.searchInNote')"
        >
          <i class="i-mdi-magnify"></i>
        </button>
      </div>

      <!-- 当前笔记的路径：根目录为 /，末段是文件名，过长时中间省略；点击按设置复制或打开 -->
      <div
        v-if="noteDisplayName"
        class="file-path-bar"
        :class="{ 'is-copied': pathFeedback === 'copied', 'is-failed': pathFeedback === 'failed' }"
        :title="settingStore.settings.pathClickAction === 'reveal' ? $t('editor.pathClickRevealHint') : $t('editor.pathClickCopyHint')"
        @click.stop="handlePathClick"
      >
        <i
          :class="pathFeedback === 'copied'
            ? 'i-mdi-check file-path-icon'
            : pathFeedback === 'failed'
              ? 'i-mdi-alert-circle-outline file-path-icon'
              : 'i-mdi-file-document-outline file-path-icon'"
        ></i>
        <template v-if="pathFeedback === 'copied'">
          <span class="file-path-tail">{{ $t('editor.pathCopied') }}</span>
        </template>
        <template v-else-if="pathFeedback === 'failed'">
          <span class="file-path-tail">{{ $t('editor.pathCopyFailed') }}</span>
        </template>
        <template v-else>
          <span class="file-path-head">{{ notePathHead }}</span>
          <span class="file-path-tail">{{ noteDisplayName }}</span>
        </template>
      </div>

      <!-- color picker popup -->
      <div v-if="colorPickerVisible" class="color-picker-overlay" @click="colorPickerVisible = false">
        <NoteColorPicker
          class="color-picker-wrapper"
          :model-value="currentNote?.backgroundColor"
          :colors="NOTE_COLORS"
          @update:model-value="handleColorSelect"
          @close="colorPickerVisible = false"
        />
      </div>

      <!-- search bar -->
      <div v-if="searchVisible" class="search-bar" @click.stop>
        <input
          type="text"
          class="search-input"
          :placeholder="$t('editor.searchPlaceholder')"
          :value="searchQuery"
          @input="handleSearchInput"
          @keydown="handleSearchKeydown"
        />
        <span v-if="searchQuery" class="search-count">
          {{ searchMatchCount > 0 ? `${searchCurrentIndex}/${searchMatchCount}` : '0/0' }}
        </span>
        <button
          class="search-nav-btn"
          @click="handleSearchPrev"
          :disabled="searchMatchCount === 0"
          :title="$t('editor.searchPrev')"
        >
          <i class="i-mdi-chevron-up"></i>
        </button>
        <button
          class="search-nav-btn"
          @click="handleSearchNext"
          :disabled="searchMatchCount === 0"
          :title="$t('editor.searchNext')"
        >
          <i class="i-mdi-chevron-down"></i>
        </button>
        <button class="search-close-btn" @click="closeSearch" :title="$t('editor.searchClose')">
          <i class="i-mdi-close"></i>
        </button>
      </div>

      <!-- save indicator -->
      <div v-if="isSaving" class="save-indicator" @click.stop>
        <i class="i-mdi-loading spinning"></i>
      </div>

      <!-- save failure / retry status -->
      <div
        v-if="saveErrorMessage || noteStore.saveRetryPending"
        class="save-status"
        :class="{ 'is-pending': noteStore.saveRetryPending }"
        @click.stop
      >
        <i class="i-mdi-alert-circle-outline save-status-icon"></i>
        <span class="save-status-text">
          {{ noteStore.saveRetryPending ? $t('editor.saveRetrying') : $t('editor.saveFailed') }}
        </span>
        <span v-if="saveErrorMessage" class="save-status-reason" :title="saveErrorMessage">{{ saveErrorMessage }}</span>
        <button class="save-status-retry" :disabled="retryingSave" @click="handleRetrySave">
          <i :class="retryingSave ? 'i-mdi-loading spinning' : 'i-mdi-refresh'"></i>
          {{ $t('editor.retrySave') }}
        </button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.editor-container {
  flex: 1;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  position: relative;
  min-height: 0;
}

.editor-wrapper {
  --bottom-control-gap: 8px;

  position: relative;
  flex: 1;
  display: flex;
  flex-direction: column;
  min-height: 0;
  overflow: clip;
  /* 笔记边框宽度由设置控制，0 时笔记背景铺满整个编辑区 */
  padding: var(--note-border-width, 8px);
  background: transparent;
}

.source-textarea {
  position: relative;
  z-index: 10;
  flex: 1;
  width: 100%;
  height: 100%;
  padding: 48px 56px;
  overflow: auto;
  background: color-mix(in srgb, var(--note-bg, var(--color-background)) var(--window-bg-alpha, 100%), transparent) !important;
  color: var(--color-text);
  border: none;
  outline: none;
  resize: none;
  font-family: v-bind('settingStore.settings.fontFamily');
  font-size: v-bind('settingStore.settings.fontSize + "px"');
  line-height: 1.75;
  white-space: pre-wrap;
  word-wrap: break-word;
  box-sizing: border-box;
  border-radius: var(--note-radius, 8px);
  box-shadow: var(--note-frame-ring, none);
  -webkit-appearance: none;
  -moz-appearance: none;
  appearance: none;
}

.source-textarea::placeholder {
  color: var(--color-text-secondary);
}

.source-textarea:read-only {
  cursor: not-allowed;
  background: var(--color-surface) !important;
}

:global(html[data-liquid-glass='true'] .source-textarea) {
  background: transparent !important;
  box-shadow: none;
}

/* 反向链接面板：钉在内容下方，展开时自己滚动，不挤压正文 */
.backlinks-panel {
  flex-shrink: 0;
  display: flex;
  flex-direction: column;
  min-height: 0;
  max-height: 42vh;
  border-top: 1px solid var(--color-border);
  font-size: 12px;
  /* 底部左下角浮着字数 / 调色盘 / 搜索三个控件，这里留出同样的高度，免得压住这一行字 */
  padding-bottom: 36px;
}

.backlinks-toggle {
  display: flex;
  align-items: center;
  gap: 6px;
  width: 100%;
  padding: 7px 14px;
  border: none;
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 12px;
  text-align: left;
  cursor: pointer;
  transition: color 0.12s ease;
}

.backlinks-toggle:hover {
  color: var(--color-text);
}

.backlinks-toggle i {
  font-size: 14px;
}

.backlinks-panel.is-open .backlinks-title {
  color: var(--color-text);
}

.backlinks-count {
  color: var(--color-text-secondary);
  opacity: 0.75;
}

.backlinks-list {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 0 8px 8px;
  overflow-y: auto;
  min-height: 0;
}

.backlink-item {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 6px 8px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--color-text);
  text-align: left;
  cursor: pointer;
  transition: background 0.12s ease;
}

.backlink-item:hover {
  background: var(--color-surface);
}

.backlink-source {
  display: flex;
  align-items: center;
  gap: 5px;
  font-size: 12px;
  font-weight: 500;
}

.backlink-source i {
  color: var(--color-primary);
  font-size: 13px;
}

.backlink-snippet {
  font-size: 11px;
  color: var(--color-text-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.backlinks-empty {
  display: flex;
  flex-direction: column;
  gap: 3px;
  padding: 4px 8px 10px;
  font-size: 11.5px;
  color: var(--color-text-secondary);
}

.backlinks-hint {
  opacity: 0.75;
}

.editor-content-wrapper {
  position: relative;
  z-index: 2;
  flex: 1;
  display: flex;
  flex-direction: column;
  min-height: 0;
  /* 独立隔离布局与绘制，常驻轻量合成层，避免每次切页临时建层引发 WKWebView 卡顿 */
  contain: layout paint;
  transform: translate3d(0, 0, 0);
}

.editor-content-wrapper.switch-in-right,
.editor-content-wrapper.switch-in-left,
.editor-content-wrapper.switch-in-down,
.editor-content-wrapper.switch-in-up {
  will-change: transform, opacity;
  animation-duration: 240ms;
  animation-timing-function: cubic-bezier(0.22, 1, 0.36, 1);
  animation-fill-mode: both;
}

.editor-content-wrapper.switch-in-right {
  animation-name: note-slide-in-right;
}

.editor-content-wrapper.switch-in-left {
  animation-name: note-slide-in-left;
}

.editor-content-wrapper.switch-in-down {
  animation-name: note-slide-in-down;
}

.editor-content-wrapper.switch-in-up {
  animation-name: note-slide-in-up;
}

@keyframes note-slide-in-right {
  from {
    opacity: 0.15;
    transform: translate3d(32px, 0, 0);
  }
  to {
    opacity: 1;
    transform: translate3d(0, 0, 0);
  }
}

@keyframes note-slide-in-left {
  from {
    opacity: 0.15;
    transform: translate3d(-32px, 0, 0);
  }
  to {
    opacity: 1;
    transform: translate3d(0, 0, 0);
  }
}

@keyframes note-slide-in-down {
  from {
    opacity: 0.15;
    transform: translate3d(0, 22px, 0);
  }
  to {
    opacity: 1;
    transform: translate3d(0, 0, 0);
  }
}

@keyframes note-slide-in-up {
  from {
    opacity: 0.15;
    transform: translate3d(0, -22px, 0);
  }
  to {
    opacity: 1;
    transform: translate3d(0, 0, 0);
  }
}

@media (prefers-reduced-motion: reduce) {
  .editor-content-wrapper {
    animation: none !important;
  }
}

.nav-hint {
  position: absolute;
  top: 50%;
  transform: translateY(-50%);
  z-index: 11;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  border-radius: 50%;
  background-color: var(--color-surface);
  color: var(--color-text-secondary);
  opacity: 0;
  transition: opacity var(--duration-normal) var(--ease-out), transform var(--duration-normal) var(--ease-out), background-color var(--duration-fast) var(--ease-out);
  cursor: pointer;
  box-shadow: var(--shadow-sm);
  user-select: none;
  -webkit-user-select: none;
}

.left-hint {
  left: calc(var(--note-border-width, 8px) + 2px);
}

.right-hint {
  right: calc(var(--note-border-width, 8px) + 2px);
}

.editor-wrapper:hover .nav-hint {
  opacity: 0.5;
}

.nav-hint:hover {
  opacity: 0.8 !important;
  background-color: var(--color-popup-bg);
}

.nav-hint:active {
  transform: translateY(-50%) scale(0.92);
}

.nav-hint i {
  font-size: 20px;
}

.right-bottom-controls {
  position: absolute;
  bottom: calc(var(--note-border-width, 8px) + 2px);
  right: calc(var(--note-border-width, 8px) + 2px);
  z-index: 11;
  display: flex;
  align-items: center;
  gap: var(--bottom-control-gap);
}

.note-indicator {
  padding: 5px 12px;
  background-color: var(--color-surface);
  border-radius: 20px;
  font-size: 11px;
  font-weight: 500;
  color: var(--color-text-secondary);
  box-shadow: var(--shadow-xs);
  pointer-events: none;
  user-select: none;
  -webkit-user-select: none;
}

.lock-button {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  border: none;
  border-radius: 50%;
  background-color: var(--color-surface);
  color: var(--color-text-secondary);
  box-shadow: var(--shadow-xs);
  cursor: pointer;
  transition: color var(--duration-fast) var(--ease-out), background-color var(--duration-fast) var(--ease-out), transform var(--duration-fast) var(--ease-out);
  user-select: none;
  -webkit-user-select: none;
}

.lock-button:hover {
  color: var(--color-text);
  background-color: var(--color-popup-bg);
}

.lock-button:active {
  transform: scale(0.92);
}

.lock-button.is-locked {
  color: var(--color-primary);
}

.lock-button i {
  font-size: 15px;
}

.source-mode-button {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  border: none;
  border-radius: 50%;
  background-color: var(--color-surface);
  color: var(--color-text-secondary);
  box-shadow: var(--shadow-xs);
  cursor: pointer;
  transition: color var(--duration-fast) var(--ease-out), background-color var(--duration-fast) var(--ease-out), transform var(--duration-fast) var(--ease-out);
  user-select: none;
  -webkit-user-select: none;
}

.source-mode-button:hover {
  color: var(--color-text);
  background-color: var(--color-popup-bg);
}

.source-mode-button:active {
  transform: scale(0.92);
}

.source-mode-button.is-active {
  color: var(--color-primary);
}

.source-mode-button i {
  font-size: 15px;
}

.bottom-bar {
  position: absolute;
  bottom: calc(var(--note-border-width, 8px) + 2px);
  left: calc(var(--note-border-width, 8px) + 2px);
  z-index: 11;
  display: flex;
  align-items: center;
  gap: var(--bottom-control-gap);
}

/* 当前笔记的文件路径：底部居中，过长时由头部省略、文件名保持完整 */
.file-path-bar {
  position: absolute;
  bottom: calc(var(--note-border-width, 8px) + 2px);
  left: 50%;
  transform: translateX(-50%);
  z-index: 10;
  display: flex;
  align-items: center;
  gap: 5px;
  min-width: 0;
  max-width: calc(100% - 300px);
  padding: 5px 12px;
  background-color: var(--color-surface);
  border-radius: 20px;
  font-size: 11px;
  font-weight: 500;
  color: var(--color-text-secondary);
  box-shadow: var(--shadow-xs);
  user-select: none;
  -webkit-user-select: none;
  pointer-events: auto;
  cursor: pointer;
  transition: background-color 0.15s ease, color 0.15s ease;
}

.file-path-bar:hover {
  color: var(--color-text);
  background-color: var(--color-popup-bg);
}

.file-path-bar:active {
  transform: translateX(-50%) scale(0.98);
}

.file-path-bar.is-copied {
  color: var(--color-primary);
}

.file-path-bar.is-failed {
  color: #e5484d;
}

.file-path-icon {
  flex-shrink: 0;
  font-size: 13px;
  opacity: 0.75;
}

.file-path-head {
  flex: 0 1 auto;
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  opacity: 0.75;
}

.file-path-tail {
  flex: 0 0 auto;
  max-width: 100%;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  font-variant-numeric: tabular-nums;
}

@media (max-width: 720px) {
  .file-path-bar {
    max-width: calc(100% - 260px);
  }
}

.word-count {
  padding: 5px 12px;
  background-color: var(--color-surface);
  border-radius: 20px;
  font-size: 11px;
  font-weight: 500;
  color: var(--color-text-secondary);
  box-shadow: var(--shadow-xs);
  pointer-events: none;
  user-select: none;
  -webkit-user-select: none;
}

.search-toggle-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  border: none;
  border-radius: 50%;
  background-color: var(--color-surface);
  color: var(--color-text-secondary);
  box-shadow: var(--shadow-xs);
  cursor: pointer;
  transition: color var(--duration-fast) var(--ease-out), background-color var(--duration-fast) var(--ease-out), transform var(--duration-fast) var(--ease-out);
  user-select: none;
  -webkit-user-select: none;
}

.search-toggle-btn:hover {
  color: var(--color-text);
  background-color: var(--color-popup-bg);
}

.search-toggle-btn:active {
  transform: scale(0.92);
}

.search-toggle-btn i {
  font-size: 15px;
}

.color-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  border: none;
  border-radius: 50%;
  background-color: var(--color-surface);
  color: var(--color-text-secondary);
  box-shadow: var(--shadow-xs);
  cursor: pointer;
  transition: all var(--duration-fast) var(--ease-out);
  flex-shrink: 0;
  -webkit-user-select: none;
}

.color-btn:hover {
  color: var(--color-text);
  background-color: var(--color-popup-bg);
}

.color-btn:active {
  transform: scale(0.92);
}

.color-btn.has-color {
  color: var(--color-primary);
}

.color-btn i {
  font-size: 15px;
}

.color-picker-overlay {
  position: fixed;
  inset: 0;
  z-index: 100;
}

.color-picker-wrapper {
  position: absolute;
  bottom: 50px;
  left: 118px;
}

.search-bar {
  position: absolute;
  bottom: 10px;
  left: 10px;
  z-index: 12;
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 4px 8px;
  background-color: var(--color-surface);
  border-radius: 20px;
  box-shadow: var(--shadow-sm);
  backdrop-filter: blur(10px);
  -webkit-backdrop-filter: blur(10px);
  user-select: none;
  -webkit-user-select: none;
}

/* 全应用液体玻璃：底部悬浮胶囊与控件统一呈现晶莹玻璃质感 */
:global(html[data-liquid-glass='true'] .nav-hint),
:global(html[data-liquid-glass='true'] .note-indicator),
:global(html[data-liquid-glass='true'] .lock-button),
:global(html[data-liquid-glass='true'] .source-mode-button),
:global(html[data-liquid-glass='true'] .file-path-bar),
:global(html[data-liquid-glass='true'] .word-count),
:global(html[data-liquid-glass='true'] .search-toggle-btn),
:global(html[data-liquid-glass='true'] .color-btn),
:global(html[data-liquid-glass='true'] .search-bar) {
  background: linear-gradient(165deg, rgba(255, 255, 255, 0.72), rgba(235, 244, 255, 0.48));
  border: 1px solid rgba(110, 145, 200, 0.26);
  box-shadow:
    0 4px 14px -3px rgba(30, 52, 94, 0.16),
    inset 0 1px 0 rgba(255, 255, 255, 0.94);
  backdrop-filter: blur(20px) saturate(195%);
  -webkit-backdrop-filter: blur(20px) saturate(195%);
}

:global(html[data-theme='dark'][data-liquid-glass='true'] .nav-hint),
:global(html[data-theme='dark'][data-liquid-glass='true'] .note-indicator),
:global(html[data-theme='dark'][data-liquid-glass='true'] .lock-button),
:global(html[data-theme='dark'][data-liquid-glass='true'] .source-mode-button),
:global(html[data-theme='dark'][data-liquid-glass='true'] .file-path-bar),
:global(html[data-theme='dark'][data-liquid-glass='true'] .word-count),
:global(html[data-theme='dark'][data-liquid-glass='true'] .search-toggle-btn),
:global(html[data-theme='dark'][data-liquid-glass='true'] .color-btn),
:global(html[data-theme='dark'][data-liquid-glass='true'] .search-bar) {
  background: linear-gradient(170deg, rgba(44, 48, 62, 0.7), rgba(24, 28, 38, 0.56));
  border-color: rgba(255, 255, 255, 0.15);
  box-shadow:
    0 4px 16px -3px rgba(0, 0, 0, 0.45),
    inset 0 1px 0 rgba(255, 255, 255, 0.2);
}

:global(html[data-liquid-glass='true'] .backlinks-panel) {
  background: color-mix(in srgb, rgba(255, 255, 255, 0.52) 70%, transparent);
  border-top-color: rgba(110, 145, 200, 0.22);
  backdrop-filter: blur(18px) saturate(180%);
  -webkit-backdrop-filter: blur(18px) saturate(180%);
}

:global(html[data-theme='dark'][data-liquid-glass='true'] .backlinks-panel) {
  background: color-mix(in srgb, rgba(24, 28, 38, 0.5) 70%, transparent);
  border-top-color: rgba(255, 255, 255, 0.11);
}

.search-input {
  width: 140px;
  padding: 4px 8px;
  border: none;
  background: transparent;
  color: var(--color-text);
  font-size: 12px;
  outline: none;
}

.search-input::placeholder {
  color: var(--color-text-secondary);
}

.search-count {
  font-size: 11px;
  color: var(--color-text-secondary);
  min-width: 30px;
  text-align: center;
  font-variant-numeric: tabular-nums;
}

.search-nav-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  border: none;
  border-radius: 50%;
  background: transparent;
  color: var(--color-text-secondary);
  cursor: pointer;
  transition: all var(--duration-fast) var(--ease-out);
}

.search-nav-btn:hover:not(:disabled) {
  background: var(--color-popup-hover);
  color: var(--color-text);
}

.search-nav-btn:active:not(:disabled) {
  transform: scale(0.9);
}

.search-nav-btn:disabled {
  opacity: 0.3;
  cursor: default;
}

.search-nav-btn i {
  font-size: 14px;
}

.search-close-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  border: none;
  border-radius: 50%;
  background: transparent;
  color: var(--color-text-secondary);
  cursor: pointer;
  transition: all var(--duration-fast) var(--ease-out);
}

.search-close-btn:hover {
  background: var(--color-popup-hover);
  color: var(--color-text);
}

.search-close-btn:active {
  transform: scale(0.9);
}

.search-close-btn i {
  font-size: 14px;
}

.save-indicator {
  position: absolute;
  bottom: 24px;
  right: 24px;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  background-color: var(--color-surface);
  border-radius: 50%;
  color: var(--color-primary);
  box-shadow: var(--shadow-xs);
  pointer-events: none;
  backdrop-filter: blur(10px);
  -webkit-backdrop-filter: blur(10px);
  user-select: none;
  -webkit-user-select: none;
}

.load-error-state {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 32px;
  text-align: center;
  color: var(--color-text-secondary);
}

.load-error-icon {
  font-size: 36px;
  color: #e5484d;
  opacity: 0.85;
}

.load-error-title {
  font-size: 15px;
  font-weight: 600;
  color: var(--color-text);
}

.load-error-desc {
  max-width: 420px;
  font-size: 12px;
  line-height: 1.6;
}

.load-error-reason {
  max-width: 420px;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  font-size: 11px;
  opacity: 0.7;
}

.load-error-retry,
.save-status-retry {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  border: none;
  border-radius: 14px;
  padding: 5px 12px;
  font-size: 12px;
  font-weight: 500;
  color: #fff;
  background-color: #e5484d;
  cursor: pointer;
  transition: opacity 0.15s ease;
}

.load-error-retry:disabled,
.save-status-retry:disabled {
  opacity: 0.6;
  cursor: default;
}

.save-status {
  position: absolute;
  bottom: 60px;
  right: 24px;
  z-index: 12;
  display: flex;
  align-items: center;
  gap: 8px;
  max-width: min(420px, calc(100% - 48px));
  padding: 6px 8px 6px 12px;
  border-radius: 16px;
  background-color: var(--color-surface);
  box-shadow: var(--shadow-md);
  font-size: 12px;
  color: var(--color-text);
  backdrop-filter: blur(10px);
  -webkit-backdrop-filter: blur(10px);
  user-select: none;
  -webkit-user-select: none;
}

.save-status-icon {
  flex-shrink: 0;
  font-size: 16px;
  color: #e5484d;
}

.save-status-text {
  flex-shrink: 0;
  font-weight: 500;
}

.save-status-reason {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  font-size: 11px;
  color: var(--color-text-secondary);
}

.save-status-retry {
  flex-shrink: 0;
  padding: 4px 10px;
  border-radius: 12px;
}

.save-status-retry i {
  font-size: 13px;
}

.spinning {
  animation: spin 1s linear infinite;
  font-size: 16px;
}

@keyframes spin {
  from { transform: rotate(0deg); }
  to { transform: rotate(360deg); }
}

.navigation-hint {
  position: absolute;
  top: 54px;
  left: 50%;
  transform: translateX(-50%);
  display: inline-flex;
  align-items: center;
  gap: 8px;
  max-width: min(380px, calc(100% - 40px));
  padding: 6px 14px 6px 11px;
  background: color-mix(in srgb, var(--color-popup-bg) 86%, transparent);
  border: 1px solid color-mix(in srgb, var(--color-text) 9%, transparent);
  border-radius: 999px;
  color: var(--color-text);
  box-shadow:
    0 10px 28px -8px rgba(15, 23, 42, 0.16),
    0 2px 8px -2px rgba(15, 23, 42, 0.08),
    inset 0 1px 0 color-mix(in srgb, #ffffff 65%, transparent);
  font-size: 12.5px;
  font-weight: 500;
  line-height: 1.4;
  letter-spacing: 0.01em;
  white-space: nowrap;
  pointer-events: none;
  backdrop-filter: blur(20px) saturate(180%);
  -webkit-backdrop-filter: blur(20px) saturate(180%);
  user-select: none;
  -webkit-user-select: none;
  z-index: 20;
}

.hint-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  flex-shrink: 0;
  background: var(--color-primary);
  box-shadow:
    0 0 0 3px color-mix(in srgb, var(--color-primary) 18%, transparent),
    0 0 8px color-mix(in srgb, var(--color-primary) 55%, transparent);
}

.hint-text {
  overflow: hidden;
  text-overflow: ellipsis;
}

.hint-fade-enter-active {
  transition:
    opacity 240ms var(--ease-out),
    filter 240ms var(--ease-out),
    transform 320ms cubic-bezier(0.34, 1.56, 0.64, 1);
}

.hint-fade-leave-active {
  transition:
    opacity 180ms ease,
    filter 180ms ease,
    transform 200ms cubic-bezier(0.4, 0, 0.2, 1);
}

.hint-fade-enter-from {
  opacity: 0;
  filter: blur(4px);
  transform: translateX(-50%) translateY(-14px) scale(0.86);
}

.hint-fade-leave-to {
  opacity: 0;
  filter: blur(3px);
  transform: translateX(-50%) translateY(-8px) scale(0.94);
}

/* 删除动画：正文散成粒子飘向左下角的画布层 */
:deep(.vortex-canvas) {
  position: absolute;
  left: 0;
  top: 0;
  z-index: 100;
  pointer-events: none;
}

/* 漩涡删除期间阻止交互 */
.editor-content-wrapper.vortex-deleting {
  pointer-events: none;
}
</style>
