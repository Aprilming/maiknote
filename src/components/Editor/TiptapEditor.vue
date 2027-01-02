<script setup lang="ts">
import { watch, watchEffect, onMounted, onUnmounted, ref, computed, nextTick } from 'vue'
import { useEditor, EditorContent, BubbleMenu } from '@tiptap/vue-3'
import StarterKit from '@tiptap/starter-kit'
import { Extension, getHTMLFromFragment, createDocument } from '@tiptap/core'
import { Paragraph } from '@tiptap/extension-paragraph'
import { Heading } from '@tiptap/extension-heading'
import { HardBreak } from '@tiptap/extension-hard-break'
import { Markdown } from 'tiptap-markdown'
import Placeholder from '@tiptap/extension-placeholder'
import BubbleMenuExtension from '@tiptap/extension-bubble-menu'
import { TaskList } from '@tiptap/extension-task-list'
import { TaskItem } from '@tiptap/extension-task-item'
import Image from '@tiptap/extension-image'
import { useSettingStore } from '@/stores/settingStore'
import { useAssistantsStore } from '@/stores/assistantsStore'
import { callBaiduSearch } from '@/composables/useBaiduSearch'
import { all, createLowlight } from 'lowlight'
import { createSlashCommand } from './extensions/SlashCommandExtension'
import { Color } from '@tiptap/extension-color'
import TextStyle from '@tiptap/extension-text-style'
import Highlight from '@tiptap/extension-highlight'
import Underline from '@tiptap/extension-underline'
import FontFamily from '@tiptap/extension-font-family'
import Link from '@tiptap/extension-link'
import { Fragment } from '@tiptap/pm/model'
import { defaultMarkdownSerializer } from 'prosemirror-markdown'
import { CodeBlockCopyExtension } from './extensions/CodeBlockCopyExtension'
import { searchLanguages, displayNameOf } from './extensions/CodeBlockLanguageExtension'
import { CodeBlockLowlightImeSafe, refreshLowlightAfterImeMeta } from './extensions/CodeBlockLowlightImeSafe'
import { InlineSearchExtension, searchPluginKey } from './extensions/InlineSearchExtension'
import { LinkPreviewExtension, refreshLinkPreview } from './extensions/LinkPreviewExtension'
import { WikiLinkExtension, refreshWikiLinks } from './extensions/WikiLinkExtension'
import { createNoteLinkSuggestion } from './extensions/NoteLinkSuggestion'
import { useNoteStore } from '@/stores/noteStore'
import { useLinkStore } from '@/stores/linkStore'
import './linkPreview.css'
import './wikiLink.css'
import Table from '@tiptap/extension-table'
import TableRow from '@tiptap/extension-table-row'
import TableCell from '@tiptap/extension-table-cell'
import TableHeader from '@tiptap/extension-table-header'
import { EditorState, Selection, TextSelection, AllSelection } from 'prosemirror-state'
import { useFileSystem } from '@/composables/useFileSystem'
import { useI18n } from 'vue-i18n'
import { SOURCE_TAB_INSERT_TEXT, createRichTabInsertText } from './tabInsert'
import { EMPTY_LINE_MARK, EMPTY_LINE_CHAR, isEmptyLineMarkerText } from './emptyLine'
import { EmptyLineNormalizer } from './extensions/EmptyLineNormalizer'
import { readText } from '@tauri-apps/plugin-clipboard-manager'
import { openUrl } from '@tauri-apps/plugin-opener'
import { invoke, Channel } from '@tauri-apps/api/core'
import { copyText } from '@/utils/clipboard'
import { markdownImagesForRender, markdownImagesForStorage } from '@/utils/localImages'
import { useWorkspaceStore } from '@/stores/workspaceStore'

const lowlight = createLowlight(all)

const settingStore = useSettingStore()
const assistantsStore = useAssistantsStore()
const noteStore = useNoteStore()
const linkStore = useLinkStore()
const fileSystem = useFileSystem()
const workspaceStore = useWorkspaceStore()

/**
 * 笔记里图片地址的相对基准 = 当前工作空间的内容根。
 * 编辑器只认 asset:// 地址，所以进出都在 markdown 文本这一层换算（见 utils/localImages）。
 */
const contentBasePath = (): string => workspaceStore.current?.path || ''
const { t } = useI18n()

type TextAlignValue = 'left' | 'center' | 'right'

declare module '@tiptap/core' {
  interface Commands<ReturnType> {
    textAlign: {
      setTextAlign: (alignment: TextAlignValue) => ReturnType
    }
  }
}

const alignedNodeTypes = ['paragraph', 'heading']

const renderAlignedMarkdownBlock = (state: any, node: any, fallback: (state: any, node: any, parent: any, index: number) => void) => {
  const textAlign = node.attrs.textAlign
  if (!textAlign || textAlign === 'left') {
    fallback(state, node, null, 0)
    return
  }

  state.write(getHTMLFromFragment(Fragment.from(node), node.type.schema))
  state.closeBlock(node)
}

// tiptap-markdown 0.8.10 默认的 hardBreak 序列化在“行尾/连续硬换行”时会静默丢弃内容，
// 导致源码/渲染模式切换后换行消失；且行尾两空格的写法无法表达“连续多空行”（会被 Markdown 折叠）。
// 这里统一序列化为 <br>（tiptap-markdown 已开启 markdown-it 的 html 支持），
// 使单换行、连续多空行都能在源码/渲染模式间稳定往返保留
const HardBreakStable = HardBreak.extend({
  addStorage() {
    return {
      markdown: {
        serialize(state: any) {
          state.write('<br>')
        },
        parse: {},
      },
    }
  },
})

// markdown 语法本身无法表达“空段落”（空行只会被当作段落分隔，往返后会丢失），
// 这里把空段落（或仅含硬换行/空行标记的段落）序列化为零宽空格 U+200B，
// 由 AlignedParagraph 的 parse.updateDOM 在加载时还原成真正的空段落，
// 使空行在源码/渲染模式间稳定往返保留（源码里这一行看起来就是普通空行）
const isEmptyParagraph = (node: any): boolean => {
  if (node.childCount === 0) return true
  let empty = true
  node.forEach((child: any) => {
    if (child.type.name === 'hardBreak') return
    if (child.isText && isEmptyLineMarkerText(child.text)) return
    empty = false
  })
  return empty
}

// 用户敲在空行上的空格（整行只有空白）：Markdown 会把“只有空格的行”当空行吞掉，
// 所以序列化时把空格换成 NBSP（随 normalizeMarkdown 写成 &nbsp;），这一行才能存下来、重开还在
const isWhitespaceOnlyParagraph = (node: any): boolean => {
  if (node.childCount === 0) return false
  let only = true
  node.forEach((child: any) => {
    if (child.isText && /^[ \t]+$/.test(child.text ?? '')) return
    only = false
  })
  return only
}

// 解析 Markdown 时直接清掉空行标记（零宽空格），让文档一加载就是真正的空段落。
// 放在解析阶段而不是加载后改文档，可以避免打开笔记时误触发一次“内容更新”（会改动 updatedAt）。
const stripEmptyLineMarksFromDOM = (element: HTMLElement) => {
  element.querySelectorAll('p').forEach((paragraph) => {
    const walker = document.createTreeWalker(paragraph, NodeFilter.SHOW_TEXT)
    const textNodes: Text[] = []
    let current = walker.nextNode()
    while (current) {
      textNodes.push(current as Text)
      current = walker.nextNode()
    }
    textNodes.forEach((textNode) => {
      const raw = textNode.nodeValue ?? ''
      if (!raw.includes(EMPTY_LINE_CHAR)) return
      // 只删零宽空格，保留 <br> 等结构
      const cleaned = raw.replace(/\u200b/g, '')
      if (cleaned === '') {
        textNode.remove()
      } else {
        textNode.nodeValue = cleaned
      }
    })
  })
}

const AlignedParagraph = Paragraph.extend({
  addStorage() {
    return {
      markdown: {
        serialize(state: any, node: any) {
          if (isEmptyParagraph(node)) {
            state.write(EMPTY_LINE_MARK)
            state.closeBlock(node)
            return
          }
          if (isWhitespaceOnlyParagraph(node)) {
            state.write(node.textContent.replace(/[ \t]/g, '\u00A0'))
            state.closeBlock(node)
            return
          }
          renderAlignedMarkdownBlock(state, node, defaultMarkdownSerializer.nodes.paragraph)
        },
        parse: {
          updateDOM: stripEmptyLineMarksFromDOM,
        },
      },
    }
  },
})

const AlignedHeading = Heading.extend({
  addStorage() {
    return {
      markdown: {
        serialize(state: any, node: any) {
          renderAlignedMarkdownBlock(state, node, defaultMarkdownSerializer.nodes.heading)
        },
        parse: {},
      },
    }
  },
})

const TextAlign = Extension.create({
  name: 'textAlign',

  addGlobalAttributes() {
    return [
      {
        types: alignedNodeTypes,
        attributes: {
          textAlign: {
            default: null,
            parseHTML: element => {
              const value = element.style.textAlign
              return value === 'center' || value === 'right' ? value : null
            },
            renderHTML: attributes => {
              if (!attributes.textAlign || attributes.textAlign === 'left') {
                return {}
              }
              return { style: `text-align: ${attributes.textAlign}` }
            },
          },
        },
      },
    ]
  },

  addCommands() {
    return {
      setTextAlign: (alignment: TextAlignValue) => ({ commands }) => {
        const textAlign = alignment === 'left' ? null : alignment
        alignedNodeTypes.forEach(type => commands.updateAttributes(type, { textAlign }))
        return true
      },
    }
  },
})

// 动态加载代码高亮主题 CSS
let currentHighlightCss: HTMLLinkElement | null = null

function loadHighlightCss(theme: string) {
  // 移除已加载的 CSS
  if (currentHighlightCss) {
    currentHighlightCss.remove()
    currentHighlightCss = null
  }

  // 创建新的 link 元素
  const link = document.createElement('link')
  link.rel = 'stylesheet'
  link.href = `highlight.js/styles/${theme}.css`
  link.onload = () => {
    currentHighlightCss = link
  }
  link.onerror = () => {
    console.warn(`Failed to load highlight.js theme: ${theme}, falling back to default`)
    // 加载失败的 link 留在 head 里会一直占位，先摘掉
    link.remove()
    // 加载默认主题作为后备，并把它记成当前主题，
    // 否则下次切主题时这个后备样式不会被移除，两套主题叠在一起
    const defaultLink = document.createElement('link')
    defaultLink.rel = 'stylesheet'
    defaultLink.href = 'highlight.js/styles/default.css'
    defaultLink.onload = () => {
      currentHighlightCss = defaultLink
    }
    document.head.appendChild(defaultLink)
  }
  document.head.appendChild(link)
}

// 初始化加载默认主题
loadHighlightCss(settingStore.settings.codeTheme)

const props = defineProps<{
  noteId?: string
  reloadToken?: number
  initialContent: string
  fontSize: number
  fontFamily: string
  isLocked: boolean
  noteBgColor?: string
}>()

// 底色由父级按当前主题适配后传进来（MilkdownEditor 的 adaptedNoteBg），这里只管渲染
const adaptedNoteBg = computed(() => props.noteBgColor || '')

const emit = defineEmits<{
  update: [markdown: string]
}>()

const imeDebugEnabled = () => (window as any).__maiknoteImeDebug === true

const describeDomNode = (node: Node | null): string | null => {
  if (!node) return null
  if (node.nodeType === Node.TEXT_NODE) {
    const text = node.textContent || ''
    return `#text("${text.slice(0, 24)}", len=${text.length})`
  }
  if (node instanceof HTMLElement) {
    const className = node.className ? `.${String(node.className).replace(/\s+/g, '.')}` : ''
    return `<${node.tagName.toLowerCase()}${className}>`
  }
  return node.nodeName
}

const getDomSelectionSnapshot = () => {
  const selection = window.getSelection()
  if (!selection) return null

  return {
    anchorNode: describeDomNode(selection.anchorNode),
    anchorOffset: selection.anchorOffset,
    focusNode: describeDomNode(selection.focusNode),
    focusOffset: selection.focusOffset,
    isCollapsed: selection.isCollapsed,
    text: selection.toString(),
  }
}

const getActiveCodeBlockSnapshot = (ed: any = editor.value) => {
  if (!ed) return null

  const { from, to, $head } = ed.state.selection
  let snapshot: { from: number; to: number; text: string; parentName: string } | null = null

  ed.state.doc.descendants((node: any, pos: number) => {
    if (snapshot || node.type.name !== 'codeBlock') return

    const start = pos
    const end = pos + node.nodeSize
    if ($head.pos >= start && $head.pos <= end) {
      snapshot = {
        from: start,
        to: end,
        text: node.textContent,
        parentName: $head.parent.type.name,
      }
    }
  })

  return {
    selection: { from, to, head: $head.pos },
    codeBlock: snapshot,
  }
}

const imeDebug = (phase: string, payload: Record<string, unknown> = {}) => {
  if (!imeDebugEnabled()) return
  console.debug(`[MaikNote IME] ${phase}`, {
    composingFlag: (window as any).__imeComposing,
    endedAgo: Math.round(performance.now() - ((window as any).__imeEndedAt || 0)),
    pm: getActiveCodeBlockSnapshot(),
    domSelection: getDomSelectionSnapshot(),
    ...payload,
  })
}

let pendingImeUpdate = false
let lastEmittedMarkdown = '' // 最后一次 emit 的 markdown，用于跳过父组件回传时的重复序列化
let imeUpdateTimer: ReturnType<typeof setTimeout> | null = null
let imeCompositionStart: number | null = null
let imeCompositionText = ''
let imeHandledFinalCommit = false
let imeSawCommitBoundary = false
let imeSuppressCleanupUntil = 0

const normalizeMarkdown = (markdown: string): string =>
  markdown
    .replace(/<(https?:\/\/[^>\s]+)>/g, '[$1]($1)')
    .replace(/\u00A0/g, SOURCE_TAB_INSERT_TEXT)

