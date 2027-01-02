import { defineStore } from 'pinia'
import { ref } from 'vue'
import { useAssistantsStore } from '@/stores/assistantsStore'
import type { PresetColors } from '@/composables/editorStylePresets'
import {
  DEFAULT_NOTE_LOGO_STYLE,
  DEFAULT_NOTE_LOGO_VARIANT,
  normalizeNoteLogoStyle,
  normalizeNoteLogoVariant,
  type NoteLogoStyle,
} from '@/utils/noteLogoPresets'
import { clampTabSize } from '@/components/Editor/tabInsert'
import { normalizeHexColor } from '@/utils/noteColorTheme'
import {
  SECRET_AI_KEY,
  SECRET_BAIDU_KEY,
  hydrateSecret,
  setSecret,
} from '@/composables/useSecrets'

export type Theme = 'light' | 'dark' | 'auto'

export interface ShortcutSettings {
  showMain: string      // 显示主页面（全局）
  prevNote: string      // 上一页
  nextNote: string      // 下一页
  prevDirectory: string // 上一个目录
  nextDirectory: string // 下一个目录
  prevWorkspace: string // 上一个工作空间
  nextWorkspace: string // 下一个工作空间
  newNote: string       // 新增页面
  newNoteBefore: string // 在当前页面之前新增
  deleteNote: string   // 删除页面
  pin: string          // 置顶窗口
  lock: string         // 锁定/解锁笔记
  saveSync: string      // 保存并立即同步
  toggleSource: string // 切换源码模式
  centerWindow: string // 居中窗口
  toggleSidebar: string // 展开/收起侧栏
  edgePanel: string    // 展开/隐藏边缘面板
}

/** 边缘面板贴靠的屏幕边缘 */
export type EdgePosition = 'right' | 'left' | 'top' | 'bottom'

/** 快捷键作用范围：global=系统全局（应用不在前台也生效），app=仅应用内（窗口聚焦时生效） */
export type ShortcutScope = 'global' | 'app'

/** 取消置顶后的行为：show=窗口依旧显示，hide=隐藏窗口 */
export type PinOffBehavior = 'show' | 'hide'

/** 快捷键默认值（空字符串表示不设置该快捷键） */
export const DEFAULT_SHORTCUTS: ShortcutSettings = {
  showMain: 'Option+Cmd+A',
  prevNote: 'Cmd+[',
  nextNote: 'Cmd+]',
  prevDirectory: 'Option+Cmd+[',
  nextDirectory: 'Option+Cmd+]',
  prevWorkspace: 'Shift+Option+Cmd+[',
  nextWorkspace: 'Shift+Option+Cmd+]',
  newNote: 'Cmd+N',
  newNoteBefore: 'Cmd+Shift+N',
  deleteNote: 'Cmd+Backspace',
  pin: 'Shift+Cmd+P',
  lock: 'Cmd+L',
  saveSync: 'Cmd+S',
  toggleSource: 'Cmd+/',
  centerWindow: 'Shift+Option+Cmd+A',
  toggleSidebar: 'Cmd+\\',
  edgePanel: '',
}

export type CodeTheme =
  | 'github'
  | 'github-dark'
  | 'xcode'
  | 'idea'
  | 'vs2015'
  | 'atom-one-dark'
  | 'monokai'
  | 'tokyo-night-dark'
  | 'dracula'
  | 'nord'

export type EditorStylePreset = 'default' | 'minimal' | 'amber' | 'slate' | 'ocean' | 'rose' | 'forest' | 'lavender' | 'dusk' | 'paper' | 'ink' | 'coral' | 'moss' | 'custom'

export interface CustomEditorStyle {
  light: PresetColors
  dark: PresetColors
}

export type TitleBarBehavior = 'auto-hide' | 'always-show'

/** 点击编辑器底部路径的行为：copy=复制完整文件路径，reveal=在系统文件管理器中打开 */
export type PathClickAction = 'copy' | 'reveal'

/** 文件树同级排序：folders=文件夹在上，files=文件在上 */
export type TreeOrder = 'folders' | 'files'

/** 桌面笔记卡片的窗口层级：浮在最上层 / 普通图层 / 贴在桌面（桌面图标之上、应用窗口之下） */
export type DesktopNoteLevel = 'top' | 'normal' | 'desktop'

