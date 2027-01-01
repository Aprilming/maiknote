<script setup lang="ts">
import { ref, computed, nextTick, onMounted, onUnmounted, watch } from 'vue'
import { openUrl } from '@tauri-apps/plugin-opener'
import { useNoteStore } from '@/stores/noteStore'
import { useDirectoryStore } from '@/stores/directoryStore'
import { useSettingStore } from '@/stores/settingStore'
import { useWorkspaceStore } from '@/stores/workspaceStore'
import { useI18n } from 'vue-i18n'
import {
  runSearchAgent,
  type AgentNoteRef,
  type AgentToolStep,
} from '@/composables/useSearchAgent'
import {
  useSearchChatHistory,
  type SearchChatSession,
} from '@/composables/useSearchChatHistory'
import { createPreviewMarkdown } from '@/utils/markdownTasks'
import { sanitizeHtml } from '@/utils/sanitizeHtml'
import { copyText } from '@/utils/clipboard'
import { directoryRelPath } from '@/utils/notePath'
import type { Note } from '@/types/note'

const emit = defineEmits<{
  (e: 'close'): void
}>()

const noteStore = useNoteStore()
const directoryStore = useDirectoryStore()
const settingStore = useSettingStore()
const workspaceStore = useWorkspaceStore()
const { t, locale } = useI18n()

const searchInput = ref<HTMLInputElement | null>(null)
const followUpInput = ref<HTMLTextAreaElement | null>(null)
const listRef = ref<HTMLDivElement | null>(null)
const splitContainerRef = ref<HTMLDivElement | null>(null)
const resultsPaneRef = ref<HTMLDivElement | null>(null)
const previewBodyRef = ref<HTMLDivElement | null>(null)
const localQuery = ref('')
const activeIndex = ref(0)

// ---- PyCharm 风格搜索选项 & 预览状态 ----
const matchCase = ref(false)
const wholeWord = ref(false)
const useRegex = ref(false)
const previewMode = ref<'rendered' | 'source'>(
  localStorage.getItem('search.previewMode') === 'source' ? 'source' : 'rendered'
)
const currentMatchIdx = ref(0)

function loadSplitRatio(): number {
  const saved = Number(localStorage.getItem('search.splitRatio'))
  if (Number.isFinite(saved) && saved >= 0.18 && saved <= 0.72) return saved
  return 0.38
}
const splitRatio = ref(loadSplitRatio())
const isResizingSplit = ref(false)

watch(previewMode, (mode) => {
  localStorage.setItem('search.previewMode', mode)
})

// ---- AI Agent 连续对话状态 ----
type WebTurnStatus = 'thinking' | 'tool' | 'streaming' | 'done' | 'error'
type WebSearchState = 'none' | 'used' | 'empty' | 'failed'

interface WebChatTurn {
  id: string
  query: string
  answer: string
  status: WebTurnStatus
  searchState: WebSearchState
  notesUsed: boolean
  useWebSearch: boolean
  steps: AgentToolStep[]
  referencedNotes: AgentNoteRef[]
  error: string
  copied: boolean
}

const webTurns = ref<WebChatTurn[]>([])
const currentSessionId = ref<string | null>(null)
const currentSessionCreatedAt = ref<number>(0)
const showHistoryPanel = ref(false)
const followUpQuery = ref('')
const followUpWebSearch = ref(true)
const savingNote = ref(false)
let webAbortController: AbortController | null = null
let suppressQueryReset = false
const copiedTimers = new Map<string, ReturnType<typeof setTimeout>>()
const answerHtmlCache = new Map<string, { raw: string; html: string }>()

const chatHistory = useSearchChatHistory()
const recentSessions = computed(() => chatHistory.sessions.value.slice(0, 5))

const previewMd = createPreviewMarkdown({ codeCopyLabel: 'Copy' })

const isSearching = computed(() => localQuery.value.trim().length > 0)
const isActiveLayout = computed(
  () => isSearching.value || showHistoryPanel.value || webTurns.value.length > 0
)

/** 配置了 AI 接口即可在空结果时启动 AI Agent（可查看本地笔记） */
const canAiChat = computed(() =>
  Boolean(
    settingStore.settings.aiUrl?.trim()
    && settingStore.settings.aiKey?.trim()
    && settingStore.settings.aiModel?.trim()
  )
)

/** 额外配置了百度搜索 Key 时，Agent 同时具备联网搜索工具 */
const canWebSearch = computed(() =>
  Boolean(canAiChat.value && settingStore.settings.baiduSearchKey?.trim())
)

const isWebBusy = computed(() =>
  webTurns.value.some(turn =>
    turn.status === 'thinking' || turn.status === 'tool' || turn.status === 'streaming'
  )
)

const showWebAnswer = computed(
  () => !showHistoryPanel.value && webTurns.value.length > 0
)

const hasAnyWebAnswer = computed(() =>
  webTurns.value.some(turn => turn.answer.trim().length > 0)
)

function renderTurnHtml(turn: WebChatTurn): string {
  if (!turn.answer) return ''
  const cached = answerHtmlCache.get(turn.id)
  if (cached && cached.raw === turn.answer) return cached.html
  const html = sanitizeHtml(previewMd.render(turn.answer))
  answerHtmlCache.set(turn.id, { raw: turn.answer, html })
  return html
}

interface SearchResultItem {
  note: Note
  matchCount: number
  firstMatchLine: number // 1-based line number in content, 0 if matched only in title
  snippet: string
  matchedInTitle: boolean
}

const MAX_HITS_PER_NOTE = 500

function escapeRegExp(str: string): string {
  return str.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

const compiledSearch = computed<{ regex: RegExp | null; error: string }>(() => {
  const q = localQuery.value.trim()
  if (!q) return { regex: null, error: '' }
  const flags = matchCase.value ? 'g' : 'gi'
  try {
    let pattern = useRegex.value ? q : escapeRegExp(q)
    if (wholeWord.value) {
      const startWord = /^\w/.test(q)
      const endWord = /\w$/.test(q)
      if (startWord) pattern = `\\b${pattern}`
      if (endWord) pattern = `${pattern}\\b`
    }
    return { regex: new RegExp(pattern, flags), error: '' }
  } catch {
    return { regex: null, error: t('search.invalidRegex') }
  }
})

function extractSnippetAround(line: string, matchStart: number, matchLen: number): string {
  const trimmedStart = line.length - line.trimStart().length
  const trimmed = line.trim()
  const maxLen = 110
  if (trimmed.length <= maxLen) return trimmed

  const relStart = Math.max(0, matchStart - trimmedStart)
  const before = 34
  const start = Math.max(0, relStart - before)
  const end = Math.min(trimmed.length, Math.max(start + maxLen, relStart + matchLen + 30))
  const prefix = start > 0 ? '…' : ''
  const suffix = end < trimmed.length ? '…' : ''
  return `${prefix}${trimmed.slice(start, end)}${suffix}`
}

/** 扫描单篇笔记：标题与正文逐行匹配，记录首个命中行号、上下文摘要与总命中次数 */
function matchNote(note: Note, baseRegex: RegExp): SearchResultItem | null {
  const re = new RegExp(baseRegex.source, baseRegex.flags)
  let matchCount = 0
  let firstMatchLine = 0
  let snippet = ''
  let matchedInTitle = false

  const title = note.title || ''
  if (title) {
    re.lastIndex = 0
    let m: RegExpExecArray | null
    while ((m = re.exec(title)) !== null) {
      if (m[0].length === 0) {
        re.lastIndex++
        continue
      }
      matchedInTitle = true
      matchCount++
      if (matchCount >= MAX_HITS_PER_NOTE) break
    }
  }

  const content = note.content || ''
  if (content) {
    const lines = content.split('\n')
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i]
      if (!line) continue
      re.lastIndex = 0
      let m: RegExpExecArray | null
      while ((m = re.exec(line)) !== null) {
        if (m[0].length === 0) {
          re.lastIndex++
          continue
        }
        if (firstMatchLine === 0) {
          firstMatchLine = i + 1
          snippet = extractSnippetAround(line, m.index, m[0].length)
        }
        matchCount++
        if (matchCount >= MAX_HITS_PER_NOTE) break
      }
      if (matchCount >= MAX_HITS_PER_NOTE) break
    }
  }

  if (matchCount === 0) return null

  if (!snippet) {
    const bodyPreview = getPreview(content)
    snippet = bodyPreview && bodyPreview !== title.trim() ? bodyPreview : ''
  }

  return {
    note,
    matchCount,
    firstMatchLine,
    snippet,
    matchedInTitle,
  }
}

/** 只有一个范围：全部未删除的笔记，按修改时间倒序 */
const searchResults = computed<SearchResultItem[]>(() => {
  const { regex } = compiledSearch.value
  if (!regex) return []

  const matched: SearchResultItem[] = []
  for (const note of noteStore.activeNotes) {
    const item = matchNote(note, regex)
    if (item) matched.push(item)
  }

  return matched
    .sort((a, b) => b.note.updatedAt - a.note.updatedAt)
    .slice(0, 100)
})

const showSplitResults = computed(
  () => isSearching.value && !showHistoryPanel.value && !showWebAnswer.value && searchResults.value.length > 0
)

const activeResult = computed<SearchResultItem | null>(
  () => searchResults.value[activeIndex.value] ?? searchResults.value[0] ?? null
)

const activeNote = computed<Note | null>(() => activeResult.value?.note ?? null)

const emptyText = computed(() => {
  if (compiledSearch.value.error) return compiledSearch.value.error
  return isSearching.value ? t('search.noMatch') : t('search.emptyNotes')
})

// ---- 工具函数 ----

function formatDate(ts: number): string {
  const d = new Date(ts)
  const diff = Date.now() - ts
  const day = 86400000
  if (diff < day) return t('search.today')
  if (diff < 2 * day) return t('search.yesterday')
  if (diff < 7 * day) return t('search.daysAgo', { n: Math.floor(diff / day) })
  return d.toLocaleDateString(locale.value === 'en-US' ? 'en-US' : 'zh-CN', {
    month: 'short',
    day: 'numeric'
  })
}