// 复制到剪贴板时把空行标记（零宽空格）还原成真正的空行：
// 编辑器内部需要标记才能保留空段落，但粘到别的应用里不能留下零宽字符
const markdownForClipboard = (markdown: string): string =>
  markdown
    .replace(/[\u200b]+[ \t]*\n[ \t]*\n/g, '\n')    // 标记行 + 它的分隔空行 → 一个空行
    .replace(/&#8203;[ \t]*\n[ \t]*\n/gi, '\n')     // 兼容旧文件里的实体写法
    .replace(/[\u200b]/g, '')                       // 结尾 / 嵌套结构里残留的标记
    .replace(/&#(?:8203|x200b);/gi, '')

const isImeEditing = (): boolean => {
  return Boolean(
    (window as any).__imeComposing ||
    performance.now() - ((window as any).__imeEndedAt || 0) < 120
  )
}

const getEditorMarkdown = (ed: any = editor.value): string => {
  if (!ed) return ''
  // 编辑器内部持的是 asset:// 地址，写回笔记前换回相对路径，
  // 否则 .md 里就是 /Users/<用户名>/... 这种换台机器就失效的绝对地址
  return markdownImagesForStorage(normalizeMarkdown(ed.storage.markdown.getMarkdown()), contentBasePath())
}

const emitEditorUpdate = (ed: any = editor.value) => {
  if (!ed) return
  const md = getEditorMarkdown(ed)
  lastEmittedMarkdown = md
  emit('update', md)
  pendingImeUpdate = false
}

const scheduleImeUpdate = () => {
  if (imeUpdateTimer) clearTimeout(imeUpdateTimer)
  imeUpdateTimer = setTimeout(() => {
    imeUpdateTimer = null
    if (pendingImeUpdate) emitEditorUpdate()
  }, 120)
}

// 输入法上屏时，WebKit 有可能把「空代码块」整个顶掉（节点被换成段落，中文落进段落）。
// 组合开始时记下这个空代码块，一旦发现它被换成段落就原地复原。
const IME_CODEBLOCK_GUARD_MS = 1500
let imeCodeBlockGuard: { pos: number; attrs: Record<string, unknown>; at: number } | null = null

const captureImeCodeBlockGuard = (view: any) => {
  const { $head } = view.state.selection
  if ($head.parent.type.name !== 'codeBlock') return null
  if ($head.parent.textContent.length > 0) return null

  return { pos: $head.before($head.depth), attrs: { ...$head.parent.attrs }, at: performance.now() }
}

const restoreCodeBlockAfterIme = () => {
  const guard = imeCodeBlockGuard
  if (!guard) return

  const ed = editor.value
  if (!ed || ed.isDestroyed) return

  if (performance.now() - guard.at > IME_CODEBLOCK_GUARD_MS) {
    imeCodeBlockGuard = null
    return
  }

  const doc = ed.state.doc
  if (guard.pos >= doc.content.size) {
    imeCodeBlockGuard = null
    return
  }

  const node = doc.nodeAt(guard.pos)
  if (!node) return
  if (node.type.name === 'codeBlock') return
  if (node.type.name !== 'paragraph') {
    imeCodeBlockGuard = null
    return
  }

  imeDebug('codeblock recover', {
    pos: guard.pos,
    fromText: node.textContent,
    ageMs: Math.round(performance.now() - guard.at),
  })

  const tr = ed.state.tr.setBlockType(guard.pos, guard.pos + node.nodeSize, ed.schema.nodes.codeBlock, guard.attrs)
  tr.setSelection(TextSelection.near(tr.doc.resolve(guard.pos + 1 + node.content.size)))
  ed.view.dispatch(tr)
  imeCodeBlockGuard = null
}

// 组合结束后多次重试：上屏文本有的在 compositionend 之前落地，有的在其之后。
const scheduleCodeBlockRecovery = () => {
  const run = () => {
    if (!imeCodeBlockGuard) return
    if ((window as any).__imeComposing) return
    restoreCodeBlockAfterIme()
  }
  run()
  requestAnimationFrame(run)
  window.setTimeout(run, 80)
  window.setTimeout(run, 250)
  window.setTimeout(() => {
    run()
    imeCodeBlockGuard = null
  }, 600)
}

type CodeBlockRangeSnapshot = { from: number; to: number; text: string }

const getCodeBlockRangeAt = (ed: any, pos: number): CodeBlockRangeSnapshot | null => {
  let range: { from: number; to: number; text: string } | null = null

  ed.state.doc.descendants((node: any, nodePos: number) => {
    if (range || node.type.name !== 'codeBlock') return false

    const from = nodePos
    const to = nodePos + node.nodeSize
    if (pos >= from && pos <= to) {
      range = { from, to, text: node.textContent }
      return false
    }

    return true
  })

  return range
}

const handleCodeBlockImeFinalCommit = (view: any, event: InputEvent): boolean => {
  if (
    !event.data ||
    !imeCompositionText ||
    imeCompositionStart === null ||
    imeHandledFinalCommit ||
    !imeSawCommitBoundary ||
    !isImeEditing()
  ) {
    return false
  }

  const codeBlockRange = getCodeBlockRangeAt(view, view.state.selection.$head.pos)
  if (!codeBlockRange) return false

  const from = imeCompositionStart
  const to = from + imeCompositionText.length

  if (
    from < codeBlockRange.from + 1 ||
    to > codeBlockRange.to - 1 ||
    to > view.state.doc.content.size
  ) {
    return false
  }

  const textInRange = view.state.doc.textBetween(from, to, '\n', '\n')
  if (textInRange !== imeCompositionText) {
    return false
  }

  imeHandledFinalCommit = true
  imeSuppressCleanupUntil = performance.now() + 800
  event.preventDefault()

  imeDebug('codeBlock final IME commit replace', {
    from,
    to,
    composingText: imeCompositionText,
    textInRange,
    finalText: event.data,
  })

  const tr = view.state.tr.insertText(event.data, from, to)
  view.dispatch(tr)
  return true
}

const suppressCodeBlockImeCleanup = (view: any, event: InputEvent): boolean => {
  if (
    !imeHandledFinalCommit ||
    performance.now() > imeSuppressCleanupUntil ||
    event.data !== null ||
    !getCodeBlockRangeAt(view, view.state.selection.$head.pos)
  ) {
    return false
  }

  event.preventDefault()
  imeDebug('codeBlock suppress delayed IME cleanup', {
    inputType: event.inputType,
  })
  return true
}

// 右键菜单
const contextMenuVisible = ref(false)
const contextMenuRef = ref<HTMLElement>()
const contextMenuStyle = ref<{ left: string; top: string }>({ left: '0px', top: '0px' })
const savedSelectionText = ref('') // 保存右键菜单打开时的选中文本
// 存储右键点击前的 ProseMirror 选区快照（用于在右键处理完成后恢复）
let rightClickSnapshot: { from: number; to: number } | null = null
// 右键时的选区（AI 用它确定处理范围，避免菜单交互过程中选区丢失）
let savedSelectionRange: { from: number; to: number } | null = null
const hasClipboardText = ref(false) // 剪贴板是否有文本（控制「粘贴」项显示）
const contextMenuLinkHref = ref('') // 右键点中的链接地址（空串表示不是链接）

// AI 相关：先生成到预览面板，用户确认后才写入笔记
const isAILoading = ref(false)
const aiPreviewVisible = ref(false)
const aiPreviewText = ref('')
const aiPreviewName = ref('')
const aiPreviewError = ref('')
const aiPreviewStatus = ref<'idle' | 'streaming' | 'done' | 'error'>('idle')
// 联网搜索在这次生成里的结果：off 未开启 / used 已用上 / empty 没有结果 / failed 请求失败
const aiPreviewSearch = ref<'off' | 'used' | 'empty' | 'failed'>('off')
const aiTargetScope = ref<'selection' | 'document'>('selection')
const aiPreviewBodyRef = ref<HTMLElement>()
// Rust 侧 ai_chat_stream 推回来的事件（serde: tag = type, camelCase）
type AiStreamEvent =
  | { type: 'chunk'; data: string }
  | { type: 'done' }
  | { type: 'error'; message: string }

let aiAbortController: AbortController | null = null
let aiInputText = '' // 送给模型的原文
let aiDocSnapshot = '' // 发起请求时的整篇 Markdown，用于判断笔记是否已被改动
let aiTarget: { from: number; to: number; scope: 'selection' | 'document' } | null = null
const hasAIConfig = computed(() => true) // 始终显示菜单，未配置时点击会提示

// 用户助手列表（排除模板助手）
const userAssistants = computed(() => {
  return assistantsStore.assistants.filter(a => !a.id.startsWith('template-'))
})

// Toast 通知函数
let toastHost: HTMLDivElement | null = null

function ensureToastHost() {
  if (toastHost && document.body.contains(toastHost)) return toastHost
  const host = document.createElement('div')
  host.className = 'app-toast-host'
  document.body.appendChild(host)
  toastHost = host
  return host
}

// 轻提示：多条排队堆叠，不会互相压住
function showToast(message: string, duration = 2400) {
  const host = ensureToastHost()
  const toast = document.createElement('div')
  toast.className = 'app-toast'
  toast.textContent = message
  host.appendChild(toast)
  requestAnimationFrame(() => toast.classList.add('is-in'))
  setTimeout(() => {
    toast.classList.remove('is-in')
    setTimeout(() => toast.remove(), 200)
  }, duration)
}

// 停止生成（已生成的部分留在预览面板里，不会丢）
function stopAI() {
  if (!aiAbortController) return
  aiAbortController.abort()
  aiAbortController = null
  isAILoading.value = false
  aiPreviewText.value = normalizeTaskMarkdown(aiPreviewText.value)
  aiPreviewStatus.value = aiPreviewText.value ? 'done' : 'idle'
  showToast(t('toast.stopped'))
}
// 右键菜单处理
function handleContextMenu(e: MouseEvent) {
  // 左侧文件树有自己的右键菜单，交给它处理（本监听器挂在 document 捕获阶段，必须在这里放行）
  if ((e.target as HTMLElement | null)?.closest?.('[data-filetree]')) {
    return
  }

  // 锁定状态下不显示右键菜单
  if (props.isLocked) {
    e.preventDefault()
    return
  }

  // 记录右键是否点在链接上（决定菜单里是否出现「打开链接 / 复制链接地址」）
  const anchor = (e.target as HTMLElement | null)?.closest?.('a')
  contextMenuLinkHref.value = anchor?.getAttribute('href') || ''

  // 使用右键点击前的选区快照（handleContextMenu 在 capture 阶段触发时，
  // macOS WebKit 可能已经在底层原生层面修改了 DOM 选区，故不能信任当前值）
  if (rightClickSnapshot) {
    const { from, to } = rightClickSnapshot
    if (from !== to && editor.value) {
      savedSelectionText.value = editor.value.state.doc.textBetween(from, to, ' ')
    } else {
      savedSelectionText.value = ''
    }
  } else if (editor.value) {
    const { from, to } = editor.value.state.selection
    if (from !== to) {
      savedSelectionText.value = editor.value.state.doc.textBetween(from, to, ' ')
    } else {
      savedSelectionText.value = ''
    }
  }

  savedSelectionRange = rightClickSnapshot
    ? { from: rightClickSnapshot.from, to: rightClickSnapshot.to }
    : { from: editor.value?.state.selection.from ?? 0, to: editor.value?.state.selection.to ?? 0 }

  // 阻止默认行为
  e.preventDefault()

  // 计算菜单位置
  const menuWidth = 180
  const menuHeight = 200
  let left = e.clientX
  let top = e.clientY

  // 避免超出右边界
  if (left + menuWidth > window.innerWidth) {
    left = window.innerWidth - menuWidth - 10
  }
  // 避免超出下边界
  if (top + menuHeight > window.innerHeight) {
    top = window.innerHeight - menuHeight - 10
  }

  contextMenuStyle.value = {
    left: `${left}px`,
    top: `${top}px`
  }
  contextMenuVisible.value = true

  // 检测剪贴板是否有文本，决定是否显示「粘贴」项
  hasClipboardText.value = false
  readText().then((text) => {
    hasClipboardText.value = text.length > 0
  }).catch(() => {
    hasClipboardText.value = false
  })

  // 在下一个 macrotask 恢复选区：macOS 原生右键处理会在事件分发前后修改 DOM 选区
  // setTimeout(0) 确保在所有同步事件 + 微任务（含 MutationObserver）完成后恢复
  if (rightClickSnapshot) {
    const saved = rightClickSnapshot
    setTimeout(() => {
      if (editor.value) {
        const cur = editor.value.state.selection
        if (cur.from !== saved.from || cur.to !== saved.to) {
          editor.value.chain().setTextSelection(saved).run()
        }
      }
      rightClickSnapshot = null
    }, 0)
  }
}

// 隐藏右键菜单
function hideContextMenu() {
  contextMenuVisible.value = false
  savedSelectionText.value = ''
  contextMenuLinkHref.value = ''
  rightClickSnapshot = null
  savedSelectionRange = null
}

// 复制选中内容（Markdown 源码，与 Cmd+C 一致）
async function copySelection() {
  const ed = editor.value
  if (!ed) return
  const { from, to } = ed.state.selection
  if (from === to) return
  const slice = ed.state.doc.slice(from, to)
  const text = serializeSelectionToMarkdown(slice)
  // 先收起菜单再写剪贴板：菜单收起会改变焦点，写在后面容易被浏览器拒绝
  hideContextMenu()
  const ok = await copyText(text)
  if (ok) {
    showToast(t('toast.copied'))
  } else {
    console.error('复制失败: 剪贴板写入被拒绝')
  }
}

// 粘贴剪贴板文本到光标/选区
async function pasteClipboard() {
  const ed = editor.value
  if (!ed) return
  try {
    const text = await readText()
    if (text) {
      if (ed.state.selection.$from.parent.type.spec.code) {
        ed.view.dispatch(ed.state.tr.insertText(text.replace(/\r\n?/g, '\n')).scrollIntoView())
        ed.view.focus()
      } else {
        ed.chain().focus().insertContent(text).run()
      }
    }
  } catch (err) {
    console.error('粘贴失败:', err)
  }
  hideContextMenu()
}

// 点击编辑器容器时确保光标正确放置
function handleWrapperClick(e: MouseEvent) {
  if (!editor.value) {
    return
  }

  // 如果点击的是编辑器内部元素，让编辑器自己处理
  const target = e.target as HTMLElement
  const inProseMirror = target.closest('.ProseMirror')
  if (inProseMirror) {
    return
  }
  if (target.closest('.bubble-menu') || target.closest('.ai-preview')) {
    return
  }

  // 点击空白区域时，将光标设置到点击位置
  const view = editor.value.view
  const coords = { left: e.clientX, top: e.clientY }
  let domPos = view.posAtCoords(coords)

  let targetPos: number

  if (domPos && domPos.pos >= 0) {
    targetPos = domPos.pos
  } else {
    const doc = view.state.doc
    const clickY = e.clientY

    let bestPos = 0

    doc.descendants((node, pos) => {
      if (node.isBlock && pos >= 0) {
        try {
          const blockCoords = view.coordsAtPos(pos)
          if (blockCoords.top >= clickY) {
            bestPos = pos
            return false
          }
          bestPos = pos + node.nodeSize
        } catch (e) {
          // ignore
        }
      }
    })

    targetPos = Math.min(bestPos, doc.content.size)
  }

  const $pos = view.state.doc.resolve(targetPos)
  const selection = TextSelection.near($pos, -1)
  view.dispatch(view.state.tr.setSelection(selection))
  view.dom.focus()
}

// ============ AI：生成到预览面板，确认后才写入 ============

// 打开预览面板（清空上一次结果）
function openAiPreview(name: string) {
  aiPreviewName.value = name
  aiPreviewText.value = ''
  aiPreviewError.value = ''
  aiPreviewStatus.value = 'idle'
  aiPreviewSearch.value = 'off'
  aiPreviewVisible.value = true
}

function closeAiPreview() {
  if (aiAbortController) {
    aiAbortController.abort()
    aiAbortController = null
    isAILoading.value = false
  }
  aiPreviewVisible.value = false
  aiPreviewStatus.value = 'idle'
  aiPreviewText.value = ''
  aiPreviewError.value = ''
  aiTarget = null
  aiInputText = ''
}

// 流式输出时让预览区跟到底部
function scrollAiPreviewToBottom() {
  const el = aiPreviewBodyRef.value
  if (!el) return
  el.scrollTop = el.scrollHeight
}

// 右键菜单点了某个助手：只确定处理范围和原文，文档一个字都不改
function handleAI(assistantId: string) {
  const ed = editor.value
  if (!ed) return

  const assistant = assistantsStore.getAssistantById(assistantId)
  const range = savedSelectionRange ?? { from: ed.state.selection.from, to: ed.state.selection.to }
  const hasSelection = range.from !== range.to

  aiInputText = hasSelection
    ? serializeSelectionToMarkdown(ed.state.doc.slice(range.from, range.to))
    : getNormalizedMarkdown()
  aiTarget = hasSelection
    ? { from: range.from, to: range.to, scope: 'selection' }
    : { from: 0, to: ed.state.doc.content.size, scope: 'document' }
  aiTargetScope.value = aiTarget.scope
  aiDocSnapshot = getNormalizedMarkdown()
  savedSelectionRange = null

  hideContextMenu()

  if (!assistant) {
    showToast(t('toast.noAssistant'))
    return
  }
  if (!settingStore.settings.aiUrl || !settingStore.settings.aiKey || !settingStore.settings.aiModel) {
    showToast(t('toast.configureAI'))
    return
  }
  if (!aiInputText.trim()) {
    showToast(t('toast.aiEmpty'))
    return
  }

  openAiPreview(assistant.name)
  void callAI(assistantId)
}

// 联网搜索词：链接和 markdown 记号对搜索没用，先清掉再截断
function buildSearchQuery(text: string): string {
  const cleaned = text
    .replace(/https?:\/\/\S+/g, ' ')
    .replace(/[`*_>#|~\[\]()]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  return (cleaned || text).slice(0, 120)
}

// 流式请求：结果只写进预览面板，不动文档
async function callAI(assistantId: string) {
  if (aiAbortController) {
    aiAbortController.abort()
    aiAbortController = null
  }

  const assistant = assistantsStore.getAssistantById(assistantId)
  if (!assistant) {
    showToast(t('toast.noAssistant'))
    return
  }

  const prompt = String(assistant.prompt || '')
  const text = aiInputText

  aiPreviewStatus.value = 'streaming'
  isAILoading.value = true

  // 百度搜索增强：助手开了联网就先取实时信息
  let searchContext = ''
  if (assistant.searchEnabled && settingStore.settings.baiduSearchKey) {
    showToast(t('toast.searching'))
    try {
      const searchQuery = buildSearchQuery(text)
      const searchResult = await callBaiduSearch(searchQuery, settingStore.settings.baiduSearchKey, {
        resource_type_filter: [{ type: 'web', top_k: 5 }],
      })
      if (searchResult.trim()) {
        aiPreviewSearch.value = 'used'
        searchContext = `\n\n以下是与用户问题相关的互联网搜索结果（仅供事实参考，请基于搜索结果和你的知识综合回答）：\n${searchResult}\n\n请基于以上搜索结果和你的知识，完成用户请求。`
      } else {
        // 没搜到东西不算错误，模型直接用自己的知识干活
        aiPreviewSearch.value = 'empty'
        showToast(t('toast.searchEmpty'))
      }
    } catch (e) {
      console.error('[BaiduSearch] 搜索失败:', e)
      aiPreviewSearch.value = 'failed'
      showToast(t('toast.searchSkipped', { error: e instanceof Error ? e.message : 'Unknown error' }))
    }
  }

  // Tauri 下由 Rust 侧代发请求：webview 不受 CORS 限制，capabilities 也不再需要通配域。
  // 纯 Web 调试（没有 __TAURI_INTERNALS__）时仍走浏览器原生 fetch。
  const inTauri = typeof (window as any).__TAURI_INTERNALS__ !== 'undefined'

  aiAbortController = new AbortController()
  const signal = aiAbortController.signal

  // 两条分支共用的请求体
  const aiRequestBody = {
    model: settingStore.settings.aiModel,
    messages: [
      { role: 'system', content: '你是一个笔记助手, 协助用户完成文字处理，严格遵守用户的规则！' },
      { role: 'user', content: `${prompt}\n\n${text}${searchContext}` }
    ],
    temperature: 0.7,
    stream: true
  }

  // SSE 的一行可能被网络切片劈成两半：必须留缓冲，否则被劈开的那条 delta 会整条丢掉（表现为随机少字）
  let sseBuffer = ''

  const consumeSseLine = (rawLine: string) => {
    const line = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine
    if (!line.startsWith('data:')) return
    const data = line.slice(5).trim()
    if (!data || data === '[DONE]') return
    try {
      const parsed = JSON.parse(data)
      const choice = parsed.choices?.[0]
      const piece = choice?.delta?.content ?? choice?.message?.content ?? choice?.text
      if (typeof piece === 'string' && piece) {
        aiPreviewText.value += piece
        if (/[\[\]□☐]/.test(piece)) {
          aiPreviewText.value = normalizeTaskMarkdown(aiPreviewText.value)
        }
        scrollAiPreviewToBottom()
      }
    } catch {
      // 单条事件解析失败就跳过这一条，不影响后面的内容
    }
  }

  // 收到一段原始文本：按行切开，最后那半行留在缓冲里
  const appendChunk = (data: string) => {
    sseBuffer += data
    const lines = sseBuffer.split('\n')
    sseBuffer = lines.pop() ?? ''
    for (const line of lines) consumeSseLine(line)
  }

  // 流结束：收尾最后一行 + 归一化 + 判定预览状态（两条分支共用）
  const finalizeStream = () => {
    if (sseBuffer) {
      consumeSseLine(sseBuffer)
      sseBuffer = ''
    }
    aiPreviewText.value = normalizeTaskMarkdown(
      aiPreviewText.value.replace(/^[\s\u200b]+/, '').trimEnd()
    )
    if (aiPreviewText.value) {
      aiPreviewStatus.value = 'done'
    } else {
      aiPreviewStatus.value = 'error'
      aiPreviewError.value = t('toast.aiEmptyResult')
    }
  }

  // 解绑 abort 监听，别让控制器把闭包留到下一次请求
  let detachAbort: (() => void) | null = null

  try {
    if (inTauri) {
      const requestId = crypto.randomUUID()
      let streamError = ''

      const channel = new Channel<AiStreamEvent>()
      channel.onmessage = (ev) => {
        if (ev.type === 'chunk') {
          appendChunk(ev.data)
        } else if (ev.type === 'error') {
          // 只记下来：invoke 同时会 reject，统一走下面的错误分支
          streamError = ev.message || 'API错误'
        }
      }

      // 「停止」按钮 abort 时通知 Rust 断流（invoke 本身没有 signal 可挂）
      const cancelRequest = () => {
        void invoke('ai_chat_cancel', { requestId }).catch(() => {})
      }
      signal.addEventListener('abort', cancelRequest)
      detachAbort = () => signal.removeEventListener('abort', cancelRequest)

      await invoke('ai_chat_stream', {
        requestId,
        url: settingStore.settings.aiUrl,
        apiKey: settingStore.settings.aiKey,
        body: JSON.stringify(aiRequestBody),
        onEvent: channel,
      })

      // 用户点了停止：沿用原来的 AbortError 语义（有内容算 done，没内容回 idle）
      if (signal.aborted) {
        const aborted = new Error('aborted')
        aborted.name = 'AbortError'
        throw aborted
      }
      if (streamError) {
        throw new Error(streamError)
      }
      finalizeStream()
      return
    }

    const response = await fetch(`${settingStore.settings.aiUrl}`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'Authorization': `Bearer ${settingStore.settings.aiKey}`
      },
      body: JSON.stringify(aiRequestBody),
      signal
    })

    if (!response.ok) {
      throw new Error(`API错误: ${response.status}`)
    }

    const reader = response.body?.getReader()
    if (!reader) {
      throw new Error('无法读取响应流')
    }

    const decoder = new TextDecoder()
    while (true) {
      const { done, value } = await reader.read()
      if (done) break
      appendChunk(decoder.decode(value, { stream: true }))
    }
    // 流结束时最后一行可能没有换行收尾
    appendChunk(decoder.decode())
    finalizeStream()
  } catch (error) {
    if (error instanceof Error && error.name === 'AbortError') {
      aiPreviewStatus.value = aiPreviewText.value ? 'done' : 'idle'
      return
    }
    console.error('AI调用失败:', error)
    aiPreviewError.value = error instanceof Error ? error.message : 'Unknown error'
    aiPreviewStatus.value = 'error'
    showToast(t('toast.aiFailed', { error: aiPreviewError.value }))
  } finally {
    detachAbort?.()
    isAILoading.value = false
    aiAbortController = null
  }
}

// 生成期间笔记被改动过：原来的位置就不能再用来替换
function aiTargetStale(): boolean {
  return getNormalizedMarkdown() !== aiDocSnapshot
}

// 插入位置：有选区插在选区之后，全文处理插在文末
function aiInsertAnchor(): number {
  const ed = editor.value
  if (!ed) return 0
  if (!aiTarget) return ed.state.selection.to
  return aiTarget.scope === 'document' ? ed.state.doc.content.size : aiTarget.to
}

// 待办行归一化：模型经常漏掉 "- " 或写成 []/[x]/* [ ]/1. [ ]/□，
// 这里统一补成标准任务列表语法，否则插入笔记后那一行只是普通文本、不是勾选框
function normalizeTaskMarkdown(markdown: string): string {
  if (!markdown) return markdown
  if (!/[\[\]□☐]/.test(markdown)) return markdown
  const lines = markdown.split('\n')
  const out: string[] = []
  let inFence = false
  for (const line of lines) {
    if (/^\s*(?:```|~~~)/.test(line)) {
      inFence = !inFence
      out.push(line)
      continue
    }
    if (inFence) {
      out.push(line)
      continue
    }
    const m = line.match(/^([\t ]*)(?:(\d+[.)]|[-*+•·])\s*)?(?:\[([ xX]?)\]|【([ xX]?)】|□|☐)(?!\()\s*(\S.*)$/)
    if (!m) {
      out.push(line)
      continue
    }
    const checked = (m[3] ?? m[4] ?? '').toLowerCase() === 'x'
    const next = `${m[1]}- [${checked ? 'x' : ' '}] ${m[5].trim()}`
    out.push(next)
  }
  return out.join('\n')
}

// 结果按块解析成 HTML：insertContentAt 的 markdown 补丁只做行内解析，会把标题/列表压平
function markdownToHtml(markdown: string): string {
  const storage = (editor.value?.storage as any)?.markdown
  if (storage?.parser) {
    try {
      return storage.parser.parse(markdown)
    } catch (err) {
      console.error('[ai] markdown 解析失败，按纯文本插入', err)
    }
  }
  return markdown
}

function insertAiTextAt(anchor: number): boolean {
  const ed = editor.value
  const text = aiPreviewText.value.trim()
  if (!ed || !text) return false
  ed.chain().focus().insertContentAt(anchor, markdownToHtml('\n\n' + text)).run()
  emitEditorUpdate()
  closeAiPreview()
  return true
}

// 插入到原文之后（保留原文）
function insertAiAtCursor() {
  if (insertAiTextAt(aiInsertAnchor())) showToast(t('toast.aiInserted'))
}

// 替换原文（有选区替换选区，无选区替换全文），写入前先校验目标位置
function applyAiReplace() {
  const ed = editor.value
  const text = normalizeTaskMarkdown(aiPreviewText.value).trim()
  if (!ed || !text) return

  if (aiTargetStale()) {
    // 位置已失效：退化成插入，绝不覆盖用户刚写的内容
    if (insertAiTextAt(aiInsertAnchor())) showToast(t('toast.aiDocChanged'))
    return
  }

  if (!aiTarget || aiTarget.scope === 'document') {
    ed.commands.setContent(text)
  } else {
    ed.chain().focus().insertContentAt({ from: aiTarget.from, to: aiTarget.to }, markdownToHtml(text), { updateSelection: true }).run()
  }

  emitEditorUpdate()
  closeAiPreview()
  showToast(t('toast.aiApplied'))
}

// Esc 关掉预览面板（生成中就顺手停掉）
function handleAiPreviewEsc(event: KeyboardEvent) {
  if (event.key !== 'Escape' || !aiPreviewVisible.value) return
  event.stopPropagation()
  closeAiPreview()
}

// 复制预览结果
async function copyAiPreview() {
  const text = aiPreviewText.value
  if (!text) return
  const ok = await copyText(text)
  if (ok) showToast(t('toast.copied'))
}
/* ----- 链接交互 ----- */

// 补全协议：用户可能只敲 example.com
// 带协议但不是下面这几个的一律拒绝——file: 能落到本地文件，javascript: 直接执行，
// 其余自定义 scheme 会被系统丢给别的 App，都不该从笔记链接里触发
const normalizeHref = (raw: string): string => {
  const value = (raw || '').trim()
  if (!value) return ''
  // 判协议前去掉中间的空白和控制字符，防 "java\nscript:" 这类变形
  const probe = value.replace(/[\u0000-\u0020]/g, '')
  if (/^(https?:|mailto:|tel:|#)/i.test(probe)) return value
  // host:port 形式的裸域名（localhost:3000）不算协议，照样补 https
  if (/^[a-z0-9.-]+:\d/i.test(probe)) return `https://${value}`
  if (/^[a-z][a-z0-9+.-]*:/i.test(probe)) return ''
  return `https://${value}`
}

// 选区里是否有文字（决定气泡菜单要不要显示「添加链接」）
const hasTextSelection = (): boolean => {
  const ed = editor.value
  if (!ed) return false
  const { from, to } = ed.state.selection
  return from !== to
}

// 用系统默认浏览器打开（Tauri 走 opener 插件，纯 Web 调试回退 window.open）
const openExternalLink = async (rawHref: string) => {
  const url = normalizeHref(rawHref)
  if (!url) return
  try {
    if ((window as any).__TAURI_INTERNALS__) {
      await openUrl(url)
      return
    }
    window.open(url, '_blank', 'noopener,noreferrer')
  } catch (err) {
    console.error('[link] 打开链接失败', err)
    window.open(url, '_blank', 'noopener,noreferrer')
  }
}

// 当前光标所在链接的地址（不在链接上则返回空串）
const currentLinkHref = (): string => {
  const ed = editor.value
  if (!ed) return ''
  const { $from } = ed.state.selection
  const mark = $from.marks().find((m) => m.type.name === 'link')
  return (mark?.attrs.href as string) || ''
}

const openCurrentLink = () => {
  const href = currentLinkHref()
  if (href) void openExternalLink(href)
}

// 链接 → 纯文本（取消链接）
const convertLinkToPlainText = () => {
  const ed = editor.value
  if (!ed) return
  ed.chain().focus().unsetLink().run()
}

// 块类型 → 普通段落；已经是段落时给个提示，避免「点了没反应」
const applyParagraph = () => {
  const ed = editor.value
  if (!ed) return
  if (ed.isActive('paragraph')) {
    showToast(t('editor.alreadyParagraph'))
    return
  }
  ed.chain().focus().setParagraph().run()
}

// 链接输入面板（新建 / 修改链接地址）
const linkPanelVisible = ref(false)
const linkPanelValue = ref('')
const linkPanelStyle = ref<{ left: string; top: string }>({ left: '0px', top: '0px' })
const linkPanelInputRef = ref<HTMLInputElement>()

const closeLinkPanel = () => {
  linkPanelVisible.value = false
}

// 面板外侧按下就收起（面板本身有 @mousedown.stop）
const hideLinkPanelOnOutsideClick = (event: MouseEvent) => {
  if (!linkPanelVisible.value) return
  const target = event.target as HTMLElement | null
  if (target?.closest?.('.link-panel')) return
  closeLinkPanel()
}

const openLinkPanel = () => {
  const ed = editor.value
  if (!ed) return
  const { from, to } = ed.state.selection
  const href = currentLinkHref()
  if (!href && from === to) {
    showToast(t('editor.linkSelectFirst'))
    return
  }
  // 贴在选区下方；下方放不下就翻到上方
  let left = 120
  let top = 120
  try {
    const coords = ed.view.coordsAtPos(to)
    left = Math.min(coords.left, Math.max(8, window.innerWidth - 348))
    top = coords.bottom + 8
    if (top + 56 > window.innerHeight) top = Math.max(8, coords.top - 52)
  } catch {
    /* 定位失败就用默认位置 */
  }
  linkPanelStyle.value = { left: `${Math.max(8, left)}px`, top: `${Math.max(8, top)}px` }
  linkPanelValue.value = href || ed.state.doc.textBetween(from, to, ' ')
  linkPanelVisible.value = true
  void nextTick(() => {
    linkPanelInputRef.value?.focus()
    linkPanelInputRef.value?.select()
  })
}

const applyLink = () => {
  const ed = editor.value
  if (!ed) return
  const href = normalizeHref(linkPanelValue.value)
  if (!href) {
    if (currentLinkHref()) ed.chain().focus().extendMarkRange('link').unsetLink().run()
    closeLinkPanel()
    return
  }
  ed.chain().focus().extendMarkRange('link').setLink({ href }).run()
  closeLinkPanel()
}

// 右键菜单里的链接操作
const openContextMenuLink = () => {
  const href = contextMenuLinkHref.value
  if (!href) return
  hideContextMenu()
  void openExternalLink(href)
}

const copyContextMenuLink = async () => {
  const href = contextMenuLinkHref.value
  if (!href) return
  hideContextMenu()
  if (await copyText(href)) showToast(t('toast.copied'))
}

/* ----- 代码块语言选择器（浮层，不放进 ProseMirror 文档） ----- */
// 之前的实现用 Decoration.widget 把按钮塞进代码块内部：空代码块里就只剩一个
// 不可编辑的按钮，光标落不进代码块，点击也被按钮吃掉。改成挂在 body 上的浮层后，
// 代码块 DOM 里只有正文，光标和点击都恢复正常。

interface CodeLangPill {
  pos: number
  language: string
  /** 代码块在视口里的矩形：算按钮锚点 + 判断鼠标是否停在该块上 */
  box: { top: number; left: number; right: number; bottom: number }
}

const codeLangPills = ref<CodeLangPill[]>([])
const codeLangOpenPos = ref<number | null>(null)
const codeLangQuery = ref('')
const codeLangHoverPos = ref<number | null>(null)
let codeLangSyncFrame = 0
let codeLangDelayTimer: ReturnType<typeof setTimeout> | null = null

// 语言标签挂在代码块外面（块的右下角下方），不再压在块内：
// 与块底边的间隙 + 标签自身高度，用来算“鼠标是否还停在标签区”，否则标签移出块外就无法点击
const CODE_LANG_PILL_GAP = 2
const CODE_LANG_PILL_HEIGHT = 20
const CODE_LANG_PILL_ZONE = CODE_LANG_PILL_GAP + CODE_LANG_PILL_HEIGHT + 8

const codeLangOptions = computed(() => searchLanguages(codeLangQuery.value))

// 下拉往上还是往下展开：下方空间不够就翻到按钮上方
const codeLangPopUp = computed(() => {
  const pill = codeLangPills.value.find((item) => item.pos === codeLangOpenPos.value)
  if (!pill) return false
  return pill.box.bottom + CODE_LANG_PILL_ZONE + 6 + 300 > window.innerHeight
})

// 按当前文档重算每个代码块右下角的按钮坐标（视口坐标，fixed 定位直接用）
function syncCodeLangPills() {
  const ed = editor.value
  if (!ed || !ed.view || !ed.view.dom) {
    if (codeLangPills.value.length) codeLangPills.value = []
    return
  }
  const next: CodeLangPill[] = []
  ed.state.doc.descendants((node, pos) => {
    if (node.type.name !== 'codeBlock') return true
    const dom = ed.view.nodeDOM(pos)
    if (!(dom instanceof HTMLElement)) return false
    const rect = dom.getBoundingClientRect()
    // 视口外的代码块不生成按钮
    if (rect.bottom < -40 || rect.top > window.innerHeight + 40) return false
    next.push({
      pos,
      language: (node.attrs.language as string) || 'plaintext',
      box: { top: rect.top, left: rect.left, right: rect.right, bottom: rect.bottom },
    })
    return false
  })
  codeLangPills.value = next
  // 按钮对应的代码块没了（删块 / 换笔记），顺手关掉下拉
  if (codeLangOpenPos.value !== null && !next.some((item) => item.pos === codeLangOpenPos.value)) {
    codeLangOpenPos.value = null
    codeLangQuery.value = ''
  }
}

function scheduleCodeLangSync() {
  if (codeLangDelayTimer) {
    clearTimeout(codeLangDelayTimer)
    codeLangDelayTimer = null
  }
  if (codeLangSyncFrame) return
  codeLangSyncFrame = requestAnimationFrame(() => {
    codeLangSyncFrame = 0
    syncCodeLangPills()
  })
}

function scheduleCodeLangSyncDeferred(delayMs = 360) {
  if (codeLangDelayTimer) clearTimeout(codeLangDelayTimer)
  codeLangDelayTimer = setTimeout(() => {
    codeLangDelayTimer = null
    scheduleCodeLangSync()
  }, delayMs)
}

function closeCodeLangPill() {
  codeLangOpenPos.value = null
  codeLangQuery.value = ''
}

function toggleCodeLangPill(pos: number) {
  if (codeLangOpenPos.value === pos) {
    closeCodeLangPill()
    return
  }
  codeLangOpenPos.value = pos
  codeLangQuery.value = ''
  nextTick(() => {
    const input = document.querySelector('.code-lang-pop .code-lang-search') as HTMLInputElement | null
    input?.focus()
  })
}

// 改语言：直接改节点属性，Markdown 的 ```lang 与高亮都会跟着变
function applyCodeLang(language: string) {
  const ed = editor.value
  const pos = codeLangOpenPos.value
  closeCodeLangPill()
  if (!ed || pos === null) return
  const node = ed.state.doc.nodeAt(pos)
  if (!node || node.type.name !== 'codeBlock') return
  if (node.attrs.language === language) return
  ed.view.dispatch(ed.state.tr.setNodeMarkup(pos, undefined, { ...node.attrs, language }))
  emitEditorUpdate(ed)
  scheduleCodeLangSync()
}

// 用坐标判断鼠标是否停在某个代码块上。
// 不能用 pre 上的 mousemove：按钮是 body 里的浮层，鼠标一移到按钮上就会触发
// pre 的 mouseleave，按钮闪烁甚至点不到。坐标判定不受 DOM 层级影响。
function handleCodeLangPointerMove(event: MouseEvent) {
  const { clientX: x, clientY: y } = event
  let hovered: number | null = null
  // 标签在块外：先看指针是否落在某个块里（优先），否则再看是否落在块下方那一条标签区
  let inBlock: number | null = null
  let inPillZone: number | null = null
  for (const pill of codeLangPills.value) {
    const box = pill.box
    if (x >= box.left && x <= box.right && y >= box.top && y <= box.bottom) {
      inBlock = pill.pos
      break
    }
    if (
      inPillZone === null &&
      x >= box.left &&
      x <= box.right &&
      y > box.bottom &&
      y <= box.bottom + CODE_LANG_PILL_ZONE
    ) {
      inPillZone = pill.pos
    }
  }
  hovered = inBlock ?? inPillZone
  if (hovered !== codeLangHoverPos.value) codeLangHoverPos.value = hovered
}

function handleCodeLangOutsideMouseDown(event: MouseEvent) {
  if (codeLangOpenPos.value === null) return
  const target = event.target as HTMLElement | null
  if (target?.closest?.('.code-lang-pill') || target?.closest?.('.code-lang-pop')) return
  closeCodeLangPill()
}

function handleCodeLangEsc(event: KeyboardEvent) {
  if (event.key !== 'Escape' || codeLangOpenPos.value === null) return
  closeCodeLangPill()
}

/* ================= 块操作（Notion 风格） =================
   设置 → 个性化 → 块操作 打开后才启用，默认关闭。
   把手是 fixed 浮层，挂在 body 上，不写进 ProseMirror 文档：
   写进文档会抢走段落左侧的点击，空段落里还没法落光标。 */
const BLOCK_HANDLE_GAP = 46
const BLOCK_HANDLE_HEIGHT = 24
const BLOCK_MENU_WIDTH = 216
const BLOCK_MENU_OFFSET = 6
const BLOCK_DRAG_THRESHOLD = 5
const BLOCK_MENU_ESTIMATED_HEIGHT = 400
// 鼠标从块上走向把手会穿过块间空隙，收起留一点缓冲，别一闪一闪
const BLOCK_HANDLE_HIDE_DELAY = 160
// 拖到容器上下边缘这个范围内开始自动滚
const BLOCK_AUTOSCROLL_ZONE = 64
const BLOCK_AUTOSCROLL_MAX = 20
// 打字隐身后，鼠标至少移动该距离才重新唤醒把手（防触摸板微抖）
const BLOCK_TYPING_WAKE_DIST = 6

interface BlockAnchorState {
  pos: number
  top: number
  bottom: number
  left: number
  width: number
  typeName: string
  headingLevel: number
}

// 拖动开始时给所有顶层块拍一张快照：拖动过程中文档不变，
// 每帧只做数字比较，不再逐个 getBoundingClientRect（长笔记会卡）
interface BlockDragSlot {
  pos: number
  size: number
  top: number
  bottom: number
  left: number
  width: number
}

const blockMenuEnabled = computed(() => settingStore.settings.blockMenuEnabled)
const blockHandleEl = ref<HTMLElement | null>(null)
const blockDropLineEl = ref<HTMLElement | null>(null)
const blockMenuEl = ref<HTMLElement | null>(null)
const blockGhostEl = ref<HTMLElement | null>(null)
const blockGhostInnerEl = ref<HTMLElement | null>(null)
const blockAnchorType = ref('paragraph')
const blockAnchorHeadingLevel = ref(0)
const blockCanMoveUp = ref(false)
const blockCanMoveDown = ref(false)
const blockMenuOpen = ref(false)
const blockMenuTop = ref(0)
const blockMenuLeft = ref(0)
const blockMenuActiveIndex = ref(-1)
// 下面这些故意不走响应式：鼠标一动就得当场把把手摆好，
// 交给 Vue 排队渲染会晚一帧，看起来就是"慢半拍"。
let blockAnchorState: BlockAnchorState | null = null
let blockHandleVisible = false
let blockHighlightedEl: HTMLElement | null = null
let blockGripHovered = false
let blockHiddenByTyping = false
let blockTypingMouseAnchor: { x: number; y: number } | null = null
let blockDragFromPos: number | null = null
let blockDragInsertPos: number | null = null
let blockDragLineState: { top: number; left: number; width: number; smooth: boolean } | null = null
let blockPointerDown: { x: number; y: number; pos: number } | null = null
let blockDragSlots: BlockDragSlot[] | null = null
let blockDragScrollStart = 0
let blockDragGrabX = 0
let blockDragGrabDy = 0
let blockDragPointer = { x: 0, y: 0 }
let blockDragNoop = false
let blockAutoScrollRaf = 0
let blockHideTimer = 0

const blockTypeItems = computed(() => [
  { value: 'paragraph', label: t('blockMenu.paragraph'), icon: 'i-mdi-format-text' },
  { value: 'heading1', label: t('blockMenu.heading1'), icon: 'i-mdi-format-header-1' },
  { value: 'heading2', label: t('blockMenu.heading2'), icon: 'i-mdi-format-header-2' },
  { value: 'heading3', label: t('blockMenu.heading3'), icon: 'i-mdi-format-header-3' },
  { value: 'bulletList', label: t('blockMenu.bulletList'), icon: 'i-mdi-format-list-bulleted' },
  { value: 'orderedList', label: t('blockMenu.orderedList'), icon: 'i-mdi-format-list-numbered' },
  { value: 'taskList', label: t('blockMenu.taskList'), icon: 'i-mdi-format-list-checks' },
  { value: 'quote', label: t('blockMenu.quote'), icon: 'i-mdi-format-quote-close' },
  { value: 'codeBlock', label: t('blockMenu.codeBlock'), icon: 'i-mdi-code-tags' },
])

interface BlockMenuNavAction {
  key: string
  disabled: boolean
  run: () => void
}

const blockMenuNavActions = computed<BlockMenuNavAction[]>(() => [
  ...blockTypeItems.value.map((item) => ({
    key: 'type:' + item.value,
    disabled: false,
    run: () => applyBlockType(item.value),
  })),
  { key: 'moveUp', disabled: !blockCanMoveUp.value, run: () => moveBlockBy(-1) },
  { key: 'moveDown', disabled: !blockCanMoveDown.value, run: () => moveBlockBy(1) },
  { key: 'duplicate', disabled: false, run: () => duplicateBlock() },
  { key: 'delete', disabled: false, run: () => deleteBlock() },
])

function isBlockMenuNavActive(key: string): boolean {
  const idx = blockMenuActiveIndex.value
  return idx >= 0 && blockMenuNavActions.value[idx]?.key === key
}

function setBlockMenuHoverKey(key: string) {
  const idx = blockMenuNavActions.value.findIndex((a) => a.key === key && !a.disabled)
  blockMenuActiveIndex.value = idx
}

function stepBlockMenuActive(delta: 1 | -1) {
  const actions = blockMenuNavActions.value
  const total = actions.length
  if (total === 0) return
  let idx = blockMenuActiveIndex.value
  for (let i = 0; i < total; i++) {
    idx = idx < 0 ? (delta > 0 ? 0 : total - 1) : (idx + delta + total) % total
    if (!actions[idx].disabled) {
      blockMenuActiveIndex.value = idx
      return
    }
  }
}

function isBlockTypeActive(value: string): boolean {
  const name = blockAnchorType.value
  if (value === 'paragraph') return name === 'paragraph'
  if (value === 'heading1') return name === 'heading' && blockAnchorHeadingLevel.value === 1
  if (value === 'heading2') return name === 'heading' && blockAnchorHeadingLevel.value === 2
  if (value === 'heading3') return name === 'heading' && blockAnchorHeadingLevel.value === 3
  if (value === 'bulletList') return name === 'bulletList'
  if (value === 'orderedList') return name === 'orderedList'
  if (value === 'taskList') return name === 'taskList'
  if (value === 'quote') return name === 'blockquote'
  if (value === 'codeBlock') return name === 'codeBlock'
  return false
}

function blockDomRect(pos: number): DOMRect | null {
  const ed = editor.value
  if (!ed) return null
  const dom = ed.view.nodeDOM(pos)
  return dom instanceof HTMLElement ? dom.getBoundingClientRect() : null
}

// 鼠标坐标 → 最外层那个块：
// 支持在左侧留白区直接上下滑动切块（像 Notion 一样把 X 夹进正文区采样），
// 若刚好落在块间 margin 缝隙里再按纵坐标就近兜底。
function resolveTopLevelBlock(clientX: number, clientY: number): { pos: number; node: any } | null {
  const ed = editor.value
  if (!ed || props.isLocked) return null
  const view = ed.view
  const root = view.dom as HTMLElement
  const rootRect = root.getBoundingClientRect()
  const wrap = blockScrollContainer()
  const clipRect = wrap ? wrap.getBoundingClientRect() : rootRect
  if (
    clientX < rootRect.left - 8 ||
    clientX > rootRect.right + 8 ||
    clientY < Math.max(rootRect.top - 8, clipRect.top) ||
    clientY > Math.min(rootRect.bottom + 8, clipRect.bottom)
  ) {
    return null
  }
  const style = window.getComputedStyle(root)
  const padLeft = parseFloat(style.paddingLeft) || 0
  const padRight = parseFloat(style.paddingRight) || 0
  const contentLeft = rootRect.left + padLeft + 4
  const contentRight = Math.max(contentLeft, rootRect.right - padRight - 4)
  const probeX = Math.max(contentLeft, Math.min(clientX, contentRight))

  const doc = view.state.doc
  const hit = view.posAtCoords({ left: probeX, top: clientY })
  if (hit) {
    const $pos = doc.resolve(Math.max(0, Math.min(hit.pos, doc.content.size)))
    const pos = $pos.depth >= 1 ? $pos.before(1) : 0
    const node = doc.nodeAt(pos)
    if (node) {
      const rect = blockDomRect(pos)
      if (rect && clientY >= rect.top - 18 && clientY <= rect.bottom + 18) {
        return { pos, node }
      }
    }
  }

  // 兜底：鼠标恰好落在块间空隙时，按纵坐标找最近的顶层块
  let bestPos = -1
  let bestNode: any = null
  let bestDist = 24
  let pos = 0
  for (let i = 0; i < doc.childCount; i++) {
    const node = doc.child(i)
    const rect = blockDomRect(pos)
    if (rect) {
      const dist = clientY < rect.top ? rect.top - clientY : clientY > rect.bottom ? clientY - rect.bottom : 0
      if (dist <= bestDist) {
        bestDist = dist
        bestPos = pos
        bestNode = node
        if (dist === 0) break
      }
    }
    pos += node.nodeSize
  }
  return bestNode ? { pos: bestPos, node: bestNode } : null
}

// 直接改 style 把把手画上去：不等响应式，鼠标一动就是这一帧的位置
function anchorWanted() {
  return !!blockAnchorState && blockMenuEnabled.value && !props.isLocked
}

function setBlockHighlight(pos: number | null) {
  const nextEl = pos !== null ? blockDomNode(pos) : null
  if (blockHighlightedEl && blockHighlightedEl !== nextEl) {
    blockHighlightedEl.classList.remove('is-block-active-highlight')
  }
  if (nextEl) {
    nextEl.classList.add('is-block-active-highlight')
  }
  blockHighlightedEl = nextEl
}

function syncBlockHighlight() {
  if ((blockGripHovered || blockMenuOpen.value) && blockAnchorState && blockDragFromPos === null) {
    setBlockHighlight(blockAnchorState.pos)
  } else {
    setBlockHighlight(null)
  }
}

function onBlockGripEnter() {
  blockGripHovered = true
  syncBlockHighlight()
}

function onBlockGripLeave() {
  blockGripHovered = false
  syncBlockHighlight()
}

function setBlockHandleVisible(visible: boolean) {
  const el = blockHandleEl.value
  if (!el) return
  if (visible) {
    if (blockHideTimer) {
      clearTimeout(blockHideTimer)
      blockHideTimer = 0
    }
    blockHandleVisible = true
    el.classList.add('is-visible')
    el.style.pointerEvents = 'auto'
    return
  }
  blockHandleVisible = false
  el.style.pointerEvents = 'none'
  el.classList.remove('is-visible', 'is-moving')
}

// 收起走延迟：鼠标在块与块之间穿行时把手别闪
function scheduleBlockHandleHide() {
  if (blockHideTimer) clearTimeout(blockHideTimer)
  blockHideTimer = window.setTimeout(() => {
    blockHideTimer = 0
    if (blockPointerDown || blockDragFromPos !== null || blockMenuOpen.value) return
    setBlockHandleVisible(false)
  }, BLOCK_HANDLE_HIDE_DELAY)
}

function paintBlockHandle(smooth = false) {
  const el = blockHandleEl.value
  if (!el) {
    // 浮层还没挂上（刚开开关/刚解锁），等下一帧补画一次，别死循环重试
    if (anchorWanted()) nextTick(() => paintBlockHandle(false))
    return
  }
  const anchor = blockAnchorState
  if (!anchor || !blockMenuEnabled.value || props.isLocked) {
    setBlockHandleVisible(false)
    return
  }
  const x = Math.round(anchor.left - BLOCK_HANDLE_GAP)
  const y = Math.round(anchor.top)
  if (!Number.isFinite(x) || !Number.isFinite(y)) {
    setBlockHandleVisible(false)
    return
  }
  // 滚出编辑器可视区时收起把手，避免浮到标题栏/底部栏外穿帮
  const wrap = blockScrollContainer()
  if (wrap) {
    const wr = wrap.getBoundingClientRect()
    if (y + BLOCK_HANDLE_HEIGHT < wr.top + 4 || y > wr.bottom - 4) {
      setBlockHandleVisible(false)
      return
    }
  }
  // 已可见且切换相邻块时启用平滑跟随；首次出现或页面滚动时瞬时落位，绝不滞后漂移
  if (smooth && blockHandleVisible) {
    el.classList.add('is-moving')
  } else {
    el.classList.remove('is-moving')
  }
  el.style.transform = 'translate3d(' + x + 'px,' + y + 'px,0)'
  setBlockHandleVisible(true)
}

function paintBlockDropLine() {
  const el = blockDropLineEl.value
  if (!el) return
  const line = blockDragLineState
  if (!line) {
    el.style.opacity = '0'
    el.classList.remove('is-smooth')
    return
  }
  if (line.smooth && el.style.opacity === '1') {
    el.classList.add('is-smooth')
  } else {
    el.classList.remove('is-smooth')
  }
  el.style.transform = 'translate3d(' + line.left + 'px,' + line.top + 'px,0)'
  el.style.width = line.width + 'px'
  el.style.opacity = '1'
}

function blockDomNode(pos: number): HTMLElement | null {
  const dom = editor.value?.view.nodeDOM(pos)
  return dom instanceof HTMLElement ? dom : null
}

function resolveBlockFirstLineTarget(dom: HTMLElement): HTMLElement {
  const tag = dom.tagName
  if (tag === 'BLOCKQUOTE') {
    const inner = dom.querySelector<HTMLElement>(
      ':scope > p, :scope > h1, :scope > h2, :scope > h3, :scope > h4, :scope > h5, :scope > h6, :scope > ul > li > p, :scope > ol > li > p, :scope > pre'
    )
    return inner || dom
  }
  if (tag === 'UL' || tag === 'OL') {
    const inner = dom.querySelector<HTMLElement>(':scope > li > div > p, :scope > li > p, :scope > li')
    return inner || dom
  }
  if (tag === 'TABLE' || dom.classList.contains('tableWrapper')) {
    const cell = dom.querySelector<HTMLElement>('th, td')
    return cell || dom
  }
  return dom
}

function firstLineTextCenterY(el: HTMLElement, isPre: boolean): number | null {
  const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT)
  let node = walker.nextNode()
  while (node) {
    const text = node.nodeValue || ''
    if (text.length > 0) {
      if (isPre) {
        const nl = text.indexOf('\n')
        const firstLine = nl === -1 ? text : text.slice(0, nl)
        if (firstLine.length === 0) return null
        const nonWs = firstLine.search(/\S/)
        const idx = nonWs !== -1 ? nonWs : 0
        const range = document.createRange()
        range.setStart(node, idx)
        range.setEnd(node, idx + 1)
        const r = range.getClientRects()[0] || range.getBoundingClientRect()
        if (r && r.height > 0) return (r.top + r.bottom) / 2
        return null
      }
      const nonWs = text.search(/\S/)
      if (nonWs !== -1) {
        const range = document.createRange()
        range.setStart(node, nonWs)
        range.setEnd(node, nonWs + 1)
        const r = range.getClientRects()[0] || range.getBoundingClientRect()
        if (r && r.height > 0) return (r.top + r.bottom) / 2
      }
    }
    node = walker.nextNode()
  }
  return null
}

// 把手与块第一行文字（或分割线）上下居中对齐：
// 1. 优先用 Range 量第一行真实字符的渲染框中点，自动适配标题/引用/代码块/列表/表格的 padding、border 与字号
// 2. 空行等无文本场景回退到内容区首行行盒中点（补齐 line-height: normal 的计算，且允许小行高/分割线的负偏移）
function blockHandleTop(dom: HTMLElement, rect: DOMRect) {
  if (dom.tagName === 'HR') {
    return (rect.top + rect.bottom) / 2 - BLOCK_HANDLE_HEIGHT / 2
  }

  const target = resolveBlockFirstLineTarget(dom)
  const isPre = target.tagName === 'PRE'

  const textCenterY = firstLineTextCenterY(target, isPre)
  if (textCenterY !== null) {
    return textCenterY - BLOCK_HANDLE_HEIGHT / 2
  }

  // 纯图片块（无文本）
  if (target.tagName === 'IMG' || target.querySelector('img')) {
    const imgRect = target.tagName === 'IMG' ? rect : target.getBoundingClientRect()
    return imgRect.height <= 48
      ? (imgRect.top + imgRect.bottom) / 2 - BLOCK_HANDLE_HEIGHT / 2
      : imgRect.top + 4
  }

  const targetRect = target === dom ? rect : target.getBoundingClientRect()
  const boxStyle = window.getComputedStyle(target)
  const codeEl = isPre ? target.querySelector<HTMLElement>('code') : null
  const textStyle = codeEl ? window.getComputedStyle(codeEl) : boxStyle

  const paddingTop = parseFloat(boxStyle.paddingTop) || 0
  const paddingBottom = parseFloat(boxStyle.paddingBottom) || 0
  const borderTop = parseFloat(boxStyle.borderTopWidth) || 0
  const borderBottom = parseFloat(boxStyle.borderBottomWidth) || 0
  const fontSize = parseFloat(textStyle.fontSize) || 16
  const parsedLh = parseFloat(textStyle.lineHeight)
  const lineHeight = Number.isFinite(parsedLh) && parsedLh > 0 ? parsedLh : fontSize * 1.35

  const contentHeight = targetRect.height - paddingTop - paddingBottom - borderTop - borderBottom
  const firstLineHeight = contentHeight > 0 ? Math.min(lineHeight, contentHeight) : lineHeight
  const centerY = targetRect.top + borderTop + paddingTop + firstLineHeight / 2
  return centerY - BLOCK_HANDLE_HEIGHT / 2
}

function showBlockAnchor(pos: number, typeName: string, options: { smooth?: boolean; headingLevel?: number } = {}) {
  const dom = blockDomNode(pos)
  if (!dom) return
  const rect = dom.getBoundingClientRect()
  const ed = editor.value
  let headingLevel = options.headingLevel ?? 0
  if (!headingLevel && typeName === 'heading' && ed) {
    const n = ed.state.doc.nodeAt(pos)
    headingLevel = Number(n?.attrs?.level) || 0
  }
  blockAnchorState = {
    pos,
    top: blockHandleTop(dom, rect),
    bottom: rect.bottom,
    left: rect.left,
    width: rect.width,
    typeName,
    headingLevel,
  }
  paintBlockHandle(!!options.smooth)
  syncBlockHighlight()
  if (blockMenuOpen.value) placeBlockMenu()
}

function hideBlockAnchor(immediate = false) {
  blockAnchorState = null
  blockGripHovered = false
  setBlockHighlight(null)
  if (blockMenuOpen.value) {
    blockMenuOpen.value = false
    blockMenuActiveIndex.value = -1
  }
  if (immediate) {
    if (blockHideTimer) {
      clearTimeout(blockHideTimer)
      blockHideTimer = 0
    }
    setBlockHandleVisible(false)
    return
  }
  scheduleBlockHandleHide()
}

function refreshBlockAnchor() {
  // 拖动中滚轮/触摸板滚动页面时，实时同步落点线位置
  if (blockDragFromPos !== null) {
    updateBlockDropTarget(blockDragPointer.y, false)
    return
  }
  const anchor = blockAnchorState
  if (!anchor) return
  const ed = editor.value
  const node = ed ? ed.state.doc.nodeAt(anchor.pos) : null
  if (!node) {
    hideBlockAnchor()
    return
  }
  showBlockAnchor(anchor.pos, node.type.name, {
    smooth: false,
    headingLevel: Number(node.attrs?.level) || 0,
  })
}

function openBlockMenu() {
  if (!blockAnchorState) return
  blockMenuOpen.value = true
  blockMenuActiveIndex.value = -1
  syncBlockHighlight()
  placeBlockMenu()
  // 第一帧菜单还没量到高度，量到后再夹一次位置
  nextTick(placeBlockMenu)
}

function closeBlockMenu() {
  if (!blockMenuOpen.value) return
  blockMenuOpen.value = false
  blockMenuActiveIndex.value = -1
  syncBlockHighlight()
}

// 菜单贴到把手下方；放不下就翻到上面，并夹在窗口内
function placeBlockMenu() {
  if (!blockMenuOpen.value) return
  const anchor = blockAnchorState
  if (!anchor) {
    closeBlockMenu()
    return
  }
  const ed = editor.value
  if (ed) {
    const doc = ed.state.doc
    const $pos = doc.resolve(Math.max(0, Math.min(anchor.pos, doc.content.size)))
    const idx = $pos.depth >= 1 ? $pos.index(0) : 0
    blockCanMoveUp.value = idx > 0
    blockCanMoveDown.value = idx < doc.childCount - 1
  }
  const el = blockMenuEl.value
  const height = el?.offsetHeight || BLOCK_MENU_ESTIMATED_HEIGHT
  const width = el?.offsetWidth || BLOCK_MENU_WIDTH
  const left = Math.max(8, Math.min(Math.round(anchor.left - BLOCK_HANDLE_GAP), window.innerWidth - width - 8))
  const below = Math.round(anchor.top) + BLOCK_HANDLE_HEIGHT + BLOCK_MENU_OFFSET
  const above = Math.round(anchor.top) - height - BLOCK_MENU_OFFSET
  let top = below
  if (below + height > window.innerHeight - 8) {
    top = above >= 8 ? above : Math.max(8, window.innerHeight - height - 8)
  }
  blockMenuLeft.value = left
  blockMenuTop.value = top
  blockAnchorType.value = anchor.typeName
  blockAnchorHeadingLevel.value = anchor.headingLevel
}

function startBlockDrag(event: MouseEvent) {
  const anchor = blockAnchorState
  if (!anchor) return
  blockPointerDown = { x: event.clientX, y: event.clientY, pos: anchor.pos }
  window.addEventListener('mouseup', finishBlockDrag)
}

function setDragSourceDim(pos: number, on: boolean) {
  blockDomNode(pos)?.classList.toggle('is-block-drag-source', on)
}

// 松手闪一下：确认这次真的搬了 / 真的没搬家
function flashBlock(pos: number) {
  const el = blockDomNode(pos)
  if (!el) return
  el.classList.remove('is-block-just-moved')
  void el.offsetWidth
  el.classList.add('is-block-just-moved')
  window.setTimeout(() => el.classList.remove('is-block-just-moved'), 520)
}

function blockScrollContainer(): HTMLElement | null {
  const root = editor.value?.view.dom as HTMLElement | undefined
  const wrap = root?.closest('.tiptap-wrapper')
  return wrap instanceof HTMLElement ? wrap : null
}

// 拖动开始拍快照：此后每帧只比数字，不再读布局
function snapshotBlockSlots(): BlockDragSlot[] {
  const ed = editor.value
  const slots: BlockDragSlot[] = []
  if (!ed) return slots
  const doc = ed.state.doc
  let pos = 0
  for (let i = 0; i < doc.childCount; i++) {
    const node = doc.child(i)
    const rect = blockDomRect(pos)
    if (rect) {
      slots.push({ pos, size: node.nodeSize, top: rect.top, bottom: rect.bottom, left: rect.left, width: rect.width })
    }
    pos += node.nodeSize
  }
  return slots
}

function buildDragGhost(from: number) {
  const box = blockGhostEl.value
  const inner = blockGhostInnerEl.value
  if (!box || !inner) return
  inner.innerHTML = ''
  const dom = blockDomNode(from)
  if (dom) {
    const clone = dom.cloneNode(true) as HTMLElement
    clone.removeAttribute('contenteditable')
    clone.querySelectorAll('[contenteditable]').forEach((n) => n.removeAttribute('contenteditable'))
    inner.appendChild(clone)
  }
  box.classList.add('is-visible')
}

function clearDragGhost() {
  const box = blockGhostEl.value
  const inner = blockGhostInnerEl.value
  if (box) box.classList.remove('is-visible')
  if (inner) inner.innerHTML = ''
}

// 幽灵块跟手：纵向 1:1 紧跟抓点，横向带轻微物理阻尼（±18px），既有抓取质感又不会满屏乱飘
function updateDragGhost(clientX: number, clientY: number) {
  const el = blockGhostEl.value
  const slots = blockDragSlots
  if (!el || !slots || blockDragFromPos === null) return
  const slot = slots.find((s) => s.pos === blockDragFromPos)
  if (!slot) return
  const dampX = Math.max(-18, Math.min(18, (clientX - blockDragGrabX) * 0.25))
  el.style.width = Math.round(slot.width) + 'px'
  el.style.transform =
    'translate3d(' + Math.round(slot.left + dampX) + 'px,' + Math.round(clientY - blockDragGrabDy) + 'px,0)'
}

function beginBlockDrag(event: MouseEvent) {
  const anchor = blockAnchorState
  if (!anchor || !editor.value) return
  const rect = blockDomRect(anchor.pos)
  const wrap = blockScrollContainer()
  blockDragFromPos = anchor.pos
  blockDragNoop = false
  blockDragSlots = snapshotBlockSlots()
  blockDragScrollStart = wrap ? wrap.scrollTop : 0
  blockDragGrabX = event.clientX
  blockDragGrabDy = rect ? Math.max(0, Math.min(Math.min(rect.height, 220), event.clientY - rect.top)) : BLOCK_HANDLE_HEIGHT / 2
  blockDragPointer = { x: event.clientX, y: event.clientY }
  closeBlockMenu()
  blockGripHovered = false
  setBlockHighlight(null)
  // 拖动期间把手退场，反馈交给幽灵块和落点线
  setBlockHandleVisible(false)
  setDragSourceDim(anchor.pos, true)
  buildDragGhost(anchor.pos)
  updateDragGhost(event.clientX, event.clientY)
  updateBlockDropTarget(event.clientY, false)
  document.body.classList.add('block-dragging')
  startBlockAutoScroll()
}

// 落点只用快照 + 滚动差值算，鼠标甩到窗口外也不会丢；落点线精准画在两块之间的中缝
function updateBlockDropTarget(clientY: number, smoothLine = true) {
  const ed = editor.value
  const from = blockDragFromPos
  const slots = blockDragSlots
  if (!ed || from === null || !slots || slots.length === 0) return
  const node = ed.state.doc.nodeAt(from)
  if (!node) return
  const wrap = blockScrollContainer()
  const shift = wrap ? blockDragScrollStart - wrap.scrollTop : 0
  let insertPos = 0
  let lineTop: number | null = null
  let ref: BlockDragSlot | null = null
  for (let i = 0; i < slots.length; i++) {
    const slot = slots[i]
    const top = slot.top + shift
    const bottom = slot.bottom + shift
    if (clientY < (top + bottom) / 2) {
      insertPos = slot.pos
      if (i > 0) {
        const prevBottom = slots[i - 1].bottom + shift
        lineTop = (prevBottom + top) / 2
      } else {
        lineTop = top - 4
      }
      ref = slot
      break
    }
    insertPos = slot.pos + slot.size
    if (i < slots.length - 1) {
      const nextTop = slots[i + 1].top + shift
      lineTop = (bottom + nextTop) / 2
    } else {
      lineTop = bottom + 4
    }
    ref = slot
  }
  if (lineTop === null || !ref) return
  blockDragInsertPos = insertPos
  // 拖回自己身上：不画落点线，松手原地回弹，别让人以为要搬家
  blockDragNoop = insertPos === from || insertPos === from + node.nodeSize
  blockDragLineState = blockDragNoop
    ? null
    : { top: Math.round(lineTop) - 1, left: Math.round(ref.left), width: Math.round(ref.width), smooth: smoothLine }
  paintBlockDropLine()
}

// 拖到容器上下边缘自动滚，采用二次缓动加速曲线，长笔记拖动顺滑可控
function startBlockAutoScroll() {
  if (blockAutoScrollRaf) return
  blockAutoScrollRaf = requestAnimationFrame(stepBlockAutoScroll)
}

function stopBlockAutoScroll() {
  if (!blockAutoScrollRaf) return
  cancelAnimationFrame(blockAutoScrollRaf)
  blockAutoScrollRaf = 0
}

function stepBlockAutoScroll() {
  blockAutoScrollRaf = 0
  if (blockDragFromPos === null) return
  const wrap = blockScrollContainer()
  let scrolled = false
  if (wrap) {
    const rect = wrap.getBoundingClientRect()
    const y = blockDragPointer.y
    let dy = 0
    if (y < rect.top + BLOCK_AUTOSCROLL_ZONE) {
      const ratio = Math.min(1, Math.max(0, (rect.top + BLOCK_AUTOSCROLL_ZONE - y) / BLOCK_AUTOSCROLL_ZONE))
      dy = -Math.max(2, Math.round(ratio * ratio * BLOCK_AUTOSCROLL_MAX))
    } else if (y > rect.bottom - BLOCK_AUTOSCROLL_ZONE) {
      const ratio = Math.min(1, Math.max(0, (y - (rect.bottom - BLOCK_AUTOSCROLL_ZONE)) / BLOCK_AUTOSCROLL_ZONE))
      dy = Math.max(2, Math.round(ratio * ratio * BLOCK_AUTOSCROLL_MAX))
    }
    if (dy !== 0) {
      const before = wrap.scrollTop
      wrap.scrollTop = before + dy
      scrolled = wrap.scrollTop !== before
    }
  }
  if (scrolled) {
    updateBlockDropTarget(blockDragPointer.y, false)
    updateDragGhost(blockDragPointer.x, blockDragPointer.y)
  }
  blockAutoScrollRaf = requestAnimationFrame(stepBlockAutoScroll)
}

function finishBlockDrag() {
  window.removeEventListener('mouseup', finishBlockDrag)
  stopBlockAutoScroll()
  const pointer = blockPointerDown
  const from = blockDragFromPos
  const insertPos = blockDragInsertPos
  const noop = blockDragNoop
  blockPointerDown = null
  blockDragFromPos = null
  blockDragInsertPos = null
  blockDragLineState = null
  blockDragSlots = null
  blockDragNoop = false
  document.body.classList.remove('block-dragging')
  paintBlockDropLine()
  clearDragGhost()
  if (from !== null) setDragSourceDim(from, false)
  if (pointer && from === null) {
    // 只是点了一下把手，没拖动 → 开合块菜单
    if (blockMenuOpen.value) {
      closeBlockMenu()
      return
    }
    openBlockMenu()
    return
  }
  if (from === null) return
  if (insertPos === null || noop) {
    // 拖回原地：把把手放回原位并轻微闪一下反馈
    const node = editor.value?.state.doc.nodeAt(from)
    if (node) showBlockAnchor(from, node.type.name, { smooth: false })
    flashBlock(from)
    return
  }
  const moved = moveBlockTo(from, insertPos)
  if (moved !== null) {
    flashBlock(moved)
    return
  }
  // 没搬成（位置非法之类）也要把把手放回来，别让它凭空消失
  const node = editor.value?.state.doc.nodeAt(from)
  if (node) showBlockAnchor(from, node.type.name, { smooth: false })
}

function handleBlockPointerMove(event: MouseEvent) {
  if (!blockMenuEnabled.value) {
    if (blockAnchorState) hideBlockAnchor()
    return
  }
  if (props.isLocked) return
  blockDragPointer = { x: event.clientX, y: event.clientY }
  // 打字自动隐身后，需要鼠标真实移动一段距离再唤醒，防止触摸板微抖误显
  if (blockHiddenByTyping && !blockPointerDown && blockDragFromPos === null) {
    if (!blockTypingMouseAnchor) {
      blockTypingMouseAnchor = { x: event.clientX, y: event.clientY }
      return
    }
    const mdx = event.clientX - blockTypingMouseAnchor.x
    const mdy = event.clientY - blockTypingMouseAnchor.y
    if (mdx * mdx + mdy * mdy < BLOCK_TYPING_WAKE_DIST * BLOCK_TYPING_WAKE_DIST) {
      return
    }
    blockHiddenByTyping = false
    blockTypingMouseAnchor = null
  }
  // 按住把手拖动 = 调整块顺序
  if (blockPointerDown && blockDragFromPos === null) {
    const dx = event.clientX - blockPointerDown.x
    const dy = event.clientY - blockPointerDown.y
    if (dx * dx + dy * dy >= BLOCK_DRAG_THRESHOLD * BLOCK_DRAG_THRESHOLD) beginBlockDrag(event)
  }
  if (blockDragFromPos !== null) {
    updateDragGhost(event.clientX, event.clientY)
    updateBlockDropTarget(event.clientY, true)
    return
  }
  if (blockPointerDown) return
  if (blockMenuOpen.value) return
  // 在正文里拉选文字的时候把手让开
  if (event.buttons !== 0) {
    if (blockAnchorState) hideBlockAnchor(true)
    return
  }
  const target = event.target instanceof Element ? event.target : null
  if (target && target.closest('.block-handle, .block-menu')) return
  // 沿着当前把手水平走廊移向把手时保持锁定；但在左侧留白区上下滑跨块时照常切到新块
  if (isInBlockHandleCorridor(event.clientX, event.clientY)) return
  const hit = resolveTopLevelBlock(event.clientX, event.clientY)
  if (!hit) {
    if (blockAnchorState) hideBlockAnchor()
    return
  }
  if (blockAnchorState && blockAnchorState.pos === hit.pos) {
    if (!blockHandleVisible) paintBlockHandle(false)
    return
  }
  showBlockAnchor(hit.pos, hit.node.type.name, {
    smooth: true,
    headingLevel: Number(hit.node.attrs?.level) || 0,
  })
}

function isInBlockHandleCorridor(clientX: number, clientY: number) {
  const anchor = blockAnchorState
  if (!anchor || !blockHandleVisible) return false
  return (
    clientX >= anchor.left - BLOCK_HANDLE_GAP - 6 &&
    clientX <= anchor.left + 4 &&
    clientY >= anchor.top - 4 &&
    clientY <= anchor.top + BLOCK_HANDLE_HEIGHT + 4
  )
}

function handleBlockDocMouseLeave() {
  cancelBlockDrag()
  hideBlockAnchor()
}

function cancelBlockDrag() {
  if (!blockPointerDown && blockDragFromPos === null && blockDragInsertPos === null) return
  const from = blockDragFromPos
  window.removeEventListener('mouseup', finishBlockDrag)
  stopBlockAutoScroll()
  blockPointerDown = null
  blockDragFromPos = null
  blockDragInsertPos = null
  blockDragLineState = null
  blockDragSlots = null
  blockDragNoop = false
  paintBlockDropLine()
  clearDragGhost()
  if (from !== null) setDragSourceDim(from, false)
  document.body.classList.remove('block-dragging')
}

function handleBlockGlobalMouseDown(event: MouseEvent) {
  if (!blockMenuOpen.value) return
  const target = event.target instanceof Element ? event.target : null
  if (target && target.closest('.block-menu, .block-handle')) return
  closeBlockMenu()
}

function insertBlockBelow(event?: MouseEvent) {
  const ed = editor.value
  const anchor = blockAnchorState
  closeBlockMenu()
  if (!ed || !anchor) return
  const node = ed.state.doc.nodeAt(anchor.pos)
  if (!node) return
  // Notion 同款：直接点击在下方插入，按住 Option/Alt 点击在上方插入
  const insertAbove = !!event?.altKey
  const insertAt = insertAbove ? anchor.pos : anchor.pos + node.nodeSize
  ed.chain().focus().insertContentAt(insertAt, { type: 'paragraph' }).setTextSelection(insertAt + 1).run()
  nextTick(() => showBlockAnchor(insertAt, 'paragraph', { smooth: true }))
}

function applyBlockType(type: string) {
  const ed = editor.value
  const anchor = blockAnchorState
  closeBlockMenu()
  if (!ed || !anchor) return
  const node = ed.state.doc.nodeAt(anchor.pos)
  if (!node) return
  const name = node.type.name
  const currentLevel = Number(node.attrs?.level) || 0
  if (['paragraph', 'heading', 'bulletList', 'orderedList', 'taskList', 'blockquote', 'codeBlock'].indexOf(name) < 0) {
    showToast(t('blockMenu.convertFailed'))
    return
  }
  // 已经是目标类型，直接跳过
  if (
    (type === 'paragraph' && name === 'paragraph') ||
    (type === 'heading1' && name === 'heading' && currentLevel === 1) ||
    (type === 'heading2' && name === 'heading' && currentLevel === 2) ||
    (type === 'heading3' && name === 'heading' && currentLevel === 3) ||
    (type === 'bulletList' && name === 'bulletList') ||
    (type === 'orderedList' && name === 'orderedList') ||
    (type === 'taskList' && name === 'taskList') ||
    (type === 'quote' && name === 'blockquote') ||
    (type === 'codeBlock' && name === 'codeBlock')
  ) {
    return
  }

  const range = { from: anchor.pos + 1, to: anchor.pos + node.nodeSize - 1 }
  let chain = ed.chain().focus().setTextSelection(range)

  // 从代码块/引用/列表互转时，先干净解包为段落再套新格式，避免 Tiptap 链式转换失败
  if (name === 'codeBlock') {
    chain = chain.toggleCodeBlock()
  } else if (name === 'blockquote' && type !== 'quote') {
    chain = chain.toggleBlockquote()
  } else if (name === 'bulletList' && type !== 'bulletList') {
    chain = chain.toggleBulletList()
  } else if (name === 'orderedList' && type !== 'orderedList') {
    chain = chain.toggleOrderedList()
  } else if (name === 'taskList' && type !== 'taskList') {
    chain = chain.toggleTaskList()
  }

  if (type === 'paragraph') {
    chain = chain.setParagraph()
  } else if (type === 'heading1') {
    chain = chain.setHeading({ level: 1 })
  } else if (type === 'heading2') {
    chain = chain.setHeading({ level: 2 })
  } else if (type === 'heading3') {
    chain = chain.setHeading({ level: 3 })
  } else if (type === 'bulletList') {
    chain = chain.toggleBulletList()
  } else if (type === 'orderedList') {
    chain = chain.toggleOrderedList()
  } else if (type === 'taskList') {
    chain = chain.toggleTaskList()
  } else if (type === 'quote') {
    chain = chain.toggleBlockquote()
  } else if (type === 'codeBlock') {
    chain = chain.toggleCodeBlock()
  }

  if (!chain.run()) {
    showToast(t('blockMenu.convertFailed'))
    return
  }
  // 换完类型块的高度变了，把手要在新坐标上重画，别当场消失
  nextTick(() => {
    const n = editor.value?.state.doc.nodeAt(anchor.pos)
    if (n) {
      showBlockAnchor(anchor.pos, n.type.name, {
        smooth: true,
        headingLevel: Number(n.attrs?.level) || 0,
      })
    }
  })
}

// insertPos 用的是「文档改动前」的坐标：把整段切出来再插到目标位置
function moveBlockTo(from: number, insertPos: number): number | null {
  const ed = editor.value
  if (!ed) return null
  const view = ed.view
  const node = view.state.doc.nodeAt(from)
  if (!node) return null
  const to = from + node.nodeSize
  if (insertPos > from && insertPos < to) return null
  if (insertPos === from || insertPos === to) return null
  const typeName = node.type.name
  const headingLevel = Number(node.attrs?.level) || 0
  const tr = view.state.tr
  const slice = tr.doc.slice(from, to)
  tr.delete(from, to)
  const target = Math.min(insertPos > to ? insertPos - (to - from) : insertPos, tr.doc.content.size)
  tr.replace(target, target, slice)
  view.dispatch(tr)
  // 位置变了，把手得跟到新坐标上，否则会停在被顶过来的那一块旁边
  nextTick(() => showBlockAnchor(target, typeName, { smooth: false, headingLevel }))
  return target
}

function moveBlockBy(delta: number) {
  const ed = editor.value
  const anchor = blockAnchorState
  closeBlockMenu()
  if (!ed || !anchor) return
  const doc = ed.state.doc
  const node = doc.nodeAt(anchor.pos)
  if (!node) return
  const $pos = doc.resolve(anchor.pos)
  const index = $pos.depth >= 1 ? $pos.index(0) : 0
  const targetIndex = index + delta
  if (targetIndex < 0 || targetIndex >= doc.childCount) return
  const sibling = doc.child(targetIndex)
  const insertPos = delta < 0 ? anchor.pos - sibling.nodeSize : anchor.pos + node.nodeSize + sibling.nodeSize
  const moved = moveBlockTo(anchor.pos, insertPos)
  if (moved !== null) flashBlock(moved)
}

function duplicateBlock() {
  const ed = editor.value
  const anchor = blockAnchorState
  closeBlockMenu()
  if (!ed || !anchor) return
  const node = ed.state.doc.nodeAt(anchor.pos)
  if (!node) return
  const tr = ed.state.tr
  const insertAt = anchor.pos + node.nodeSize
  tr.insert(insertAt, node.copy(node.content))
  ed.view.dispatch(tr)
  nextTick(() => {
    showBlockAnchor(insertAt, node.type.name, {
      smooth: true,
      headingLevel: Number(node.attrs?.level) || 0,
    })
    flashBlock(insertAt)
  })
}

function deleteBlock() {
  const ed = editor.value
  const anchor = blockAnchorState
  closeBlockMenu()
  if (!ed || !anchor) return
  const state = ed.state
  const view = ed.view
  const node = state.doc.nodeAt(anchor.pos)
  if (!node) return
  const tr =
    state.doc.childCount === 1
      ? state.tr.delete(anchor.pos + 1, anchor.pos + node.nodeSize - 1)
      : state.tr.delete(anchor.pos, anchor.pos + node.nodeSize)
  view.dispatch(tr)
  hideBlockAnchor(true)
}

function handleBlockKeyDown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    // 拖到一半反悔：原地放下，文档一个字都不改
    if (blockDragFromPos !== null || blockPointerDown) {
      const anchor = blockAnchorState
      cancelBlockDrag()
      if (anchor) {
        const node = editor.value?.state.doc.nodeAt(anchor.pos)
        if (node) showBlockAnchor(anchor.pos, node.type.name, { smooth: false })
      }
      event.preventDefault()
      return
    }
    if (blockMenuOpen.value) {
      closeBlockMenu()
      event.preventDefault()
    }
    return
  }

  // 块菜单打开时支持键盘上下导航与回车确认
  if (blockMenuOpen.value) {
    if (event.key === 'ArrowDown') {
      event.preventDefault()
      stepBlockMenuActive(1)
      return
    }
    if (event.key === 'ArrowUp') {
      event.preventDefault()
      stepBlockMenuActive(-1)
      return
    }
    if (event.key === 'Enter' && blockMenuActiveIndex.value >= 0) {
      const action = blockMenuNavActions.value[blockMenuActiveIndex.value]
      if (action && !action.disabled) {
        event.preventDefault()
        action.run()
      }
      return
    }
    return
  }

  // Notion 沉浸式写作：正文打字时自动收起把手，避免左侧图标分心
  if (
    blockAnchorState &&
    blockDragFromPos === null &&
    !blockPointerDown &&
    !event.metaKey &&
    !event.ctrlKey &&
    !event.altKey &&
    (event.key.length === 1 || event.key === 'Enter' || event.key === 'Backspace' || event.key === 'Delete' || event.key === 'Tab')
  ) {
    const activeEl = document.activeElement
    const editorDom = editor.value?.view.dom
    if (editorDom && activeEl && (activeEl === editorDom || editorDom.contains(activeEl))) {
      blockHiddenByTyping = true
      blockTypingMouseAnchor = null
      hideBlockAnchor(true)
    }
  }
}

