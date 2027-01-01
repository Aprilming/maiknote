import { callBaiduSearch } from '@/composables/useBaiduSearch'
import {
  streamAiChat,
  type AiChatMessage,
  type AiToolCall,
  type AiToolDefinition,
} from '@/composables/useAiStream'
import type { Directory, Note } from '@/types/note'
import { directoryRelPath } from '@/utils/notePath'

export type AgentToolName = 'list_notes' | 'search_notes' | 'read_note' | 'web_search'

export interface AgentToolStep {
  id: string
  tool: AgentToolName | string
  label: string
  status: 'running' | 'done' | 'error'
  summary?: string
}

export interface AgentNoteRef {
  id: string
  title: string
}

export interface AgentHistoryTurn {
  query: string
  answer: string
}

export interface RunSearchAgentOptions {
  url: string
  apiKey: string
  model: string
  baiduSearchKey?: string
  enableWebSearch: boolean
  query: string
  history: AgentHistoryTurn[]
  notes: Note[]
  directories: Directory[]
  rootDirLabel: string
  signal?: AbortSignal
  onChunk: (chunk: string) => void
  onStepStart: (step: AgentToolStep) => void
  onStepUpdate: (stepId: string, patch: Partial<AgentToolStep>) => void
  onNoteReferenced: (ref: AgentNoteRef) => void
  onWebSearchUsed: (state: 'used' | 'empty' | 'failed') => void
  onNotesUsed: () => void
  onPhaseChange?: (phase: 'thinking' | 'tool' | 'streaming') => void
}

const MAX_AGENT_STEPS = 6
const MAX_NOTE_CONTENT_CHARS = 12000

function stripInlineBase64(md: string): string {
  return md.replace(/data:image\/[a-zA-Z0-9.+-]+;base64,[A-Za-z0-9+/=]+/g, '[inline-image]')
}

