<template>
  <div class="webdav-settings">
    <!-- 1. 云同步总开关 ------------------------------------------------ -->
    <section class="wd-panel wd-hero">
      <div class="wd-item wd-item-row wd-master-row">
        <div class="wd-hero-left">
          <div class="wd-hero-icon" :class="masterDotClass">
            <i class="i-mdi-cloud-sync-outline" />
          </div>
          <div class="wd-head wd-head-col">
            <div class="wd-master-title">
              <span class="wd-name wd-name-lg">{{ $t('webdav.masterSwitch') }}</span>
              <span class="wd-pill" :class="masterDotClass">{{ masterStatusLabel }}</span>
            </div>
            <span class="wd-desc">{{ $t('webdav.masterSwitchDesc') }}</span>
          </div>
        </div>
        <button
          class="wd-switch wd-switch-lg"
          :class="{ on: config.enabled }"
          type="button"
          :aria-pressed="config.enabled"
          @click="onMasterToggle"
        >
          <span class="wd-knob" />
        </button>
      </div>

      <div v-if="config.enabled && !store.hasServer" class="wd-item wd-warn-row">
        <i class="i-mdi-alert-circle-outline" />
        <span class="wd-warn-text">{{ $t('webdav.needServerHint') }}</span>
      </div>

      <div v-if="needRootNotice" class="wd-item wd-warn-row">
        <i class="i-mdi-folder-alert-outline" />
        <span class="wd-warn-text">{{ needRootNotice }}</span>
        <button class="wd-btn wd-btn-xs wd-btn-primary" type="button" @click="onPickLocalRoot(true)">
          {{ $t('webdav.chooseFolder') }}
        </button>
      </div>

      <div v-if="store.pendingSpaces.length > 0" class="wd-item wd-warn-row">
        <i class="i-mdi-cloud-alert-outline" />
        <span class="wd-warn-text">
          {{ $t('webdav.pendingSpacesHint', { n: store.pendingSpaces.length, names: pendingNames }) }}
        </span>
        <button class="wd-btn wd-btn-xs wd-btn-primary" type="button" @click="onPickLocalRoot(true)">
          {{ $t('webdav.chooseFolderAndSync') }}
        </button>
      </div>

      <div class="wd-item wd-item-row wd-mode-row">
        <div class="wd-head wd-head-col">
          <span class="wd-name">{{ $t('webdav.syncMode') }}</span>
          <span class="wd-desc">
            {{ config.syncMode === 'auto' ? $t('webdav.syncModeAutoDesc') : $t('webdav.syncModeManualDesc') }}
          </span>
        </div>
        <div class="wd-segmented" role="radiogroup" :aria-label="$t('webdav.syncMode')">
          <button
            class="wd-seg-btn"
            :class="{ active: config.syncMode === 'manual' }"
            type="button"
            role="radio"
            :aria-checked="config.syncMode === 'manual'"
            @click="onSyncModeChange('manual')"
          >
            {{ $t('webdav.syncModeManual') }}
          </button>
          <button
            class="wd-seg-btn"
            :class="{ active: config.syncMode === 'auto' }"
            type="button"
            role="radio"
            :aria-checked="config.syncMode === 'auto'"
            @click="onSyncModeChange('auto')"
          >
            {{ $t('webdav.syncModeAuto') }}
          </button>
        </div>
      </div>

      <div v-if="store.isSyncEnabled" class="wd-item wd-item-row wd-master-bar">
        <span class="wd-sub">
          {{ $t('webdav.allSpacesCount', { n: workspaceStore.workspaces.length }) }}
          <template v-if="latestSyncText"> · {{ latestSyncText }}</template>
        </span>
        <button
          class="wd-btn wd-btn-sm wd-btn-primary"
          type="button"
          :disabled="sync.running.value"
          @click="onSyncAll"
        >
          <i v-if="sync.running.value" class="i-mdi-loading animate-spin" />
          {{ sync.running.value ? $t('webdav.syncing') : $t('webdav.syncAll') }}
        </button>
      </div>
    </section>

    <!-- 2. 云平台配置 ------------------------------------------------ -->
    <div class="settings-group-title">{{ $t('webdav.groupServer') }}</div>
    <section class="wd-panel">
      <div class="wd-item wd-form-block">
        <div class="wd-field">
          <label class="wd-label">{{ $t('webdav.serverUrl') }}</label>
          <input
            v-model="draftUrl"
            class="wd-input"
            type="text"
            spellcheck="false"
            autocomplete="off"
            :placeholder="$t('webdav.serverUrlPlaceholder')"
            @input="onDraftInput"
            @keydown.enter.prevent="onSaveServer"
          />
        </div>

        <div class="wd-grid-2">
          <div class="wd-field">
            <label class="wd-label">{{ $t('webdav.username') }}</label>
            <input
              v-model="draftUsername"
              class="wd-input"
              type="text"
              spellcheck="false"
              autocomplete="off"
              @input="onDraftInput"
              @keydown.enter.prevent="onSaveServer"
            />
          </div>
          <div class="wd-field">
            <label class="wd-label">{{ $t('webdav.password') }}</label>
            <div class="wd-password-wrap">
              <input
                v-model="draftPassword"
                class="wd-input wd-input-pwd"
                :type="showPassword ? 'text' : 'password'"
                autocomplete="off"
                :placeholder="$t('webdav.passwordPlaceholder')"
                @input="onDraftInput"
                @keydown.enter.prevent="onSaveServer"
              />
              <button
                class="wd-pwd-toggle"
                type="button"
                :title="showPassword ? $t('webdav.hidePassword') : $t('webdav.showPassword')"
                @click="showPassword = !showPassword"
              >
                <i :class="showPassword ? 'i-mdi-eye-off-outline' : 'i-mdi-eye-outline'" />
              </button>
            </div>
          </div>
        </div>

        <div class="wd-field">
          <label class="wd-label">{{ $t('webdav.localSyncRoot') }}</label>
          <div class="wd-dir-line">
            <input
              class="wd-input wd-input-sm"
              type="text"
              readonly
              :value="config.localSyncRoot"
              :placeholder="$t('webdav.localSyncRootPlaceholder')"
            />
            <button class="wd-btn wd-btn-sm" type="button" @click="onPickLocalRoot(false)">
              <i class="i-mdi-folder-open-outline" />{{ $t('webdav.chooseFolder') }}
            </button>
          </div>
          <p v-if="localRootError" class="wd-error">{{ localRootError }}</p>
          <p class="wd-desc">{{ $t('webdav.localSyncRootDesc') }}</p>
        </div>
      </div>

      <div class="wd-item wd-item-row wd-server-foot">
        <div class="wd-inline-toggle" role="switch" :aria-checked="draftInsecureTls" @click="onInsecureToggle">
          <button
            class="wd-switch wd-switch-sm"
            :class="{ on: draftInsecureTls }"
            type="button"
            tabindex="-1"
          >
            <span class="wd-knob" />
          </button>
          <span class="wd-sub">{{ $t('webdav.insecureTls') }}</span>
        </div>

        <div class="wd-test-inline">
          <span v-if="serverFootStatus" class="wd-status" :class="{ bad: serverFootStatusBad }">
            {{ serverFootStatus }}
          </span>
          <button class="wd-btn wd-btn-sm" type="button" :disabled="store.testing || saving" @click="onTest">
            <i v-if="store.testing" class="i-mdi-loading animate-spin" />
            {{ store.testing ? $t('webdav.testing') : $t('webdav.test') }}
          </button>
          <button
            class="wd-btn wd-btn-sm wd-btn-primary"
            type="button"
            :disabled="saving || !isDirty"
            @click="onSaveServer"
          >
            <i v-if="saving" class="i-mdi-loading animate-spin" />
            {{ saving ? $t('webdav.saving') : $t('webdav.save') }}
          </button>
        </div>
      </div>
    </section>

    <!-- 3. 全部工作空间 ------------------------------------------------ -->
    <div class="settings-group-title wd-group-head">
      <span>{{ $t('webdav.groupSpaces') }}</span>
      <span class="wd-sub">{{ $t('webdav.allSpacesCount', { n: workspaceStore.workspaces.length }) }}</span>
    </div>
    <section class="wd-panel">
      <div v-for="ws in workspaceStore.workspaces" :key="ws.id" class="wd-item wd-space">
        <div class="wd-space-row">
          <div class="wd-space-main">
            <div class="wd-head">
              <span class="wd-name">{{ ws.name }}</span>
              <span class="wd-badge">
                {{ ws.kind === 'icloud' ? $t('webdav.kindIcloud') : $t('webdav.kindCustom') }}
              </span>
              <span v-if="summaryOf(ws.id)" class="wd-summary">{{ summaryOf(ws.id) }}</span>
            </div>
            <div class="wd-space-meta">
              <span class="wd-sub">{{ lastSyncText(ws.id) }}</span>
              <span v-if="store.optionOf(ws.id).lastError" class="wd-error">
                · {{ store.optionOf(ws.id).lastError }}
              </span>
            </div>
          </div>

          <div class="wd-space-actions">
            <button
              class="wd-btn wd-btn-xs"
              type="button"
              :disabled="!store.isSyncEnabled || sync.running.value"
              @click="onSyncOne(ws)"
            >
              {{ sync.syncingSpaceId.value === ws.id ? $t('webdav.syncing') : $t('webdav.syncNow') }}
            </button>
            <button
              class="wd-icon-btn"
              type="button"
              :title="expandedAdvanced === ws.id ? $t('webdav.hideAdvanced') : $t('webdav.advanced')"
              @click="toggleAdvanced(ws.id)"
            >
              <i :class="expandedAdvanced === ws.id ? 'i-mdi-chevron-up' : 'i-mdi-dots-horizontal'" />
            </button>
          </div>
        </div>

        <div v-if="isBusy(ws.id)" class="wd-progress">
          <div class="wd-progress-track">
            <span class="wd-progress-fill" :style="{ width: progressPercent(ws.id) }" />
          </div>
          <span class="wd-progress-text">{{ progressText(ws.id) }}</span>
        </div>

        <div v-if="expandedAdvanced === ws.id" class="wd-advanced">
          <div class="wd-dir-line">
            <span class="wd-sub">{{ $t('webdav.remoteDir') }}</span>
            <input
              class="wd-input wd-input-sm"
              type="text"
              spellcheck="false"
              :value="store.optionOf(ws.id).remoteDir || store.defaultRemoteDir(ws)"
              :disabled="!store.isSyncEnabled"
              @change="onRemoteDirChange(ws, $event)"
            />
          </div>

          <div class="wd-force-line">
            <button
              class="wd-btn wd-btn-xs"
              type="button"
              :disabled="!store.isSyncEnabled || sync.running.value"
              @click="askForce(ws, 'push')"
            >
              <i class="i-mdi-cloud-upload-outline" />{{ $t('webdav.forcePush') }}
            </button>
            <button
              class="wd-btn wd-btn-xs"
              type="button"
              :disabled="!store.isSyncEnabled || sync.running.value"
              @click="askForce(ws, 'pull')"
            >
              <i class="i-mdi-cloud-download-outline" />{{ $t('webdav.forcePull') }}
            </button>
            <button
              class="wd-btn wd-btn-xs wd-btn-danger"
              type="button"
              :disabled="!store.isSyncEnabled || sync.running.value"
              @click="askForce(ws, 'wipe')"
            >
              <i class="i-mdi-delete-sweep-outline" />{{ $t('webdav.forceWipe') }}
            </button>
          </div>

          <div v-if="pendingForce && pendingForce.spaceId === ws.id" class="wd-confirm">
            <span class="wd-confirm-text">{{ confirmText(ws, pendingForce.mode) }}</span>
            <span class="wd-spacer" />
            <button class="wd-btn wd-btn-xs wd-btn-danger" type="button" @click="confirmForce(ws)">
              {{ $t('webdav.confirmDo') }}
            </button>
            <button class="wd-btn wd-btn-xs" type="button" @click="cancelForce">
              {{ $t('webdav.confirmCancel') }}
            </button>
          </div>
        </div>
      </div>
    </section>

    <!-- 4. 同步规则（可折叠，不占版面） -------------------------------- -->
    <section class="wd-panel">
      <button class="wd-collapse-head" type="button" @click="showPolicy = !showPolicy">
        <span class="wd-sub">{{ $t('webdav.groupPolicy') }}</span>
        <i :class="showPolicy ? 'i-mdi-chevron-up' : 'i-mdi-chevron-down'" />
      </button>
      <div v-if="showPolicy" class="wd-policy">
        <p class="wd-desc"><i class="i-mdi-cloud-sync-outline" />{{ $t('webdav.policyAuto') }}</p>
        <p class="wd-desc"><i class="i-mdi-source-branch" />{{ $t('webdav.policyConflict') }}</p>
        <p class="wd-desc"><i class="i-mdi-content-save-outline" />{{ $t('webdav.policySave') }}</p>
        <p class="wd-desc"><i class="i-mdi-delete-outline" />{{ $t('webdav.policyDelete') }}</p>
        <p class="wd-desc"><i class="i-mdi-swap-horizontal" />{{ $t('webdav.policyForce') }}</p>
      </div>
    </section>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import type { Workspace } from '@/stores/workspaceStore'
