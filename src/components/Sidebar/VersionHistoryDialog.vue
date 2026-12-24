<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { useI18n } from 'vue-i18n'
import { confirmAction } from '@/composables/useConfirm'
import { useNoteStore } from '@/stores/noteStore'
import { useWorkspaceStore } from '@/stores/workspaceStore'

const props = defineProps<{
  workspaceId: string
  noteId: string
  path: string
  title: string
}>()

const emit = defineEmits<{
  (e: 'close'): void
}>()

interface HistoryItem {
  id: string
  path: string
  savedAt: number
  deviceId: string
  reason: string
  blob: string
  size: number
}

const { t } = useI18n()
const noteStore = useNoteStore()
const workspaceStore = useWorkspaceStore()
const items = ref<HistoryItem[]>([])
const loading = ref(true)
const error = ref('')
const restoringId = ref('')

function formatTime(ms: number): string {
  if (!ms) return ''
  return new Date(ms).toLocaleString()
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

async function load(): Promise<void> {
  loading.value = true
  error.value = ''
  try {
    items.value = await invoke<HistoryItem[]>('sync_history_list', {
      workspaceId: props.workspaceId,
      path: props.path,
    })
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

async function restore(item: HistoryItem): Promise<void> {
  const ok = await confirmAction({
    title: t('webdav.historyRestore'),
    message: t('webdav.historyRestoreConfirm', { time: formatTime(item.savedAt) }),
    confirmText: t('webdav.historyRestore'),
    cancelText: t('webdav.cancel'),
    danger: false,
  })
  if (!ok) return
  restoringId.value = item.id
  error.value = ''
  try {
    if (workspaceStore.currentId === props.workspaceId) await noteStore.flushPendingSave()
    await invoke('sync_history_restore', {
      workspaceId: props.workspaceId,
      path: props.path,
      versionId: item.id,
    })
    if (workspaceStore.currentId === props.workspaceId) {
      const keepId = noteStore.currentNoteId || props.noteId
      await noteStore.reload()
      if (keepId) noteStore.selectNote(keepId)
    }
    emit('close')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    restoringId.value = ''
  }
}

onMounted(load)
</script>

<template>
  <Teleport to="body">
    <div class="vh-mask" @mousedown.self="emit('close')">
      <div class="vh-dialog" role="dialog" aria-modal="true">
        <div class="vh-head">
          <div class="vh-title">{{ $t('webdav.historyTitle') }} · {{ title }}</div>
          <button class="vh-close" type="button" :aria-label="$t('webdav.cancel')" @click="emit('close')">
            <i class="i-mdi-close" />
          </button>
        </div>
        <div class="vh-body">
          <div v-if="loading" class="vh-empty">{{ $t('webdav.historyLoading') }}</div>
          <div v-else-if="error" class="vh-error">{{ error }}</div>
          <div v-else-if="!items.length" class="vh-empty">{{ $t('webdav.historyEmpty') }}</div>
          <div v-else class="vh-list">
            <div v-for="item in items" :key="item.id" class="vh-item">
              <div class="vh-info">
                <div class="vh-time">{{ formatTime(item.savedAt) }}</div>
                <div class="vh-meta">{{ item.reason }} · {{ formatSize(item.size) }}</div>
              </div>
              <button
                class="vh-btn"
                type="button"
                :disabled="!!restoringId"
                @click="restore(item)"
              >
                {{ restoringId === item.id ? $t('webdav.historyRestoring') : $t('webdav.historyRestore') }}
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.vh-mask {
  position: fixed;
  inset: 0;
  z-index: 3000;
  display: flex;
  align-items: center;
  justify-content: center;
  background: rgba(0, 0, 0, 0.28);
}
.vh-dialog {
  width: min(460px, 90vw);
  max-height: 70vh;
  display: flex;
  flex-direction: column;
  background: var(--color-background, #fff);
  border: 1px solid var(--color-border, #ddd);
  border-radius: 12px;
  box-shadow: var(--shadow-lg, 0 12px 40px rgba(0, 0, 0, 0.18));
  overflow: hidden;
}
.vh-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 14px 16px;
  border-bottom: 1px solid var(--color-border, #eee);
}
.vh-title { font-size: 14px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.vh-close { border: 0; background: transparent; color: inherit; cursor: pointer; font-size: 18px; padding: 2px 6px; }
.vh-body { padding: 8px 16px 16px; overflow-y: auto; }
.vh-empty, .vh-error { padding: 24px 0; text-align: center; font-size: 13px; opacity: 0.7; }
.vh-error { color: #d9534f; }
.vh-list { display: flex; flex-direction: column; }
.vh-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 0;
  border-bottom: 1px solid var(--color-border, #eee);
}
.vh-item:last-child { border-bottom: 0; }
.vh-info { min-width: 0; }
.vh-time { font-size: 13px; }
.vh-meta { margin-top: 2px; font-size: 11px; opacity: 0.6; }
.vh-btn {
  border: 1px solid var(--color-border, #ddd);
  background: transparent;
  color: inherit;
  border-radius: 6px;
  padding: 4px 10px;
  font-size: 12px;
  cursor: pointer;
  white-space: nowrap;
}
.vh-btn:disabled { opacity: 0.5; cursor: default; }
</style>