/** 去掉语法噪音，只留可读文字 */
function plainText(md: string): string {
  return md
    .replace(/```[\s\S]*?```/g, ' ') // 代码块
    .replace(/!\[[^\]]*\]\([^)]*\)/g, ' ') // 图片语法
    .replace(/!\{[^}]*\}\S*/g, ' ') // !{asset://...} 本地资源
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1') // 链接只留文字
    .replace(/https?:\/\/\S+/g, ' ') // 裸 URL
    .replace(/<\/?[a-zA-Z][^>]*>/g, ' ') // HTML 标签
    .replace(/^\s{0,3}(#{1,6}|[-*+]|\d+[.)])\s+/gm, ' ') // 标题/列表前缀
    .replace(/[#*`_~|>]/g, '')
    .replace(/\s+/g, ' ')
    .trim()
}

function getPreview(s: string): string {
  return plainText(s).substring(0, 120)
}

function dirPathOf(note: { directoryId?: string | null }): string {
  if (!note.directoryId) return t('dirTree.rootDir')
  return directoryRelPath(directoryStore.directories, note.directoryId)
    ?? directoryStore.getDirectory(note.directoryId)?.name
    ?? t('dirTree.rootDir')
}

function escapeHtml(text: string): string {
  return text.replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c] as string)
}

function highlightWithRegex(text: string, baseRegex: RegExp | null, startHitIdx?: { value: number }): string {
  if (!text) return ''
  if (!baseRegex) return escapeHtml(text)
  const re = new RegExp(baseRegex.source, baseRegex.flags)
  let result = ''
  let lastIdx = 0
  let m: RegExpExecArray | null
  let safety = 0
  while ((m = re.exec(text)) !== null && safety < MAX_HITS_PER_NOTE) {
    if (m[0].length === 0) {
      re.lastIndex++
      continue
    }
    result += escapeHtml(text.slice(lastIdx, m.index))
    const hitAttr = startHitIdx ? ` class="sp-hit" data-hit-idx="${startHitIdx.value++}"` : ''
    result += `<mark${hitAttr}>${escapeHtml(m[0])}</mark>`
    lastIdx = m.index + m[0].length
    safety++
  }
  result += escapeHtml(text.slice(lastIdx))
  return result
}

function highlightSnippet(text: string): string {
  return highlightWithRegex(text, compiledSearch.value.regex)
}

/** 对清洗后的 HTML 做文本节点级高亮，避免破坏标签属性或 URL */
function highlightHtmlMatches(cleanHtml: string, baseRegex: RegExp | null): { html: string; count: number } {
  if (!cleanHtml || !baseRegex) return { html: cleanHtml, count: 0 }
  const doc = new DOMParser().parseFromString(`<body>${cleanHtml}</body>`, 'text/html')
  const walker = doc.createTreeWalker(doc.body, NodeFilter.SHOW_TEXT)
  const textNodes: Text[] = []
  let node = walker.nextNode()
  while (node) {
    const parentEl = node.parentElement
    if (parentEl && !parentEl.closest('.md-code-copy') && node.nodeValue) {
      textNodes.push(node as Text)
    }
    node = walker.nextNode()
  }

  let hitIndex = 0
  const re = new RegExp(baseRegex.source, baseRegex.flags)

  for (const textNode of textNodes) {
    const val = textNode.nodeValue || ''
    re.lastIndex = 0
    const matches: Array<{ start: number; end: number }> = []
    let m: RegExpExecArray | null
    while ((m = re.exec(val)) !== null && hitIndex + matches.length < MAX_HITS_PER_NOTE) {
      if (m[0].length === 0) {
        re.lastIndex++
        continue
      }
      matches.push({ start: m.index, end: m.index + m[0].length })
    }
    if (matches.length === 0) continue

    const frag = doc.createDocumentFragment()
    let cursor = 0
    for (const seg of matches) {
      if (seg.start > cursor) {
        frag.appendChild(doc.createTextNode(val.slice(cursor, seg.start)))
      }
      const mark = doc.createElement('mark')
      mark.className = 'sp-hit'
      mark.setAttribute('data-hit-idx', String(hitIndex++))
      mark.textContent = val.slice(seg.start, seg.end)
      frag.appendChild(mark)
      cursor = seg.end
    }
    if (cursor < val.length) {
      frag.appendChild(doc.createTextNode(val.slice(cursor)))
    }
    textNode.parentNode?.replaceChild(frag, textNode)
    if (hitIndex >= MAX_HITS_PER_NOTE) break
  }

  return { html: doc.body.innerHTML, count: hitIndex }
}

interface SourcePreviewLine {
  lineNo: number
  html: string
  hasMatch: boolean
}

const renderedPreviewData = computed<{ html: string; count: number }>(() => {
  const note = activeNote.value
  if (!note || previewMode.value !== 'rendered') return { html: '', count: 0 }
  const content = note.content || ''
  if (!content.trim()) return { html: '', count: 0 }
  const rawHtml = previewMd.render(content, {
    imageBasePath: workspaceStore.current?.path || '',
  })
  const cleanHtml = sanitizeHtml(rawHtml)
  return highlightHtmlMatches(cleanHtml, compiledSearch.value.regex)
})

const sourcePreviewData = computed<{ lines: SourcePreviewLine[]; count: number }>(() => {
  const note = activeNote.value
  if (!note || previewMode.value !== 'source') return { lines: [], count: 0 }
  const content = note.content || ''
  if (!content) return { lines: [], count: 0 }
  const rawLines = content.split('\n')
  const hitCounter = { value: 0 }
  const regex = compiledSearch.value.regex
  const lines: SourcePreviewLine[] = rawLines.map((line, i) => {
    const before = hitCounter.value
    const html = line ? highlightWithRegex(line, regex, hitCounter) : '&nbsp;'
    return {
      lineNo: i + 1,
      html,
      hasMatch: hitCounter.value > before,
    }
  })
  return { lines, count: hitCounter.value }
})

const previewMatchCount = computed(() =>
  previewMode.value === 'rendered'
    ? renderedPreviewData.value.count
    : sourcePreviewData.value.count
)

function focusPreviewHit(behavior: ScrollBehavior = 'instant') {
  nextTick(() => {
    const container = previewBodyRef.value
    if (!container) return
    container.querySelectorAll('.sp-hit.is-current').forEach(el => el.classList.remove('is-current'))
    container.querySelectorAll('.source-line.is-current-line').forEach(el => el.classList.remove('is-current-line'))
    if (previewMatchCount.value === 0) {
      container.scrollTop = 0
      return
    }
    const idx = Math.min(Math.max(0, currentMatchIdx.value), previewMatchCount.value - 1)
    const target = container.querySelector(`.sp-hit[data-hit-idx="${idx}"]`) as HTMLElement | null
    if (!target) return
    target.classList.add('is-current')
    const sourceLine = target.closest('.source-line')
    if (sourceLine) sourceLine.classList.add('is-current-line')
    target.scrollIntoView({ block: 'center', behavior })
  })
}

function stepPreviewMatch(delta: number) {
  const total = previewMatchCount.value
  if (total === 0) return
  currentMatchIdx.value = (currentMatchIdx.value + delta + total) % total
  focusPreviewHit('smooth')
}

// ---- 上下分栏拖拽 ----

function startSplitResize(e: PointerEvent) {
  if (!splitContainerRef.value) return
  e.preventDefault()
  isResizingSplit.value = true
  const container = splitContainerRef.value

  const onMove = (ev: PointerEvent) => {
    const rect = container.getBoundingClientRect()
    if (rect.height <= 0) return
    const ratio = (ev.clientY - rect.top) / rect.height
    splitRatio.value = Math.min(0.72, Math.max(0.18, ratio))
  }

  const onUp = () => {
    isResizingSplit.value = false
    localStorage.setItem('search.splitRatio', splitRatio.value.toFixed(3))
    window.removeEventListener('pointermove', onMove)
    window.removeEventListener('pointerup', onUp)
  }

  window.addEventListener('pointermove', onMove)
  window.addEventListener('pointerup', onUp)
}

function resetSplitRatio() {
  splitRatio.value = 0.38
  localStorage.setItem('search.splitRatio', '0.38')
}

// ---- 交互 ----

function scrollActiveIntoView() {
  nextTick(() => {
    const host = resultsPaneRef.value ?? listRef.value
    const el = host?.querySelector(`[data-idx="${activeIndex.value}"]`) as HTMLElement | null
    el?.scrollIntoView({ block: 'nearest' })
  })
}

function selectResult(index: number) {
  if (index < 0 || index >= searchResults.value.length) return
  activeIndex.value = index
}

function moveActive(delta: number) {
  if (searchResults.value.length === 0) return
  const next = activeIndex.value + delta
  activeIndex.value = Math.min(searchResults.value.length - 1, Math.max(0, next))
  scrollActiveIntoView()
}

function openNote(noteId: string) {
  const note = noteStore.notes.find(n => n.id === noteId)
  // 同步目录过滤，使主编辑器只显示该目录下的笔记
  noteStore.setFilterDirectory(note?.directoryId ?? null)
  noteStore.selectNote(noteId)
  emit('close')
}

function abortWebSearch() {
  if (webAbortController) {
    webAbortController.abort()
    webAbortController = null
  }
}

function clearCopiedTimers() {
  for (const timer of copiedTimers.values()) clearTimeout(timer)
  copiedTimers.clear()
}

function persistCurrentSession() {
  const completedTurns = webTurns.value
    .filter(turn => turn.answer.trim().length > 0)
    .map(turn => ({
      id: turn.id,
      query: turn.query,
      answer: turn.answer,
      searchState: turn.searchState,
      notesUsed: turn.notesUsed,
      useWebSearch: turn.useWebSearch,
      steps: turn.steps.map(step => ({
        ...step,
        status: step.status === 'running' ? 'done' as const : step.status,
      })),
      referencedNotes: turn.referencedNotes.map(ref => ({ ...ref })),
    }))

  if (completedTurns.length === 0) return

  const now = Date.now()
  if (!currentSessionId.value) {
    currentSessionId.value = crypto.randomUUID()
    currentSessionCreatedAt.value = now
  }

  chatHistory.saveSession({
    id: currentSessionId.value,
    title: completedTurns[0].query.trim().slice(0, 60) || t('search.webAnswerTitle'),
    createdAt: currentSessionCreatedAt.value || now,
    updatedAt: now,
    turns: completedTurns,
  })
}

function openHistorySession(session: SearchChatSession) {
  abortWebSearch()
  clearCopiedTimers()
  answerHtmlCache.clear()
  showHistoryPanel.value = false
  currentSessionId.value = session.id
  currentSessionCreatedAt.value = session.createdAt
  followUpQuery.value = ''

  webTurns.value = session.turns.map(saved => ({
    id: saved.id,
    query: saved.query,
    answer: saved.answer,
    status: 'done' as const,
    searchState: saved.searchState,
    notesUsed: saved.notesUsed,
    useWebSearch: saved.useWebSearch,
    steps: saved.steps.map(s => ({ ...s })),
    referencedNotes: saved.referencedNotes.map(r => ({ ...r })),
    error: '',
    copied: false,
  }))

  suppressQueryReset = true
  localQuery.value = session.turns[0]?.query ?? session.title
  nextTick(() => {
    suppressQueryReset = false
    scrollAnswerToBottom(true)
    focusFollowUpInput()
  })
}

function removeHistorySession(id: string) {
  chatHistory.deleteSession(id)
  if (currentSessionId.value === id) {
    currentSessionId.value = null
  }
  if (chatHistory.sessions.value.length === 0) {
    showHistoryPanel.value = false
  }
}

function clearAllHistory() {
  chatHistory.clearSessions()
  currentSessionId.value = null
  showHistoryPanel.value = false
}

function sessionPreview(session: SearchChatSession): string {
  const last = session.turns[session.turns.length - 1]
  if (!last?.answer) return ''
  return getPreview(last.answer)
}

function toggleHistoryPanel() {
  showHistoryPanel.value = !showHistoryPanel.value
}

function resetWebAnswer() {
  abortWebSearch()
  clearCopiedTimers()
  answerHtmlCache.clear()
  webTurns.value = []
  currentSessionId.value = null
  currentSessionCreatedAt.value = 0
  followUpQuery.value = ''
  nextTick(resizeFollowUpInput)
}

function stopWebSearch() {
  abortWebSearch()
  const last = webTurns.value[webTurns.value.length - 1]
  if (!last) return
  if (last.answer.trim()) {
    last.status = 'done'
    persistCurrentSession()
  } else if (webTurns.value.length > 1) {
    const cancelled = webTurns.value.pop()
    if (cancelled && !followUpQuery.value) {
      followUpQuery.value = cancelled.query
      nextTick(() => {
        resizeFollowUpInput()
        followUpInput.value?.focus()
      })
    }
  } else {
    webTurns.value = []
  }
}

function scrollAnswerToBottom(force = false) {
  nextTick(() => {
    const el = listRef.value
    if (!el) return
    if (force) {
      el.scrollTop = el.scrollHeight
      return
    }
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight
    if (distanceFromBottom < 120) {
      el.scrollTop = el.scrollHeight
    }
  })
}

function resizeFollowUpInput() {
  const el = followUpInput.value
  if (!el) return
  el.style.height = 'auto'
  el.style.height = `${Math.min(el.scrollHeight, 108)}px`
}

function focusFollowUpInput() {
  nextTick(() => {
    resizeFollowUpInput()
    followUpInput.value?.focus()
  })
}

function toolStepIcon(step: AgentToolStep): string {
  if (step.status === 'running') return 'i-mdi-loading web-spin'
  if (step.status === 'error') return 'i-mdi-alert-circle-outline'
  switch (step.tool) {
    case 'list_notes':
      return 'i-mdi-folder-outline'
    case 'search_notes':
      return 'i-mdi-magnify'
    case 'read_note':
      return 'i-mdi-note-text-outline'
    case 'web_search':
      return 'i-mdi-web'
    default:
      return 'i-mdi-check'
  }
}

async function runWebTurn(turnIndex: number) {
  const turn = webTurns.value[turnIndex]
  if (!turn || !canAiChat.value) return

  abortWebSearch()
  const controller = new AbortController()
  webAbortController = controller

  turn.answer = ''
  turn.error = ''
  turn.searchState = 'none'
  turn.notesUsed = false
  turn.steps = []
  turn.referencedNotes = []
  turn.copied = false
  turn.status = 'thinking'
  scrollAnswerToBottom(true)

  const history = webTurns.value
    .slice(0, turnIndex)
    .filter(prev => prev.status !== 'error' && prev.answer.trim())
    .map(prev => ({ query: prev.query, answer: prev.answer }))

  try {
    await runSearchAgent({
      url: settingStore.settings.aiUrl,
      apiKey: settingStore.settings.aiKey,
      model: settingStore.settings.aiModel,
      baiduSearchKey: settingStore.settings.baiduSearchKey,
      enableWebSearch: Boolean(turn.useWebSearch && canWebSearch.value),
      query: turn.query,
      history,
      notes: noteStore.activeNotes,
      directories: directoryStore.directories,
      rootDirLabel: t('dirTree.rootDir'),
      signal: controller.signal,
      onPhaseChange: (phase) => {
        if (controller.signal.aborted) return
        turn.status = phase
      },
      onStepStart: (step) => {
        if (controller.signal.aborted) return
        turn.steps.push(step)
        scrollAnswerToBottom()
      },
      onStepUpdate: (stepId, patch) => {
        if (controller.signal.aborted) return
        const target = turn.steps.find(s => s.id === stepId)
        if (target) Object.assign(target, patch)
      },
      onNoteReferenced: (ref) => {
        if (controller.signal.aborted) return
        if (!turn.referencedNotes.some(item => item.id === ref.id)) {
          turn.referencedNotes.push(ref)
        }
      },
      onWebSearchUsed: (state) => {
        if (controller.signal.aborted) return
        turn.searchState = state
      },
      onNotesUsed: () => {
        if (controller.signal.aborted) return
        turn.notesUsed = true
      },
      onChunk: (piece) => {
        if (controller.signal.aborted) return
        turn.answer += piece
        scrollAnswerToBottom()
      },
    })

    if (controller.signal.aborted) return
    turn.answer = turn.answer.replace(/^[\s\u200b]+/, '').trimEnd()
    if (turn.answer) {
      turn.status = 'done'
      persistCurrentSession()
    } else {
      turn.status = 'error'
      turn.error = t('search.webEmptyResult')
    }
  } catch (err) {
    if (err instanceof Error && err.name === 'AbortError') {
      if (turn.answer.trim()) {
        turn.status = 'done'
        persistCurrentSession()
      }
      return
    }
    console.error('[SearchPage] AI Agent 回答失败:', err)
    turn.error = err instanceof Error ? err.message : 'Unknown error'
    turn.status = 'error'
  } finally {
    if (webAbortController === controller) {
      webAbortController = null
    }
  }
}

async function startWebSearch() {
  const query = localQuery.value.trim()
  if (!query || !canAiChat.value) return

  showHistoryPanel.value = false
  clearCopiedTimers()
  answerHtmlCache.clear()
  currentSessionId.value = crypto.randomUUID()
  currentSessionCreatedAt.value = Date.now()
  followUpQuery.value = ''
  webTurns.value = [
    {
      id: crypto.randomUUID(),
      query,
      answer: '',
      status: 'thinking',
      searchState: 'none',
      notesUsed: false,
      useWebSearch: canWebSearch.value,
      steps: [],
      referencedNotes: [],
      error: '',
      copied: false,
    },
  ]
  focusFollowUpInput()
  await runWebTurn(0)
}

async function sendFollowUp() {
  const query = followUpQuery.value.trim()
  if (!query || !canAiChat.value || isWebBusy.value) return

  followUpQuery.value = ''
  nextTick(resizeFollowUpInput)

  webTurns.value.push({
    id: crypto.randomUUID(),
    query,
    answer: '',
    status: 'thinking',
    searchState: 'none',
    notesUsed: false,
    useWebSearch: Boolean(followUpWebSearch.value && canWebSearch.value),
    steps: [],
    referencedNotes: [],
    error: '',
    copied: false,
  })
  await runWebTurn(webTurns.value.length - 1)
}

async function retryTurn(turnIndex: number) {
  if (turnIndex < 0 || turnIndex >= webTurns.value.length) return
  await runWebTurn(turnIndex)
}

function handleFollowUpKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && !e.shiftKey) {
    if (e.isComposing || e.keyCode === 229) return
    e.preventDefault()
    void sendFollowUp()
  }
}