import { useWebdavStore } from '@/stores/webdavStore'
import { useWorkspaceStore } from '@/stores/workspaceStore'
import { useWebdavSync } from '@/composables/useWebdavSync'
import { type WebdavForceMode, type WebdavSyncMode } from '@/types/webdav'

const { t, locale } = useI18n()
const store = useWebdavStore()
const workspaceStore = useWorkspaceStore()
const sync = useWebdavSync()

const config = computed(() => store.config)
const testFailed = computed(() => !!store.testResult && !store.testResult.includes(t('webdav.testOk')))
const expandedAdvanced = ref<string | null>(null)
const showPolicy = ref(false)
const localRootError = ref('')
const needRootNotice = ref('')

// 服务器表单使用本地草稿态，避免后台同步刷新 store.config 时把正在编辑的账号密码覆盖回去
const draftUrl = ref(store.config.url)
const draftUsername = ref(store.config.username)
const draftPassword = ref(store.password)
const draftInsecureTls = ref(store.config.insecureTls)
const showPassword = ref(false)
const userTouched = ref(false)
const saving = ref(false)
const saveNotice = ref('')
const saveError = ref('')
let saveNoticeTimer: ReturnType<typeof setTimeout> | null = null

const isDirty = computed(() =>
  draftUrl.value.trim() !== config.value.url.trim()
  || draftUsername.value.trim() !== config.value.username.trim()
  || draftPassword.value !== store.password
  || draftInsecureTls.value !== config.value.insecureTls
)

