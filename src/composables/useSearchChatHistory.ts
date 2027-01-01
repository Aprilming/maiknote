import { ref, watch } from 'vue'
import { useWorkspaceStore } from '@/stores/workspaceStore'
import type { AgentNoteRef, AgentToolStep } from '@/composables/useSearchAgent'

export type SavedWebSearchState = 'none' | 'used' | 'empty' | 'failed'

export interface SavedAgentTurn {
  id: string
  query: string
  answer: string
  searchState: SavedWebSearchState
  notesUsed: boolean
  useWebSearch: boolean
  steps: AgentToolStep[]
  referencedNotes: AgentNoteRef[]
}

export interface SearchChatSession {
  id: string
  title: string
  createdAt: number
  updatedAt: number
  turns: SavedAgentTurn[]
}

const STORAGE_PREFIX = 'maiknote:searchAgentHistory'
const MAX_SESSIONS = 50

function storageKeyOf(workspaceId: string): string {
  return `${STORAGE_PREFIX}:${workspaceId || 'icloud'}`
}

function readSessions(workspaceId: string): SearchChatSession[] {
  try {
    const raw = localStorage.getItem(storageKeyOf(workspaceId))
    if (!raw) return []
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    return parsed
      .filter(
        (item): item is SearchChatSession =>
          Boolean(item && typeof item === 'object' && typeof item.id === 'string' && Array.isArray(item.turns))
      )
      .sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0))
      .slice(0, MAX_SESSIONS)
  } catch {
    return []
  }
}

function writeSessions(workspaceId: string, list: SearchChatSession[]): void {
  const key = storageKeyOf(workspaceId)
  let trimmed = list.slice(0, MAX_SESSIONS)
  while (trimmed.length >= 0) {
    try {
      localStorage.setItem(key, JSON.stringify(trimmed))
      return
    } catch {
      // 存储空间不足时裁剪最早的历史记录重试
      if (trimmed.length <= 1) return
      trimmed = trimmed.slice(0, Math.floor(trimmed.length * 0.75))
    }
  }
}

export function useSearchChatHistory() {
  const workspaceStore = useWorkspaceStore()
  const sessions = ref<SearchChatSession[]>(readSessions(workspaceStore.currentId))

  watch(
    () => workspaceStore.currentId,
    (newId) => {
      sessions.value = readSessions(newId)
    }
  )

  function saveSession(session: SearchChatSession): void {
    const wsId = workspaceStore.currentId
    const next = sessions.value.filter(s => s.id !== session.id)
    next.unshift(session)
    sessions.value = next.slice(0, MAX_SESSIONS)
    writeSessions(wsId, sessions.value)
  }

  function deleteSession(id: string): void {
    const wsId = workspaceStore.currentId
    sessions.value = sessions.value.filter(s => s.id !== id)
    writeSessions(wsId, sessions.value)
  }

  function clearSessions(): void {
    const wsId = workspaceStore.currentId
    sessions.value = []
    writeSessions(wsId, [])
  }

  return {
    sessions,
    saveSession,
    deleteSession,
    clearSessions,
  }
}