function bindBlockMenuListeners() {
  window.addEventListener('mousemove', handleBlockPointerMove, { passive: true })
  window.addEventListener('mousedown', handleBlockGlobalMouseDown, true)
  window.addEventListener('keydown', handleBlockKeyDown, true)
  window.addEventListener('resize', refreshBlockAnchor)
  window.addEventListener('scroll', refreshBlockAnchor, true)
  // 鼠标整个离开窗口时也得收起来（此时不会再有 mousemove）
  document.addEventListener('mouseleave', handleBlockDocMouseLeave)
  window.addEventListener('blur', cancelBlockDrag)
}

function unbindBlockMenuListeners() {
  window.removeEventListener('mousemove', handleBlockPointerMove)
  window.removeEventListener('mousedown', handleBlockGlobalMouseDown, true)
  window.removeEventListener('keydown', handleBlockKeyDown, true)
  window.removeEventListener('resize', refreshBlockAnchor)
  window.removeEventListener('scroll', refreshBlockAnchor, true)
  document.removeEventListener('mouseleave', handleBlockDocMouseLeave)
  window.removeEventListener('blur', cancelBlockDrag)
  window.removeEventListener('mouseup', finishBlockDrag)
  blockPointerDown = null
  blockDragFromPos = null
  blockDragInsertPos = null
  blockDragLineState = null
  blockAnchorState = null
  blockGripHovered = false
  setBlockHighlight(null)
  paintBlockHandle(false)
  paintBlockDropLine()
  document.body.classList.remove('block-dragging')
}