const serverFootStatus = computed(() => {
  if (saveError.value) return saveError.value
  if (saveNotice.value) return saveNotice.value
  return store.testResult
})

const serverFootStatusBad = computed(() => {
  if (saveError.value) return true
  if (saveNotice.value) return false
  return testFailed.value
})

function syncDraftFromStore() {
  draftUrl.value = store.config.url
  draftUsername.value = store.config.username
  draftPassword.value = store.password
  draftInsecureTls.value = store.config.insecureTls
}

function onDraftInput() {
  userTouched.value = true
  saveNotice.value = ''
  saveError.value = ''
}

const pendingNames = computed(() => store.pendingSpaces.map(s => s.name).join('、'))

const masterDotClass = computed(() => {
  if (!config.value.enabled) return 'off'
  if (!store.hasServer) return 'warn'
  if (sync.running.value) return 'syncing'
  return 'on'
})

const masterStatusLabel = computed(() => {
  if (!config.value.enabled) return t('webdav.statusOff')
  if (!store.hasServer) return t('webdav.statusNeedServer')
  if (sync.running.value) return t('webdav.syncing')
  return t('webdav.statusOn')
})

const latestSyncText = computed(() => {
  let latest = 0
  for (const ws of workspaceStore.workspaces) {
    const stamp = store.optionOf(ws.id).lastSyncAt
    if (stamp > latest) latest = stamp
  }
  if (!latest) return ''
  return formatSyncTime(latest)
})