async function copyTurnAnswer(turn: WebChatTurn) {
  const text = turn.answer.trim()
  if (!text) return
  const ok = await copyText(text)
  if (!ok) return
  turn.copied = true
  const existing = copiedTimers.get(turn.id)
  if (existing) clearTimeout(existing)
  copiedTimers.set(turn.id, setTimeout(() => {
    turn.copied = false
    copiedTimers.delete(turn.id)
  }, 1600))
}

async function saveConversationAsNote() {
  const completed = webTurns.value.filter(turn => turn.answer.trim())
  if (completed.length === 0 || savingNote.value) return
  savingNote.value = true
  try {
    const firstQuery = completed[0].query.trim()
    const title = firstQuery.slice(0, 60) || t('search.webAnswerTitle')
    const content = completed.length === 1
      ? `# ${completed[0].query}\n\n${completed[0].answer.trim()}\n`
      : completed
          .map((turn, idx) =>
            idx === 0
              ? `# ${turn.query}\n\n${turn.answer.trim()}`
              : `## ${turn.query}\n\n${turn.answer.trim()}`
          )
          .join('\n\n---\n\n') + '\n'
    await noteStore.createNoteWithContent(title, content)
    emit('close')
  } finally {
    savingNote.value = false
  }
}

async function handleAnswerBodyClick(e: MouseEvent) {
  const target = e.target as HTMLElement | null
  if (!target) return

  const copyBtn = target.closest('.md-code-copy') as HTMLButtonElement | null
  if (copyBtn) {
    const code = copyBtn.parentElement?.querySelector('pre code')?.textContent ?? ''
    if (await copyText(code)) {
      copyBtn.classList.add('is-copied')
      setTimeout(() => copyBtn.classList.remove('is-copied'), 1500)
    }
    return
  }

  const link = target.closest('a[href]') as HTMLAnchorElement | null
  if (link) {
    const href = link.getAttribute('href')
    if (href && /^https?:\/\//i.test(href)) {
      e.preventDefault()
      try {
        await openUrl(href)
      } catch {
        window.open(href, '_blank', 'noopener,noreferrer')
      }
    }
  }
}

function handleCancel() {
  resetWebAnswer()
  localQuery.value = ''
  emit('close')
}

function handleKeydown(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    e.preventDefault()
    if (showHistoryPanel.value) {
      showHistoryPanel.value = false
      return
    }
    handleCancel()
    return
  }
  if (!isSearching.value || showHistoryPanel.value) return

  // 正在进行 AI 连续对话时，不拦截方向键和追问输入框内的回车
  if (showWebAnswer.value) {
    if (e.key === 'Enter' && document.activeElement === searchInput.value) {
      if (e.isComposing || e.keyCode === 229) return
      e.preventDefault()
      const first = webTurns.value[0]
      if (webTurns.value.length === 1 && first?.status === 'error') {
        void retryTurn(0)
      } else {
        focusFollowUpInput()
      }
    }
    return
  }

  if (e.key === 'ArrowDown') {
    e.preventDefault()
    moveActive(1)
    return
  }
  if (e.key === 'ArrowUp') {
    e.preventDefault()
    moveActive(-1)
    return
  }
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'g') {
    if (showSplitResults.value && previewMatchCount.value > 0) {
      e.preventDefault()
      stepPreviewMatch(e.shiftKey ? -1 : 1)
    }
    return
  }
  if (e.key === 'F3') {
    if (showSplitResults.value && previewMatchCount.value > 0) {
      e.preventDefault()
      stepPreviewMatch(e.shiftKey ? -1 : 1)
    }
    return
  }
  if (e.key === 'Enter') {
    if (e.isComposing || e.keyCode === 229) return
    const target = activeResult.value
    if (target) {
      e.preventDefault()
      openNote(target.note.id)
      return
    }
    if (canAiChat.value) {
      e.preventDefault()
      void startWebSearch()
    }
  }
}

watch(searchResults, () => {
  activeIndex.value = 0
  currentMatchIdx.value = 0
})

watch(
  [() => activeNote.value?.id, () => activeNote.value?.updatedAt, previewMode, localQuery, matchCase, wholeWord, useRegex],
  () => {
    currentMatchIdx.value = 0
    if (showSplitResults.value) {
      focusPreviewHit('instant')
    }
  }
)

watch(localQuery, () => {
  if (suppressQueryReset) return
  if (showHistoryPanel.value) {
    showHistoryPanel.value = false
  }
  if (webTurns.value.length > 0) {
    resetWebAnswer()
  }
})

onMounted(() => {
  searchInput.value?.focus()
  document.addEventListener('keydown', handleKeydown)
})

onUnmounted(() => {
  abortWebSearch()
  clearCopiedTimers()
  document.removeEventListener('keydown', handleKeydown)
})
</script>