onMounted(() => {
  bindBlockMenuListeners()
})

onUnmounted(() => {
  unbindBlockMenuListeners()
})

watch(() => props.isLocked, (locked) => {
  if (locked) hideBlockAnchor()
})

// 设置里一关掉，浮层立刻收起来
watch(blockMenuEnabled, (enabled) => {
  if (!enabled) hideBlockAnchor()
})

const editor = useEditor({
  editable: !props.isLocked,
  extensions: [
    StarterKit.configure({
      codeBlock: false,
      paragraph: false,
      heading: false,
      hardBreak: false,
      bulletList: {
        keepMarks: true,
        keepAttributes: false,
      },
      orderedList: {
        keepMarks: true,
        keepAttributes: false,
      },
    }),
    HardBreakStable,
    AlignedParagraph,
    AlignedHeading,
    EmptyLineNormalizer,
    TextAlign,
    TaskList,
    TaskItem.configure({
      nested: true,
    }),
    CodeBlockLowlightImeSafe.configure({
      lowlight,
      defaultLanguage: 'javascript',
    }),
    BubbleMenuExtension.configure({
      element: undefined,
      tippyOptions: {
        duration: 100,
        placement: 'top',
      },
    }),
    Markdown,
    Placeholder.configure({
      placeholder: ''
    }),
    Image.configure({
      inline: true,
      allowBase64: false, // 禁用 base64，改为保存到文件
    }),
    Link.configure({
      openOnClick: false,
      linkOnPaste: true,
      autolink: true,
    }),
    TextStyle,
    createSlashCommand(),
    // [[ 输入补全：和 /link 共用同一个笔记选择器
    createNoteLinkSuggestion({
      getNotes: () => linkStore.linkableNotes(noteStore.currentNote?.id),
    }),
    // [[标题]] 的着色与点击跳转（纯文本存储，不改 Markdown）
    WikiLinkExtension.configure({
      resolve: (title: string) => {
        const note = linkStore.resolve(title)
        return note ? { id: note.id } : null
      },
      openNote: (id: string) => {
        void noteStore.selectNote(id)
      },
      createNote: (title: string) => {
        void noteStore.createNoteWithContent(title, '')
      },
      enabled: () => true,
    }),
    Color,
    Highlight.configure({ multicolor: true }),
    Underline,
    FontFamily,
    CodeBlockCopyExtension,
    InlineSearchExtension,
    LinkPreviewExtension.configure({
      // 通用设置里的「链接卡片预览」：关掉就只显示文字链接
      enabled: () => settingStore.settings.linkPreviewEnabled,
      openUrl: (url: string) => {
        void openExternalLink(url)
      },
    }),
    // 表格扩展
    Table.configure({
      resizable: true,
    }),
    TableRow,
    TableCell,
    TableHeader,
  ],
  content: markdownImagesForRender(props.initialContent, contentBasePath()),
  editorProps: {
    handleDOMEvents: {
      // Cmd/Ctrl + 单击链接 → 用系统默认浏览器打开（普通单击仍然是放光标）
      click: (_view, event) => {
        const anchor = (event.target as HTMLElement | null)?.closest?.('a')
        if (!anchor) return false
        const href = anchor.getAttribute('href') || ''
        if (!href) return false
        if (!(event.metaKey || event.ctrlKey)) return false
        event.preventDefault()
        void openExternalLink(href)
        return true
      },
      compositionstart: (_view, event) => {
        if (imeUpdateTimer) {
          clearTimeout(imeUpdateTimer)
          imeUpdateTimer = null
        }
        imeCompositionStart = _view.state.selection.from
        imeCompositionText = ''
        imeHandledFinalCommit = false
        imeSawCommitBoundary = false
        imeSuppressCleanupUntil = 0
        imeCodeBlockGuard = captureImeCodeBlockGuard(_view)
        ;(window as any).__imeComposing = true
        imeDebug('dom compositionstart', {
          data: (event as CompositionEvent).data,
          compositionStart: imeCompositionStart,
          viewComposing: (_view as any).composing,
        })
        return false
      },
      compositionupdate: (_view, event) => {
        imeCompositionText = (event as CompositionEvent).data || imeCompositionText
        imeDebug('dom compositionupdate', {
          data: (event as CompositionEvent).data,
          compositionStart: imeCompositionStart,
          compositionText: imeCompositionText,
          viewComposing: (_view as any).composing,
        })
        return false
      },
      compositionend: (_view, event) => {
        imeDebug('dom compositionend:before-refresh', {
          data: (event as CompositionEvent).data,
          viewComposing: (_view as any).composing,
        })
        ;(window as any).__imeComposing = false
        ;(window as any).__imeEndedAt = performance.now()
        const resetImeCompositionState = () => {
          imeCompositionStart = null
          imeCompositionText = ''
          imeHandledFinalCommit = false
          imeSawCommitBoundary = false
        }
        requestAnimationFrame(() => {
          const ed = editor.value
          if (ed && !ed.isDestroyed) {
            imeDebug('lowlight refresh dispatch')
            ed.view.dispatch(ed.state.tr.setMeta(refreshLowlightAfterImeMeta, true))
          }
          resetImeCompositionState()
        })
        scheduleImeUpdate()
        // 上屏后在多个时间点重试复原（PM 有时在 compositionend 之后才应用 DOM 变更）
        scheduleCodeBlockRecovery()
        return false
      },
      beforeinput: (_view, event) => {
        const inputEvent = event as InputEvent
        if (inputEvent.isComposing || isImeEditing() || getActiveCodeBlockSnapshot(_view)?.codeBlock) {
          imeDebug('dom beforeinput', {
            data: inputEvent.data,
            inputType: inputEvent.inputType,
            isComposing: inputEvent.isComposing,
            viewComposing: (_view as any).composing,
          })
        }
        if (inputEvent.data === null && (window as any).__imeComposing) {
          imeSawCommitBoundary = true
        }
        if (suppressCodeBlockImeCleanup(_view, inputEvent)) {
          return true
        }
        if (handleCodeBlockImeFinalCommit(_view, inputEvent)) {
          return true
        }
        return false
      },
      input: (_view, event) => {
        const inputEvent = event as InputEvent
        if (inputEvent.isComposing || isImeEditing() || getActiveCodeBlockSnapshot(_view)?.codeBlock) {
          imeDebug('dom input', {
            data: inputEvent.data,
            inputType: inputEvent.inputType,
            isComposing: inputEvent.isComposing,
            viewComposing: (_view as any).composing,
          })
        }
        if (suppressCodeBlockImeCleanup(_view, inputEvent)) {
          return true
        }
        return false
      },
    },
    handleClickOn(_view, _pos, _node, _nodePos, event) {
      // 只处理左键点击
      if (event.button !== 0) return false
      // 链接由 Tauri 的 shell.open 配置统一在系统浏览器打开，
      // 这里仅阻止编辑器默认的光标定位行为，避免与原生机制重复打开（曾出现两个标签页）
      const target = event.target as HTMLElement
      const anchor = target.closest('a')
      if (anchor?.href) {
        event.preventDefault()
        return true
      }
      return false
    },
    handleKeyDown(view, event) {
      if (event.key === 'Tab' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
        event.preventDefault()
        const { state, dispatch } = view
        const { from, to } = state.selection
        dispatch(state.tr.insertText(createRichTabInsertText(settingStore.settings.tabSize), from, to).scrollIntoView())
        return true
      }

      // 输入法组合中/刚提交时的上下键属于候选词导航，不参与块级移动
      if (
        (event.key === 'ArrowUp' || event.key === 'ArrowDown') &&
        (
          (window as any).__imeComposing ||
          performance.now() - ((window as any).__imeEndedAt || 0) < 100
        )
      ) {
        return true
      }

      // 代码块/引用块内，上下键在无法自然退出时插入空段落
      const { $from, $to } = view.state.selection

      // 查找光标所在的最内层"隔离块"（codeBlock 直接含文本; blockquote 包裹子块）
      const escapableDepth = (() => {
        for (let d = $from.depth; d > 0; d--) {
          const name = $from.node(d).type.name
          if (name === 'codeBlock' || name === 'blockquote') return d
        }
        return -1
      })()
      const blockName = escapableDepth >= 0 ? $from.node(escapableDepth).type.name : ''

      if (event.key === 'ArrowUp' && blockName && $from.parentOffset === 0) {
        // 往上找到该隔离块的起始，若为文档首则在前面插入段落
        let isFirst = true
        for (let d = escapableDepth - 1; d >= 0; d--) {
          if ($from.start(d) > 0) { isFirst = false; break }
        }
        if (isFirst) {
          event.preventDefault()
          const para = view.state.schema.nodes.paragraph.create()
          const tr = view.state.tr.insert(0, para)
          tr.setSelection(TextSelection.create(tr.doc, 1))
          view.dispatch(tr)
          view.focus()
          return true
        }
      }

      if (event.key === 'ArrowDown' && blockName) {
        const end = $to.parent.content.size
        if ($to.parentOffset >= end) {
          // 往下找到该隔离块结尾，若为文档末则在后面插入段落
          let isLast = true
          const afterPos = $to.after(escapableDepth)
          if (afterPos < view.state.doc.content.size) { isLast = false }
          if (isLast) {
            event.preventDefault()
            const para = view.state.schema.nodes.paragraph.create()
            const tr = view.state.tr.insert(afterPos, para)
            tr.setSelection(TextSelection.create(tr.doc, afterPos + 1))
            view.dispatch(tr)
            view.focus()
            return true
          }
        }
      }

      // IME 组合中或结束后 100ms 内的 Enter 仅用于确认输入法，不做 ProseMirror 块拆分
      if (event.key === 'Enter' && (
        event.isComposing ||
        (window as any).__imeComposing ||
        performance.now() - ((window as any).__imeEndedAt || 0) < 100
      )) {
        return true
      }

      if ((event.metaKey || event.ctrlKey) && event.key === 'a') {
        event.preventDefault()
        const { state, dispatch } = view

        // ProseMirror 的 AllSelection 映射到 DOM 为容器级选区 (DIV offset 0→N)，
        // 浏览器对跨元素容器级选区不渲染 ::selection（尤其 <pre>、<ul> 等块）。
        // 这里改为文本节点级选区，并临时解除 contenteditable="false" 的编辑宿主隔离。
        dispatch(state.tr.setSelection(new AllSelection(state.doc)))

        requestAnimationFrame(() => {
          const domSel = window.getSelection()
          if (!domSel) return

          // 找到编辑器内第一个和最后一个文本节点
          const walker = document.createTreeWalker(view.dom, NodeFilter.SHOW_TEXT)
          const first = walker.nextNode() as Text | null
          if (!first) return
          let last: Text = first
          let node: Node | null
          while ((node = walker.nextNode())) last = node as Text

          // 临时解除 NodeView 外壳的 contenteditable="false"，使选区跨宿主可行
          const nonEditables = view.dom.querySelectorAll('[contenteditable="false"]')
          nonEditables.forEach((el: any) => el.setAttribute('contenteditable', 'true'))

          try {
            ;(view as any).domObserver.disconnectSelection()
            domSel.setBaseAndExtent(first, 0, last, (last.textContent || '').length)
            ;(view as any).domObserver.setCurSelection()
          } finally {
            ;(view as any).domObserver.connectSelection()
          }

          // 等浏览器渲染完选区后，在下次用户交互时恢复 contenteditable
          const restore = () => {
            nonEditables.forEach((el: any) => el.setAttribute('contenteditable', 'false'))
            view.dom.removeEventListener('mousedown', restore)
            view.dom.removeEventListener('keydown', restore)
          }
          view.dom.addEventListener('mousedown', restore, { once: true })
          view.dom.addEventListener('keydown', restore, { once: true })
        })
        return true
      }
      return false
    },
    handleClick(view, _pos, event) {
      // 只处理左键点击，右键点击保持选择状态
      if (event.button !== 0) {
        return true
      }

      // [[双向链接]] 的点击交给 WikiLinkExtension 处理：
      // editorProps 里的 handleClick 会先于插件 props 跑，这里吃掉就等于插件永远收不到事件
      const clickTarget = event.target as HTMLElement | null
      if (clickTarget?.closest?.('[data-wiki-title]')) {
        return false
      }

      const coords = { left: event.clientX, top: event.clientY }
      const domPos = view.posAtCoords(coords)

      if (domPos && domPos.pos >= 0) {
        const $pos = view.state.doc.resolve(domPos.pos)
        // domPos.inside >= 0 表示点击落在一个非文本节点（如空代码块）内部，
        // 此时 TextSelection.near 无法在空块内找到有效文本位置，必须用 TextSelection.create 精确定位
        const selection = domPos.inside >= 0
          ? TextSelection.create(view.state.doc, domPos.pos)
          : TextSelection.near($pos, 1)
        view.dispatch(view.state.tr.setSelection(selection))
        view.focus()
        return true
      }

      return false
    },
    // 复制时粘贴 markdown 源码（含列表、段落、代码块等结构）
    clipboardTextSerializer: (slice) => serializeSelectionToMarkdown(slice),
    handlePaste(view, event) {
      // 处理粘贴事件，特别是图片粘贴
      const clipboardData = event.clipboardData
      if (!clipboardData) return false

      // 检查是否有图片
      const items = clipboardData.items
      for (let i = 0; i < items.length; i++) {
        const item = items[i]
        if (item.type.startsWith('image/')) {
          event.preventDefault()

          // 从剪贴板获取文件
          let file = item.getAsFile()
          // 如果 getAsFile 返回 null，尝试从 files 获取
          if (!file && clipboardData.files.length > 0) {
            for (let j = 0; j < clipboardData.files.length; j++) {
              const f = clipboardData.files[j]
              if (f.type.startsWith('image/')) {
                file = f
                break
              }
            }
          }
          if (!file) {
            return true
          }

          const reader = new FileReader()
          reader.onload = async (e) => {
            const dataUrl = e.target?.result as string
            if (!dataUrl) return

            try {
              // 生成唯一文件名
              const timestamp = Date.now()
              const randomStr = Math.random().toString(36).substring(2, 8)
              const ext = item.type.split('/')[1] || 'png'
              const filename = `img_${timestamp}_${randomStr}.${ext}`

              // 保存图片到 iCloud 的 images 文件夹
              const src = await fileSystem.saveImage(dataUrl, filename)

              // 插进编辑器的用 asset:// 地址（能直接显示），写回笔记时再换成相对路径
              const imageNode = view.state.schema.nodes.image.create({ src, alt: '', title: '' })
              view.dispatch(view.state.tr.replaceSelectionWith(imageNode))
            } catch (err) {
              console.error('Failed to save image:', err)
              showToast(t('toast.imageSaveFailed'))
            }
          }
          reader.readAsDataURL(file)
          return true
        }
      }

      // 代码块内一律按纯文本原样粘贴，不做 Markdown 链接 / URL 富文本转换
      // （否则 insertContent 会把 <br>/<a> 或多行空行拆成段落并顶出代码块）
      if (view.state.selection.$from.parent.type.spec.code) {
        const text = clipboardData.getData('text/plain')
        if (text) {
          event.preventDefault()
          view.dispatch(view.state.tr.insertText(text.replace(/\r\n?/g, '\n')).scrollIntoView())
          return true
        }
        return false
      }

      // 非图片内容，尝试处理 Markdown 链接语法
      const text = clipboardData.getData('text/plain')
      if (text && /\[([^\]]+)\]\(([^)]+)\)/.test(text)) {
        event.preventDefault()
        // 剪贴板文本是自己拼的 HTML，先转义再拼 <a>，
        // 否则正文里混一段 <img onerror> 会被当成富文本直接灌进编辑器
        const escapeAttr = (value: string) =>
          value.replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c] as string)
        const html = text
          .split(/\r?\n/)
          .map((line) => {
            const escaped = escapeAttr(line)
            return escaped.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_m, label: string, href: string) => {
              const safeHref = /^\s*(javascript|vbscript|data):/i.test(href) ? '#' : href
              return `<a href="${safeHref}">${label}</a>`
            })
          })
          .join('<br>')
        editor.value?.commands.insertContent(html)
        return true
      }

      // 粘贴纯 URL 时，自动转为 Markdown 链接格式 [url](url)
      if (text && /^(https?:\/\/\S+)$/.test(text.trim())) {
        event.preventDefault()
        const url = text.trim()
        editor.value?.commands.insertContent(`[${url}](${url})`)
        return true
      }

      return false
    },
    handleDrop(view, event) {
      // 处理外部文件（特别是图片）拖入
      const dataTransfer = event.dataTransfer
      if (!dataTransfer) return false

      // 检查是否有文件
      const files = dataTransfer.files

      if (files.length === 0) return false

      // 检查是否是图片文件
      const imageFiles: File[] = []
      for (let i = 0; i < files.length; i++) {
        if (files[i].type.startsWith('image/')) {
          imageFiles.push(files[i])
        }
      }

      if (imageFiles.length === 0) return false

      event.preventDefault()

      // 获取插入位置
      const coords = { left: event.clientX, top: event.clientY }
      const pos = view.posAtCoords(coords)
      if (!pos) return true

      // 设置光标位置
      const $pos = view.state.doc.resolve(pos.pos)
      const selection = TextSelection.near($pos)
      view.dispatch(view.state.tr.setSelection(selection))

      // 异步处理每个图片
      for (const file of imageFiles) {
        const reader = new FileReader()
        reader.onload = async (e) => {
          const dataUrl = e.target?.result as string
          if (!dataUrl) return

          try {
            // 生成唯一文件名
            const timestamp = Date.now()
            const randomStr = Math.random().toString(36).substring(2, 8)
            const ext = file.type.split('/')[1] || 'png'
            const filename = `img_${timestamp}_${randomStr}.${ext}`

            // 保存图片到 iCloud 的 images 文件夹
            const src = await fileSystem.saveImage(dataUrl, filename)

            // 插进编辑器的用 asset:// 地址（能直接显示），写回笔记时再换成相对路径
            const imageNode = view.state.schema.nodes.image.create({ src, alt: '', title: '' })
            view.dispatch(view.state.tr.replaceSelectionWith(imageNode))
          } catch (err) {
            console.error('Failed to save image:', err)
            showToast(t('toast.imageSaveFailed'))
          }
        }
        reader.readAsDataURL(file)
      }

      return true
    },
  },
  onUpdate: ({ editor }) => {
    scheduleCodeLangSync()
    if (isImeEditing()) {
      imeDebug('tiptap onUpdate deferred', {
        markdown: getEditorMarkdown(editor),
      })
      pendingImeUpdate = true
      scheduleImeUpdate()
      return
    }
    imeDebug('tiptap onUpdate emit', {
      markdown: getEditorMarkdown(editor),
    })
    emitEditorUpdate(editor)
  },
  onTransaction: ({ editor, transaction }) => {
    // 组合进行中绝不改文档（会打断输入法）；等上屏后再由 scheduleCodeBlockRecovery 收尾
    if (!(window as any).__imeComposing && imeCodeBlockGuard) restoreCodeBlockAfterIme()
    if (!imeDebugEnabled()) return
    const activeCodeBlock = getActiveCodeBlockSnapshot(editor)?.codeBlock
    if (!activeCodeBlock && !isImeEditing() && !transaction.docChanged) return

    imeDebug('pm transaction', {
      docChanged: transaction.docChanged,
      selectionSet: transaction.selectionSet,
      storedMarksSet: transaction.storedMarksSet,
      viewComposing: (editor.view as any).composing,
      meta: {
        refreshLowlightAfterIme: transaction.getMeta(refreshLowlightAfterImeMeta),
        composition: transaction.getMeta('composition'),
        inputType: transaction.getMeta('inputType'),
        uiEvent: transaction.getMeta('uiEvent'),
      },
      steps: transaction.steps.map((step: any) => ({
        json: typeof step.toJSON === 'function' ? step.toJSON() : String(step),
        from: step.from,
        to: step.to,
      })),
      docText: editor.state.doc.textContent,
    })
  }
})