onMounted(async () => {
  await store.initialize()
  if (!userTouched.value) {
    syncDraftFromStore()
  }
  void sync.initProgressListener()
})

onUnmounted(() => {
  if (saveNoticeTimer) {
    clearTimeout(saveNoticeTimer)
    saveNoticeTimer = null
  }
})

function formatSyncTime(stamp: number): string {
  const ms = stamp < 1e12 ? stamp * 1000 : stamp
  const when = new Date(ms).toLocaleString(locale.value)
  return t('webdav.lastSync', { time: when })
}

function valueOf(event: Event): string {
  return (event.target as HTMLInputElement).value
}

async function onMasterToggle() {
  const next = !config.value.enabled
  needRootNotice.value = ''
  localRootError.value = ''
  if (next && !store.hasLocalSyncRoot) {
    try {
      const picked = await store.pickLocalSyncRoot(t('webdav.chooseFolderTitle'))
      if (!picked) {
        needRootNotice.value = t('webdav.needLocalRootHint')
        return
      }
    } catch (e) {
      localRootError.value = e instanceof Error ? e.message : String(e)
      return
    }
  }
  await store.setMasterEnabled(next)
  if (next && store.hasServer && store.isAutoSync) {
    void sync.syncAll()
  }
}

async function onSyncModeChange(mode: WebdavSyncMode) {
  await store.setSyncMode(mode)
}