function plainPreview(md: string, maxLen = 120): string {
  return stripInlineBase64(md)
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, ' ')
    .replace(/!\{[^}]*\}\S*/g, ' ')
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/https?:\/\/\S+/g, ' ')
    .replace(/<\/?[a-zA-Z][^>]*>/g, ' ')
    .replace(/^\s{0,3}(#{1,6}|[-*+]|\d+[.)])\s+/gm, ' ')
    .replace(/[#*`_~|>]/g, '')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, maxLen)
}

function formatIsoDate(ts: number): string {
  const d = new Date(ts)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`
}

function getNoteDirPath(note: Note, directories: Directory[], rootDirLabel: string): string {
  if (!note.directoryId) return rootDirLabel
  return directoryRelPath(directories, note.directoryId) || rootDirLabel
}

function extractSnippet(text: string, keywords: string[], radius = 80): string {
  const clean = plainPreview(text, 20000)
  const lower = clean.toLowerCase()
  let bestIdx = -1
  for (const kw of keywords) {
    const idx = lower.indexOf(kw)
    if (idx !== -1 && (bestIdx === -1 || idx < bestIdx)) {
      bestIdx = idx
    }
  }
  if (bestIdx === -1) return clean.slice(0, radius * 2)
  const start = Math.max(0, bestIdx - radius)
  const end = Math.min(clean.length, bestIdx + radius)
  const prefix = start > 0 ? '…' : ''
  const suffix = end < clean.length ? '…' : ''
  return `${prefix}${clean.slice(start, end)}${suffix}`
}

function buildTools(allowWebSearch: boolean): AiToolDefinition[] {
  const tools: AiToolDefinition[] = [
    {
      type: 'function',
      function: {
        name: 'list_notes',
        description:
          '列出用户当前工作空间中的目录结构和笔记列表（包含 id、标题、目录、更新时间、置顶状态和简要预览）。当用户询问「有哪些笔记」「最近写了什么」「某个目录下有什么笔记」或「能否看到笔记」时调用。',
        parameters: {
          type: 'object',
          properties: {
            directory: {
              type: 'string',
              description: '可选，按目录名或路径关键词筛选，不传则返回全部目录的笔记',
            },
            limit: {
              type: 'number',
              description: '可选，返回笔记数量上限，默认 30，最大 100',
            },
            sortBy: {
              type: 'string',
              enum: ['updatedAt', 'createdAt', 'title'],
              description: '可选，排序方式，默认按更新时间 updatedAt 倒序',
            },
          },
        },
      },
    },
    {
      type: 'function',
      function: {
        name: 'search_notes',
        description:
          '按关键词在用户本地笔记的标题和正文中全文检索，返回最相关的笔记列表（含 id、标题、目录、匹配摘要）。需要定位包含特定主题或内容的笔记时调用。',
        parameters: {
          type: 'object',
          properties: {
            query: {
              type: 'string',
              description: '搜索关键词（多个关键词可用空格分隔）',
            },
            limit: {
              type: 'number',
              description: '可选，返回数量上限，默认 10，最大 30',
            },
          },
          required: ['query'],
        },
      },
    },
    {
      type: 'function',
      function: {
        name: 'read_note',
        description:
          '读取指定笔记的完整 Markdown 正文内容。可传入笔记 id（推荐）或标题 title。在需要详细阅读、总结、分析或引用笔记具体内容时调用。',
        parameters: {
          type: 'object',
          properties: {
            id: {
              type: 'string',
              description: '笔记 ID（可从 list_notes 或 search_notes 获取）',
            },
            title: {
              type: 'string',
              description: '笔记标题（当不知道 id 时使用）',
            },
          },
        },
      },
    },
  ]

  if (allowWebSearch) {
    tools.push({
      type: 'function',
      function: {
        name: 'web_search',
        description:
          '联网搜索互联网实时信息、新闻、公开资料或外部知识。仅在问题需要外部/最新信息且本地笔记无法覆盖时调用；普通寒暄或纯笔记问题不要调用。',
        parameters: {
          type: 'object',
          properties: {
            query: {
              type: 'string',
              description: '要搜索的精炼查询词',
            },
          },
          required: ['query'],
        },
      },
    })
  }

  return tools
}

function buildSystemPrompt(noteCount: number, allowWebSearch: boolean): string {
  const webTip = allowWebSearch
    ? '- 当问题涉及外部知识、实时资讯或需要结合网络资料对比时，可调用 `web_search` 联网检索；普通寒暄或纯本地笔记问题无需联网。'
    : '- 当前未开启联网搜索，请基于本地笔记工具与自身知识回答。'

  return [
    '你是 MaikNote 本地笔记应用内置的智能 AI Agent，支持多轮连续对话，并拥有读取用户当前工作空间本地笔记的工具能力。',
    `当前工作空间共有 ${noteCount} 篇有效笔记。`,
    '',
    '工作准则：',
    '- 当用户询问关于自己笔记的问题（如「你能看到我的笔记吗」「最近写了什么」「找一下关于某主题的笔记」「帮我总结某篇笔记」等），必须主动调用 `list_notes`、`search_notes` 或 `read_note` 获取真实数据后再回答，绝不要声称无法访问笔记。',
    '- 先用 `list_notes` 或 `search_notes` 定位目标笔记，需要细节时再调用 `read_note` 读取正文；必要时可连续调用多个工具。',
    webTip,
    '- 引用笔记内容时，请明确提及笔记标题（如《笔记标题》），忠实于笔记原文，不要编造不存在的笔记或事实。',
    '- 用清晰简洁的 Markdown 回答，使用与用户提问相同的语言。',
  ].join('\n')
}

function safeParseArgs(raw: string): Record<string, unknown> {
  if (!raw || !raw.trim()) return {}
  try {
    const parsed = JSON.parse(raw)
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : {}
  } catch {
    return {}
  }
}

function buildFallbackNoteContext(notes: Note[], directories: Directory[], rootDirLabel: string): string {
  const sorted = [...notes].sort((a, b) => b.updatedAt - a.updatedAt).slice(0, 30)
  if (sorted.length === 0) return '（当前工作空间暂无笔记）'
  const lines = sorted.map((n, idx) => {
    const dir = getNoteDirPath(n, directories, rootDirLabel)
    const preview = plainPreview(n.content, 80)
    return `${idx + 1}. 《${n.title || '无标题'}》[${dir}] (${formatIsoDate(n.updatedAt)})${preview ? `：${preview}` : ''}`
  })
  return `以下是用户最近更新的笔记列表（共 ${notes.length} 篇，展示前 ${sorted.length} 篇）：\n${lines.join('\n')}`
}

function isToolsUnsupportedError(err: unknown): boolean {
  const msg = (err instanceof Error ? err.message : String(err)).toLowerCase()
  return (
    msg.includes('tool')
    || msg.includes('function')
    || msg.includes('unsupported')
    || msg.includes('400')
  )
}

export async function runSearchAgent(options: RunSearchAgentOptions): Promise<string> {
  const {
    url,
    apiKey,
    model,
    baiduSearchKey,
    enableWebSearch,
    query,
    history,
    notes,
    directories,
    rootDirLabel,
    signal,
    onChunk,
    onStepStart,
    onStepUpdate,
    onNoteReferenced,
    onWebSearchUsed,
    onNotesUsed,
    onPhaseChange,
  } = options

  const allowWebSearch = Boolean(enableWebSearch && baiduSearchKey?.trim())
  const tools = buildTools(allowWebSearch)

  const messages: AiChatMessage[] = [
    {
      role: 'system',
      content: buildSystemPrompt(notes.length, allowWebSearch),
    },
  ]

  for (const prev of history) {
    if (!prev.answer.trim()) continue
    messages.push({ role: 'user', content: prev.query })
    messages.push({ role: 'assistant', content: prev.answer })
  }

  messages.push({ role: 'user', content: query })

  const executeToolCall = async (tc: AiToolCall): Promise<string> => {
    const name = tc.function.name
    const args = safeParseArgs(tc.function.arguments)
    const stepId = tc.id || crypto.randomUUID()

    if (name === 'list_notes') {
      const dirFilter = typeof args.directory === 'string' ? args.directory.trim() : ''
      const limit = Math.min(100, Math.max(1, Number(args.limit) || 30))
      const sortBy = args.sortBy === 'createdAt' || args.sortBy === 'title' ? args.sortBy : 'updatedAt'

      onStepStart({
        id: stepId,
        tool: 'list_notes',
        label: dirFilter ? `查看目录「${dirFilter}」下的笔记` : '查看笔记列表',
        status: 'running',
      })
      onNotesUsed()

      let filtered = notes
      if (dirFilter) {
        const kw = dirFilter.toLowerCase()
        filtered = notes.filter(n => getNoteDirPath(n, directories, rootDirLabel).toLowerCase().includes(kw))
      }

      const sorted = [...filtered].sort((a, b) => {
        if (sortBy === 'title') return (a.title || '').localeCompare(b.title || '')
        if (sortBy === 'createdAt') return b.createdAt - a.createdAt
        return b.updatedAt - a.updatedAt
      })

      const items = sorted.slice(0, limit).map(n => ({
        id: n.id,
        title: n.title || 'Untitled',
        directory: getNoteDirPath(n, directories, rootDirLabel),
        updatedAt: formatIsoDate(n.updatedAt),
        isPinned: n.isPinned,
        ...(n.tags?.length ? { tags: n.tags } : {}),
        preview: plainPreview(n.content, 100),
      }))

      const dirList = directories.map(d => ({
        id: d.id,
        path: directoryRelPath(directories, d.id) || d.name,
      }))

      onStepUpdate(stepId, {
        status: 'done',
        summary: `共 ${filtered.length} 篇${filtered.length > limit ? `（展示 ${limit} 篇）` : ''}`,
      })

      return JSON.stringify({
        totalNotes: notes.length,
        matchedCount: filtered.length,
        directories: dirList,
        notes: items,
      })
    }

    if (name === 'search_notes') {
      const searchQ = typeof args.query === 'string' ? args.query.trim() : ''
      const limit = Math.min(30, Math.max(1, Number(args.limit) || 10))

      onStepStart({
        id: stepId,
        tool: 'search_notes',
        label: searchQ ? `搜索笔记「${searchQ}」` : '搜索笔记',
        status: 'running',
      })
      onNotesUsed()

      if (!searchQ) {
        onStepUpdate(stepId, { status: 'done', summary: '关键词为空' })
        return JSON.stringify({ query: '', matches: [] })
      }

      const lowerQuery = searchQ.toLowerCase()
      const keywords = lowerQuery.split(/\s+/).filter(Boolean)

      const scored = notes
        .map(n => {
          const titleLower = (n.title || '').toLowerCase()
          const bodyLower = plainPreview(n.content, 20000).toLowerCase()
          let score = 0
          if (titleLower.includes(lowerQuery)) score += 10
          if (bodyLower.includes(lowerQuery)) score += 5
          for (const kw of keywords) {
            if (titleLower.includes(kw)) score += 4
            if (bodyLower.includes(kw)) score += 2
          }
          return { note: n, score }
        })
        .filter(item => item.score > 0)
        .sort((a, b) => b.score - a.score || b.note.updatedAt - a.note.updatedAt)
        .slice(0, limit)

      const matches = scored.map(({ note }) => ({
        id: note.id,
        title: note.title || 'Untitled',
        directory: getNoteDirPath(note, directories, rootDirLabel),
        updatedAt: formatIsoDate(note.updatedAt),
        snippet: extractSnippet(note.content, keywords),
      }))

      onStepUpdate(stepId, {
        status: 'done',
        summary: matches.length > 0 ? `找到 ${matches.length} 篇` : '未找到匹配笔记',
      })

      return JSON.stringify({ query: searchQ, count: matches.length, matches })
    }

    if (name === 'read_note') {
      const id = typeof args.id === 'string' ? args.id.trim() : ''
      const title = typeof args.title === 'string' ? args.title.trim() : ''

      onStepStart({
        id: stepId,
        tool: 'read_note',
        label: title ? `阅读笔记《${title}》` : '阅读笔记内容',
        status: 'running',
      })
      onNotesUsed()

      let target: Note | undefined
      if (id) {
        target = notes.find(n => n.id === id)
      }
      if (!target && title) {
        const lower = title.toLowerCase()
        target =
          notes.find(n => (n.title || '').trim().toLowerCase() === lower)
          ?? notes.find(n => (n.title || '').toLowerCase().includes(lower))
      }

      if (!target) {
        onStepUpdate(stepId, { status: 'error', summary: '未找到该笔记' })
        return JSON.stringify({ error: 'Note not found', id, title })
      }

      const displayTitle = target.title || 'Untitled'
      onNoteReferenced({ id: target.id, title: displayTitle })

      const cleaned = stripInlineBase64(target.content || '')
      const truncated = cleaned.length > MAX_NOTE_CONTENT_CHARS
      const content = truncated
        ? `${cleaned.slice(0, MAX_NOTE_CONTENT_CHARS)}\n\n[内容过长已截断，原文共 ${cleaned.length} 字符]`
        : cleaned

      onStepUpdate(stepId, {
        label: `阅读笔记《${displayTitle}》`,
        status: 'done',
        summary: `${cleaned.length} 字`,
      })

      return JSON.stringify({
        id: target.id,
        title: displayTitle,
        directory: getNoteDirPath(target, directories, rootDirLabel),
        createdAt: formatIsoDate(target.createdAt),
        updatedAt: formatIsoDate(target.updatedAt),
        tags: target.tags ?? [],
        content,
      })
    }

    if (name === 'web_search') {
      const searchQ = typeof args.query === 'string' ? args.query.trim() : ''
      onStepStart({
        id: stepId,
        tool: 'web_search',
        label: searchQ ? `联网搜索「${searchQ}」` : '联网搜索',
        status: 'running',
      })

      if (!allowWebSearch || !baiduSearchKey?.trim() || !searchQ) {
        onStepUpdate(stepId, { status: 'error', summary: '联网搜索不可用' })
        return JSON.stringify({ error: 'Web search is not enabled or query is empty' })
      }

      try {
        const result = await callBaiduSearch(searchQ, baiduSearchKey, {
          resource_type_filter: [{ type: 'web', top_k: 5 }],
        })
        if (signal?.aborted) {
          const aborted = new Error('aborted')
          aborted.name = 'AbortError'
          throw aborted
        }
        if (result.trim()) {
          onWebSearchUsed('used')
          onStepUpdate(stepId, { status: 'done', summary: '已获取网页结果' })
          return result
        }
        onWebSearchUsed('empty')
        onStepUpdate(stepId, { status: 'done', summary: '未命中网页' })
        return '未检索到相关网页结果。'
      } catch (err) {
        if (err instanceof Error && err.name === 'AbortError') throw err
        console.error('[SearchAgent] 百度联网搜索失败:', err)
        onWebSearchUsed('failed')
        onStepUpdate(stepId, { status: 'error', summary: '搜索失败' })
        return `联网搜索失败：${err instanceof Error ? err.message : 'Unknown error'}`
      }
    }

    onStepStart({
      id: stepId,
      tool: name,
      label: `调用工具 ${name}`,
      status: 'error',
      summary: '未知工具',
    })
    return JSON.stringify({ error: `Unknown tool: ${name}` })
  }

  let accumulatedOutput = ''

  const appendOutput = (piece: string) => {
    accumulatedOutput += piece
    onChunk(piece)
  }

  for (let step = 0; step < MAX_AGENT_STEPS; step++) {
    if (signal?.aborted) {
      const aborted = new Error('aborted')
      aborted.name = 'AbortError'
      throw aborted
    }

    const isLastStep = step === MAX_AGENT_STEPS - 1
    let receivedChunkThisStep = false
    onPhaseChange?.('thinking')

    let result
    try {
      result = await streamAiChat({
        url,
        apiKey,
        model,
        messages,
        tools: isLastStep ? undefined : tools,
        toolChoice: isLastStep ? undefined : 'auto',
        signal,
        onChunk: (piece) => {
          if (!receivedChunkThisStep) {
            receivedChunkThisStep = true
            onPhaseChange?.('streaming')
            if (accumulatedOutput.trim() && !accumulatedOutput.endsWith('\n\n')) {
              appendOutput('\n\n')
            }
          }
          appendOutput(piece)
        },
      })
    } catch (err) {
      // 某些模型/兼容接口不支持 tools 参数：在首轮无输出时降级为注入笔记目录的普通对话
      if (step === 0 && !accumulatedOutput && isToolsUnsupportedError(err)) {
        const fallbackMessages: AiChatMessage[] = [
          {
            role: 'system',
            content: `${buildSystemPrompt(notes.length, false)}\n\n${buildFallbackNoteContext(notes, directories, rootDirLabel)}`,
          },
          ...messages.slice(1),
        ]
        onNotesUsed()
        onPhaseChange?.('streaming')
        const fallbackResult = await streamAiChat({
          url,
          apiKey,
          model,
          messages: fallbackMessages,
          signal,
          onChunk: appendOutput,
        })
        return fallbackResult.content
      }
      throw err
    }

    if (result.toolCalls.length === 0 || isLastStep) {
      return accumulatedOutput
    }

    messages.push({
      role: 'assistant',
      content: result.content || null,
      tool_calls: result.toolCalls,
    })

    onPhaseChange?.('tool')
    for (const tc of result.toolCalls) {
      if (signal?.aborted) {
        const aborted = new Error('aborted')
        aborted.name = 'AbortError'
        throw aborted
      }
      const toolOutput = await executeToolCall(tc)
      messages.push({
        role: 'tool',
        tool_call_id: tc.id,
        name: tc.function.name,
        content: toolOutput,
      })
    }
  }

  return accumulatedOutput
}
