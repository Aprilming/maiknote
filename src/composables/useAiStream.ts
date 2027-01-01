import { Channel, invoke } from '@tauri-apps/api/core'

export interface AiToolFunctionDefinition {
  name: string
  description: string
  parameters: Record<string, unknown>
}

export interface AiToolDefinition {
  type: 'function'
  function: AiToolFunctionDefinition
}

export interface AiToolCall {
  id: string
  type: 'function'
  function: {
    name: string
    arguments: string
  }
}

export interface AiChatMessage {
  role: 'system' | 'user' | 'assistant' | 'tool'
  content: string | null
  tool_calls?: AiToolCall[]
  tool_call_id?: string
  name?: string
}

export interface StreamAiChatOptions {
  url: string
  apiKey: string
  model: string
  messages: AiChatMessage[]
  tools?: AiToolDefinition[]
  toolChoice?: 'auto' | 'none' | 'required'
  temperature?: number
  maxTokens?: number
  signal?: AbortSignal
  onChunk?: (chunk: string) => void
}

export interface StreamAiChatResult {
  content: string
  toolCalls: AiToolCall[]
  finishReason: string | null
}

type AiStreamEvent =
  | { type: 'chunk'; data: string }
  | { type: 'done' }
  | { type: 'error'; message: string }

function isInTauri(): boolean {
  return typeof (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !== 'undefined'
}

/**
 * 流式调用 OpenAI 兼容的 Chat Completions 接口（支持 function calling / tool_calls）。
 * Tauri 环境下走 Rust 侧 `ai_chat_stream`（绕过 webview CORS），纯浏览器环境回退原生 fetch。
 */
export async function streamAiChat(options: StreamAiChatOptions): Promise<StreamAiChatResult> {
  const {
    url,
    apiKey,
    model,
    messages,
    tools,
    toolChoice,
    temperature = 0.7,
    maxTokens,
    signal,
    onChunk,
  } = options
  const inTauri = isInTauri()

  const requestBody: Record<string, unknown> = {
    model,
    messages,
    temperature,
    ...(maxTokens !== undefined ? { max_tokens: maxTokens } : {}),
    ...(tools && tools.length > 0 ? { tools, ...(toolChoice ? { tool_choice: toolChoice } : {}) } : {}),
    stream: true,
  }

  let sseBuffer = ''
  let fullContent = ''
  let finishReason: string | null = null
  const toolCallMap = new Map<number, AiToolCall>()

  const mergeToolCallDelta = (raw: Record<string, unknown>, fallbackIndex: number) => {
    const idx = typeof raw.index === 'number' ? raw.index : fallbackIndex
    let entry = toolCallMap.get(idx)
    if (!entry) {
      entry = {
        id: '',
        type: 'function',
        function: { name: '', arguments: '' },
      }
      toolCallMap.set(idx, entry)
    }
    if (typeof raw.id === 'string' && raw.id) {
      entry.id = raw.id
    }
    const fn = raw.function as { name?: unknown; arguments?: unknown } | undefined
    if (fn && typeof fn === 'object') {
      if (typeof fn.name === 'string' && fn.name) {
        entry.function.name += fn.name
      }
      if (typeof fn.arguments === 'string' && fn.arguments) {
        entry.function.arguments += fn.arguments
      }
    }
  }

  const consumeSseLine = (rawLine: string) => {
    const line = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine
    if (!line.startsWith('data:')) return
    const data = line.slice(5).trim()
    if (!data || data === '[DONE]') return
    try {
      const parsed = JSON.parse(data)
      const choice = parsed.choices?.[0]
      if (!choice) return

      if (typeof choice.finish_reason === 'string' && choice.finish_reason) {
        finishReason = choice.finish_reason
      }

      const piece = choice.delta?.content ?? choice.message?.content ?? choice.text
      if (typeof piece === 'string' && piece) {
        fullContent += piece
        onChunk?.(piece)
      }

      const deltaToolCalls = choice.delta?.tool_calls ?? choice.message?.tool_calls
      if (Array.isArray(deltaToolCalls)) {
        deltaToolCalls.forEach((tc: unknown, i: number) => {
          if (tc && typeof tc === 'object') {
            mergeToolCallDelta(tc as Record<string, unknown>, i)
          }
        })
      }
    } catch {
      // 单条事件解析失败跳过，不影响后续内容
    }
  }

  const appendChunk = (data: string) => {
    sseBuffer += data
    const lines = sseBuffer.split('\n')
    sseBuffer = lines.pop() ?? ''
    for (const line of lines) consumeSseLine(line)
  }

  const flushBuffer = () => {
    if (sseBuffer) {
      consumeSseLine(sseBuffer)
      sseBuffer = ''
    }
  }

  const buildResult = (): StreamAiChatResult => {
    const toolCalls = Array.from(toolCallMap.entries())
      .sort(([a], [b]) => a - b)
      .map(([idx, tc]) => ({
        id: tc.id || `call_${idx}_${crypto.randomUUID().slice(0, 8)}`,
        type: 'function' as const,
        function: {
          name: tc.function.name.trim(),
          arguments: tc.function.arguments,
        },
      }))
      .filter(tc => tc.function.name.length > 0)

    return {
      content: fullContent,
      toolCalls,
      finishReason,
    }
  }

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
          streamError = ev.message || 'API 错误'
        }
      }

      if (signal) {
        if (signal.aborted) {
          const aborted = new Error('aborted')
          aborted.name = 'AbortError'
          throw aborted
        }
        const cancelRequest = () => {
          void invoke('ai_chat_cancel', { requestId }).catch(() => {})
        }
        signal.addEventListener('abort', cancelRequest)
        detachAbort = () => signal.removeEventListener('abort', cancelRequest)
      }

      await invoke('ai_chat_stream', {
        requestId,
        url,
        apiKey,
        body: JSON.stringify(requestBody),
        onEvent: channel,
      })

      if (signal?.aborted) {
        const aborted = new Error('aborted')
        aborted.name = 'AbortError'
        throw aborted
      }
      if (streamError) {
        throw new Error(streamError)
      }
      flushBuffer()
      return buildResult()
    }

    const response = await fetch(url, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'Authorization': `Bearer ${apiKey}`,
      },
      body: JSON.stringify(requestBody),
      signal,
    })

    if (!response.ok) {
      const errText = await response.text().catch(() => '')
      throw new Error(`API 错误: ${response.status}${errText ? ` ${errText.slice(0, 160)}` : ''}`)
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
    appendChunk(decoder.decode())
    flushBuffer()
    return buildResult()
  } finally {
    detachAbort?.()
  }
}