async function onPickLocalRoot(enableAndSync: boolean) {
  localRootError.value = ''
  try {
    const picked = await store.pickLocalSyncRoot(t('webdav.chooseFolderTitle'))
    if (!picked) return
    needRootNotice.value = ''
    if (enableAndSync && !config.value.enabled) {
      await store.setMasterEnabled(true)
    }
    if (store.isSyncEnabled) {
      void sync.syncAll()
    }
  } catch (e) {
    localRootError.value = e instanceof Error ? e.message : String(e)
  }
}

function onInsecureToggle() {
  userTouched.value = true
  saveNotice.value = ''
  saveError.value = ''
  draftInsecureTls.value = !draftInsecureTls.value
}

async function onSaveServer() {
  if (saving.value || !isDirty.value) return
  saving.value = true
  saveNotice.value = ''
  saveError.value = ''
  try {
    await store.saveServerConfig({
      url: draftUrl.value,
      username: draftUsername.value,
      password: draftPassword.value,
      insecureTls: draftInsecureTls.value,
    })
    userTouched.value = false
    syncDraftFromStore()
    saveNotice.value = t('webdav.saved')
    if (saveNoticeTimer) clearTimeout(saveNoticeTimer)
    saveNoticeTimer = setTimeout(() => {
      saveNotice.value = ''
      saveNoticeTimer = null
    }, 2500)
  } catch (e) {
    saveError.value = e instanceof Error ? e.message : String(e)
  } finally {
    saving.value = false
  }
}

async function onTest() {
  saveNotice.value = ''
  saveError.value = ''
  try {
    await store.testConnection({
      url: draftUrl.value,
      username: draftUsername.value,
      password: draftPassword.value,
      insecureTls: draftInsecureTls.value,
    })
  } catch {
    // 错误信息已经在 store.testResult 里
  }
}

async function onRemoteDirChange(ws: Workspace, event: Event) {
  const raw = valueOf(event).trim()
  await store.setRemoteDir(ws.id, raw || store.defaultRemoteDir(ws))
}

async function onSyncOne(ws: Workspace) {
  await sync.syncSpace(ws, { skipDownload: sync.currentNoteRelPath() })
}

async function onSyncAll() {
  await sync.syncAll()
}

function toggleAdvanced(workspaceId: string) {
  expandedAdvanced.value = expandedAdvanced.value === workspaceId ? null : workspaceId
  if (pendingForce.value && pendingForce.value.spaceId !== workspaceId) {
    pendingForce.value = null
  }
}

const pendingForce = ref<{ spaceId: string; mode: WebdavForceMode } | null>(null)

function askForce(ws: Workspace, mode: WebdavForceMode) {
  pendingForce.value = { spaceId: ws.id, mode }
}

function cancelForce() {
  pendingForce.value = null
}

function confirmText(ws: Workspace, mode: WebdavForceMode): string {
  const dir = store.optionOf(ws.id).remoteDir || store.defaultRemoteDir(ws)
  if (mode === 'push') return t('webdav.confirmPush', { dir })
  if (mode === 'pull') return t('webdav.confirmPull', { dir })
  return t('webdav.confirmWipe', { dir })
}

async function confirmForce(ws: Workspace) {
  const pending = pendingForce.value
  if (!pending || pending.spaceId !== ws.id) return
  pendingForce.value = null
  await sync.forceSpace(ws, pending.mode)
}

function isBusy(workspaceId: string): boolean {
  if (sync.running.value && sync.syncingSpaceId.value === workspaceId) return true
  const p = sync.progress.value[workspaceId]
  return !!p && p.phase !== 'done'
}

function progressPercent(workspaceId: string): string {
  const p = sync.progress.value[workspaceId]
  if (!p) return '8%'
  if (!p.total) return '12%'
  const ratio = Math.min(100, Math.round((p.done / p.total) * 100))
  return (ratio < 6 ? 6 : ratio) + '%'
}

function phaseText(phase: string): string {
  if (phase === 'remote') return t('webdav.phaseRemote')
  if (phase === 'manifest') return t('webdav.phaseManifest')
  if (phase === 'scan') return t('webdav.phaseScan')
  return t('webdav.phaseWrap')
}