<template>
  <div class="search-page" :class="{ 'is-idle': !isActiveLayout, 'is-split-mode': showSplitResults }">
    <div class="search-wrap">
      <!-- 搜索框 -->
      <div class="search-bar" :class="{ 'is-active': isActiveLayout, 'has-error': Boolean(compiledSearch.error) }">
        <i class="i-mdi-magnify search-icon"></i>
        <input
          ref="searchInput"
          v-model="localQuery"
          type="text"
          :placeholder="canAiChat ? $t('search.searchAllWithWeb') : $t('search.searchAll')"
          class="search-input"
        />
        <button v-if="localQuery" type="button" class="clear-btn" :title="$t('search.cancel')" @click="localQuery = ''">
          <i class="i-mdi-close"></i>
        </button>
        <div class="search-options">
          <button
            type="button"
            class="search-opt-btn"
            :class="{ 'is-active': matchCase }"
            :title="$t('search.matchCase')"
            @click="matchCase = !matchCase"
          >Cc</button>
          <button
            type="button"
            class="search-opt-btn"
            :class="{ 'is-active': wholeWord }"
            :title="$t('search.wholeWord')"
            @click="wholeWord = !wholeWord"
          >W</button>
          <button
            type="button"
            class="search-opt-btn"
            :class="{ 'is-active': useRegex, 'is-error': Boolean(compiledSearch.error) }"
            :title="compiledSearch.error || $t('search.useRegex')"
            @click="useRegex = !useRegex"
          >.*</button>
        </div>
        <button
          v-if="chatHistory.sessions.value.length > 0"
          type="button"
          class="history-toggle-btn"
          :class="{ 'is-active': showHistoryPanel }"
          :title="$t('search.chatHistory')"
          @click="toggleHistoryPanel"
        >
          <i class="i-mdi-history"></i>
        </button>
        <span v-if="!localQuery" class="esc-hint">esc</span>
      </div>

      <!-- 空闲态：有历史对话时在搜索框下方展示最近对话快捷入口 -->
      <div v-if="!isActiveLayout && recentSessions.length > 0" class="recent-history-card">
        <div class="recent-history-header">
          <span class="recent-history-title">
            <i class="i-mdi-history"></i>
            {{ $t('search.chatHistoryRecent') }}
          </span>
          <button
            v-if="chatHistory.sessions.value.length > recentSessions.length"
            type="button"
            class="recent-history-more"
            @click="showHistoryPanel = true"
          >
            {{ $t('search.chatHistoryViewAll') }} ({{ chatHistory.sessions.value.length }})
          </button>
        </div>
        <div class="recent-history-list">
          <div
            v-for="session in recentSessions"
            :key="session.id"
            class="history-row"
            @click="openHistorySession(session)"
          >
            <i class="i-mdi-chat-outline history-row-icon"></i>
            <span class="history-row-title">{{ session.title }}</span>
            <span class="history-row-meta">{{ $t('search.turnCount', { count: session.turns.length }) }} · {{ formatDate(session.updatedAt) }}</span>
            <button
              type="button"
              class="history-row-del"
              :title="$t('search.chatHistoryDelete')"
              @click.stop="removeHistorySession(session.id)"
            >
              <i class="i-mdi-close"></i>
            </button>
          </div>
        </div>
      </div>

      <!-- PyCharm 风格上下分栏：上为搜索命中的笔记列表，下为实时预览 -->
      <div
        v-if="showSplitResults"
        ref="splitContainerRef"
        class="search-split-panel"
        :class="{ 'is-resizing': isResizingSplit }"
      >
        <!-- 上半区：紧凑结果列表 -->
        <div
          ref="resultsPaneRef"
          class="split-results"
          :style="{ flexBasis: `${Math.round(splitRatio * 100)}%` }"
        >
          <div
            v-for="(item, index) in searchResults"
            :key="item.note.id"
            :data-idx="index"
            class="py-result-row"
            :class="{ 'is-active': index === activeIndex }"
            @click="selectResult(index)"
            @dblclick="openNote(item.note.id)"
          >
            <div class="py-row-main">
              <i v-if="item.note.isLocked" class="i-mdi-lock-outline py-row-lock"></i>
              <span
                class="py-row-title"
                v-html="highlightSnippet(item.note.title || $t('search.untitled'))"
              ></span>
              <span v-if="item.snippet" class="py-row-sep">—</span>
              <span
                v-if="item.snippet"
                class="py-row-snippet"
                v-html="highlightSnippet(item.snippet)"
              ></span>
            </div>
            <div class="py-row-right">
              <span class="py-row-path">{{ dirPathOf(item.note) }}</span>
              <span v-if="item.firstMatchLine > 0" class="py-row-line">{{ item.firstMatchLine }}</span>
              <span v-if="item.matchCount > 1" class="py-row-hits">{{ item.matchCount }}</span>
            </div>
          </div>
        </div>

        <!-- 可拖拽分隔条 -->
        <div
          class="split-resizer"
          @pointerdown="startSplitResize"
          @dblclick="resetSplitRatio"
        >
          <span class="split-resizer-grip"></span>
        </div>

        <!-- 下半区：选中笔记的实时预览 -->
        <div v-if="activeNote" class="split-preview">
          <div class="preview-header">
            <div class="preview-header-left" @dblclick="openNote(activeNote.id)">
              <i v-if="activeNote.isLocked" class="i-mdi-lock-outline preview-lock"></i>
              <span class="preview-note-title">{{ activeNote.title || $t('search.untitled') }}</span>
              <span class="preview-note-path">{{ dirPathOf(activeNote) }}</span>
              <span class="preview-note-date">{{ formatDate(activeNote.updatedAt) }}</span>
            </div>

            <div class="preview-header-actions">
              <div v-if="previewMatchCount > 0" class="preview-match-nav">
                <span class="preview-match-counter">{{ currentMatchIdx + 1 }} / {{ previewMatchCount }}</span>
                <button
                  type="button"
                  class="preview-icon-btn"
                  :title="$t('search.prevMatch')"
                  @click="stepPreviewMatch(-1)"
                >
                  <i class="i-mdi-chevron-up"></i>
                </button>
                <button
                  type="button"
                  class="preview-icon-btn"
                  :title="$t('search.nextMatch')"
                  @click="stepPreviewMatch(1)"
                >
                  <i class="i-mdi-chevron-down"></i>
                </button>
              </div>

              <div class="preview-mode-switch">
                <button
                  type="button"
                  class="preview-mode-btn"
                  :class="{ 'is-active': previewMode === 'rendered' }"
                  @click="previewMode = 'rendered'"
                >
                  {{ $t('search.previewRendered') }}
                </button>
                <button
                  type="button"
                  class="preview-mode-btn"
                  :class="{ 'is-active': previewMode === 'source' }"
                  @click="previewMode = 'source'"
                >
                  {{ $t('search.previewSource') }}
                </button>
              </div>

              <button
                type="button"
                class="preview-open-btn"
                @click="openNote(activeNote.id)"
              >
                <i class="i-mdi-open-in-new"></i>
                <span>{{ $t('search.openNote') }}</span>
              </button>
            </div>
          </div>

          <div ref="previewBodyRef" class="preview-body">
            <div v-if="!activeNote.content?.trim()" class="preview-empty">
              {{ $t('search.emptyContent') }}
            </div>

            <!-- 渲染预览模式 -->
            <div
              v-else-if="previewMode === 'rendered'"
              class="preview-markdown"
              @click="handleAnswerBodyClick"
              v-html="renderedPreviewData.html"
            ></div>

            <!-- 源码行号模式（PyCharm 风格） -->
            <div v-else class="preview-source">
              <div
                v-for="line in sourcePreviewData.lines"
                :key="line.lineNo"
                class="source-line"
                :class="{ 'is-match-line': line.hasMatch }"
              >
                <span class="source-gutter">{{ line.lineNo }}</span>
                <span class="source-code" v-html="line.html"></span>
              </div>
            </div>
          </div>
        </div>
      </div>

      <!-- 结果列表：历史面板、AI 对话或空结果时出现 -->
      <div v-else-if="isActiveLayout" ref="listRef" class="result-list">
        <!-- 对话历史面板 -->
        <div v-if="showHistoryPanel" class="history-panel">
          <div class="history-panel-header">
            <div class="history-panel-title">
              <i class="i-mdi-history"></i>
              <span>{{ $t('search.chatHistory') }}</span>
              <span class="history-panel-count">{{ $t('search.chatHistoryCount', { count: chatHistory.sessions.value.length }) }}</span>
            </div>
            <button
              v-if="chatHistory.sessions.value.length > 0"
              type="button"
              class="web-action-btn"
              @click="clearAllHistory"
            >
              <i class="i-mdi-delete-outline"></i>
              <span>{{ $t('search.chatHistoryClear') }}</span>
            </button>
          </div>

          <div v-if="chatHistory.sessions.value.length === 0" class="empty-state">
            <i class="i-mdi-history"></i>
            <p>{{ $t('search.chatHistoryEmpty') }}</p>
          </div>

          <div v-else class="history-panel-list">
            <div
              v-for="session in chatHistory.sessions.value"
              :key="session.id"
              class="history-card"
              :class="{ 'is-current': session.id === currentSessionId }"
              @click="openHistorySession(session)"
            >
              <div class="history-card-top">
                <span class="history-card-title">{{ session.title }}</span>
                <button
                  type="button"
                  class="history-row-del"
                  :title="$t('search.chatHistoryDelete')"
                  @click.stop="removeHistorySession(session.id)"
                >
                  <i class="i-mdi-close"></i>
                </button>
              </div>
              <div v-if="sessionPreview(session)" class="history-card-preview">
                {{ sessionPreview(session) }}
              </div>
              <div class="history-card-meta">
                <span>{{ $t('search.turnCount', { count: session.turns.length }) }}</span>
                <span class="meta-dot">·</span>
                <span>{{ formatDate(session.updatedAt) }}</span>
              </div>
            </div>
          </div>
        </div>

        <!-- AI 联网搜索与连续对话 -->
        <div v-else-if="showWebAnswer" class="web-chat-thread">
          <template v-for="(turn, idx) in webTurns" :key="turn.id">
            <!-- 追问轮次展示用户消息气泡（首轮问题已在顶部搜索框中展示） -->
            <div v-if="idx > 0" class="web-user-row">
              <div class="web-user-bubble">{{ turn.query }}</div>
            </div>

            <div class="web-answer-card">
              <div class="web-answer-header">
                <div class="web-answer-title">
                  <i class="i-mdi-robot-outline web-answer-icon"></i>
                  <span>{{ $t('search.webAnswerTitle') }}</span>
                  <span v-if="turn.status === 'thinking'" class="web-badge is-loading">
                    <i class="i-mdi-loading web-spin"></i>
                    {{ $t('search.webSearching') }}
                  </span>
                  <span v-else-if="turn.status === 'tool'" class="web-badge is-loading">
                    <i class="i-mdi-loading web-spin"></i>
                    {{ $t('search.agentUsingTool') }}
                  </span>
                  <span v-else-if="turn.status === 'streaming'" class="web-badge is-loading">
                    <i class="i-mdi-loading web-spin"></i>
                    {{ $t('search.webGenerating') }}
                  </span>
                  <span v-if="turn.notesUsed" class="web-badge is-notes">
                    {{ $t('search.webBadgeNotes') }}
                  </span>
                  <span v-if="turn.searchState === 'used'" class="web-badge is-used">
                    {{ $t('search.webBadgeUsed') }}
                  </span>
                  <span v-else-if="turn.searchState === 'empty'" class="web-badge is-muted">
                    {{ $t('search.webBadgeEmpty') }}
                  </span>
                  <span v-else-if="turn.searchState === 'failed'" class="web-badge is-warn">
                    {{ $t('search.webBadgeFailed') }}
                  </span>
                </div>

                <div class="web-answer-actions">
                  <button
                    v-if="turn.status === 'thinking' || turn.status === 'tool' || turn.status === 'streaming'"
                    type="button"
                    class="web-action-btn"
                    @click="stopWebSearch"
                  >
                    <i class="i-mdi-stop-circle-outline"></i>
                    <span>{{ $t('search.webStop') }}</span>
                  </button>
                  <template v-else>
                    <button
                      v-if="turn.answer"
                      type="button"
                      class="web-action-btn"
                      @click="copyTurnAnswer(turn)"
                    >
                      <i :class="turn.copied ? 'i-mdi-check' : 'i-mdi-content-copy'"></i>
                      <span>{{ turn.copied ? $t('search.webCopied') : $t('search.webCopy') }}</span>
                    </button>
                    <button
                      v-if="idx === webTurns.length - 1 && hasAnyWebAnswer"
                      type="button"
                      class="web-action-btn"
                      :disabled="savingNote"
                      @click="saveConversationAsNote"
                    >
                      <i class="i-mdi-note-plus-outline"></i>
                      <span>{{ webTurns.length > 1 ? $t('search.webSaveConversation') : $t('search.webSaveNote') }}</span>
                    </button>
                    <button
                      v-if="idx === webTurns.length - 1"
                      type="button"
                      class="web-action-btn"
                      @click="retryTurn(idx)"
                    >
                      <i class="i-mdi-refresh"></i>
                      <span>{{ $t('search.webRetry') }}</span>
                    </button>
                  </template>
                </div>
              </div>

              <!-- Agent 工具调用轨迹 -->
              <div v-if="turn.steps.length > 0" class="agent-steps">
                <div
                  v-for="step in turn.steps"
                  :key="step.id"
                  class="agent-step-chip"
                  :class="`is-${step.status}`"
                >
                  <i :class="toolStepIcon(step)"></i>
                  <span class="agent-step-label">{{ step.label }}</span>
                  <span v-if="step.summary" class="agent-step-summary">{{ step.summary }}</span>
                </div>
              </div>

              <div
                v-if="(turn.status === 'thinking' || turn.status === 'tool') && !turn.answer"
                class="web-answer-loading"
              >
                <i class="i-mdi-loading web-spin"></i>
                <span>{{ turn.status === 'tool' ? $t('search.agentUsingTool') : $t('search.webSearching') }}</span>
              </div>

              <div
                v-else-if="turn.status === 'error' && !turn.answer"
                class="web-answer-error"
              >
                <i class="i-mdi-alert-circle-outline"></i>
                <span>{{ turn.error }}</span>
              </div>

              <div
                v-else
                class="web-answer-body"
                :class="{ 'is-streaming': turn.status === 'streaming' }"
                @click="handleAnswerBodyClick"
                v-html="renderTurnHtml(turn)"
              ></div>

              <!-- 引用的本地笔记（点击直接打开） -->
              <div v-if="turn.referencedNotes.length > 0" class="agent-note-refs">
                <span class="agent-refs-label">{{ $t('search.agentReferencedNotes') }}</span>
                <button
                  v-for="noteRef in turn.referencedNotes"
                  :key="noteRef.id"
                  type="button"
                  class="agent-note-chip"
                  @click="openNote(noteRef.id)"
                >
                  <i class="i-mdi-note-text-outline"></i>
                  <span>{{ noteRef.title }}</span>
                </button>
              </div>
            </div>
          </template>
        </div>

        <div v-else class="empty-state">
          <i class="i-mdi-text-box-search-outline"></i>
          <p>{{ emptyText }}</p>
          <button
            v-if="canAiChat && !compiledSearch.error"
            type="button"
            class="web-search-trigger"
            @click="startWebSearch"
          >
            <i class="i-mdi-robot-outline"></i>
            <span>{{ canWebSearch ? $t('search.webSearchPrompt') : $t('search.agentPromptNoWeb') }}</span>
          </button>
        </div>
      </div>

      <!-- 连续对话追问输入框 -->
      <div v-if="showWebAnswer" class="web-chat-composer">
        <textarea
          ref="followUpInput"
          v-model="followUpQuery"
          rows="1"
          class="web-composer-input"
          :placeholder="$t('search.webFollowUpPlaceholder')"
          @input="resizeFollowUpInput"
          @keydown="handleFollowUpKeydown"
        ></textarea>
        <div class="web-composer-actions">
          <button
            v-if="canWebSearch"
            type="button"
            class="web-toggle-btn"
            :class="{ 'is-active': followUpWebSearch }"
            :title="$t('search.webToggleSearchHint')"
            @click="followUpWebSearch = !followUpWebSearch"
          >
            <i class="i-mdi-web"></i>
            <span>{{ $t('search.webToggleSearch') }}</span>
          </button>
          <button
            v-if="isWebBusy"
            type="button"
            class="web-send-btn is-stop"
            :title="$t('search.webStop')"
            @click="stopWebSearch"
          >
            <i class="i-mdi-stop"></i>
          </button>
          <button
            v-else
            type="button"
            class="web-send-btn"
            :disabled="!followUpQuery.trim()"
            :title="$t('search.webSend')"
            @click="sendFollowUp"
          >
            <i class="i-mdi-arrow-up"></i>
          </button>
        </div>
      </div>

      <!-- 底部提示 -->
      <div v-if="isActiveLayout" class="search-footer">
        <template v-if="showHistoryPanel">
          <span class="hint"><kbd>esc</kbd> {{ $t('search.hintClose') }}</span>
          <span class="result-count">{{ $t('search.chatHistoryCount', { count: chatHistory.sessions.value.length }) }}</span>
        </template>
        <template v-else-if="showWebAnswer">
          <span class="hint"><kbd>↵</kbd> {{ $t('search.hintFollowUp') }}</span>
          <span class="hint"><kbd>Shift</kbd><kbd>↵</kbd> {{ $t('search.hintNewline') }}</span>
          <span class="hint"><kbd>esc</kbd> {{ $t('search.hintClose') }}</span>
          <span v-if="webTurns.length > 1" class="result-count">{{ $t('search.turnCount', { count: webTurns.length }) }}</span>
        </template>
        <template v-else>
          <span v-if="searchResults.length" class="hint"><kbd>↑</kbd><kbd>↓</kbd> {{ $t('search.hintMove') }}</span>
          <span v-if="searchResults.length && previewMatchCount > 1" class="hint"><kbd>⌘</kbd><kbd>G</kbd> {{ $t('search.hintSwitchMatch') }}</span>
          <span v-if="searchResults.length" class="hint"><kbd>↵</kbd> {{ $t('search.hintOpen') }}</span>
          <span v-else-if="canAiChat && !compiledSearch.error" class="hint"><kbd>↵</kbd> {{ $t('search.hintWebSearch') }}</span>
          <span class="hint"><kbd>esc</kbd> {{ $t('search.hintClose') }}</span>
          <span v-if="searchResults.length" class="result-count">{{ $t('search.noteCount', { count: searchResults.length }) }}</span>
        </template>
      </div>
    </div>
  </div>