// 双向链接：笔记新建 / 改名 / 删除后，重算 [[ ]] 的着色与「待创建」状态
watch(
  () => linkStore.revision,
  () => refreshWikiLinks(editor.value?.view),
)

// 获取规格化的 Markdown：将 <url> 自动链接转为 [url](url) 显式链接
const getNormalizedMarkdown = (): string => {
  return getEditorMarkdown()
}

// 将选区序列化为 Markdown（右键「复制」与原生复制共用）
const serializeSelectionToMarkdown = (slice: any): string => {
  const ed = editor.value
  if (!ed) {
    return markdownForClipboard(normalizeMarkdown(slice.content.textBetween(0, slice.content.size, '\n\n', '\n')))
  }
  const { from, to } = ed.state.selection
  const $from = ed.state.doc.resolve(from)
  const $to = ed.state.doc.resolve(to)
  // 选区完全位于同一个代码块内时，只复制纯代码文本，不携带 ``` 标记
  if ($from.parent.type.name === 'codeBlock' && $from.parent === $to.parent) {
    return slice.content.textBetween(0, slice.content.size, '\n', '\n')
  }
  if (from === 0 && to === ed.state.doc.content.size) {
    return markdownForClipboard(getNormalizedMarkdown() || '')
  }
  return markdownForClipboard(normalizeMarkdown(ed.storage.markdown.serializer.serialize(slice.content)))
}