function progressText(workspaceId: string): string {
  const p = sync.progress.value[workspaceId]
  if (!p) return t('webdav.phaseScan')
  if (p.phase === 'transfer' && p.total) {
    const head = t('webdav.progress', { done: p.done, total: p.total })
    return p.detail ? head + ' · ' + p.detail : head
  }
  return phaseText(p.phase)
}

function summaryOf(workspaceId: string): string {
  return sync.summaries.value[workspaceId] ?? ''
}

function lastSyncText(workspaceId: string): string {
  const stamp = store.optionOf(workspaceId).lastSyncAt
  if (!stamp) return t('webdav.neverSynced')
  return formatSyncTime(stamp)
}
</script>

<style scoped>
.webdav-settings {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.settings-group-title {
  font-size: 11px;
  font-weight: 600;
  color: var(--st-text-dim, #6b7280);
  padding: 2px 4px 0;
  margin-bottom: -4px;
  letter-spacing: 0.02em;
}

.wd-group-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
}

.wd-panel {
  border-radius: 14px;
  background: var(--st-panel, rgba(255, 255, 255, 0.66));
  border: 1px solid var(--st-panel-border, rgba(0, 0, 0, 0.07));
  box-shadow: var(--st-shadow, 0 1px 2px rgba(0, 0, 0, 0.05));
  overflow: hidden;
}

.wd-item {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 11px 14px;
}

.wd-item + .wd-item {
  border-top: 1px solid var(--st-row-line, rgba(0, 0, 0, 0.06));
}

.wd-item-row {
  flex-direction: row;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.wd-master-row {
  padding: 14px;
}

.wd-hero-left {
  display: flex;
  align-items: flex-start;
  gap: 11px;
  min-width: 0;
  flex: 1;
}

.wd-hero-icon {
  width: 32px;
  height: 32px;
  border-radius: 9px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 17px;
  flex: none;
  background: var(--st-sunken, rgba(0, 0, 0, 0.06));
  color: var(--st-text-soft, #8b93a1);
}

.wd-hero-icon.on {
  background: rgba(47, 158, 99, 0.14);
  color: #2f9e63;
}

.wd-hero-icon.syncing {
  background: rgba(59, 130, 246, 0.14);
  color: var(--st-accent, #3b82f6);
}

.wd-hero-icon.warn {
  background: rgba(217, 119, 6, 0.14);
  color: #d97706;
}

.wd-master-title {
  display: flex;
  align-items: center;
  gap: 7px;
}

.wd-name-lg {
  font-size: 13px;
  font-weight: 600;
}

.wd-pill {
  font-size: 10px;
  font-weight: 500;
  padding: 1px 7px;
  border-radius: 999px;
  background: var(--st-sunken, rgba(0, 0, 0, 0.06));
  color: var(--st-text-soft, #8b93a1);
}

.wd-pill.on {
  background: rgba(47, 158, 99, 0.14);
  color: #2f9e63;
}

.wd-pill.syncing {
  background: rgba(59, 130, 246, 0.14);
  color: var(--st-accent, #3b82f6);
}

.wd-pill.warn {
  background: rgba(217, 119, 6, 0.14);
  color: #b4690e;
}

.wd-master-bar {
  padding: 9px 14px;
  background: var(--st-sunken, rgba(0, 0, 0, 0.025));
}

.wd-mode-row {
  padding: 10px 14px;
}

.wd-segmented {
  display: inline-flex;
  align-items: center;
  flex: none;
  padding: 2px;
  border-radius: 8px;
  background: var(--st-sunken, rgba(0, 0, 0, 0.06));
  border: 1px solid var(--st-panel-border, rgba(0, 0, 0, 0.06));
  gap: 2px;
}

.wd-seg-btn {
  padding: 4px 10px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--st-text-dim, #6b7280);
  font-size: 11.5px;
  font-weight: 500;
  cursor: pointer;
  white-space: nowrap;
  transition: background 0.15s ease, color 0.15s ease, box-shadow 0.15s ease;
}

.wd-seg-btn:hover:not(.active) {
  color: var(--st-text, #1f2937);
}

.wd-seg-btn.active {
  background: var(--st-accent, #3b82f6);
  color: #fff;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.12);
}

.wd-warn-row {
  flex-direction: row;
  align-items: center;
  gap: 8px;
  padding: 9px 14px;
  font-size: 11.5px;
  color: #b4690e;
  background: rgba(245, 158, 11, 0.09);
}

.wd-warn-text {
  flex: 1;
  line-height: 1.45;
}

.wd-form-block {
  gap: 10px;
  padding: 13px 14px;
}

.wd-field {
  display: flex;
  flex-direction: column;
  gap: 5px;
  min-width: 0;
}

.wd-label {
  font-size: 11.5px;
  font-weight: 500;
  color: var(--st-text-dim, #6b7280);
}

.wd-grid-2 {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 10px;
}

.wd-server-foot {
  padding: 9px 14px;
  background: var(--st-sunken, rgba(0, 0, 0, 0.02));
}

.wd-inline-toggle {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  cursor: pointer;
  user-select: none;
}

.wd-test-inline {
  display: inline-flex;
  align-items: center;
  gap: 8px;
}

.wd-head {
  display: flex;
  align-items: center;
  gap: 7px;
}

.wd-head-col {
  flex-direction: column;
  align-items: flex-start;
  gap: 3px;
}

.wd-name {
  font-size: 12.5px;
  font-weight: 500;
  color: var(--st-text, #1f2937);
}

.wd-desc {
  margin: 0;
  font-size: 11px;
  line-height: 1.5;
  color: var(--st-text-soft, #8b93a1);
}

.wd-sub {
  font-size: 11px;
  color: var(--st-text-dim, #6b7280);
}

.wd-badge {
  font-size: 10px;
  padding: 1px 6px;
  border-radius: 6px;
  background: var(--st-sunken, rgba(0, 0, 0, 0.05));
  color: var(--st-text-soft, #8b93a1);
}

.wd-spacer {
  flex: 1;
}

.wd-input {
  width: 100%;
  box-sizing: border-box;
  font-size: 12px;
  padding: 6px 9px;
  border-radius: 8px;
  color: var(--st-text, #1f2937);
  background: var(--st-sunken, rgba(0, 0, 0, 0.04));
  border: 1px solid var(--st-panel-border, rgba(0, 0, 0, 0.08));
  outline: none;
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  transition: border-color 0.15s ease, background 0.15s ease;
}

.wd-input:focus {
  border-color: var(--st-accent, #3b82f6);
  background: var(--st-panel, rgba(255, 255, 255, 0.66));
}

.wd-input:disabled {
  opacity: 0.5;
}

.wd-input-sm {
  flex: 1;
  min-width: 0;
}

.wd-password-wrap {
  position: relative;
  display: flex;
  align-items: center;
}

.wd-input-pwd {
  padding-right: 30px;
}

.wd-pwd-toggle {
  position: absolute;
  right: 4px;
  top: 50%;
  transform: translateY(-50%);
  width: 24px;
  height: 24px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--st-text-soft, #8b93a1);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}

.wd-pwd-toggle:hover {
  color: var(--st-text, #1f2937);
  background: var(--st-sunken, rgba(0, 0, 0, 0.06));
}

.wd-dir-line {
  display: flex;
  align-items: center;
  gap: 8px;
}

.wd-space {
  padding: 10px 14px;
}

.wd-space-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}

.wd-space-main {
  display: flex;
  flex-direction: column;
  gap: 3px;
  min-width: 0;
  flex: 1;
}

.wd-space-meta {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-wrap: wrap;
}

.wd-space-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex: none;
}

.wd-icon-btn {
  width: 24px;
  height: 24px;
  border-radius: 7px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--st-text-soft, #8b93a1);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}

.wd-icon-btn:hover {
  background: var(--st-sunken, rgba(0, 0, 0, 0.06));
  color: var(--st-text, #1f2937);
}

.wd-advanced {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding-top: 8px;
  border-top: 1px dashed var(--st-row-line, rgba(0, 0, 0, 0.07));
}

.wd-progress {
  display: flex;
  align-items: center;
  gap: 8px;
}

.wd-progress-track {
  flex: 1;
  height: 4px;
  border-radius: 99px;
  overflow: hidden;
  background: var(--st-sunken, rgba(0, 0, 0, 0.08));
}

.wd-progress-fill {
  display: block;
  height: 100%;
  border-radius: 99px;
  background: var(--st-accent, #3b82f6);
  transition: width 0.25s ease;
}

.wd-progress-text {
  flex: none;
  max-width: 55%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11px;
  font-variant-numeric: tabular-nums;
  color: var(--st-text-soft, #8b93a1);
}

.wd-error {
  margin: 0;
  font-size: 11px;
  color: #e0574a;
  line-height: 1.45;
}

.wd-summary {
  font-size: 10.5px;
  font-variant-numeric: tabular-nums;
  padding: 1px 6px;
  border-radius: 6px;
  color: var(--st-text-dim, #6b7280);
  background: var(--st-sunken, rgba(0, 0, 0, 0.05));
}

.wd-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-size: 12px;
  padding: 5px 11px;
  border-radius: 8px;
  cursor: pointer;
  color: var(--st-text, #1f2937);
  background: var(--st-sunken, rgba(0, 0, 0, 0.05));
  border: 1px solid var(--st-panel-border, rgba(0, 0, 0, 0.08));
}

.wd-btn:hover:not(:disabled) {
  background: var(--st-panel, rgba(0, 0, 0, 0.09));
}

.wd-btn:disabled {
  color: var(--st-text-dim, #9ca3af);
  background: var(--st-sunken, rgba(0, 0, 0, 0.05));
  border-color: var(--st-panel-border, rgba(0, 0, 0, 0.08));
  cursor: default;
}

.wd-btn-sm {
  font-size: 11.5px;
  padding: 4px 9px;
  white-space: nowrap;
}

.wd-btn-xs {
  font-size: 11px;
  padding: 3px 8px;
  white-space: nowrap;
}

.wd-btn-primary {
  background: var(--st-accent, #3b82f6);
  color: #fff;
  border-color: transparent;
}

.wd-btn-primary:hover:not(:disabled) {
  filter: brightness(0.96);
  background: var(--st-accent, #3b82f6);
}

.wd-btn-primary:disabled {
  color: #e6f0ff;
  background: #8fb8f5;
  border-color: transparent;
}

.wd-force-line {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.wd-btn-danger {
  color: var(--st-danger, #b42318);
  border-color: var(--st-danger-border, rgba(180, 35, 24, 0.28));
}

.wd-btn-danger:hover:not(:disabled) {
  background: var(--st-danger-bg, rgba(180, 35, 24, 0.08));
}

.wd-confirm {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 7px 9px;
  border-radius: 9px;
  background: var(--st-danger-bg, rgba(180, 35, 24, 0.07));
  border: 1px solid var(--st-danger-border, rgba(180, 35, 24, 0.22));
}

.wd-confirm-text {
  font-size: 11px;
  line-height: 1.45;
  color: var(--st-text, #1f2937);
}

.wd-status {
  font-size: 11px;
  color: #2f9e63;
  line-height: 1.4;
}

.wd-status.bad {
  color: #e0574a;
}

.wd-switch {
  position: relative;
  flex: none;
  width: 34px;
  height: 20px;
  border-radius: 999px;
  border: none;
  cursor: pointer;
  background: var(--st-sunken, rgba(0, 0, 0, 0.16));
  transition: background 0.18s ease;
}

.wd-switch-lg {
  width: 40px;
  height: 23px;
}

.wd-switch-sm {
  width: 28px;
  height: 16px;
}

.wd-switch.on {
  background: var(--st-accent, #3b82f6);
}

.wd-knob {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: #fff;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.25);
  transition: transform 0.18s ease;
}

.wd-switch-lg .wd-knob {
  width: 19px;
  height: 19px;
}

.wd-switch-sm .wd-knob {
  width: 12px;
  height: 12px;
}

.wd-switch.on .wd-knob {
  transform: translateX(14px);
}

.wd-switch-lg.on .wd-knob {
  transform: translateX(17px);
}

.wd-switch-sm.on .wd-knob {
  transform: translateX(12px);
}

.wd-collapse-head {
  width: 100%;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 10px 14px;
  border: 0;
  background: transparent;
  color: var(--st-text-soft, #8b93a1);
  cursor: pointer;
}

.wd-collapse-head:hover {
  background: var(--st-sunken, rgba(0, 0, 0, 0.025));
}

.wd-policy {
  padding: 0 14px 12px;
  display: flex;
  flex-direction: column;
  gap: 7px;
  border-top: 1px solid var(--st-row-line, rgba(0, 0, 0, 0.06));
  padding-top: 10px;
}

.wd-policy .wd-desc {
  display: flex;
  gap: 7px;
  align-items: flex-start;
}

.wd-policy .wd-desc i {
  font-size: 13px;
  margin-top: 1px;
  color: var(--st-text-soft, #8b93a1);
  flex: none;
}

.animate-spin {
  animation: wd-spin 1s linear infinite;
}

@keyframes wd-spin {
  to {
    transform: rotate(360deg);
  }
}
</style>