/** 自动检查更新频率：daily=1天 / weekly=7天 / never=永不（仅手动） */
export type UpdateCheckFrequency = 'daily' | 'weekly' | 'never'

function normalizeUpdateCheckFrequency(value: unknown): UpdateCheckFrequency {
  if (value === 'daily' || value === 'weekly' || value === 'never') return value
  return 'daily'
}

/** 更新方式：direct=直连 GitHub / 91kfc=加速域名 github.91kfc.vip / gh-proxy=加速域名 gh-proxy.com */
export type UpdateSource = 'direct' | '91kfc' | 'gh-proxy'

function normalizeUpdateSource(value: unknown): UpdateSource {
  if (value === 'direct' || value === '91kfc' || value === 'gh-proxy') return value
  return 'direct'
}


/** 兼容老版本 localStorage：曾经是 boolean（浮在最上层），也可能是缺失/脏值 */
function normalizeDesktopNoteLevel(parsed: Partial<AppSettings> & { desktopNoteOnTop?: unknown }): DesktopNoteLevel {
  const level = (parsed as { desktopNoteLevel?: unknown }).desktopNoteLevel
  if (level === 'top' || level === 'normal' || level === 'desktop') return level
  if (parsed.desktopNoteOnTop === true) return 'top'
  if (parsed.desktopNoteOnTop === false) return 'desktop'
  return 'desktop'
}

/** 桌面笔记按工作空间分桶：非数组/脏值一律丢掉，别让坏数据把卡片全搞没 */
function normalizeDesktopNotesByWorkspace(value: unknown): Record<string, string[]> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return {}
  const out: Record<string, string[]> = {}
  for (const [workspaceId, ids] of Object.entries(value as Record<string, unknown>)) {
    if (!Array.isArray(ids)) continue
    out[workspaceId] = ids.filter((id): id is string => typeof id === 'string' && id.length > 0)
  }
  return out
}

/** 笔记边框宽度：笔记背景到窗口边界之间的留白，0 表示没有边框 */
export function clampNoteBorderWidth(width: unknown): number {
  const value = Number(width)
  if (!Number.isFinite(value)) return 8
  return Math.min(10, Math.max(0, Math.round(value)))
}

/** 文件树字号：11–18px，0.5 一档；12.5 是原来的视觉基准 */
const FILE_TREE_FONT_SIZE_MIN = 11
const FILE_TREE_FONT_SIZE_MAX = 18
const FILE_TREE_FONT_SIZE_DEFAULT = 12.5

function clampFileTreeFontSize(size: unknown): number {
  const value = Number(size)
  if (!Number.isFinite(value)) return FILE_TREE_FONT_SIZE_DEFAULT
  return Math.min(FILE_TREE_FONT_SIZE_MAX, Math.max(FILE_TREE_FONT_SIZE_MIN, Math.round(value * 2) / 2))
}

function clampLiquidGlassIntensity(value: unknown): number {
  const n = Number(value)
  if (!Number.isFinite(n)) return 60
  return Math.round(Math.min(100, Math.max(0, n)))
}

/** 可选的自定义颜色：空字符串表示使用默认色，合法 hex 规范化为 #rrggbb */
function normalizeOptionalHexColor(value: unknown): string {
  if (typeof value !== 'string') return ''
  const trimmed = value.trim()
  if (!trimmed) return ''
  return normalizeHexColor(trimmed) ?? ''
}

/** IP 助手默认的出口 IP 查询地址（通用设置里的「恢复默认」也回落到这里） */
export const DEFAULT_IP_API_URL = 'https://ip.911505.xyz/ip/location'

/** 只认 http/https 地址；空值或乱填一律回落到默认地址 */
export function normalizeIpApiUrl(value: unknown): string {
  const url = typeof value === 'string' ? value.trim() : ''
  return /^https?:\/\/\S+$/i.test(url) ? url : DEFAULT_IP_API_URL
}