// 切换笔记或外部强制重载时，通过 Tiptap 官方 setContent 原地替换文档：
// 复用整个 Tiptap / ProseMirror 实例、所有扩展与 Vue 组件 DOM，避免销毁重建卡顿，
// 同时保持所有插件（BubbleMenu / Table / Lowlight / WikiLink 等）状态与生命周期完全一致。
function resetDocument(markdown: string) {
  const ed = editor.value
  if (!ed || ed.isDestroyed) return

  // 清理所有 IME 瞬态，防止旧笔记延迟 120ms 的 emit 串写到新笔记
  if (imeUpdateTimer) {
    clearTimeout(imeUpdateTimer)
    imeUpdateTimer = null
  }
  pendingImeUpdate = false
  imeCompositionStart = null
  imeCompositionText = ''
  imeHandledFinalCommit = false
  imeSawCommitBoundary = false
  imeSuppressCleanupUntil = 0
  imeCodeBlockGuard = null

  // 收起所有编辑态浮层
  hideContextMenu()
  closeBlockMenu()
  hideBlockAnchor(true)
  closeCodeLangPill()
  closeLinkPanel()
  if (aiPreviewVisible.value) closeAiPreview()

  lastEmittedMarkdown = markdown

  try {
    const renderedMarkdown = markdownImagesForRender(markdown, contentBasePath())
    // 直接将 Markdown 解析为 ProseMirror Doc 并一步构建全新的 EditorState，
    // 避免先 setContent 再 EditorState.create 导致整篇文档的高亮/装饰/插件初始化跑两遍。
    const parsedHtml = (ed.storage as any)?.markdown?.parser?.parse(renderedMarkdown) ?? renderedMarkdown
    const currentState = ed.state
    const newDoc = createDocument(parsedHtml, currentState.schema, ed.options.parseOptions, {
      errorOnInvalidContent: ed.options.enableContentCheck,
    })
    const freshState = EditorState.create({
      schema: currentState.schema,
      doc: newDoc,
      selection: Selection.atStart(newDoc),
      plugins: currentState.plugins,
    })
    ed.view.updateState(freshState)
    // @tiptap/vue-3 的 editor.state 读的是内部 reactiveState，需要同步否则 Vue 侧状态滞后
    const reactiveState = (ed as any).reactiveState
    if (reactiveState) reactiveState.value = freshState
  } catch (e) {
    console.error('[TiptapEditor] resetDocument failed:', e)
  }

  // 滚动条归零；代码块语言浮层延后到切页动画结束后再测量，避免动画首帧强触发回流
  const wrapper = ed.view?.dom?.closest('.tiptap-wrapper') as HTMLElement | null
  if (wrapper) wrapper.scrollTop = 0
  if (codeLangPills.value.length) codeLangPills.value = []
  scheduleCodeLangSyncDeferred()
}

// 切换笔记 / 外部强制重载（标题栏改名、重试读取成功）
watch(
  () => [props.noteId, props.reloadToken] as const,
  ([newId, newToken], [oldId, oldToken]) => {
    if (newId === oldId && newToken === oldToken) return
    resetDocument(props.initialContent)
  },
)

watch(() => props.initialContent, (newContent) => {
  // 自己 emit 出去的内容（lastEmittedMarkdown）即为当前编辑器状态，直接跳过，
  // 避免每次输入或刚切换笔记时再做一次全量序列化比较
  if (editor.value && !isImeEditing() && newContent !== lastEmittedMarkdown) {
    const current = getNormalizedMarkdown()
    if (newContent !== current) {
      lastEmittedMarkdown = newContent
      editor.value.commands.setContent(markdownImagesForRender(newContent, contentBasePath()), false)
    }
  }
})

watch(() => props.fontSize, (newFontSize) => {
  if (editor.value) {
    editor.value.view.dom.style.fontSize = `${newFontSize}px`
  }
})

watch(() => props.fontFamily, (newFontFamily) => {
  if (editor.value) {
    editor.value.view.dom.style.fontFamily = newFontFamily
  }
})

// 监听锁定状态变化
watch(() => props.isLocked, (locked) => {
  if (editor.value) {
    editor.value.setEditable(!locked)
  }
})

// 监听代码主题变化
watch(() => settingStore.settings.codeTheme, (newTheme) => {
  loadHighlightCss(newTheme)
})

// 链接卡片预览开关：切换后立刻重算，关掉就回退成纯文字链接
watch(() => settingStore.settings.linkPreviewEnabled, () => {
  refreshLinkPreview(editor.value?.view)
})