</template>

<style scoped>
/* ============================================
   全局搜索页 · 磨砂玻璃皮肤
   口径：整页透明露出原生 vibrancy，中间一块半透明玻璃面板；
   面板内部按「下沉槽位 / 悬停白雾」两级语言处理，不再用实色卡片。
   ============================================ */
.search-page {
  /* ---- 玻璃令牌（浅色） ---- */
  --sp-mesh:
    radial-gradient(70% 60% at 8% -8%, rgba(120, 160, 255, 0.34) 0%, transparent 72%),
    radial-gradient(65% 60% at 92% 2%, rgba(204, 148, 242, 0.28) 0%, transparent 70%),
    radial-gradient(85% 70% at 50% 112%, rgba(104, 204, 176, 0.3) 0%, transparent 70%),
    linear-gradient(160deg, rgba(230, 237, 251, 0.94) 0%, rgba(243, 233, 247, 0.92) 100%);
  --sp-panel-strong: rgba(255, 255, 255, 0.72);
  --sp-border: rgba(255, 255, 255, 0.7);
  --sp-line: rgba(0, 0, 0, 0.07);
  --sp-sunken: rgba(120, 120, 128, 0.11);
  --sp-row-hover: rgba(255, 255, 255, 0.46);
  --sp-mark: rgba(255, 214, 10, 0.42);
  --sp-blur: blur(30px) saturate(180%);

  flex: 1;
  min-height: 0;
  position: relative;
  display: flex;
  justify-content: center;
  padding: 0;
  overflow: hidden;
  /* 页底铺一层低饱和柔光雾（半透，原生 vibrancy 仍能透上来），
     卡片 blur 的才是「有内容可模糊」的背景，而不是一片白 */
  background: var(--sp-mesh);
  animation: fade-in var(--duration-normal) var(--ease-out);
}

/* 细密的霜面颗粒：白底上也能看出「磨砂」而不是纯色块 */
.search-page::before {
  content: '';
  position: absolute;
  inset: 0;
  pointer-events: none;
  opacity: 0.22;
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='160' height='160'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.8' numOctaves='3'/%3E%3CfeColorMatrix type='saturate' values='0'/%3E%3C/filter%3E%3Crect width='160' height='160' filter='url(%23n)' opacity='0.32'/%3E%3C/svg%3E");
  mix-blend-mode: multiply;
}

:global([data-theme='dark'] .search-page) {
  --sp-mesh:
    radial-gradient(70% 60% at 10% -5%, rgba(58, 104, 220, 0.3) 0%, transparent 72%),
    radial-gradient(65% 60% at 90% 5%, rgba(146, 84, 206, 0.22) 0%, transparent 70%),
    radial-gradient(80% 65% at 50% 110%, rgba(36, 148, 128, 0.2) 0%, transparent 70%),
    linear-gradient(165deg, rgba(20, 22, 28, 0.92) 0%, rgba(25, 21, 30, 0.9) 100%);
  --sp-panel-strong: rgba(255, 255, 255, 0.15);
  --sp-border: rgba(255, 255, 255, 0.16);
  --sp-line: rgba(255, 255, 255, 0.1);
  --sp-sunken: rgba(0, 0, 0, 0.16);
  --sp-row-hover: rgba(255, 255, 255, 0.1);
  --sp-mark: rgba(255, 214, 10, 0.28);
}

@keyframes fade-in {
  from {
    opacity: 0;
    transform: translateY(-4px);
  }
  to {
    opacity: 1;
    transform: none;
  }
}

/* ---- 内容列（整页就是一块玻璃，不再往里套卡片） ---- */
.search-wrap {
  display: flex;
  flex-direction: column;
  width: 100%;
  max-width: 960px;
  /* 顶部留出悬浮标题栏（40px + 8px 边距）的位置，避免搜索框被压住 */
  padding: 50px 18px 14px;
  transition: padding var(--duration-normal) var(--ease-out), max-width var(--duration-normal) var(--ease-out);
  box-sizing: border-box;
  overflow: hidden;
}

.search-page.is-idle .search-wrap {
  max-width: 740px;
}

/* ---- 搜索框（下沉槽位） ---- */
.search-bar {
  position: relative;
  display: flex;
  align-items: center;
  height: 44px;
  padding: 0 12px 0 14px;
  border-radius: 12px;
  border: 1px solid var(--sp-border);
  background: linear-gradient(165deg, var(--sp-panel-strong) 0%, color-mix(in srgb, var(--sp-panel-strong) 78%, transparent) 100%);
  -webkit-backdrop-filter: var(--sp-blur);
  backdrop-filter: var(--sp-blur);
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.04), 0 6px 18px rgba(0, 0, 0, 0.06),
    inset 0 1px 0 rgba(255, 255, 255, 0.6);
  transition: background var(--duration-fast) var(--ease-out),
    border-color var(--duration-fast) var(--ease-out),
    box-shadow var(--duration-fast) var(--ease-out);
}

.search-bar:focus-within {
  background: var(--sp-panel-strong);
  border-color: color-mix(in srgb, var(--color-primary) 55%, transparent);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--color-primary) 15%, transparent),
    inset 0 1px 0 rgba(255, 255, 255, 0.4);
}

.search-bar.has-error {
  border-color: rgba(239, 68, 68, 0.6);
  box-shadow: 0 0 0 3px rgba(239, 68, 68, 0.14);
}

/* PyCharm 风格搜索选项（Cc / W / .*） */
.search-options {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  margin: 0 6px;
  padding-left: 8px;
  border-left: 1px solid var(--sp-line);
  flex-shrink: 0;
}

.search-opt-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 24px;
  height: 24px;
  padding: 0 5px;
  border: 1px solid transparent;
  border-radius: 6px;
  background: transparent;
  color: var(--color-text-secondary);
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
  font-size: 11.5px;
  font-weight: 600;
  letter-spacing: -0.02em;
  cursor: pointer;
  user-select: none;
  transition: background var(--duration-fast) var(--ease-out),
    color var(--duration-fast) var(--ease-out),
    border-color var(--duration-fast) var(--ease-out);
}

.search-opt-btn:hover {
  background: var(--sp-row-hover);
  color: var(--color-text);
}

.search-opt-btn.is-active {
  background: color-mix(in srgb, var(--color-primary) 16%, transparent);
  border-color: color-mix(in srgb, var(--color-primary) 42%, transparent);
  color: var(--color-primary);
}

.search-opt-btn.is-error {
  background: rgba(239, 68, 68, 0.14);
  border-color: rgba(239, 68, 68, 0.45);
  color: #ef4444;
}

.search-icon {
  flex-shrink: 0;
  font-size: 20px;
  color: var(--color-text-secondary);
  margin-right: 10px;
}

.search-input {
  flex: 1;
  height: 100%;
  min-width: 0;
  border: none;
  outline: none;
  background: transparent;
  font-size: 16px;
  font-family: var(--font-sans);
  color: var(--color-text);
  letter-spacing: -0.01em;
}

.search-input::placeholder {
  color: var(--color-text-secondary);
  opacity: 0.85;
}

.clear-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  border: none;
  border-radius: 50%;
  background: color-mix(in srgb, var(--color-text-secondary) 20%, transparent);
  color: var(--color-text-secondary);
  cursor: pointer;
  font-size: 14px;
  transition: background var(--duration-fast) var(--ease-out);
}

.clear-btn:hover {
  background: color-mix(in srgb, var(--color-text-secondary) 32%, transparent);
}

.history-toggle-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  margin-right: 6px;
  border: 1px solid transparent;
  border-radius: 7px;
  background: transparent;
  color: var(--color-text-secondary);
  cursor: pointer;
  font-size: 16px;
  flex-shrink: 0;
  transition: background var(--duration-fast) var(--ease-out),
    color var(--duration-fast) var(--ease-out),
    border-color var(--duration-fast) var(--ease-out);
}

.history-toggle-btn:hover {
  background: var(--sp-row-hover);
  color: var(--color-text);
}

.history-toggle-btn.is-active {
  background: color-mix(in srgb, var(--color-primary) 14%, transparent);
  border-color: color-mix(in srgb, var(--color-primary) 35%, transparent);
  color: var(--color-primary);
}

/* ---- 空闲态最近对话卡片 & 完整历史面板 ---- */
.recent-history-card {
  margin-top: 14px;
  border-radius: 12px;
  border: 1px solid var(--sp-border);
  background: var(--sp-panel-strong);
  -webkit-backdrop-filter: var(--sp-blur);
  backdrop-filter: var(--sp-blur);
  box-shadow: 0 2px 12px rgba(0, 0, 0, 0.05), inset 0 1px 0 rgba(255, 255, 255, 0.5);
  overflow: hidden;
  animation: fade-in var(--duration-fast) var(--ease-out);
}

:global([data-theme='dark'] .recent-history-card) {
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.25), inset 0 1px 0 rgba(255, 255, 255, 0.08);
}

.recent-history-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 8px 12px;
  border-bottom: 1px solid var(--sp-line);
}

.recent-history-title {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--color-text-secondary);
}

.recent-history-title i {
  font-size: 14px;
}

.recent-history-more {
  border: none;
  background: transparent;
  padding: 2px 6px;
  border-radius: 6px;
  font-size: 11.5px;
  font-family: var(--font-sans);
  color: var(--color-primary);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out);
}

.recent-history-more:hover {
  background: color-mix(in srgb, var(--color-primary) 12%, transparent);
}

.recent-history-list {
  padding: 4px;
}

.history-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 7px 10px;
  border-radius: 8px;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out);
}