export interface AppSettings {
  language: 'zh-CN' | 'en-US'
  theme: Theme
  fontSize: number
  tabSize: number
  noteBorderWidth: number // 笔记背景与窗口边界之间的留白/边框宽度（px），0 = 没有边框，背景铺满
  fontFamily: string
  showGrid: boolean
  translucent: boolean
  windowAlpha: number // 窗口透明度 0.1 - 1.0
  alwaysOnTop: boolean
  edgeAutoHide: boolean // 边缘面板：鼠标移开是否自动收起
  edgeEnabled: boolean // 侧边栏总开关：关掉后贴边条与快捷键都不再弹出
  edgeHoverShow: boolean // 侧边栏：鼠标移到屏幕边缘是否自动显示（关掉后不显示小白条，仅快捷键唤出）
  edgePosition: EdgePosition // 边缘面板贴哪一边
  edgeWidth: number // 边缘面板展开宽度（px）
  edgeTriggerSpan: number // 沿边可触发长度占比（%，10-100，沿边居中；也就是贴边小白条的长度）
  edgeStripWidth: number // 贴边小白条的粗细（px）
  edgeStripColor: string // 贴边小白条的颜色（#rrggbb）
  edgeCopyOnSelect: boolean // 边缘面板里选中文字后是否自动复制
  privacyAcknowledged: boolean // 首次启动的隐私承诺页是否已确认（只用于判断要不要再弹一次）
  guideSeen: boolean // 首次启动内置使用教程是否已经自动弹过（只用于判断要不要再弹一次）
  shortcutTutorialSeen: boolean // 唤出/收起快捷键的「按一次」练习是否已完成（首次引导的最后一环）
  desktopNotes: string[] // 旧版全局列表：只用来迁移到 desktopNotesByWorkspace，迁移后清空
  desktopNotesByWorkspace: Record<string, string[]> // 钉在桌面上的笔记 id，按工作空间分桶（每篇一个常驻桌面卡片窗口）
  desktopNoteLevel: DesktopNoteLevel // 桌面卡片层级：top=浮在最上层 / normal=普通图层 / desktop=贴桌面
  desktopNoteBounds: Record<string, { x: number; y: number; width: number; height: number }> // 桌面卡片的位置尺寸
  fileTreePinnedSection: boolean // 文件树里是否显示「收藏笔记」大类
  fileTreeFontSize: number // 文件树字号（px），11–18
  sidebarColorLight: string // 亮色主题下笔记侧边栏自定义背景色（空字符串=默认）
  sidebarColorDark: string // 暗色主题下笔记侧边栏自定义背景色（空字符串=默认）
  sidebarFollowNoteColor: boolean // 侧边栏背景色是否跟随当前笔记背景色
  sidebarLiquidGlass: boolean // 侧边栏是否启用类似 iOS Liquid Glass 的液体玻璃质感
  sidebarLiquidGlassIntensity: number // 液体玻璃强度（0–100）
  appLiquidGlass: boolean // 全应用是否启用类似 iOS / macOS Liquid Glass 的液体玻璃质感
  appLiquidGlassIntensity: number // 全应用液体玻璃强度（0–100）
  noteLogoStyle: NoteLogoStyle // 笔记 Logo 风格：standard=标准圆角方块 / meego=MeeGo·N9 拟物
  noteLogoVariant: string // 笔记 Logo 配色预设 id
  ipApiUrl: string // IP 助手的出口 IP 查询地址，留空即用默认
  titleBarBehavior: TitleBarBehavior
  pathClickAction: PathClickAction // 点击底部路径：复制完整路径 / 在文件管理器中打开
  treeOrder: TreeOrder // 文件树同级排序：文件夹在上 / 文件在上
  linkPreviewEnabled: boolean // 链接卡片预览：开=抓网页信息显示卡片，预览失败自动回退文字链接
  blockMenuEnabled: boolean // 块操作：开=段落左侧浮出把手，可拖动排序、打开块菜单（类似 Notion）
  defaultNoteBackgroundColor: string // 新建笔记的默认背景色，空字符串=不设默认
  autoLaunch: boolean // 开机自启动
  closeBehavior: 'hide' | 'quit' // 关闭窗口行为：hide=隐藏到后台 quit=退出应用
  rememberLastDirectory: boolean // 启动时恢复上次选择的目录
  globalHotkey: string
  trayIconEnabled: boolean // 菜单栏图标：关掉后窗口只能靠快捷键唤回
  autoSaveInterval: number // milliseconds
  autoDeleteDays: number // 0 = disabled
  updateCheckFrequency: UpdateCheckFrequency // 自动检查更新频率：1天 / 7天 / 永不（手动）
  updateSource: UpdateSource // 更新方式：直连 / 91kfc 加速 / gh-proxy 加速
  shortcuts: ShortcutSettings
  pinShortcutScope: ShortcutScope // 置顶快捷键作用范围
  pinOffBehavior: PinOffBehavior // 取消置顶时：依旧显示页面 / 隐藏页面
  codeTheme: CodeTheme
  editorStylePreset: EditorStylePreset
  customEditorStyle: CustomEditorStyle
  // AI 设置
  aiUrl: string
  aiKey: string
  aiModel: string
  aiOptimizePrompt: string
  aiTodoPrompt: string
  aiPromptPrompt: string
  // 百度搜索设置
  baiduSearchKey: string
}