onMounted(async () => {
  // 助手与 AI 配置只做应用级首次加载，避免切回编辑器时反复读 iCloud 与钥匙串；
  // 但每次挂载都要把内存里的配置同步到 settingStore（WebDAV 同步可能已更新 assistantsStore）
  if (!assistantsStore.isLoaded) {
    await assistantsStore.loadAssistants()
  }
  if (assistantsStore.aiConfigExists) {
    settingStore.settings.aiUrl = assistantsStore.aiUrl
    settingStore.settings.aiKey = assistantsStore.aiKey
    settingStore.settings.aiModel = assistantsStore.aiModel
    settingStore.saveSettings()
  }
  document.addEventListener('contextmenu', handleContextMenu, true)
  document.addEventListener('click', hideContextMenu)

  // 点别处关掉链接输入面板
  document.addEventListener('mousedown', hideLinkPanelOnOutsideClick, true)

  // Esc 关闭 AI 预览面板
  window.addEventListener('keydown', handleAiPreviewEsc, true)

  // 代码块语言按钮浮层：内容变化后重算坐标，滚动/缩放时也要重算
  document.addEventListener('mousedown', handleCodeLangOutsideMouseDown, true)
  window.addEventListener('mousemove', handleCodeLangPointerMove, { passive: true })
  window.addEventListener('keydown', handleCodeLangEsc, true)
  window.addEventListener('scroll', scheduleCodeLangSync, true)
  window.addEventListener('resize', scheduleCodeLangSync)
  await nextTick()
  syncCodeLangPills()

  // 编辑器 DOM 上 capture 阶段拦截右键 mousedown，保存 ProseMirror 选区快照
  // 不调用 preventDefault/stopImmediatePropagation，让事件自然传播
  // macOS WebKit 会在 JS 事件分发前后通过原生层面修改 DOM 选区，
  // 故本方法仅记录"右键前"的选区状态，后续由 handleContextMenu 负责恢复
  if (editor.value) {
    const saveSelectionOnRightMousedown = (e: MouseEvent) => {
      if (e.button === 2 && editor.value) {
        const { from, to } = editor.value.state.selection
        rightClickSnapshot = { from, to }
      }
    }
    editor.value.view.dom.addEventListener('mousedown', saveSelectionOnRightMousedown, true)
    ;(editor.value.view.dom as any)._saveSelectionOnRightMousedown = saveSelectionOnRightMousedown
  }

  // 直接监听背景色变化并设置DOM样式（同时依赖 currentTheme，主题切换后要重算）
  watchEffect(() => {
    const color = adaptedNoteBg.value
    const wrapper = document.querySelector('.tiptap-wrapper') as HTMLElement | null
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
  if (imeUpdateTimer) {
    clearTimeout(imeUpdateTimer)
    imeUpdateTimer = null
  }
  // 先取出 DOM 和回调，再 destroy：destroy 之后 view.dom 已经被拆掉，读不到挂着的回调
  const editorDom = editor.value?.view.dom as any
  const saveSelectionOnRightMousedown = editorDom?._saveSelectionOnRightMousedown
  editor.value?.destroy()
  if (editorDom && saveSelectionOnRightMousedown) {
    editorDom.removeEventListener('mousedown', saveSelectionOnRightMousedown, true)
  }
  document.removeEventListener('contextmenu', handleContextMenu, true)
  document.removeEventListener('click', hideContextMenu)
  document.removeEventListener('mousedown', hideLinkPanelOnOutsideClick, true)
  window.removeEventListener('keydown', handleAiPreviewEsc, true)
  document.removeEventListener('mousedown', handleCodeLangOutsideMouseDown, true)
  window.removeEventListener('mousemove', handleCodeLangPointerMove)
  window.removeEventListener('keydown', handleCodeLangEsc, true)
  window.removeEventListener('scroll', scheduleCodeLangSync, true)
  window.removeEventListener('resize', scheduleCodeLangSync)
  if (codeLangSyncFrame) {
    cancelAnimationFrame(codeLangSyncFrame)
    codeLangSyncFrame = 0
  }
  if (codeLangDelayTimer) {
    clearTimeout(codeLangDelayTimer)
    codeLangDelayTimer = null
  }
})

defineExpose({
  getScrollRatio() {
    const wrapper = document.querySelector('.tiptap-wrapper') as HTMLElement | null
    if (!wrapper) return 0
    const maxScroll = wrapper.scrollHeight - wrapper.clientHeight
    return maxScroll > 0 ? wrapper.scrollTop / maxScroll : 0
  },
  setScrollRatio(ratio: number) {
    const wrapper = document.querySelector('.tiptap-wrapper') as HTMLElement | null
    if (!wrapper) return
    const maxScroll = wrapper.scrollHeight - wrapper.clientHeight
    wrapper.scrollTop = Math.max(0, Math.min(1, ratio)) * Math.max(0, maxScroll)
  },
  setSearchQuery(query: string) {
    editor.value?.commands.setSearchQuery(query)
  },
  searchNext() {
    editor.value?.commands.searchNext()
  },
  searchPrev() {
    editor.value?.commands.searchPrev()
  },
  clearSearch() {
    editor.value?.commands.clearSearch()
  },
  getSearchState() {
    if (!editor.value) return { matches: 0, currentIndex: 0 }
    const state = searchPluginKey.getState(editor.value.state) as any
    if (!state) return { matches: 0, currentIndex: 0 }
    return {
      matches: state.matches?.length ?? 0,
      currentIndex: state.currentIndex ?? 0,
    }
  },
})
</script>

<template>
  <div
    class="tiptap-wrapper"
    :class="{ 'is-locked': isLocked }"
    :style="adaptedNoteBg ? { '--note-bg': adaptedNoteBg } : undefined"
    @click="handleWrapperClick"
  >
    <!-- AI 结果预览：先生成到面板，确认后才写入笔记 -->
    <Teleport to="body">
      <div v-if="aiPreviewVisible" class="ai-preview">
        <div class="ai-preview-head">
          <div class="ai-preview-head-main">
            <span class="ai-preview-emblem"><i class="i-mdi-creation"></i></span>
            <div class="ai-preview-titles">
              <div class="ai-preview-title-row">
                <span class="ai-preview-title">{{ aiPreviewName }}</span>
                <span v-if="aiPreviewSearch !== 'off'" class="ai-preview-chip" :class="'is-' + aiPreviewSearch">
                  {{ aiPreviewSearch === 'used' ? $t('editor.aiSearchUsed') : aiPreviewSearch === 'empty' ? $t('editor.aiSearchEmpty') : $t('editor.aiSearchOff') }}
                </span>
              </div>
              <span class="ai-preview-state" :class="'is-' + aiPreviewStatus">
                {{ aiPreviewStatus === 'streaming' ? $t('editor.aiGenerating') : aiPreviewStatus === 'error' ? (aiPreviewError || $t('editor.aiFailedState')) : $t('editor.aiReady') }}
              </span>
            </div>
          </div>
          <button class="ai-preview-close" :title="$t('editor.aiDiscard')" @click="closeAiPreview">
            <i class="i-mdi-close"></i>
          </button>
        </div>

        <div ref="aiPreviewBodyRef" class="ai-preview-body">
          <pre v-if="aiPreviewText" class="ai-preview-text">{{ aiPreviewText }}</pre>
          <div v-else class="ai-preview-skeleton">
            <span></span><span></span><span></span>
          </div>
        </div>

        <div class="ai-preview-foot">
          <button v-if="aiPreviewStatus === 'streaming'" class="ai-btn ai-btn-stop" @click="stopAI">
            <i class="i-mdi-stop"></i>
            <span>{{ $t('editor.stop') }}</span>
          </button>
          <template v-else>
            <button class="ai-btn" :disabled="!aiPreviewText" @click="copyAiPreview">
              <i class="i-mdi-content-copy"></i>
              <span>{{ $t('editor.aiCopy') }}</span>
            </button>
            <button class="ai-btn" :disabled="!aiPreviewText" @click="insertAiAtCursor">
              <i class="i-mdi-arrow-down-bold-box-outline"></i>
              <span>{{ $t('editor.aiInsert') }}</span>
            </button>
            <button class="ai-btn ai-btn-primary" :disabled="!aiPreviewText" @click="applyAiReplace">
              <i class="i-mdi-swap-horizontal"></i>
              <span>{{ aiTargetScope === 'document' ? $t('editor.aiReplaceAll') : $t('editor.aiReplace') }}</span>
            </button>
          </template>
        </div>
      </div>
    </Teleport>
    <EditorContent :editor="editor" class="tiptap" />
    <BubbleMenu
      v-if="editor"
      :editor="editor"
      :tippy-options="{ duration: 100, placement: 'top', maxWidth: 'none' }"
      class="bubble-menu"
    >
      <!-- 文本格式 -->
      <div class="bm-group">
        <button @click="editor.chain().focus().toggleBold().run()"
          :class="{ 'is-active': editor.isActive('bold') }" :data-tip="$t('editor.bold')"><b>B</b></button>
        <button @click="editor.chain().focus().toggleItalic().run()"
          :class="{ 'is-active': editor.isActive('italic') }" :data-tip="$t('editor.italic')"><i>I</i></button>
        <button @click="editor.chain().focus().toggleUnderline().run()"
          :class="{ 'is-active': editor.isActive('underline') }" :data-tip="$t('editor.underline')"><u>U</u></button>
        <button @click="editor.chain().focus().toggleStrike().run()"
          :class="{ 'is-active': editor.isActive('strike') }" :data-tip="$t('editor.strikethrough')"><s>S</s></button>
        <button @click="editor.chain().focus().toggleCode().run()"
          :class="{ 'is-active': editor.isActive('code') }" :data-tip="$t('editor.inlineCode')">&lt;/&gt;</button>
      </div>

      <div class="bm-sep" />


      <!-- 链接操作 -->
      <div class="bm-group">
        <template v-if="editor.isActive('link')">
          <button @click="openCurrentLink" :data-tip="$t('editor.openLink')" class="bm-link-btn">
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
              <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>
              <polyline points="15 3 21 3 21 9"/>
              <line x1="10" y1="14" x2="21" y2="3"/>
            </svg>
          </button>
          <button @click="openLinkPanel" :data-tip="$t('editor.editLink')" class="bm-link-btn">
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
              <path d="M12 20h9"/>
              <path d="M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4Z"/>
            </svg>
          </button>
          <button @click="convertLinkToPlainText" :data-tip="$t('editor.linkToPlainText')" class="bm-link-btn">
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
              <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/>
              <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>
              <line x1="3" y1="3" x2="21" y2="21"/>
            </svg>
          </button>
        </template>
        <!-- 选中普通文字时：给它加链接 -->
        <template v-else-if="hasTextSelection()">
          <button @click="openLinkPanel" :data-tip="$t('editor.addLink')" class="bm-link-btn">
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
              <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/>
              <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>
            </svg>
          </button>
        </template>
      </div>

      <div class="bm-sep" />

      <!-- 颜色 -->
      <div class="bm-group">
        <div class="bm-color-picker" :data-tip="$t('editor.textColor')">
          <span class="bm-label" style="color: var(--color-popup-text, #e0e0e0);">A</span>
          <input
            type="color"
            class="bm-color-input"
            @input="(e) => editor?.chain().focus().setColor((e.target as HTMLInputElement).value).run()"
          />
        </div>
        <div class="bm-color-picker" :data-tip="$t('editor.bgColor')">
          <span class="bm-label" style="background: #ff0000; padding: 0 3px; border-radius: 2px; color: var(--color-popup-text, #e0e0e0);">A</span>
          <input
            type="color"
            class="bm-color-input"
            @input="(e) => editor?.chain().focus().setHighlight({ color: (e.target as HTMLInputElement).value }).run()"
          />
        </div>
      </div>

      <div class="bm-sep" />

      <!-- 标题 -->
      <div class="bm-group">
        <button @click="editor.chain().focus().toggleHeading({ level: 1 }).run()"
          :class="{ 'is-active': editor.isActive('heading', { level: 1 }) }" :data-tip="$t('editor.heading1')">H1</button>
        <button @click="editor.chain().focus().toggleHeading({ level: 2 }).run()"
          :class="{ 'is-active': editor.isActive('heading', { level: 2 }) }" :data-tip="$t('editor.heading2')">H2</button>
        <button @click="editor.chain().focus().toggleHeading({ level: 3 }).run()"
          :class="{ 'is-active': editor.isActive('heading', { level: 3 }) }" :data-tip="$t('editor.heading3')">H3</button>
      </div>

      <div class="bm-sep" />

      <!-- 对齐 -->
      <div class="bm-group">
        <button @click="editor.chain().focus().setTextAlign('left').run()"
          :class="{ 'is-active': !editor.isActive({ textAlign: 'center' }) && !editor.isActive({ textAlign: 'right' }) }" :data-tip="$t('editor.alignLeft')">
          <i class="i-mdi-format-align-left"></i>
        </button>
        <button @click="editor.chain().focus().setTextAlign('center').run()"
          :class="{ 'is-active': editor.isActive({ textAlign: 'center' }) }" :data-tip="$t('editor.alignCenter')">
          <i class="i-mdi-format-align-center"></i>
        </button>
        <button @click="editor.chain().focus().setTextAlign('right').run()"
          :class="{ 'is-active': editor.isActive({ textAlign: 'right' }) }" :data-tip="$t('editor.alignRight')">
          <i class="i-mdi-format-align-right"></i>
        </button>
      </div>

      <div class="bm-sep" />

      <!-- 列表 -->
      <div class="bm-group">
        <button @click="editor.chain().focus().toggleBulletList().run()"
          :class="{ 'is-active': editor.isActive('bulletList') }" :data-tip="$t('editor.bulletList')">
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
            <line x1="8" y1="6" x2="21" y2="6"/><line x1="8" y1="12" x2="21" y2="12"/><line x1="8" y1="18" x2="21" y2="18"/><circle cx="4" cy="6" r="1"/><circle cx="4" cy="12" r="1"/><circle cx="4" cy="18" r="1"/>
          </svg>
        </button>
        <button @click="editor.chain().focus().toggleOrderedList().run()"
          :class="{ 'is-active': editor.isActive('orderedList') }" :data-tip="$t('editor.orderedList')">
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
            <line x1="9" y1="6" x2="21" y2="6"/><line x1="9" y1="12" x2="21" y2="12"/><line x1="9" y1="18" x2="21" y2="18"/><path d="M4 6h1v4"/><path d="M4 10h2"/><path d="M6 18H4c0-1 2-2 2-3s-1-1.5-2-1"/>
          </svg>
        </button>
        <button @click="editor.chain().focus().toggleTaskList().run()"
          :class="{ 'is-active': editor.isActive('taskList') }" :data-tip="$t('editor.taskList')">
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
            <path d="M9 11l3 3L22 4"/><path d="M21 12v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11"/>
          </svg>
        </button>
      </div>

      <div class="bm-sep" />

      <!-- 块级元素 -->
      <div class="bm-group">
        <button @click="editor.chain().focus().toggleBlockquote().run()"
          :class="{ 'is-active': editor.isActive('blockquote') }" :data-tip="$t('editor.blockquote')">
          <svg width="15" height="15" viewBox="0 0 24 24" fill="currentColor" stroke="none">
            <path d="M6 17h3l2-4V7H5v6h3zm8 0h3l2-4V7h-6v6h3z"/>
          </svg>
        </button>
        <button @click="editor.chain().focus().toggleCodeBlock().run()"
          :class="{ 'is-active': editor.isActive('codeBlock') }" :data-tip="$t('editor.codeBlock')">
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
            <polyline points="16 18 22 12 16 6"/><polyline points="8 6 2 12 8 18"/>
          </svg>
        </button>
        <button @click="editor.chain().focus().setHorizontalRule().run()"
          :data-tip="$t('editor.horizontalRule')">
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round">
            <line x1="3" y1="12" x2="21" y2="12"/>
          </svg>
        </button>
      </div>
      <!-- 只在当前块不是普通段落时才提供「转普通文本」 -->
      <template v-if="!editor.isActive('paragraph')">
        <div class="bm-sep" />
        <div class="bm-group">
          <button @click="applyParagraph" :data-tip="$t('editor.paragraph')"><span style="font-size:10px">¶</span></button>
        </div>
      </template>

      <!-- 清除行内格式（末尾） -->
      <div class="bm-sep" />
      <div class="bm-group">
        <button @click="editor.chain().focus().unsetAllMarks().run()"
          :data-tip="$t('editor.clearFormat')" class="bm-clear-btn">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
            <path d="M5 5l14 14M5 19l7-7 7 7M5 5l7 7 7-7"/>
          </svg>
        </button>
      </div>
    </BubbleMenu>
    <!-- 右键菜单 -->
    <Teleport to="body">
      <div
        v-if="contextMenuVisible"
        ref="contextMenuRef"
        class="context-menu"
        :style="contextMenuStyle"
        @click.stop
      >
        <template v-if="contextMenuLinkHref">
          <div class="context-menu-item" @click="openContextMenuLink">
            <span>{{ $t('editor.openLink') }}</span>
          </div>
          <div class="context-menu-item" @click="copyContextMenuLink">
            <span>{{ $t('editor.copyLink') }}</span>
          </div>
          <div class="context-menu-divider"></div>
        </template>
        <div
          class="context-menu-item"
          :class="{ 'context-menu-item--disabled': !savedSelectionText }"
          @click="copySelection"
        >
          <span>{{ $t('editor.copy') }}</span>
        </div>
        <div
          v-if="hasClipboardText"
          class="context-menu-item"
          @click="pasteClipboard"
        >
          <span>{{ $t('editor.paste') }}</span>
        </div>
        <div class="context-menu-divider"></div>
        <template v-if="hasAIConfig && userAssistants.length > 0">
          <div
            v-for="assistant in userAssistants"
            :key="assistant.id"
            class="context-menu-item"
            @click="handleAI(assistant.id)"
          >
            <span>{{ assistant.name }}</span>
            <i v-if="assistant.searchEnabled" class="i-mdi-web context-menu-search-icon"></i>
          </div>
        </template>
        <template v-else-if="hasAIConfig">
          <div class="context-menu-item context-menu-item--disabled">
            <span>{{ $t('editor.noAssistant') }}</span>
          </div>
        </template>
      </div>
    </Teleport>

    <!-- 链接地址输入面板 -->
    <Teleport to="body">
      <div
        v-if="linkPanelVisible"
        class="link-panel"
        :style="linkPanelStyle"
        @mousedown.stop
        @click.stop
      >
        <input
          ref="linkPanelInputRef"
          v-model="linkPanelValue"
          class="link-panel-input"
          type="text"
          spellcheck="false"
          :placeholder="$t('editor.linkPlaceholder')"
          @keydown.enter.prevent="applyLink"
          @keydown.esc.prevent="closeLinkPanel"
        />
        <button class="link-panel-btn link-panel-btn--primary" @click="applyLink">{{ $t('editor.linkConfirm') }}</button>
        <button class="link-panel-btn" @click="closeLinkPanel">{{ $t('common.cancel') }}</button>
      </div>
    </Teleport>

    <!-- 块操作：把手 + 块菜单（设置里打开「块操作」才出现，默认关闭） -->
    <Teleport to="body">
      <div v-if="blockMenuEnabled && !isLocked" ref="blockHandleEl" class="block-handle">
        <button
          type="button"
          class="block-handle-btn"
          :data-tip="$t('blockMenu.insertBelow')"
          @mousedown.prevent
          @click.stop="insertBlockBelow($event)"
        >
          <i class="i-mdi-plus"></i>
        </button>
        <button
          type="button"
          class="block-handle-btn block-handle-grip"
          :class="{ 'is-open': blockMenuOpen }"
          :data-tip="$t('blockMenu.openMenu')"
          @mouseenter="onBlockGripEnter"
          @mouseleave="onBlockGripLeave"
          @mousedown.stop.prevent="startBlockDrag"
        >
          <i class="i-mdi-drag-vertical"></i>
        </button>
      </div>

      <div v-if="blockMenuEnabled && !isLocked" ref="blockDropLineEl" class="block-drop-line" />

      <!-- 拖动时跟着鼠标走的幽灵块（原位置的块同时淡出） -->
      <div v-if="blockMenuEnabled && !isLocked" ref="blockGhostEl" class="block-drag-ghost">
        <div ref="blockGhostInnerEl" class="tiptap"></div>
      </div>

      <div
        v-if="blockMenuOpen && !isLocked"
        ref="blockMenuEl"
        class="block-menu"
        :style="{ top: blockMenuTop + 'px', left: blockMenuLeft + 'px' }"
        @mousedown.stop
      >
        <div class="block-menu-title">{{ $t('blockMenu.turnInto') }}</div>
        <button
          v-for="item in blockTypeItems"
          :key="item.value"
          type="button"
          class="block-menu-item"
          :class="{
            'is-active': isBlockTypeActive(item.value),
            'is-focused': isBlockMenuNavActive('type:' + item.value),
          }"
          @mouseenter="setBlockMenuHoverKey('type:' + item.value)"
          @click.stop="applyBlockType(item.value)"
        >
          <i :class="item.icon"></i>
          <span class="block-menu-label">{{ item.label }}</span>
          <i v-if="isBlockTypeActive(item.value)" class="i-mdi-check block-menu-check"></i>
        </button>
        <div class="block-menu-sep"></div>
        <button
          type="button"
          class="block-menu-item"
          :class="{
            'is-disabled': !blockCanMoveUp,
            'is-focused': isBlockMenuNavActive('moveUp'),
          }"
          :disabled="!blockCanMoveUp"
          @mouseenter="setBlockMenuHoverKey('moveUp')"
          @click.stop="moveBlockBy(-1)"
        >
          <i class="i-mdi-arrow-up"></i>
          <span class="block-menu-label">{{ $t('blockMenu.moveUp') }}</span>
        </button>
        <button
          type="button"
          class="block-menu-item"
          :class="{
            'is-disabled': !blockCanMoveDown,
            'is-focused': isBlockMenuNavActive('moveDown'),
          }"
          :disabled="!blockCanMoveDown"
          @mouseenter="setBlockMenuHoverKey('moveDown')"
          @click.stop="moveBlockBy(1)"
        >
          <i class="i-mdi-arrow-down"></i>
          <span class="block-menu-label">{{ $t('blockMenu.moveDown') }}</span>
        </button>
        <button
          type="button"
          class="block-menu-item"
          :class="{ 'is-focused': isBlockMenuNavActive('duplicate') }"
          @mouseenter="setBlockMenuHoverKey('duplicate')"
          @click.stop="duplicateBlock"
        >
          <i class="i-mdi-content-duplicate"></i>
          <span class="block-menu-label">{{ $t('blockMenu.duplicate') }}</span>
        </button>
        <div class="block-menu-sep"></div>
        <button
          type="button"
          class="block-menu-item block-menu-item--danger"
          :class="{ 'is-focused': isBlockMenuNavActive('delete') }"
          @mouseenter="setBlockMenuHoverKey('delete')"
          @click.stop="deleteBlock"
        >
          <i class="i-mdi-trash-can-outline"></i>
          <span class="block-menu-label">{{ $t('blockMenu.delete') }}</span>
        </button>
      </div>
    </Teleport>

    <!-- 代码块语言选择器：body 浮层，不进 ProseMirror 文档 -->
    <Teleport to="body">
      <template v-if="!isLocked">
        <div
          v-for="pill in codeLangPills"
          :key="pill.pos"
          class="code-lang-pill"
          :class="{ 'is-visible': pill.pos === codeLangHoverPos || pill.pos === codeLangOpenPos }"
          :style="{ top: pill.box.bottom + CODE_LANG_PILL_GAP + 'px', left: pill.box.right + 'px' }"
          @mousedown.stop
          @click.stop
        >
          <button
            type="button"
            class="code-lang-trigger"
            @mousedown.stop.prevent="toggleCodeLangPill(pill.pos)"
          >{{ displayNameOf(pill.language) }}</button>
          <div
            v-if="pill.pos === codeLangOpenPos"
            class="code-lang-pop"
            :class="{ 'is-up': codeLangPopUp }"
            @mousedown.stop
            @click.stop
          >
            <input
              v-model="codeLangQuery"
              class="code-lang-search"
              type="text"
              spellcheck="false"
              placeholder="搜索语言..."
              @keydown.esc.prevent.stop="closeCodeLangPill"
            />
            <div class="code-lang-list">
              <div
                v-for="lang in codeLangOptions"
                :key="lang.id"
                class="code-lang-item"
                :class="{ 'is-active': lang.id === pill.language }"
                @click="applyCodeLang(lang.id)"
              >{{ lang.name }}</div>
            </div>
          </div>
        </div>
      </template>
    </Teleport>
  </div>
</template>

<style scoped>
.tiptap-wrapper {
  height: 100%;
  overflow-y: auto;
  background: color-mix(in srgb, var(--note-bg, var(--color-background)) var(--window-bg-alpha, 100%), transparent);
  /* 笔记背景圆角：边框为 0 时仍保持圆角，与侧边栏卡片衔接自然 */
  border-radius: var(--note-radius, 8px);
  box-shadow: var(--note-frame-ring, none);
}

/* 全应用液体玻璃：编辑区保持完全透明且去掉内框线，直接与整窗液体玻璃融为一体 */
:global(html[data-liquid-glass='true'] .tiptap-wrapper) {
  background: transparent;
  box-shadow: none;
}

/* AI 结果预览面板 */
.ai-preview {
  position: fixed;
  left: 50%;
  bottom: 24px;
  transform: translateX(-50%);
  z-index: 1000;
  width: min(560px, calc(100vw - 32px));
  max-height: min(48vh, 400px);
  display: flex;
  flex-direction: column;
  background: rgba(252, 252, 253, 0.97);
  backdrop-filter: blur(30px) saturate(180%);
  -webkit-backdrop-filter: blur(30px) saturate(180%);
  border: 1px solid rgba(0, 0, 0, 0.07);
  border-radius: 16px;
  box-shadow: 0 18px 44px rgba(0, 0, 0, 0.16), 0 2px 8px rgba(0, 0, 0, 0.05);
  overflow: hidden;
  animation: aiPreviewIn 220ms cubic-bezier(0.16, 1, 0.3, 1);
}

@keyframes aiPreviewIn {
  from { opacity: 0; transform: translate(-50%, 14px); }
  to { opacity: 1; transform: translate(-50%, 0); }
}

.ai-preview-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 11px 12px 9px 14px;
  border-bottom: 1px solid rgba(0, 0, 0, 0.06);
}

.ai-preview-head-main {
  display: flex;
  align-items: center;
  gap: 9px;
  min-width: 0;
}