function deriveModelsUrl(rawUrl: string): string {
  const parsed = new URL(rawUrl.trim())
  const trimmed = parsed.pathname.replace(/\/+$/, '')
  if (trimmed.endsWith('/chat/completions')) {
    parsed.pathname = `${trimmed.slice(0, -'/chat/completions'.length)}/models`
  } else if (trimmed.endsWith('/completions')) {
    parsed.pathname = `${trimmed.slice(0, -'/completions'.length)}/models`
  } else if (!trimmed.endsWith('/models')) {
    parsed.pathname = `${trimmed}/models`
  }
  parsed.search = ''
  parsed.hash = ''
  return parsed.toString()
}

/**
 * 获取模型列表（优先走 Rust `ai_list_models`，纯浏览器环境回退原生 fetch）
 */
export async function fetchAiModels(url: string, apiKey: string): Promise<string[]> {
  const trimmedUrl = url.trim()
  if (!trimmedUrl) {
    throw new Error('请先填写 API URL')
  }

  if (isInTauri()) {
    return await invoke<string[]>('ai_list_models', {
      url: trimmedUrl,
      apiKey: apiKey.trim(),
    })
  }

  const modelsUrl = deriveModelsUrl(trimmedUrl)
  const headers: Record<string, string> = { Accept: 'application/json' }
  if (apiKey.trim()) headers.Authorization = `Bearer ${apiKey.trim()}`

  const response = await fetch(modelsUrl, { method: 'GET', headers })
  if (!response.ok) {
    const errText = await response.text().catch(() => '')
    throw new Error(`HTTP ${response.status} ${errText.slice(0, 160)}`.trim())
  }

  const json = await response.json()
  const rawList = Array.isArray(json?.data)
    ? json.data
    : Array.isArray(json?.models)
      ? json.models
      : Array.isArray(json)
        ? json
        : []

  const models = Array.from(
    new Set(
      rawList
        .map((item: unknown) => {
          if (typeof item === 'string') return item.trim()
          if (item && typeof item === 'object') {
            const obj = item as { id?: unknown; name?: unknown }
            if (typeof obj.id === 'string') return obj.id.trim()
            if (typeof obj.name === 'string') return obj.name.trim()
          }
          return ''
        })
        .filter((s: string) => s.length > 0),
    ),
  ).sort() as string[]

  if (models.length === 0) {
    throw new Error('接口未返回可用模型列表')
  }
  return models
}

/**
 * 发送一条轻量对话请求测试 AI 配置（URL / Key / Model）是否可用
 */
export async function testAiConnection(options: {
  url: string
  apiKey: string
  model: string
  timeoutMs?: number
}): Promise<{ latencyMs: number; reply: string }> {
  const url = options.url.trim()
  const apiKey = options.apiKey.trim()
  const model = options.model.trim()
  if (!url || !apiKey || !model) {
    throw new Error('请先完整填写 API URL、API Key 和模型')
  }

  const controller = new AbortController()
  const timeoutMs = options.timeoutMs ?? 20000
  const timer = setTimeout(() => controller.abort(), timeoutMs)
  const startedAt = Date.now()
  let reply = ''

  try {
    await streamAiChat({
      url,
      apiKey,
      model,
      messages: [{ role: 'user', content: 'Hi, please reply with OK.' }],
      temperature: 0,
      maxTokens: 16,
      signal: controller.signal,
      onChunk: (piece) => {
        reply += piece
      },
    })
    const trimmed = reply.trim()
    if (!trimmed) {
      throw new Error('接口返回为空，请检查模型名称或接口地址')
    }
    return {
      latencyMs: Math.max(1, Date.now() - startedAt),
      reply: trimmed,
    }
  } catch (err) {
    if (err instanceof Error && err.name === 'AbortError') {
      throw new Error('连接超时，请检查网络或 API URL')
    }
    throw err
  } finally {
    clearTimeout(timer)
  }
}