.history-row:hover {
  background: var(--sp-row-hover);
}

.history-row-icon {
  font-size: 14px;
  color: var(--color-primary);
  opacity: 0.85;
  flex-shrink: 0;
}

.history-row-title {
  flex: 1;
  min-width: 0;
  font-size: 13px;
  color: var(--color-text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.history-row-meta {
  flex-shrink: 0;
  font-size: 11px;
  color: var(--color-text-secondary);
  opacity: 0.8;
}

.history-row-del {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  border: none;
  border-radius: 5px;
  background: transparent;
  color: var(--color-text-secondary);
  cursor: pointer;
  font-size: 13px;
  opacity: 0;
  flex-shrink: 0;
  transition: opacity var(--duration-fast) var(--ease-out),
    background var(--duration-fast) var(--ease-out),
    color var(--duration-fast) var(--ease-out);
}

.history-row:hover .history-row-del,
.history-card:hover .history-row-del {
  opacity: 1;
}

.history-row-del:hover {
  background: var(--sp-sunken);
  color: #ef4444;
}

.history-panel {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 4px 2px 16px;
}

.history-panel-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 4px 6px 8px;
  border-bottom: 1px solid var(--sp-line);
}

.history-panel-title {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  font-weight: 600;
  color: var(--color-text);
}

.history-panel-title i {
  font-size: 16px;
  color: var(--color-primary);
}

.history-panel-count {
  font-size: 11.5px;
  font-weight: 400;
  color: var(--color-text-secondary);
}

.history-panel-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.history-card {
  padding: 10px 14px;
  border-radius: 11px;
  border: 1px solid var(--sp-border);
  background: var(--sp-panel-strong);
  -webkit-backdrop-filter: var(--sp-blur);
  backdrop-filter: var(--sp-blur);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out),
    border-color var(--duration-fast) var(--ease-out),
    transform var(--duration-fast) var(--ease-out);
}

.history-card:hover {
  background: color-mix(in srgb, var(--sp-panel-strong) 92%, var(--color-primary) 8%);
  border-color: color-mix(in srgb, var(--color-primary) 42%, transparent);
}

.history-card.is-current {
  border-color: color-mix(in srgb, var(--color-primary) 55%, transparent);
}

.history-card-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.history-card-title {
  font-size: 13.5px;
  font-weight: 600;
  color: var(--color-text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.history-card-preview {
  margin-top: 4px;
  font-size: 12.5px;
  line-height: 1.5;
  color: var(--color-text-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.history-card-meta {
  display: flex;
  align-items: center;
  gap: 5px;
  margin-top: 6px;
  font-size: 11px;
  color: var(--color-text-secondary);
  opacity: 0.8;
}

.esc-hint {
  flex-shrink: 0;
  font-size: 11px;
  letter-spacing: 0.04em;
  color: var(--color-text-secondary);
  opacity: 0.7;
  border: 1px solid var(--sp-line);
  border-radius: 5px;
  padding: 1px 5px;
  background: var(--sp-panel-strong);
}

.search-page.is-idle .search-wrap {
  justify-content: center;
  padding-top: 0;
  padding-bottom: 0;
}

.empty-state {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 10px;
  padding: 72px 0 0;
  color: var(--color-text-secondary);
  font-size: 13px;
  user-select: none;
}

.empty-state i {
  font-size: 22px;
  opacity: 0.5;
}

.empty-state p {
  margin: 0;
}

/* ---- 结果列表 ---- */
.result-list {
  flex: 1;
  min-height: 0;
  margin-top: 14px;
  overflow-y: auto;
  padding: 2px 0 10px;
  scroll-padding: 8px 0 10px;
  -webkit-mask-image: linear-gradient(to bottom, transparent 0, #000 10px, #000 calc(100% - 26px), transparent 100%);
  mask-image: linear-gradient(to bottom, transparent 0, #000 10px, #000 calc(100% - 26px), transparent 100%);
}

.result-item {
  padding: 10px 12px;
  border-bottom: 1px solid var(--sp-line);
  border-radius: var(--radius-md);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out),
    box-shadow var(--duration-fast) var(--ease-out);
}

.result-item.is-active {
  background: var(--sp-row-hover);
  box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.35), 0 1px 3px rgba(0, 0, 0, 0.04);
}

:global([data-theme='dark'] .result-item.is-active) {
  box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.07);
}

.result-title {
  font-size: 14px;
  font-weight: 600;
  color: var(--color-text);
  letter-spacing: -0.01em;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.result-preview {
  margin-top: 3px;
  font-size: var(--text-sm);
  line-height: 1.5;
  color: var(--color-text-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.result-meta {
  display: flex;
  align-items: center;
  gap: 4px;
  margin-top: 6px;
  font-size: 11px;
  color: var(--color-text-secondary);
  opacity: 0.85;
  min-height: 18px;
}

.meta-dir {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  max-width: 45%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.meta-dir i,
.meta-lock {
  font-size: 12px;
}

.meta-dot {
  opacity: 0.5;
}

.meta-date {
  flex-shrink: 0;
}

/* ---- 底部提示 ---- */
.search-footer {
  position: relative;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 14px;
  padding: 8px 6px 2px;
  border-top: 1px solid var(--sp-line);
  font-size: 11px;
  color: var(--color-text-secondary);
  opacity: 0.85;
  flex-shrink: 0;
}

.search-page.is-split-mode .search-footer {
  border-top: none;
  padding-top: 6px;
}

.hint {
  display: inline-flex;
  align-items: center;
  gap: 3px;
}

.hint kbd {
  font-family: var(--font-sans);
  font-size: 10px;
  line-height: 1;
  padding: 2px 4px;
  border: 1px solid var(--sp-line);
  border-radius: 3px;
  background: var(--sp-panel-strong);
}

.result-count {
  position: absolute;
  right: 6px;
}

/* 高亮关键词 */
.result-item :deep(mark) {
  background: var(--sp-mark);
  color: inherit;
  padding: 0 1px;
  border-radius: 2px;
}

/* 全应用液体玻璃：搜索页降低实色雾层，直接透出整窗原生 vibrancy 与棱镜折射 */
:global(html[data-liquid-glass='true'] .search-page) {
  --sp-mesh:
    radial-gradient(70% 60% at 8% -8%, rgba(120, 160, 255, 0.22) 0%, transparent 72%),
    radial-gradient(65% 60% at 92% 2%, rgba(204, 148, 242, 0.18) 0%, transparent 70%),
    radial-gradient(85% 70% at 50% 112%, rgba(104, 204, 176, 0.18) 0%, transparent 70%);
  --sp-panel-strong: rgba(255, 255, 255, 0.62);
  --sp-border: rgba(110, 145, 200, 0.3);
  --sp-row-hover: rgba(255, 255, 255, 0.42);
  --sp-blur: blur(var(--app-glass-blur, 28px)) saturate(var(--app-glass-sat, 205%));
}

:global(html[data-theme='dark'][data-liquid-glass='true'] .search-page) {
  --sp-mesh:
    radial-gradient(70% 60% at 10% -5%, rgba(58, 104, 220, 0.2) 0%, transparent 72%),
    radial-gradient(65% 60% at 90% 5%, rgba(146, 84, 206, 0.16) 0%, transparent 70%),
    radial-gradient(80% 65% at 50% 110%, rgba(36, 148, 128, 0.14) 0%, transparent 70%);
  --sp-panel-strong: rgba(34, 38, 48, 0.56);
  --sp-border: rgba(255, 255, 255, 0.16);
  --sp-row-hover: rgba(255, 255, 255, 0.09);
}

:global(html[data-liquid-glass='true'] .search-page .search-bar) {
  box-shadow:
    0 12px 30px -8px rgba(30, 52, 94, 0.16),
    inset 0 1.5px 0 rgba(255, 255, 255, 0.94);
}

:global(html[data-theme='dark'][data-liquid-glass='true'] .search-page .search-bar) {
  box-shadow:
    0 12px 32px -8px rgba(0, 0, 0, 0.5),
    inset 0 1px 0 rgba(255, 255, 255, 0.2);
}

/* ---- 空结果时的联网搜索引导按钮 ---- */
.web-search-trigger {
  margin-top: 6px;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 7px 14px;
  border-radius: 999px;
  border: 1px solid var(--sp-border);
  background: var(--sp-panel-strong);
  -webkit-backdrop-filter: var(--sp-blur);
  backdrop-filter: var(--sp-blur);
  color: var(--color-text);
  font-size: 12.5px;
  font-family: var(--font-sans);
  cursor: pointer;
  box-shadow: 0 2px 8px rgba(0, 0, 0, 0.05), inset 0 1px 0 rgba(255, 255, 255, 0.55);
  transition: background var(--duration-fast) var(--ease-out),
    border-color var(--duration-fast) var(--ease-out),
    transform var(--duration-fast) var(--ease-out);
}

.web-search-trigger i {
  font-size: 15px;
  color: var(--color-primary);
  opacity: 1;
}

.web-search-trigger:hover {
  border-color: color-mix(in srgb, var(--color-primary) 50%, transparent);
  background: color-mix(in srgb, var(--sp-panel-strong) 92%, var(--color-primary) 8%);
  transform: translateY(-1px);
}

/* ---- AI 联网回答玻璃卡片与连续对话 ---- */
.web-chat-thread {
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 4px 2px 16px;
}

.web-user-row {
  display: flex;
  justify-content: flex-end;
  padding-left: 48px;
}

.web-user-bubble {
  max-width: 100%;
  padding: 9px 14px;
  border-radius: 14px 14px 4px 14px;
  border: 1px solid color-mix(in srgb, var(--color-primary) 28%, var(--sp-border));
  background: color-mix(in srgb, var(--color-primary) 12%, var(--sp-panel-strong));
  -webkit-backdrop-filter: var(--sp-blur);
  backdrop-filter: var(--sp-blur);
  color: var(--color-text);
  font-size: 13.5px;
  line-height: 1.55;
  white-space: pre-wrap;
  word-break: break-word;
  user-select: text;
  box-shadow: 0 2px 8px rgba(0, 0, 0, 0.04), inset 0 1px 0 rgba(255, 255, 255, 0.4);
  animation: fade-in var(--duration-fast) var(--ease-out);
}

:global([data-theme='dark'] .web-user-bubble) {
  background: color-mix(in srgb, var(--color-primary) 22%, var(--sp-panel-strong));
  box-shadow: 0 2px 10px rgba(0, 0, 0, 0.2), inset 0 1px 0 rgba(255, 255, 255, 0.08);
}

.web-answer-card {
  margin: 0;
  border-radius: 12px;
  border: 1px solid var(--sp-border);
  background: var(--sp-panel-strong);
  -webkit-backdrop-filter: var(--sp-blur);
  backdrop-filter: var(--sp-blur);
  box-shadow: 0 2px 12px rgba(0, 0, 0, 0.05), inset 0 1px 0 rgba(255, 255, 255, 0.5);
  overflow: hidden;
  animation: fade-in var(--duration-fast) var(--ease-out);
}

/* ---- 连续对话追问输入栏 ---- */
.web-chat-composer {
  flex-shrink: 0;
  display: flex;
  align-items: flex-end;
  gap: 8px;
  margin: 6px 2px 8px;
  padding: 8px 10px 8px 14px;
  border-radius: 12px;
  border: 1px solid var(--sp-border);
  background: linear-gradient(165deg, var(--sp-panel-strong) 0%, color-mix(in srgb, var(--sp-panel-strong) 82%, transparent) 100%);
  -webkit-backdrop-filter: var(--sp-blur);
  backdrop-filter: var(--sp-blur);
  box-shadow: 0 2px 12px rgba(0, 0, 0, 0.06), inset 0 1px 0 rgba(255, 255, 255, 0.55);
  transition: background var(--duration-fast) var(--ease-out),
    border-color var(--duration-fast) var(--ease-out),
    box-shadow var(--duration-fast) var(--ease-out);
}

.web-chat-composer:focus-within {
  background: var(--sp-panel-strong);
  border-color: color-mix(in srgb, var(--color-primary) 55%, transparent);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--color-primary) 15%, transparent),
    inset 0 1px 0 rgba(255, 255, 255, 0.4);
}

:global([data-theme='dark'] .web-chat-composer) {
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.25), inset 0 1px 0 rgba(255, 255, 255, 0.08);
}

.web-composer-input {
  flex: 1;
  min-width: 0;
  min-height: 24px;
  max-height: 108px;
  padding: 3px 0;
  border: none;
  outline: none;
  resize: none;
  background: transparent;
  font-size: 14px;
  line-height: 1.5;
  font-family: var(--font-sans);
  color: var(--color-text);
  overflow-y: auto;
}

.web-composer-input::placeholder {
  color: var(--color-text-secondary);
  opacity: 0.85;
}

.web-composer-actions {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
}

.web-toggle-btn {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  height: 28px;
  padding: 0 9px;
  border: 1px solid var(--sp-line);
  border-radius: 999px;
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 11.5px;
  font-family: var(--font-sans);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out),
    color var(--duration-fast) var(--ease-out),
    border-color var(--duration-fast) var(--ease-out);
}

.web-toggle-btn i {
  font-size: 14px;
}

.web-toggle-btn:hover {
  background: var(--sp-row-hover);
  color: var(--color-text);
}

.web-toggle-btn.is-active {
  border-color: color-mix(in srgb, var(--color-primary) 42%, transparent);
  background: color-mix(in srgb, var(--color-primary) 13%, transparent);
  color: var(--color-primary);
}

.web-send-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  border: none;
  border-radius: 8px;
  background: var(--color-primary);
  color: #fff;
  font-size: 16px;
  cursor: pointer;
  transition: opacity var(--duration-fast) var(--ease-out),
    transform var(--duration-fast) var(--ease-out),
    background var(--duration-fast) var(--ease-out);
}

.web-send-btn:hover:not(:disabled) {
  opacity: 0.9;
  transform: translateY(-1px);
}

.web-send-btn:disabled {
  background: var(--sp-sunken);
  color: var(--color-text-secondary);
  opacity: 0.6;
  cursor: default;
}

.web-send-btn.is-stop {
  background: color-mix(in srgb, var(--color-text) 16%, transparent);
  color: var(--color-text);
}

:global([data-theme='dark'] .web-answer-card) {
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.25), inset 0 1px 0 rgba(255, 255, 255, 0.08);
}

.web-answer-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 10px 14px;
  border-bottom: 1px solid var(--sp-line);
  flex-wrap: wrap;
}