.ai-preview-emblem {
  display: grid;
  place-items: center;
  width: 24px;
  height: 24px;
  flex: none;
  border-radius: 8px;
  font-size: 14px;
  color: #fff;
  background: linear-gradient(158deg, #4fb0ff, #007aff);
}

.ai-preview-titles {
  display: flex;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
}

.ai-preview-title-row {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.ai-preview-chip {
  flex: none;
  padding: 1px 6px;
  border-radius: 999px;
  font-size: 9.5px;
  font-weight: 500;
  line-height: 1.5;
  color: #007aff;
  background: rgba(0, 122, 255, 0.12);
  white-space: nowrap;
}

.ai-preview-chip.is-empty,
.ai-preview-chip.is-failed {
  color: rgba(60, 60, 67, 0.6);
  background: rgba(120, 120, 128, 0.14);
}

:global(html[data-theme='dark'] .ai-preview-chip) {
  color: #4fb0ff;
  background: rgba(10, 132, 255, 0.22);
}

:global(html[data-theme='dark'] .ai-preview-chip.is-empty),
:global(html[data-theme='dark'] .ai-preview-chip.is-failed) {
  color: rgba(235, 235, 245, 0.6);
  background: rgba(120, 120, 128, 0.24);
}

.ai-preview-title {
  font-size: 12.5px;
  font-weight: 600;
  color: rgba(0, 0, 0, 0.86);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.ai-preview-state {
  font-size: 10.5px;
  color: rgba(60, 60, 67, 0.55);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.ai-preview-state.is-streaming { color: #007aff; }
.ai-preview-state.is-done { color: #34c759; }
.ai-preview-state.is-error { color: #ff3b30; }

.ai-preview-close {
  display: grid;
  place-items: center;
  width: 24px;
  height: 24px;
  flex: none;
  border: none;
  border-radius: 7px;
  background: transparent;
  color: rgba(60, 60, 67, 0.5);
  font-size: 15px;
  cursor: pointer;
  transition: background 150ms ease, color 150ms ease;
}

.ai-preview-close:hover {
  background: rgba(120, 120, 128, 0.14);
  color: rgba(0, 0, 0, 0.8);
}

.ai-preview-body {
  flex: 1;
  min-height: 64px;
  overflow-y: auto;
  padding: 10px 14px 12px;
}

.ai-preview-text {
  margin: 0;
  font-family: -apple-system, BlinkMacSystemFont, 'PingFang SC', 'Helvetica Neue', sans-serif;
  font-size: 12.5px;
  line-height: 1.65;
  color: rgba(0, 0, 0, 0.82);
  white-space: pre-wrap;
  word-break: break-word;
}

.ai-preview-skeleton {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 4px 0;
}

.ai-preview-skeleton span {
  height: 9px;
  border-radius: 5px;
  background: linear-gradient(90deg, rgba(120, 120, 128, 0.14) 0%, rgba(120, 120, 128, 0.26) 50%, rgba(120, 120, 128, 0.14) 100%);
  background-size: 200% 100%;
  animation: aiSkeleton 1.2s ease-in-out infinite;
}

.ai-preview-skeleton span:nth-child(2) { width: 82%; }
.ai-preview-skeleton span:nth-child(3) { width: 56%; }

@keyframes aiSkeleton {
  0% { background-position: 120% 0; }
  100% { background-position: -20% 0; }
}

.ai-preview-foot {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  padding: 9px 12px;
  border-top: 1px solid rgba(0, 0, 0, 0.06);
  background: rgba(255, 255, 255, 0.6);
}

.ai-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 27px;
  padding: 0 11px;
  border: none;
  border-radius: 8px;
  background: rgba(120, 120, 128, 0.12);
  color: rgba(0, 0, 0, 0.82);
  font-family: inherit;
  font-size: 12px;
  cursor: pointer;
  transition: background 150ms ease, transform 150ms ease, opacity 150ms ease;
}

.ai-btn i {
  font-size: 13px;
}

.ai-btn:hover { background: rgba(120, 120, 128, 0.2); }
.ai-btn:active { transform: scale(0.97); }

.ai-btn:disabled {
  opacity: 0.42;
  cursor: default;
  transform: none;
}

.ai-btn-primary {
  color: #fff;
  background: linear-gradient(158deg, #339dff, #007aff);
  box-shadow: 0 2px 6px rgba(0, 122, 255, 0.3);
}

.ai-btn-primary:hover {
  background: linear-gradient(158deg, #4aa6ff, #0a84ff);
}

.ai-btn-stop {
  color: #ff3b30;
  background: rgba(255, 59, 48, 0.12);
}

.ai-btn-stop:hover { background: rgba(255, 59, 48, 0.2); }

:global(html[data-theme='dark'] .ai-preview) {
  background: rgba(40, 40, 42, 0.97);
  border-color: rgba(255, 255, 255, 0.08);
  box-shadow: 0 18px 44px rgba(0, 0, 0, 0.5), 0 2px 8px rgba(0, 0, 0, 0.3);
}

:global(html[data-theme='dark'] .ai-preview-head),
:global(html[data-theme='dark'] .ai-preview-foot) {
  border-color: rgba(255, 255, 255, 0.07);
}

:global(html[data-theme='dark'] .ai-preview-title),
:global(html[data-theme='dark'] .ai-preview-text) {
  color: rgba(255, 255, 255, 0.86);
}

:global(html[data-theme='dark'] .ai-preview-foot) {
  background: rgba(255, 255, 255, 0.03);
}

:global(html[data-theme='dark'] .ai-btn) {
  color: rgba(255, 255, 255, 0.86);
  background: rgba(120, 120, 128, 0.28);
}

:global(html[data-theme='dark'] .ai-btn-primary) {
  color: #fff;
}

@media (prefers-reduced-motion: reduce) {
  .ai-preview { animation: none; }
  .ai-preview-skeleton span { animation: none; }
}

:deep(.tiptap) {
  min-height: 100%;
  outline: none;
  font-size: v-bind('fontSize + "px"');
  font-family: v-bind('fontFamily');
}

.bubble-menu {
  display: flex;
  flex-wrap: wrap;
  gap: 1px;
  padding: 5px;
  background: var(--color-popup-bg, #2a2a2a);
  border-radius: 8px;
  box-shadow: 0 4px 20px rgba(0, 0, 0, 0.3);
  max-width: min(95vw, 600px);
}

.bm-group {
  display: flex;
  align-items: center;
  gap: 1px;
}

.bm-group:empty {
  display: none;
}

.bubble-menu button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 3px 4px;
  border: none;
  background: transparent;
  color: var(--color-popup-text, #e0e0e0);
  cursor: pointer;
  border-radius: 4px;
  font-size: 11px;
  font-weight: bold;
  line-height: 1;
  white-space: nowrap;
  min-width: 22px;
  min-height: 22px;
  transition: background var(--duration-fast) var(--ease-out);
}

.bubble-menu button:hover {
  background: var(--color-popup-hover, rgba(255, 255, 255, 0.1));
}

.bubble-menu button:active {
  transform: scale(0.92);
}

.bubble-menu button.is-active {
  background: var(--color-primary);
  color: white;
}

.bubble-menu button svg {
  display: block;
}

.bubble-menu button i {
  display: block;
  width: 15px;
  height: 15px;
}

.bm-clear-btn:hover {
  background: var(--color-popup-hover, rgba(255, 255, 255, 0.1));
}

/* 自定义 tooltip (WKWebView 不支持原生 title) */
.bubble-menu [data-tip] {
  position: relative;
}

.bubble-menu [data-tip]:hover::after {
  content: attr(data-tip);
  position: absolute;
  top: calc(100% + 6px);
  left: 50%;
  transform: translateX(-50%);
  padding: 4px 8px;
  background: rgba(0, 0, 0, 0.85);
  color: #fff;
  font-size: 11px;
  font-weight: normal;
  white-space: nowrap;
  border-radius: 4px;
  pointer-events: none;
  z-index: 100;
}

:deep(ul[data-type="taskList"]) {
  list-style: none;
  padding-left: 0;
  margin: 0 0 12px;
}

:deep(ul[data-type="taskList"] li > div > p) {
  margin-bottom: 0;
}

:deep(ul[data-type="taskList"] li) {
  display: flex;
  align-items: flex-start;
  gap: 8px;
}

:deep(ul[data-type="taskList"] li > label) {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  min-height: 1.75em;
  margin-top: 0;
}

:deep(ul[data-type="taskList"] li > label input[type="checkbox"]) {
  cursor: pointer;
  width: 16px;
  height: 16px;
  margin: 0;
}

:deep(ul[data-type="taskList"] li > div) {
  flex: 1;
}

:deep(ul[data-type="taskList"] li[data-checked="true"] > div) {
  text-decoration: line-through;
  color: var(--color-text-secondary);
}

/* 右键菜单 */
.context-menu {
  position: fixed;
  background: var(--color-popup-bg, rgba(30, 30, 30, 0.95));
  backdrop-filter: blur(10px);
  border: 1px solid var(--color-popup-border, rgba(255, 255, 255, 0.1));
  border-radius: 8px;
  padding: 6px 0;
  min-width: 160px;
  box-shadow: 0 4px 20px rgba(0, 0, 0, 0.4);
  z-index: 10000;
}

.context-menu-item {
  display: flex;
  align-items: center;
  padding: 8px 14px;
  cursor: pointer;
  font-size: 13px;
  color: var(--color-popup-text, #e0e0e0);
  gap: 10px;
  transition: background var(--duration-fast) var(--ease-out);
}

.context-menu-item:hover {
  background: var(--color-popup-hover, rgba(255, 255, 255, 0.1));
}

.context-menu-item:active {
  background: var(--color-popup-hover);
}

.context-menu-item--disabled {
  color: var(--color-text-secondary);
  cursor: default;
}

.context-menu-item--disabled:hover {
  background: transparent;
}

.context-menu-item {
  justify-content: space-between;
}

.context-menu-search-icon {
  font-size: 14px;
  color: var(--color-primary);
  opacity: 0.7;
}

.context-menu-divider {
  height: 1px;
  margin: 6px 12px;
  background: var(--color-popup-border, rgba(255, 255, 255, 0.1));
}

/* 链接地址输入面板 */
.link-panel {
  position: fixed;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 8px;
  background: var(--color-popup-bg, rgba(30, 30, 30, 0.95));
  backdrop-filter: blur(10px);
  border: 1px solid var(--color-popup-border, rgba(255, 255, 255, 0.1));
  border-radius: 8px;
  box-shadow: 0 4px 20px rgba(0, 0, 0, 0.4);
  z-index: 10001;
}

.link-panel-input {
  width: 220px;
  padding: 5px 8px;
  font-size: 13px;
  color: var(--color-popup-text, #e0e0e0);
  background: rgba(255, 255, 255, 0.06);
  border: 1px solid var(--color-popup-border, rgba(255, 255, 255, 0.12));
  border-radius: 5px;
  outline: none;
}

.link-panel-input:focus {
  border-color: var(--color-primary);
}

.link-panel-btn {
  padding: 5px 10px;
  font-size: 12px;
  color: var(--color-popup-text, #e0e0e0);
  background: transparent;
  border: none;
  border-radius: 5px;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out);
}

.link-panel-btn:hover {
  background: var(--color-popup-hover, rgba(255, 255, 255, 0.1));
}

.link-panel-btn--primary {
  color: #fff;
  background: var(--color-primary);
}

/* BubbleMenu 新增元素 */
.bm-sep {
  width: 1px;
  height: 18px;
  background: rgba(255, 255, 255, 0.15);
  margin: 0 1px;
  align-self: center;
}
.bm-color-picker {
  position: relative;
  display: flex;
  align-items: center;
  cursor: pointer;
}
.bm-label {
  font-size: 11px;
  font-weight: bold;
  color: var(--color-popup-text, #e0e0e0);
  padding: 2px 4px;
  border-radius: 3px;
  cursor: pointer;
}
.bm-color-input {
  position: absolute;
  opacity: 0;
  width: 100%;
  height: 100%;
  cursor: pointer;
}
.bm-label:hover { background: rgba(255, 255, 255, 0.1); }

/* 编辑器左侧留白已在 .tiptap > .ProseMirror 中设置 */

:deep(.tiptap pre) {
  background: var(--editor-code-bg, var(--color-code-bg, #f5f5f5));
  border: 2px solid var(--editor-code-border, var(--color-code-border, #e0e0e0));
  color: var(--editor-code-text, inherit);
  border-radius: 8px;
  padding: 12px 16px;
  margin: 16px 0;
}

:deep(.tiptap pre code) {
  background: none !important;
  padding: 0;
  font-size: 13px;
  /* 让 highlight.js 主题控制颜色 */
  color: inherit;
}

/* 代码块复制按钮样式 */
:deep(.code-block-copy-btn) {
  position: absolute;
  top: 8px;
  right: 8px;
  z-index: 6;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  padding: 0;
  border: none;
  border-radius: 4px;
  background: rgba(255, 255, 255, 0.1);
  color: var(--color-text-secondary);
  cursor: pointer;
  opacity: 1;
  user-select: none;
  -webkit-user-select: none;
  -webkit-tap-highlight-color: transparent;
  transition: background var(--duration-fast) var(--ease-out), color var(--duration-fast) var(--ease-out);
}

/* 图标切换纯靠 class，避免点击时改动按钮内部 DOM */
:deep(.code-block-copy-btn .copy-icon) {
  display: block;
}

:deep(.code-block-copy-btn .done-icon) {
  display: none;
}

:deep(.code-block-copy-btn:hover) {
  background: rgba(255, 255, 255, 0.2);
  color: var(--color-text);
}

:deep(.code-block-copy-btn.copied) {
  background: rgba(76, 175, 80, 0.3);
  color: #4caf50;
}

:deep(.code-block-copy-btn.copied .copy-icon) {
  display: none;
}

:deep(.code-block-copy-btn.copied .done-icon) {
  display: block;
}

/* 代码块语言选择器：body 浮层（Teleport），坐标由代码块矩形算出 */
/* 锚点是代码块的右下角外侧：横向右对齐块右边，纵向压在块底边下方，
   和块内的复制按钮（右上角）彻底分开 */
.code-lang-pill {
  position: fixed;
  z-index: 900;
  transform: translate(-100%, 0);
  /* 平时淡显（能看见、但点不到），鼠标进到代码块才实心可点 */
  opacity: 0.45;
  pointer-events: none;
  transition: opacity var(--duration-fast) var(--ease-out);
}

/* 悬停代码块或下拉展开时才显示，避免遮挡代码 */
.code-lang-pill.is-visible {
  opacity: 1;
  pointer-events: auto;
}

.code-lang-trigger {
  padding: 2px 8px;
  border: none;
  border-radius: 4px;
  background: rgba(255, 255, 255, 0.1);
  color: var(--color-text-secondary);
  cursor: pointer;
  font-size: 11px;
  line-height: 1.45;
  white-space: nowrap;
  transition: background var(--duration-fast) var(--ease-out), color var(--duration-fast) var(--ease-out);
}

.code-lang-trigger:hover {
  background: rgba(255, 255, 255, 0.2);
  color: var(--color-text);
}

.code-lang-pop {
  position: absolute;
  top: calc(100% + 6px);
  right: 0;
  display: flex;
  flex-direction: column;
  min-width: 200px;
  max-height: 300px;
  overflow: hidden;
  background: var(--color-popup-bg, #2a2a2a);
  border: 1px solid var(--color-popup-border, rgba(255, 255, 255, 0.1));
  border-radius: 8px;
  box-shadow: 0 4px 20px rgba(0, 0, 0, 0.4);
}

/* 下方空间不够时翻到按钮上方 */
.code-lang-pop.is-up {
  top: auto;
  bottom: calc(100% + 6px);
}

.code-lang-search {
  padding: 8px 12px;
  border: none;
  border-bottom: 1px solid rgba(255, 255, 255, 0.1);
  background: transparent;
  color: var(--color-popup-text, #e0e0e0);
  font-size: 13px;
  outline: none;
  width: 100%;
}

.code-lang-search::placeholder {
  color: var(--color-text-secondary);
}

.code-lang-list {
  overflow-y: auto;
  max-height: 250px;
  padding: 4px 0;
}

.code-lang-item {
  padding: 6px 12px;
  cursor: pointer;
  font-size: 13px;
  color: var(--color-popup-text, #e0e0e0);
  transition: background var(--duration-fast) var(--ease-out);
}

.code-lang-item:hover {
  background: var(--color-popup-hover, rgba(255, 255, 255, 0.1));
}

.code-lang-item.is-active {
  background: var(--color-primary);
  color: white;
}
</style>

<style>
/* 轻提示：顶部居中堆叠 */
.app-toast-host {
  position: fixed;
  top: 18px;
  left: 50%;
  transform: translateX(-50%);
  z-index: 10000;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
  pointer-events: none;
}

.app-toast {
  max-width: min(460px, calc(100vw - 48px));
  padding: 7px 14px;
  border-radius: 10px;
  font-size: 12.5px;
  line-height: 1.5;
  color: #fff;
  background: rgba(28, 28, 30, 0.86);
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.18);
  backdrop-filter: blur(16px) saturate(160%);
  -webkit-backdrop-filter: blur(16px) saturate(160%);
  opacity: 0;
  transform: translateY(-6px) scale(0.98);
  transition: opacity 180ms ease, transform 180ms cubic-bezier(0.16, 1, 0.3, 1);
}

.app-toast.is-in {
  opacity: 1;
  transform: translateY(0) scale(1);
}

/* Tiptap 基础样式覆盖 */
.tiptap {
  height: 100%;
  padding: 0;
  background: transparent;
}

/* 锁定状态样式 */
.tiptap-wrapper.is-locked .tiptap {
  cursor: not-allowed;
}

.tiptap-wrapper.is-locked .ProseMirror {
  cursor: not-allowed;
  opacity: 0.8;
}

/* 分隔线样式 */
.tiptap hr {
  display: block;
  border: none;
  border-top: 1px solid var(--color-text-secondary);
  height: 0;
  margin: 24px 0;
  padding: 0;
  opacity: 0.35;
}

/* 锁定状态下隐藏悬浮条和代码块按钮 */
.tiptap-wrapper.is-locked .bubble-menu,
.tiptap-wrapper.is-locked .code-block-copy-btn {
  display: none !important;
}

.tiptap-wrapper.is-locked ul[data-type="taskList"] li > label input[type="checkbox"] {
  pointer-events: none !important;
}

.tiptap > .ProseMirror {
  height: auto;
  min-height: 100%;
  padding: 48px 56px 48px 80px;
  color: var(--color-text);
  border-radius: 8px;
}

/* 标题样式 */
.tiptap h1,
.tiptap h2,
.tiptap h3 {
  margin-top: 24px;
  margin-bottom: 16px;
  font-weight: 600;
}

.tiptap h1 {
  font-size: 2em;
  padding-bottom: 8px;
}

.tiptap h2 {
  font-size: 1.5em;
}

.tiptap h3 {
  font-size: 1.25em;
}

/* 段落样式 */
.tiptap p {
  margin-bottom: 12px;
  line-height: 1.75;
}

/* 引用样式 */
.tiptap blockquote {
  background: var(--editor-blockquote-bg, transparent);
  border-left: 3px solid var(--editor-blockquote-border, var(--color-border));
  padding: 12px 16px;
  margin: 16px 0;
  color: var(--editor-blockquote-text, var(--color-text-secondary));
  border-radius: 0 6px 6px 0;
}

/* 列表样式 */
.tiptap ul,
.tiptap ol {
  padding-left: 24px;
  margin: 12px 0;
}

/* 链接样式 */
.tiptap a {
  color: var(--color-primary);
  text-decoration: underline;
  text-underline-offset: 2px;
  cursor: pointer;
}

.tiptap a:hover {
  text-decoration-thickness: 2px;
}



/* Placeholder 样式 */
.tiptap p.is-editor-empty:first-child::before {
  content: attr(data-placeholder);
  float: left;
  color: var(--color-text-secondary);
  pointer-events: none;
  height: 0;
}

/* 代码块容器定位（颜色由 scoped 样式 + editor 预设控制） */
.tiptap pre {
  position: relative;
}

.tiptap pre code {
  background: none !important;
  padding: 0;
  font-size: 13px;
  font-family: 'Fira Code', 'Consolas', monospace;
  color: inherit;
}

/* 行内代码样式 */
.tiptap code {
  background: var(--editor-inline-code-bg, var(--color-surface));
  color: var(--editor-inline-code-text, inherit);
  padding: 2px 6px;
  border-radius: 4px;
  font-size: 0.9em;
  font-family: 'Fira Code', 'Consolas', monospace;
}

/* 图片样式 */
.tiptap img {
  max-width: 100%;
  height: auto;
  border-radius: 8px;
}

/* 表格样式 */
.tiptap table {
  border-collapse: collapse;
  width: 100%;
  margin: 16px 0;
}

.tiptap th,
.tiptap td {
  border: 1px solid var(--color-border);
  padding: 8px 12px;
  text-align: left;
}

.tiptap th {
  background: var(--color-surface);
  font-weight: 600;
}

/* 任务列表样式增强 */
.tiptap ul[data-type="taskList"] {
  list-style: none;
  padding-left: 0;
  margin: 0 0 12px;
}

.tiptap ul[data-type="taskList"] li > div > p {
  margin-bottom: 0;
}

.tiptap ul[data-type="taskList"] li {
  display: flex;
  align-items: flex-start;
  gap: 8px;
}

.tiptap ul[data-type="taskList"] li > label {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  min-height: 1.75em;
  margin-top: 0;
}

.tiptap ul[data-type="taskList"] li > label input[type="checkbox"] {
  cursor: pointer;
  width: 16px;
  height: 16px;
  margin: 0;
}

.tiptap ul[data-type="taskList"] li > div {
  flex: 1;
}

.tiptap ul[data-type="taskList"] li[data-checked="true"] > div {
  text-decoration: line-through;
  color: var(--color-text-secondary);
}

/* 笔记内搜索高亮 */
.search-match {
  background-color: rgba(255, 213, 0, 0.3);
  border-radius: 2px;
  padding: 0 1px;
}

.search-match-current {
  background-color: rgba(255, 183, 0, 0.6);
  border-radius: 2px;
  padding: 0 1px;
  box-shadow: 0 0 0 1px rgba(255, 160, 0, 0.5);
}

/* ===== 块操作把手 / 块菜单（设置 → 个性化 → 块操作 打开才出现） ===== */
.block-handle {
  position: fixed;
  top: 0;
  left: 0;
  z-index: 901;
  display: flex;
  align-items: center;
  gap: 2px;
  height: 24px;
  opacity: 0;
  pointer-events: none;
  will-change: transform, opacity;
  transition: opacity 140ms cubic-bezier(0.16, 1, 0.3, 1);
}

/* 已显示状态下在相邻块之间切换：Notion 风格平滑跟随 */
.block-handle.is-moving {
  transition:
    opacity 140ms cubic-bezier(0.16, 1, 0.3, 1),
    transform 115ms cubic-bezier(0.2, 0.85, 0.3, 1);
}

.block-handle.is-visible {
  opacity: 1;
  pointer-events: auto;
}

.block-handle-btn {
  position: relative;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 24px;
  padding: 0;
  border: none;
  border-radius: 5px;
  background: transparent;
  color: var(--color-text-secondary);
  opacity: 0.72;
  font-size: 16px;
  line-height: 1;
  cursor: pointer;
  transition:
    background 120ms ease,
    color 120ms ease,
    opacity 120ms ease,
    transform 120ms cubic-bezier(0.2, 0.85, 0.3, 1);
}

.block-handle-btn:hover,
.block-handle-btn.is-open {
  background: var(--color-hover, rgba(127, 127, 127, 0.16));
  color: var(--color-text);
  opacity: 1;
}

.block-handle-btn:active {
  transform: scale(0.92);
}

.block-handle-btn i {
  display: block;
}

/* 自定义轻量提示（WKWebView 不支持原生 title） */
.block-handle-btn[data-tip]::after {
  content: attr(data-tip);
  position: absolute;
  bottom: calc(100% + 7px);
  left: 0;
  padding: 4px 8px;
  border-radius: 6px;
  background: rgba(24, 24, 27, 0.92);
  color: #f4f4f5;
  font-size: 11px;
  font-weight: 500;
  line-height: 1.35;
  white-space: nowrap;
  box-shadow: 0 4px 12px rgba(0, 0, 0, 0.22);
  opacity: 0;
  transform: translateY(3px);
  pointer-events: none;
  transition: opacity 120ms ease 280ms, transform 120ms ease 280ms;
}

.block-handle-btn[data-tip]:hover::after {
  opacity: 1;
  transform: translateY(0);
}

.block-handle-btn.is-open[data-tip]::after,
body.block-dragging .block-handle-btn[data-tip]::after {
  opacity: 0;
  transition: none;
}

.block-handle-grip {
  cursor: grab;
}

.block-handle-grip:active {
  cursor: grabbing;
}

/* 拖动时的落点指示线：Notion 风格左端圆点 + 柔亮蓝线，跨块磁吸平滑跳档 */
.block-drop-line {
  position: fixed;
  top: 0;
  left: 0;
  z-index: 902;
  width: 0;
  height: 2.5px;
  border-radius: 2px;
  background: #4c8dff;
  box-shadow: 0 0 0 1px rgba(76, 141, 255, 0.18), 0 0 8px rgba(76, 141, 255, 0.35);
  opacity: 0;
  pointer-events: none;
  will-change: transform, opacity;
  transition: opacity 110ms cubic-bezier(0.16, 1, 0.3, 1);
}

.block-drop-line.is-smooth {
  transition:
    opacity 110ms cubic-bezier(0.16, 1, 0.3, 1),
    transform 80ms cubic-bezier(0.2, 0.85, 0.3, 1);
}

.block-drop-line::before {
  content: '';
  position: absolute;
  left: -4px;
  top: 50%;
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: #4c8dff;
  box-shadow: 0 0 0 2px rgba(76, 141, 255, 0.24);
  transform: translateY(-50%);
}

/* 拖动中的幽灵块：卡片化半透明悬浮层 + 超长块限高底部渐隐 */
.block-drag-ghost {
  position: fixed;
  top: 0;
  left: 0;
  z-index: 903;
  max-height: 220px;
  overflow: hidden;
  padding: 6px 10px;
  margin: -6px -10px;
  border-radius: 8px;
  background: var(--color-popup-bg, rgba(255, 255, 255, 0.92));
  border: 1px solid rgba(76, 141, 255, 0.28);
  box-shadow:
    0 12px 32px rgba(0, 0, 0, 0.18),
    0 2px 8px rgba(0, 0, 0, 0.08);
  backdrop-filter: blur(8px);
  opacity: 0;
  pointer-events: none;
  will-change: transform, opacity;
  transition: opacity 110ms ease;
}

.block-drag-ghost.is-visible {
  opacity: 0.92;
}

.block-drag-ghost > .tiptap {
  height: auto;
  color: var(--color-text);
  mask-image: linear-gradient(to bottom, #000 78%, transparent 100%);
  -webkit-mask-image: linear-gradient(to bottom, #000 78%, transparent 100%);
}

.block-drag-ghost > .tiptap > * {
  margin-top: 0 !important;
  margin-bottom: 0 !important;
}

/* 悬停把手或打开块菜单时，柔和标亮当前正在操作的块（Notion 同款反馈） */
.tiptap > .ProseMirror > * {
  transition: background-color 140ms ease, opacity 140ms ease;
}

.tiptap .is-block-active-highlight {
  background-color: rgba(76, 141, 255, 0.09);
  border-radius: 6px;
  box-shadow: 0 0 0 4px rgba(76, 141, 255, 0.09);
}

/* 被拖走的原位块：淡出占位 */
.tiptap .is-block-drag-source {
  opacity: 0.22;
}

/* 松手后闪一下：确认这一下到底搬没搬 */
.tiptap .is-block-just-moved {
  border-radius: 6px;
  animation: block-just-moved 520ms cubic-bezier(0.16, 1, 0.3, 1);
}

@keyframes block-just-moved {
  0% {
    background-color: rgba(76, 141, 255, 0.16);
    box-shadow: 0 0 0 4px rgba(76, 141, 255, 0.16);
  }
  100% {
    background-color: transparent;
    box-shadow: 0 0 0 4px transparent;
  }
}

.block-menu {
  position: fixed;
  z-index: 10002;
  width: 216px;
  max-height: 70vh;
  overflow-y: auto;
  padding: 6px;
  background: var(--color-popup-bg, #2a2a2a);
  backdrop-filter: blur(14px);
  border: 1px solid var(--color-popup-border, rgba(255, 255, 255, 0.12));
  border-radius: 10px;
  box-shadow:
    0 12px 34px rgba(0, 0, 0, 0.28),
    0 2px 8px rgba(0, 0, 0, 0.12);
  color: var(--color-popup-text, #e6e6e6);
  transform-origin: top left;
  animation: block-menu-in 150ms cubic-bezier(0.16, 1, 0.3, 1);
}

@keyframes block-menu-in {
  from { opacity: 0; transform: scale(0.96) translateY(-4px); }
  to { opacity: 1; transform: none; }
}

.block-menu-title {
  padding: 4px 8px 6px;
  font-size: 11px;
  font-weight: 500;
  letter-spacing: 0.02em;
  color: var(--color-text-secondary);
  user-select: none;
}

.block-menu-item {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  padding: 6px 8px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
  transition: background 100ms ease, color 100ms ease;
}

.block-menu-label {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.block-menu-check {
  font-size: 14px;
  color: #4c8dff;
  flex-shrink: 0;
}

.block-menu-item:hover:not(:disabled),
.block-menu-item.is-focused:not(:disabled) {
  background: var(--color-popup-hover, rgba(255, 255, 255, 0.09));
}

.block-menu-item.is-active {
  color: #4c8dff;
  font-weight: 500;
}

.block-menu-item.is-disabled,
.block-menu-item:disabled {
  opacity: 0.38;
  cursor: not-allowed;
}

.block-menu-item--danger:hover:not(:disabled),
.block-menu-item--danger.is-focused:not(:disabled) {
  color: #ff6b6b;
  background: rgba(255, 107, 107, 0.12);
}

.block-menu-item i {
  font-size: 15px;
  opacity: 0.85;
  flex-shrink: 0;
}

.block-menu-sep {
  height: 1px;
  margin: 5px 4px;
  background: var(--color-popup-border, rgba(255, 255, 255, 0.12));
}

/* 拖动排序时：抓住的手势 + 禁止选中文字 */
body.block-dragging,
body.block-dragging * {
  cursor: grabbing !important;
  user-select: none;
  -webkit-user-select: none;
}
</style>