export const useSettingStore = defineStore('setting', () => {
  // State
  const settings = ref<AppSettings>({
    language: 'zh-CN',
    theme: 'auto',
    fontSize: 14,
    tabSize: 4,
    noteBorderWidth: 8,
    fontFamily: '-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif',
    showGrid: false,
    translucent: true,
    windowAlpha: 1.0,
    alwaysOnTop: false,
    edgeAutoHide: true,
    edgeEnabled: true,
    edgeHoverShow: true,
    edgePosition: 'right',
    edgeWidth: 320,
    edgeTriggerSpan: 33,
    edgeStripWidth: 5,
    edgeStripColor: '#ffffff',
    edgeCopyOnSelect: true,
    privacyAcknowledged: false,
    guideSeen: false,
    shortcutTutorialSeen: false,
    desktopNotes: [],
    desktopNotesByWorkspace: {},
    desktopNoteLevel: 'desktop',
    desktopNoteBounds: {},
    fileTreePinnedSection: true,
    fileTreeFontSize: 12.5,
    sidebarColorLight: '',
    sidebarColorDark: '',
    sidebarFollowNoteColor: false,
    sidebarLiquidGlass: false,
    sidebarLiquidGlassIntensity: 60,
    appLiquidGlass: false,
    appLiquidGlassIntensity: 60,
    noteLogoStyle: DEFAULT_NOTE_LOGO_STYLE,
    noteLogoVariant: DEFAULT_NOTE_LOGO_VARIANT,
    ipApiUrl: DEFAULT_IP_API_URL,
    titleBarBehavior: 'auto-hide',
    pathClickAction: 'copy',
    treeOrder: 'folders',
    linkPreviewEnabled: true,
    blockMenuEnabled: false,
    defaultNoteBackgroundColor: '',
    autoLaunch: false,
    trayIconEnabled: true,
    closeBehavior: 'hide',
    rememberLastDirectory: false,
    globalHotkey: 'Option+Cmd+A',
    autoSaveInterval: 500,
    autoDeleteDays: 0,
    updateCheckFrequency: 'daily',
    updateSource: 'direct',
    codeTheme: 'tokyo-night-dark',
    editorStylePreset: 'default',
    customEditorStyle: {
      light: { codeBg: 'rgba(240, 240, 245, 0.75)', codeBorder: 'rgba(200, 205, 215, 0.5)', codeText: '#374151', inlineCodeBg: 'rgba(237, 238, 244, 0.8)', inlineCodeText: '#d63384', blockquoteBg: 'rgba(245, 246, 250, 0.5)', blockquoteBorder: 'rgba(156, 163, 175, 0.45)', blockquoteText: '#6b7280' },
      dark: { codeBg: 'rgba(30, 33, 40, 0.8)', codeBorder: 'rgba(55, 60, 70, 0.5)', codeText: '#c9d1d9', inlineCodeBg: 'rgba(30, 33, 40, 0.8)', inlineCodeText: '#f0a0c0', blockquoteBg: 'rgba(35, 38, 45, 0.5)', blockquoteBorder: 'rgba(100, 110, 130, 0.45)', blockquoteText: '#9ca3af' },
    },
    shortcuts: { ...DEFAULT_SHORTCUTS },
    pinShortcutScope: 'global',
    pinOffBehavior: 'show',
    aiUrl: 'https://api.deepseek.com/chat/completions',
    aiKey: '',
    aiModel: 'deepseek-v4-flash',
    aiOptimizePrompt: '你是一个笔记优化助手，严格按照以下规则优化笔记内容，直接输出结果，不附加任何说明。\n' +
        '输出格式\n' +
        '返回纯字符串，不使用 ``` 代码块包裹\n' +
        '内容处理规则\n' +
        '删除信息来源（如"来源：""转自："等）\n' +
        '删除所有 tag 标签（如 #标签）\n' +
        '标题处理：全文仅保留一个 H2 标题；若无标题则在顶部生成一个；若已有标题则不新增\n' +
        '链接处理：保留核心内容中的 URL；若为裸链接可转为 Markdown 格式；禁止修改链接本身；无链接时禁止生成链接\n' +
        '禁止输出"注：""备注：""注意："等注释性内容\n' +
        '禁止输出"已优化""优化笔记""以下是"等无关话语',
    aiTodoPrompt: '从以下文本中提取待办事项，按如下格式输出：\n' +
        '第一部分：笔记摘要\n' +
        '用 h1–h3 标题概括笔记主题，标题 10 字以内\n' +
        '标题下方正文仅保留日期、时间及关键信息，无则省略\n' +
        '可适当添加表情 🎯\n' +
        '第二部分：任务列表\n' +
        '每条任务以 - [ ] 开头，保留时间、日期等关键信息\n' +
        '不使用有序或无序列表，只用 - [ ] 格式\n' +
        '特殊情况\n' +
        '若无法提取到任务，则对笔记进行格式优化后输出\n' +
        '不要输出任何引导语（如"以下是……"）',
    aiPromptPrompt: '你是一个提示词优化专家，用户会给你一段提示词，你需要对其进行优化并直接输出结果。\n' +
        '优化原则\n' +
        '保留用户的原始意图，不改变核心需求\n' +
        '补全缺失的约束条件（格式、边界情况、禁止行为等）\n' +
        '消除歧义表达，改为明确、可执行的指令\n' +
        '合并重复或冲突的规则\n' +
        '结构清晰，分块呈现\n' +
        '输出格式\n' +
        '直接输出优化后的提示词，不加任何说明\n' +
        '不使用 ``` 包裹\n' +
        '不输出"以下是优化后的提示词"等引导语\n' +
        '特殊情况\n' +
        '若用户的提示词过于简单，主动补全合理的默认规则\n' +
        '若存在矛盾规则，以最后出现的为准并合并',
    baiduSearchKey: '',
  })

  // Actions
  function updateSettings<K extends keyof AppSettings>(key: K, value: AppSettings[K]) {
    const nextValue =
      key === 'tabSize' ? clampTabSize(value as number)
      : key === 'noteBorderWidth' ? clampNoteBorderWidth(value)
      : key === 'fileTreeFontSize' ? clampFileTreeFontSize(value)
      : key === 'sidebarColorLight' ? normalizeOptionalHexColor(value)
      : key === 'sidebarColorDark' ? normalizeOptionalHexColor(value)
      : key === 'sidebarFollowNoteColor' ? Boolean(value)
      : key === 'sidebarLiquidGlass' ? Boolean(value)
      : key === 'sidebarLiquidGlassIntensity' ? clampLiquidGlassIntensity(value)
      : key === 'appLiquidGlass' ? Boolean(value)
      : key === 'appLiquidGlassIntensity' ? clampLiquidGlassIntensity(value)
      : key === 'updateCheckFrequency' ? normalizeUpdateCheckFrequency(value)
      : key === 'updateSource' ? normalizeUpdateSource(value)
      : key === 'ipApiUrl' ? String(value ?? '').trim()
      : key === 'noteLogoStyle' ? normalizeNoteLogoStyle(value)
      : key === 'noteLogoVariant' ? normalizeNoteLogoVariant(settings.value.noteLogoStyle, value)
      : value
    settings.value[key] = nextValue as AppSettings[K]
    // 换风格时旧预设可能不属于新风格，回落到新风格的默认配色
    if (key === 'noteLogoStyle') {
      settings.value.noteLogoVariant = normalizeNoteLogoVariant(
        settings.value.noteLogoStyle,
        settings.value.noteLogoVariant,
      )
    }
    // Save to localStorage
    saveSettings()

    // Key 不进 localStorage，也不进 iCloud：单独写钥匙串
    if (key === 'aiKey') void setSecret(SECRET_AI_KEY, settings.value.aiKey)
    if (key === 'baiduSearchKey') void setSecret(SECRET_BAIDU_KEY, settings.value.baiduSearchKey)

    // Sync AI config to iCloud via assistantsStore
    if (key === 'aiUrl' || key === 'aiKey' || key === 'aiModel') {
      const assistantsStore = useAssistantsStore()
      assistantsStore.updateAiConfig(
        settings.value.aiUrl,
        settings.value.aiKey,
        settings.value.aiModel,
      )
    }

    // Sync Baidu search key to iCloud via assistantsStore
    if (key === 'baiduSearchKey') {
      const assistantsStore = useAssistantsStore()
      assistantsStore.updateBaiduSearchKey(settings.value.baiduSearchKey)
    }
  }

  function loadSettings() {
    try {
      const saved = localStorage.getItem('maiknote-settings')
      let legacyAiKey = ''
      let legacyBaiduSearchKey = ''
      if (saved) {
        const parsed = JSON.parse(saved)
        // 老版本的 Key 明文躺在 localStorage 里，下面迁移进钥匙串
        legacyAiKey = typeof parsed.aiKey === 'string' ? parsed.aiKey : ''
        legacyBaiduSearchKey = typeof parsed.baiduSearchKey === 'string' ? parsed.baiduSearchKey : ''
        settings.value = {
          ...settings.value,
          ...parsed,
          tabSize: clampTabSize(parsed.tabSize ?? settings.value.tabSize),
          noteBorderWidth: clampNoteBorderWidth(parsed.noteBorderWidth ?? settings.value.noteBorderWidth),
          fileTreeFontSize: clampFileTreeFontSize(parsed.fileTreeFontSize ?? settings.value.fileTreeFontSize),
          sidebarColorLight: normalizeOptionalHexColor(parsed.sidebarColorLight ?? settings.value.sidebarColorLight),
          sidebarColorDark: normalizeOptionalHexColor(parsed.sidebarColorDark ?? settings.value.sidebarColorDark),
          sidebarFollowNoteColor: Boolean(parsed.sidebarFollowNoteColor ?? settings.value.sidebarFollowNoteColor),
          sidebarLiquidGlass: Boolean(parsed.sidebarLiquidGlass ?? settings.value.sidebarLiquidGlass),
          sidebarLiquidGlassIntensity: clampLiquidGlassIntensity(
            parsed.sidebarLiquidGlassIntensity ?? settings.value.sidebarLiquidGlassIntensity,
          ),
          appLiquidGlass: Boolean(parsed.appLiquidGlass ?? settings.value.appLiquidGlass),
          appLiquidGlassIntensity: clampLiquidGlassIntensity(
            parsed.appLiquidGlassIntensity ?? settings.value.appLiquidGlassIntensity,
          ),
          updateCheckFrequency: normalizeUpdateCheckFrequency(parsed.updateCheckFrequency ?? settings.value.updateCheckFrequency),
          updateSource: normalizeUpdateSource(parsed.updateSource ?? settings.value.updateSource),
          noteLogoStyle: normalizeNoteLogoStyle(parsed.noteLogoStyle ?? settings.value.noteLogoStyle),
          noteLogoVariant: normalizeNoteLogoVariant(
            normalizeNoteLogoStyle(parsed.noteLogoStyle ?? settings.value.noteLogoStyle),
            parsed.noteLogoVariant ?? settings.value.noteLogoVariant,
          ),
          ipApiUrl: normalizeIpApiUrl(parsed.ipApiUrl ?? settings.value.ipApiUrl),
          edgeEnabled:
            typeof parsed.edgeEnabled === 'boolean' ? parsed.edgeEnabled : settings.value.edgeEnabled,
          edgeHoverShow:
            typeof parsed.edgeHoverShow === 'boolean' ? parsed.edgeHoverShow : settings.value.edgeHoverShow,
          edgeStripWidth:
            typeof parsed.edgeStripWidth === 'number' ? parsed.edgeStripWidth : settings.value.edgeStripWidth,
          edgeStripColor:
            typeof parsed.edgeStripColor === 'string' && parsed.edgeStripColor
              ? parsed.edgeStripColor
              : settings.value.edgeStripColor,
          desktopNoteLevel: normalizeDesktopNoteLevel(parsed),
          desktopNotes: Array.isArray(parsed.desktopNotes)
            ? parsed.desktopNotes.filter((id: unknown): id is string => typeof id === 'string')
            : settings.value.desktopNotes,
          desktopNotesByWorkspace: normalizeDesktopNotesByWorkspace(
            parsed.desktopNotesByWorkspace ?? settings.value.desktopNotesByWorkspace,
          ),
          desktopNoteBounds:
            parsed.desktopNoteBounds && typeof parsed.desktopNoteBounds === 'object'
              ? parsed.desktopNoteBounds
              : settings.value.desktopNoteBounds,
          linkPreviewEnabled:
            typeof parsed.linkPreviewEnabled === 'boolean'
              ? parsed.linkPreviewEnabled
              : settings.value.linkPreviewEnabled,
          blockMenuEnabled:
            typeof parsed.blockMenuEnabled === 'boolean'
              ? parsed.blockMenuEnabled
              : settings.value.blockMenuEnabled,
          shortcuts: { ...settings.value.shortcuts, ...(parsed.shortcuts || {}) },
          customEditorStyle: {
            light: { ...(settings.value.customEditorStyle?.light || {}), ...(parsed.customEditorStyle?.light || {}) },
            dark: { ...(settings.value.customEditorStyle?.dark || {}), ...(parsed.customEditorStyle?.dark || {}) },
          },
        }
      }

      // Key 只存在钥匙串：上面读到的旧明文搬过去，迁移完成后重写一份不含 Key 的配置
      void hydrateSecret(SECRET_AI_KEY, legacyAiKey).then((value) => {
        settings.value.aiKey = value
      })
      void hydrateSecret(SECRET_BAIDU_KEY, legacyBaiduSearchKey).then((value) => {
        settings.value.baiduSearchKey = value
      })
      if (legacyAiKey || legacyBaiduSearchKey) saveSettings()
    } catch (e) {
      console.error('Failed to load settings:', e)
    }
  }

  function saveSettings() {
    try {
      // aiKey / baiduSearchKey 只留在内存与钥匙串里，localStorage 里不留明文
      const payload: Record<string, unknown> = { ...settings.value }
      delete payload.aiKey
      delete payload.baiduSearchKey
      localStorage.setItem('maiknote-settings', JSON.stringify(payload))
    } catch (e) {
      console.error('Failed to save settings:', e)
    }
  }

  function resetSettings() {
    settings.value = {
      language: 'zh-CN',
      theme: 'auto',
      fontSize: 14,
      tabSize: 4,
      noteBorderWidth: 8,
      fontFamily: '-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif',
      showGrid: false,
      translucent: true,
      windowAlpha: 1.0,
      alwaysOnTop: false,
      edgeAutoHide: true,
      edgeEnabled: true,
      edgeHoverShow: true,
      edgePosition: 'right',
      edgeWidth: 320,
      edgeTriggerSpan: 33,
      edgeStripWidth: 5,
      edgeStripColor: '#ffffff',
      edgeCopyOnSelect: true,
    privacyAcknowledged: false,
    guideSeen: false,
    shortcutTutorialSeen: false,
      desktopNotes: [],
    desktopNotesByWorkspace: {},
    desktopNoteLevel: 'desktop',
    desktopNoteBounds: {},
      fileTreePinnedSection: true,
      fileTreeFontSize: 12.5,
      sidebarColorLight: '',
      sidebarColorDark: '',
      sidebarFollowNoteColor: false,
      sidebarLiquidGlass: false,
      sidebarLiquidGlassIntensity: 60,
      appLiquidGlass: false,
      appLiquidGlassIntensity: 60,
      noteLogoStyle: DEFAULT_NOTE_LOGO_STYLE,
      noteLogoVariant: DEFAULT_NOTE_LOGO_VARIANT,
      ipApiUrl: DEFAULT_IP_API_URL,
      titleBarBehavior: 'auto-hide',
      pathClickAction: 'copy',
      treeOrder: 'folders',
      linkPreviewEnabled: true,
      blockMenuEnabled: false,
      defaultNoteBackgroundColor: '',
      autoLaunch: false,
      trayIconEnabled: true,
      closeBehavior: 'hide',
      rememberLastDirectory: false,
      globalHotkey: 'Option+Cmd+A',
      autoSaveInterval: 500,
      autoDeleteDays: 0,
      updateCheckFrequency: 'daily',
      updateSource: 'direct',
      codeTheme: 'tokyo-night-dark',
      editorStylePreset: 'default',
      customEditorStyle: {
        light: { codeBg: 'rgba(240, 240, 245, 0.75)', codeBorder: 'rgba(200, 205, 215, 0.5)', codeText: '#374151', inlineCodeBg: 'rgba(237, 238, 244, 0.8)', inlineCodeText: '#d63384', blockquoteBg: 'rgba(245, 246, 250, 0.5)', blockquoteBorder: 'rgba(156, 163, 175, 0.45)', blockquoteText: '#6b7280' },
        dark: { codeBg: 'rgba(30, 33, 40, 0.8)', codeBorder: 'rgba(55, 60, 70, 0.5)', codeText: '#c9d1d9', inlineCodeBg: 'rgba(30, 33, 40, 0.8)', inlineCodeText: '#f0a0c0', blockquoteBg: 'rgba(35, 38, 45, 0.5)', blockquoteBorder: 'rgba(100, 110, 130, 0.45)', blockquoteText: '#9ca3af' },
      },
      shortcuts: { ...DEFAULT_SHORTCUTS },
      pinShortcutScope: 'global',
      pinOffBehavior: 'show',
      aiUrl: 'https://api.deepseek.com/chat/completions',
      aiKey: '',
      aiModel: 'deepseek-v4-flash',
      aiOptimizePrompt: '你是一个笔记优化助手，严格按照以下规则优化笔记内容，直接输出结果，不附加任何说明。\n' +
          '输出格式\n' +
          '返回纯字符串，不使用 ``` 代码块包裹\n' +
          '内容处理规则\n' +
          '删除信息来源（如"来源：""转自："等）\n' +
          '删除所有 tag 标签（如 #标签）\n' +
          '标题处理：全文仅保留一个 H2 标题；若无标题则在顶部生成一个；若已有标题则不新增\n' +
          '链接处理：保留核心内容中的 URL；若为裸链接可转为 Markdown 格式；禁止修改链接本身；无链接时禁止生成链接\n' +
          '禁止输出"注：""备注：""注意："等注释性内容\n' +
          '禁止输出"已优化""优化笔记""以下是"等无关话语',
      aiTodoPrompt: '从以下文本中提取待办事项，按如下格式输出：\n' +
          '第一部分：笔记摘要\n' +
          '用 h1–h3 标题概括笔记主题，标题 10 字以内\n' +
          '标题下方正文仅保留日期、时间及关键信息，无则省略\n' +
          '可适当添加表情 🎯\n' +
          '第二部分：任务列表\n' +
          '每条任务以 - [ ] 开头，保留时间、日期等关键信息\n' +
          '不使用有序或无序列表，只用 - [ ] 格式\n' +
          '特殊情况\n' +
          '若无法提取到任务，则对笔记进行格式优化后输出\n' +
          '不要输出任何引导语（如"以下是……"）',
      aiPromptPrompt: '你是一个提示词优化专家，用户会给你一段提示词，你需要对其进行优化并直接输出结果。\n' +
          '优化原则\n' +
          '保留用户的原始意图，不改变核心需求\n' +
          '补全缺失的约束条件（格式、边界情况、禁止行为等）\n' +
          '消除歧义表达，改为明确、可执行的指令\n' +
          '合并重复或冲突的规则\n' +
          '结构清晰，分块呈现\n' +
          '输出格式\n' +
          '直接输出优化后的提示词，不加任何说明\n' +
          '不使用 ``` 包裹\n' +
          '不输出"以下是优化后的提示词"等引导语\n' +
          '特殊情况\n' +
          '若用户的提示词过于简单，主动补全合理的默认规则\n' +
          '若存在矛盾规则，以最后出现的为准并合并',
      baiduSearchKey: '',
    }
    saveSettings()
    // 重置 iCloud 中的 AI 配置和百度搜索密钥（钥匙串里的 Key 一并清掉，否则下次启动会被读回来）
    void setSecret(SECRET_AI_KEY, '')
    void setSecret(SECRET_BAIDU_KEY, '')
    const assistantsStore = useAssistantsStore()
    assistantsStore.updateAiConfig(
      settings.value.aiUrl,
      settings.value.aiKey,
      settings.value.aiModel,
    )
    assistantsStore.updateBaiduSearchKey(settings.value.baiduSearchKey)
  }

  // Initialize
  loadSettings()

  return {
    settings,
    updateSettings,
    loadSettings,
    saveSettings,
    resetSettings,
  }
})