.web-answer-title {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  font-size: 13px;
  font-weight: 600;
  color: var(--color-text);
  min-width: 0;
}

.web-answer-icon {
  font-size: 16px;
  color: var(--color-primary);
  flex-shrink: 0;
}

.web-badge {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: 11px;
  font-weight: 500;
  padding: 2px 7px;
  border-radius: 999px;
  line-height: 1.3;
}

.web-badge.is-loading {
  background: color-mix(in srgb, var(--color-primary) 14%, transparent);
  color: var(--color-primary);
}

.web-badge.is-notes {
  background: color-mix(in srgb, var(--color-primary) 14%, transparent);
  color: var(--color-primary);
}

.web-badge.is-used {
  background: rgba(34, 197, 94, 0.14);
  color: #16a34a;
}

:global([data-theme='dark'] .web-badge.is-used) {
  color: #4ade80;
}

.web-badge.is-muted {
  background: var(--sp-sunken);
  color: var(--color-text-secondary);
}

.web-badge.is-warn {
  background: rgba(245, 158, 11, 0.16);
  color: #d97706;
}

:global([data-theme='dark'] .web-badge.is-warn) {
  color: #fbbf24;
}

.web-answer-actions {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
}

.web-action-btn {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 4px 9px;
  border: 1px solid var(--sp-line);
  border-radius: 7px;
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 11.5px;
  font-family: var(--font-sans);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out),
    color var(--duration-fast) var(--ease-out),
    border-color var(--duration-fast) var(--ease-out);
}

.web-action-btn:hover:not(:disabled) {
  background: var(--sp-row-hover);
  color: var(--color-text);
  border-color: var(--sp-border);
}

.web-action-btn:disabled {
  opacity: 0.5;
  cursor: default;
}

.web-action-btn i {
  font-size: 13.5px;
}

.web-answer-loading,
.web-answer-error {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 20px 16px;
  font-size: 13px;
  color: var(--color-text-secondary);
}

.web-answer-error {
  color: #ef4444;
}

.web-spin {
  display: inline-block;
  animation: web-spin 0.9s linear infinite;
}

@keyframes web-spin {
  from {
    transform: rotate(0deg);
  }
  to {
    transform: rotate(360deg);
  }
}

.web-answer-body {
  padding: 14px 16px 16px;
  font-size: 13.5px;
  line-height: 1.7;
  color: var(--color-text);
  user-select: text;
  word-break: break-word;
}

/* ---- Agent 工具调用轨迹与引用笔记 ---- */
.agent-steps {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  padding: 9px 14px;
  border-bottom: 1px solid var(--sp-line);
  background: color-mix(in srgb, var(--sp-sunken) 45%, transparent);
}

.agent-step-chip {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  max-width: 100%;
  padding: 3px 9px;
  border-radius: 999px;
  border: 1px solid var(--sp-line);
  background: var(--sp-panel-strong);
  font-size: 11.5px;
  color: var(--color-text-secondary);
  line-height: 1.35;
}

.agent-step-chip i {
  font-size: 13px;
  flex-shrink: 0;
  color: var(--color-primary);
}

.agent-step-chip.is-running {
  border-color: color-mix(in srgb, var(--color-primary) 35%, transparent);
  color: var(--color-text);
}

.agent-step-chip.is-error i {
  color: #ef4444;
}

.agent-step-label {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.agent-step-summary {
  flex-shrink: 0;
  opacity: 0.72;
  padding-left: 4px;
  border-left: 1px solid var(--sp-line);
}

.agent-note-refs {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  padding: 9px 14px 11px;
  border-top: 1px solid var(--sp-line);
}

.agent-refs-label {
  font-size: 11px;
  color: var(--color-text-secondary);
  opacity: 0.8;
  margin-right: 2px;
}

.agent-note-chip {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  max-width: 240px;
  padding: 3px 9px;
  border-radius: 7px;
  border: 1px solid var(--sp-line);
  background: transparent;
  color: var(--color-text);
  font-size: 11.5px;
  font-family: var(--font-sans);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out),
    border-color var(--duration-fast) var(--ease-out),
    color var(--duration-fast) var(--ease-out);
}

.agent-note-chip i {
  font-size: 13px;
  color: var(--color-primary);
  flex-shrink: 0;
}

.agent-note-chip span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.agent-note-chip:hover {
  background: var(--sp-row-hover);
  border-color: color-mix(in srgb, var(--color-primary) 45%, transparent);
  color: var(--color-primary);
}

.web-answer-body.is-streaming::after {
  content: '';
  display: inline-block;
  width: 6px;
  height: 14px;
  margin-left: 3px;
  vertical-align: -2px;
  border-radius: 1px;
  background: var(--color-primary);
  animation: web-blink 1s steps(2, start) infinite;
}

@keyframes web-blink {
  to {
    opacity: 0;
  }
}

.web-answer-body :deep(> *:first-child) {
  margin-top: 0;
}

.web-answer-body :deep(> *:last-child) {
  margin-bottom: 0;
}

.web-answer-body :deep(p) {
  margin: 0 0 10px;
}

.web-answer-body :deep(h1),
.web-answer-body :deep(h2),
.web-answer-body :deep(h3),
.web-answer-body :deep(h4) {
  margin: 14px 0 8px;
  font-weight: 600;
  line-height: 1.4;
}

.web-answer-body :deep(h1) {
  font-size: 16px;
}

.web-answer-body :deep(h2) {
  font-size: 15px;
}

.web-answer-body :deep(h3),
.web-answer-body :deep(h4) {
  font-size: 14px;
}

.web-answer-body :deep(ul),
.web-answer-body :deep(ol) {
  margin: 6px 0 10px;
  padding-left: 20px;
}

.web-answer-body :deep(li) {
  margin: 3px 0;
}

.web-answer-body :deep(a) {
  color: var(--color-primary);
  text-decoration: none;
}

.web-answer-body :deep(a:hover) {
  text-decoration: underline;
}

.web-answer-body :deep(blockquote) {
  margin: 8px 0 10px;
  padding: 6px 12px;
  border-left: 3px solid color-mix(in srgb, var(--color-primary) 60%, transparent);
  background: var(--sp-sunken);
  border-radius: 0 6px 6px 0;
  color: var(--color-text-secondary);
}

.web-answer-body :deep(code) {
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
  font-size: 12.5px;
  padding: 1px 5px;
  border-radius: 4px;
  background: var(--sp-sunken);
}

.web-answer-body :deep(.md-code-block) {
  position: relative;
  margin: 8px 0 10px;
}

.web-answer-body :deep(pre) {
  margin: 0;
  padding: 10px 12px;
  border-radius: 8px;
  background: var(--sp-sunken);
  overflow-x: auto;
  font-size: 12.5px;
  line-height: 1.55;
}

.web-answer-body :deep(pre code) {
  padding: 0;
  background: transparent;
}

.web-answer-body :deep(.md-code-copy) {
  position: absolute;
  top: 6px;
  right: 6px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  border: 1px solid var(--sp-line);
  border-radius: 6px;
  background: var(--sp-panel-strong);
  color: var(--color-text-secondary);
  cursor: pointer;
  opacity: 0;
  transition: opacity var(--duration-fast) var(--ease-out), color var(--duration-fast) var(--ease-out);
}

.web-answer-body :deep(.md-code-block:hover .md-code-copy),
.web-answer-body :deep(.md-code-copy.is-copied) {
  opacity: 1;
}

.web-answer-body :deep(.md-code-copy:hover) {
  color: var(--color-text);
}

.web-answer-body :deep(.md-code-copy-done) {
  display: none;
}

.web-answer-body :deep(.md-code-copy.is-copied .md-code-copy-idle) {
  display: none;
}

.web-answer-body :deep(.md-code-copy.is-copied .md-code-copy-done) {
  display: inline-flex;
  color: #16a34a;
}

.web-answer-body :deep(table) {
  width: 100%;
  border-collapse: collapse;
  margin: 8px 0 10px;
  font-size: 12.5px;
}

.web-answer-body :deep(th),
.web-answer-body :deep(td) {
  padding: 6px 10px;
  border: 1px solid var(--sp-line);
  text-align: left;
}

.web-answer-body :deep(th) {
  background: var(--sp-sunken);
  font-weight: 600;
}

.web-answer-body :deep(hr) {
  border: none;
  border-top: 1px solid var(--sp-line);
  margin: 12px 0;
}

/* ============================================
   PyCharm 风格上下分栏：上为结果列表卡片，下为实时预览卡片（中间留空分离）
   ============================================ */
.search-split-panel {
  flex: 1;
  min-height: 0;
  margin-top: 10px;
  margin-bottom: 4px;
  display: flex;
  flex-direction: column;
  overflow: visible;
}

.search-split-panel.is-resizing {
  user-select: none;
  cursor: row-resize;
}

/* ---- 上半区：独立圆角玻璃卡片（紧凑结果列表） ---- */
.split-results {
  flex: 0 0 38%;
  min-height: 92px;
  overflow-y: auto;
  padding: 5px;
  scroll-padding: 5px;
  border-radius: 12px;
  border: 1px solid var(--sp-border);
  background: var(--sp-panel-strong);
  -webkit-backdrop-filter: var(--sp-blur);
  backdrop-filter: var(--sp-blur);
  box-shadow: 0 4px 18px rgba(0, 0, 0, 0.05), inset 0 1px 0 rgba(255, 255, 255, 0.55);
}

:global([data-theme='dark'] .split-results) {
  box-shadow: 0 6px 24px rgba(0, 0, 0, 0.3), inset 0 1px 0 rgba(255, 255, 255, 0.08);
}

.py-result-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  height: 31px;
  padding: 0 10px;
  border-radius: 7px;
  cursor: pointer;
  user-select: none;
  transition: background 0.1s var(--ease-out);
}

.py-result-row:hover {
  background: var(--sp-row-hover);
}

.py-result-row.is-active {
  background: color-mix(in srgb, var(--color-primary) 86%, #1d4ed8);
  color: #fff;
}

.py-row-main {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 6px;
  overflow: hidden;
  white-space: nowrap;
  font-size: 13px;
  line-height: 1.4;
}

.py-row-lock {
  font-size: 12px;
  opacity: 0.75;
  flex-shrink: 0;
}

.py-row-title {
  flex-shrink: 0;
  max-width: 42%;
  font-weight: 600;
  color: var(--color-text);
  overflow: hidden;
  text-overflow: ellipsis;
}

.py-row-sep {
  flex-shrink: 0;
  opacity: 0.4;
  font-size: 11px;
}

.py-row-snippet {
  flex: 1;
  min-width: 0;
  font-size: 12.5px;
  color: var(--color-text-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
}

.py-row-right {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  gap: 7px;
  font-size: 11.5px;
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
}

.py-row-path {
  max-width: 160px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  opacity: 0.85;
}

.py-row-line {
  opacity: 0.72;
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
  font-size: 11px;
}

.py-row-hits {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 18px;
  height: 17px;
  padding: 0 5px;
  border-radius: 999px;
  background: var(--sp-sunken);
  font-size: 10.5px;
  font-weight: 600;
  color: var(--color-text-secondary);
}

.py-result-row :deep(mark) {
  background: var(--sp-mark);
  color: inherit;
  padding: 0 2px;
  border-radius: 3px;
}

/* 选中态（PyCharm 标志性高对比蓝条 + 亮黄命中高亮） */
.py-result-row.is-active .py-row-title,
.py-result-row.is-active .py-row-snippet,
.py-result-row.is-active .py-row-right,
.py-result-row.is-active .py-row-path,
.py-result-row.is-active .py-row-line {
  color: #fff;
}

.py-result-row.is-active .py-row-snippet {
  opacity: 0.92;
}

.py-result-row.is-active .py-row-path,
.py-result-row.is-active .py-row-line {
  opacity: 0.82;
}

.py-result-row.is-active .py-row-hits {
  background: rgba(255, 255, 255, 0.22);
  color: #fff;
}

.py-result-row.is-active :deep(mark) {
  background: rgba(250, 204, 21, 0.92);
  color: #1c1917;
  font-weight: 600;
}

/* ---- 可拖拽分隔间隙 ---- */
.split-resizer {
  position: relative;
  flex-shrink: 0;
  height: 12px;
  display: flex;
  align-items: center;
  justify-content: center;
  cursor: row-resize;
  background: transparent;
}

.split-resizer-grip {
  width: 36px;
  height: 3.5px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--color-text-secondary) 28%, transparent);
  transition: background var(--duration-fast) var(--ease-out), width var(--duration-fast) var(--ease-out);
}

.split-resizer:hover .split-resizer-grip,
.search-split-panel.is-resizing .split-resizer-grip {
  width: 52px;
  background: var(--color-primary);
}

/* ---- 下半区：独立圆角玻璃卡片（实时笔记预览） ---- */
.split-preview {
  flex: 1;
  min-height: 120px;
  display: flex;
  flex-direction: column;
  border-radius: 12px;
  border: 1px solid var(--sp-border);
  background: var(--sp-panel-strong);
  -webkit-backdrop-filter: var(--sp-blur);
  backdrop-filter: var(--sp-blur);
  box-shadow: 0 4px 18px rgba(0, 0, 0, 0.05), inset 0 1px 0 rgba(255, 255, 255, 0.55);
  overflow: hidden;
}

:global([data-theme='dark'] .split-preview) {
  box-shadow: 0 6px 24px rgba(0, 0, 0, 0.3), inset 0 1px 0 rgba(255, 255, 255, 0.08);
}

.preview-header {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  height: 36px;
  padding: 0 12px;
  border-bottom: 1px solid var(--sp-line);
  background: color-mix(in srgb, var(--sp-sunken) 52%, transparent);
}

.preview-header-left {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 7px;
  overflow: hidden;
  white-space: nowrap;
  user-select: none;
}

.preview-lock {
  font-size: 13px;
  color: var(--color-text-secondary);
  flex-shrink: 0;
}

.preview-note-title {
  font-size: 12.5px;
  font-weight: 600;
  color: var(--color-text);
  overflow: hidden;
  text-overflow: ellipsis;
}

.preview-note-path {
  font-size: 11.5px;
  color: var(--color-text-secondary);
  opacity: 0.85;
  overflow: hidden;
  text-overflow: ellipsis;
}

.preview-note-date {
  flex-shrink: 0;
  font-size: 11px;
  color: var(--color-text-secondary);
  opacity: 0.65;
}

.preview-header-actions {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  gap: 8px;
}

.preview-match-nav {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  padding: 0 4px 0 7px;
  height: 24px;
  border-radius: 6px;
  background: var(--sp-sunken);
  font-size: 11px;
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
}

.preview-match-counter {
  margin-right: 2px;
}

.preview-icon-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  border: none;
  border-radius: 4px;
  background: transparent;
  color: var(--color-text-secondary);
  cursor: pointer;
  font-size: 15px;
  transition: background var(--duration-fast) var(--ease-out), color var(--duration-fast) var(--ease-out);
}

.preview-icon-btn:hover {
  background: var(--sp-row-hover);
  color: var(--color-text);
}

.preview-mode-switch {
  display: inline-flex;
  align-items: center;
  padding: 2px;
  border-radius: 7px;
  background: var(--sp-sunken);
}

.preview-mode-btn {
  height: 20px;
  padding: 0 8px;
  border: none;
  border-radius: 5px;
  background: transparent;
  color: var(--color-text-secondary);
  font-size: 11px;
  font-family: var(--font-sans);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out), color var(--duration-fast) var(--ease-out);
}

.preview-mode-btn.is-active {
  background: var(--sp-panel-strong);
  color: var(--color-text);
  font-weight: 500;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08);
}

.preview-open-btn {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  height: 24px;
  padding: 0 9px;
  border: 1px solid color-mix(in srgb, var(--color-primary) 42%, transparent);
  border-radius: 6px;
  background: color-mix(in srgb, var(--color-primary) 13%, transparent);
  color: var(--color-primary);
  font-size: 11.5px;
  font-weight: 500;
  font-family: var(--font-sans);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease-out), color var(--duration-fast) var(--ease-out);
}

.preview-open-btn i {
  font-size: 13px;
}

.preview-open-btn:hover {
  background: var(--color-primary);
  color: #fff;
}

/* ---- 预览滚动内容区 ---- */
.preview-body {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  user-select: text;
}

.preview-empty {
  padding: 36px 16px;
  text-align: center;
  font-size: 12.5px;
  color: var(--color-text-secondary);
  opacity: 0.7;
}

/* 渲染 Markdown 预览 */
.preview-markdown {
  padding: 16px 20px 28px;
  font-size: 13.5px;
  line-height: 1.72;
  color: var(--color-text);
  word-break: break-word;
}

.preview-markdown :deep(> *:first-child) {
  margin-top: 0;
}

.preview-markdown :deep(> *:last-child) {
  margin-bottom: 0;
}

.preview-markdown :deep(p) {
  margin: 0 0 10px;
}

.preview-markdown :deep(h1),
.preview-markdown :deep(h2),
.preview-markdown :deep(h3),
.preview-markdown :deep(h4) {
  margin: 16px 0 8px;
  font-weight: 600;
  line-height: 1.4;
}

.preview-markdown :deep(h1) {
  font-size: 19px;
}

.preview-markdown :deep(h2) {
  font-size: 16px;
}

.preview-markdown :deep(h3) {
  font-size: 14.5px;
}

.preview-markdown :deep(ul),
.preview-markdown :deep(ol) {
  margin: 6px 0 10px;
  padding-left: 20px;
}

.preview-markdown :deep(ul.md-task-list) {
  list-style: none;
  padding-left: 2px;
}

.preview-markdown :deep(.md-task-item) {
  display: flex;
  align-items: baseline;
  gap: 6px;
}

.preview-markdown :deep(.md-task-item[data-checked='true']) {
  opacity: 0.65;
  text-decoration: line-through;
}

.preview-markdown :deep(li) {
  margin: 3px 0;
}

.preview-markdown :deep(a) {
  color: var(--color-primary);
  text-decoration: none;
}

.preview-markdown :deep(a:hover) {
  text-decoration: underline;
}

.preview-markdown :deep(img) {
  max-width: 100%;
  border-radius: 8px;
  margin: 6px 0;
}

.preview-markdown :deep(blockquote) {
  margin: 8px 0 10px;
  padding: 6px 12px;
  border-left: 3px solid color-mix(in srgb, var(--color-primary) 60%, transparent);
  background: var(--sp-sunken);
  border-radius: 0 6px 6px 0;
  color: var(--color-text-secondary);
}

.preview-markdown :deep(code) {
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
  font-size: 12.5px;
  padding: 1px 5px;
  border-radius: 4px;
  background: var(--sp-sunken);
}

.preview-markdown :deep(.md-code-block) {
  position: relative;
  margin: 8px 0 10px;
}

.preview-markdown :deep(pre) {
  margin: 0;
  padding: 10px 12px;
  border-radius: 8px;
  background: var(--sp-sunken);
  overflow-x: auto;
  font-size: 12.5px;
  line-height: 1.55;
}

.preview-markdown :deep(pre code) {
  padding: 0;
  background: transparent;
}

.preview-markdown :deep(.md-code-copy) {
  position: absolute;
  top: 6px;
  right: 6px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  border: 1px solid var(--sp-line);
  border-radius: 6px;
  background: var(--sp-panel-strong);
  color: var(--color-text-secondary);
  cursor: pointer;
  opacity: 0;
  transition: opacity var(--duration-fast) var(--ease-out), color var(--duration-fast) var(--ease-out);
}

.preview-markdown :deep(.md-code-block:hover .md-code-copy),
.preview-markdown :deep(.md-code-copy.is-copied) {
  opacity: 1;
}

.preview-markdown :deep(.md-code-copy-done) {
  display: none;
}

.preview-markdown :deep(.md-code-copy.is-copied .md-code-copy-idle) {
  display: none;
}

.preview-markdown :deep(.md-code-copy.is-copied .md-code-copy-done) {
  display: inline-flex;
  color: #16a34a;
}

.preview-markdown :deep(table) {
  width: 100%;
  border-collapse: collapse;
  margin: 8px 0 10px;
  font-size: 12.5px;
}

.preview-markdown :deep(th),
.preview-markdown :deep(td) {
  padding: 6px 10px;
  border: 1px solid var(--sp-line);
  text-align: left;
}

.preview-markdown :deep(th) {
  background: var(--sp-sunken);
  font-weight: 600;
}

.preview-markdown :deep(hr) {
  border: none;
  border-top: 1px solid var(--sp-line);
  margin: 12px 0;
}

/* 源码行号模式（PyCharm 编辑器风格） */
.preview-source {
  padding: 8px 0 18px;
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
  font-size: 12.5px;
  line-height: 1.65;
  color: var(--color-text);
}

.source-line {
  display: flex;
  align-items: flex-start;
  padding: 0 14px 0 0;
  min-height: 21px;
}

.source-line.is-match-line {
  background: color-mix(in srgb, var(--sp-mark) 24%, transparent);
}

.source-line.is-current-line {
  background: color-mix(in srgb, var(--color-primary) 16%, transparent);
}

.source-gutter {
  flex-shrink: 0;
  width: 44px;
  padding-right: 12px;
  text-align: right;
  font-size: 11.5px;
  color: var(--color-text-secondary);
  opacity: 0.58;
  user-select: none;
  font-variant-numeric: tabular-nums;
}

.source-line.is-current-line .source-gutter {
  color: var(--color-primary);
  opacity: 1;
  font-weight: 600;
}

.source-code {
  flex: 1;
  min-width: 0;
  white-space: pre-wrap;
  word-break: break-word;
}

/* 预览区命中高亮：普通命中为暖黄，当前焦点命中为高对比高亮 */
.preview-body :deep(mark.sp-hit) {
  background: var(--sp-mark);
  color: inherit;
  padding: 0 2px;
  border-radius: 3px;
}

.preview-body :deep(mark.sp-hit.is-current) {
  background: color-mix(in srgb, var(--color-primary) 34%, rgba(168, 85, 247, 0.35));
  outline: 1.5px solid color-mix(in srgb, var(--color-primary) 72%, transparent);
  color: var(--color-text);
  border-radius: 3px;
}

:global([data-theme='dark'] .preview-body mark.sp-hit.is-current) {
  background: color-mix(in srgb, var(--color-primary) 52%, rgba(168, 85, 247, 0.45));
  color: #fff;
}
</style>
