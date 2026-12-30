<template>
  <div class="webdav-settings">
    <!-- 1. 云同步总开关 ------------------------------------------------ -->
    <div class="wd-group">
      <div class="wd-panel">
        <div class="wd-row wd-master-row" data-setting-id="wd-master">
          <div class="wd-row-left">
            <span class="wd-title wd-title-strong">{{ $t('webdav.masterSwitch') }}</span>
            <span class="wd-pill" :class="masterDotClass">{{ masterStatusLabel }}</span>
            <span
              class="wd-tip"
              @mouseenter="showWtip($event, $t('webdav.masterSwitchDesc'))"
              @mouseleave="hideWtip"
            >?</span>
          </div>
          <button
            class="wd-switch"
            :class="{ on: config.enabled }"
            type="button"
            role="switch"
            :aria-checked="config.enabled"
            @click="onMasterToggle"
          >
            <span class="wd-knob" />
          </button>
        </div>

        <div v-if="config.enabled && !store.hasServer" class="wd-row wd-warn-row">
          <i class="i-mdi-alert-circle-outline" />
          <span class="wd-warn-text">{{ $t('webdav.needServerHint') }}</span>
        </div>

        <div v-if="needRootNotice" class="wd-row wd-warn-row">
          <i class="i-mdi-folder-alert-outline" />
          <span class="wd-warn-text">{{ needRootNotice }}</span>
          <button class="wd-btn wd-btn-primary" type="button" @click="onPickLocalRoot(true)">
            {{ $t('webdav.chooseFolder') }}
          </button>
        </div>

        <div v-if="store.pendingSpaces.length > 0" class="wd-row wd-warn-row">
          <i class="i-mdi-cloud-alert-outline" />
          <span class="wd-warn-text">
            {{ $t('webdav.pendingSpacesHint', { n: store.pendingSpaces.length, names: pendingNames }) }}
          </span>
          <button class="wd-btn wd-btn-primary" type="button" @click="onPickLocalRoot(true)">
            {{ $t('webdav.chooseFolderAndSync') }}
          </button>
        </div>

        <div class="wd-row" data-setting-id="wd-mode">
          <div class="wd-row-left">
            <span class="wd-title">{{ $t('webdav.syncMode') }}</span>
            <span
              class="wd-tip"
              @mouseenter="showWtip($event, config.syncMode === 'auto' ? $t('webdav.syncModeAutoDesc') : $t('webdav.syncModeManualDesc'))"
              @mouseleave="hideWtip"
            >?</span>
          </div>
          <div class="wd-seg" role="radiogroup" :aria-label="$t('webdav.syncMode')">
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

        <div v-if="store.isSyncEnabled" class="wd-row wd-master-bar">
          <span class="wd-sub">
            {{ $t('webdav.allSpacesCount', { n: workspaceStore.workspaces.length }) }}
            <template v-if="latestSyncText"> · {{ latestSyncText }}</template>
          </span>
          <button
            class="wd-btn wd-btn-primary"
            type="button"
            :disabled="sync.running.value"
            @click="onSyncAll"
          >
            <i v-if="sync.running.value" class="i-mdi-loading animate-spin" />
            {{ sync.running.value ? $t('webdav.syncing') : $t('webdav.syncAll') }}
          </button>
        </div>
      </div>
    </div>

    <!-- 2. 云平台配置 ------------------------------------------------ -->
    <div class="wd-group">
      <div class="wd-group-label">{{ $t('webdav.groupServer') }}</div>
      <div class="wd-panel">
        <div class="wd-row" data-setting-id="wd-url">
          <div class="wd-row-left">
            <span class="wd-title">{{ $t('webdav.serverUrl') }}</span>
            <span
              class="wd-tip"
              @mouseenter="showWtip($event, $t('webdav.serverUrlDesc'))"
              @mouseleave="hideWtip"
            >?</span>
          </div>
          <input
            v-model="draftUrl"
            class="wd-input wd-input-url"
            type="text"
            spellcheck="false"
            autocomplete="off"
            :placeholder="$t('webdav.serverUrlPlaceholder')"
            @input="onDraftInput"
            @keydown.enter.prevent="onSaveServer"
          />
        </div>

        <div class="wd-row" data-setting-id="wd-username">
          <div class="wd-row-left">
            <span class="wd-title">{{ $t('webdav.username') }}</span>
          </div>
          <input
            v-model="draftUsername"
            class="wd-input wd-input-url"
            type="text"
            spellcheck="false"
            autocomplete="off"
            @input="onDraftInput"
            @keydown.enter.prevent="onSaveServer"
          />
        </div>

        <div class="wd-row" data-setting-id="wd-password">
          <div class="wd-row-left">
            <span class="wd-title">{{ $t('webdav.password') }}</span>
            <span
              class="wd-tip"
              @mouseenter="showWtip($event, $t('webdav.passwordDesc'))"
              @mouseleave="hideWtip"
            >?</span>
          </div>
          <div class="wd-password-wrap">
            <input
              v-model="draftPassword"
              class="wd-input wd-input-url wd-input-pwd"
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

        <div class="wd-row wd-row-root" data-setting-id="wd-root">
          <div class="wd-row-left">
            <span class="wd-title">{{ $t('webdav.localSyncRoot') }}</span>
            <span
              class="wd-tip"
              @mouseenter="showWtip($event, $t('webdav.localSyncRootDesc'))"
              @mouseleave="hideWtip"
            >?</span>
          </div>
          <div class="wd-root-right">
            <div class="wd-dir-line">
              <input
                class="wd-input wd-input-sm"
                type="text"
                readonly
                :value="config.localSyncRoot"
                :placeholder="$t('webdav.localSyncRootPlaceholder')"
              />
              <button class="wd-btn" type="button" @click="onPickLocalRoot(false)">
                <i class="i-mdi-folder-open-outline" />{{ $t('webdav.chooseFolder') }}
              </button>
            </div>
            <p v-if="localRootError" class="wd-error">{{ localRootError }}</p>
          </div>
        </div>

        <div class="wd-row" data-setting-id="wd-insecure">
          <div class="wd-row-left">
            <span class="wd-title">{{ $t('webdav.insecureTls') }}</span>
            <span
              class="wd-tip"
              @mouseenter="showWtip($event, $t('webdav.insecureTlsDesc'))"
              @mouseleave="hideWtip"
            >?</span>
          </div>
          <button
            class="wd-switch"
            :class="{ on: draftInsecureTls }"
            type="button"
            role="switch"
            :aria-checked="draftInsecureTls"
            @click="onInsecureToggle"
          >
            <span class="wd-knob" />
          </button>
        </div>

        <div class="wd-row wd-server-foot">
          <span v-if="serverFootStatus" class="wd-status" :class="{ bad: serverFootStatusBad }">
            {{ serverFootStatus }}
          </span>
          <span v-else class="wd-sub">{{ $t('webdav.test') }}</span>
          <div class="wd-actions">
            <button class="wd-btn" type="button" :disabled="store.testing || saving" @click="onTest">
              <i v-if="store.testing" class="i-mdi-loading animate-spin" />
              {{ store.testing ? $t('webdav.testing') : $t('webdav.test') }}
            </button>
            <button
              class="wd-btn wd-btn-primary"
              type="button"
              :disabled="saving || !isDirty"
              @click="onSaveServer"
            >
              <i v-if="saving" class="i-mdi-loading animate-spin" />
              {{ saving ? $t('webdav.saving') : $t('webdav.save') }}
            </button>
          </div>
        </div>
      </div>
    </div>

    <!-- 3. 全部工作空间 ------------------------------------------------ -->
    <div class="wd-group">
      <div class="wd-group-head">
        <span class="wd-group-label">{{ $t('webdav.groupSpaces') }}</span>
        <div class="wd-group-head-right">
          <span v-if="refreshSpacesError" class="wd-error">{{ refreshSpacesError }}</span>
          <span class="wd-sub">{{ $t('webdav.allSpacesCount', { n: workspaceStore.workspaces.length }) }}</span>
          <button
            v-if="store.isSyncEnabled"
            class="wd-btn wd-btn-xs"
            type="button"
            :title="$t('webdav.refreshSpacesTitle')"
            :disabled="store.refreshingSpaces || sync.running.value"
            @click="onRefreshSpaces"
          >
            <i class="i-mdi-refresh" :class="{ 'animate-spin': store.refreshingSpaces }" />
            {{ store.refreshingSpaces ? $t('webdav.refreshingSpaces') : $t('webdav.refreshSpaces') }}
          </button>
        </div>
      </div>
      <div class="wd-panel">
        <div v-for="ws in workspaceStore.workspaces" :key="ws.id" class="wd-space">
          <div class="wd-space-row">
            <div class="wd-space-main">
              <div class="wd-space-title-line">
                <span class="wd-title">{{ ws.name }}</span>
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

            <div class="wd-actions">
              <button
                class="wd-btn wd-btn-sm"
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
              <span class="wd-sub wd-advanced-label">{{ $t('webdav.remoteDir') }}</span>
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
              <input
                v-if="pendingForce.mode === 'wipe'"
                v-model="forceConfirmInput"
                class="wd-input wd-input-sm wd-confirm-input"
                type="text"
                autocomplete="off"
                spellcheck="false"
                :placeholder="$t('webdav.confirmWipeInputPlaceholder', { name: ws.name })"
              />
              <span class="wd-spacer" />
              <button
                class="wd-btn wd-btn-xs wd-btn-danger"
                type="button"
                :disabled="pendingForce.mode === 'wipe' && forceConfirmInput.trim() !== ws.name"
                @click="confirmForce(ws)"
              >
                {{ $t('webdav.confirmDo') }}
              </button>
              <button class="wd-btn wd-btn-xs" type="button" @click="cancelForce">
                {{ $t('webdav.confirmCancel') }}
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>

    <!-- 4. 同步规则（可折叠，不占版面） -------------------------------- -->
    <div class="wd-group">
      <div class="wd-panel">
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
      </div>
    </div>

    <div
      v-if="wdTip.visible"
      class="wd-tooltip"
      :style="{ left: `${wdTip.left}px`, top: `${wdTip.top}px` }"
    >{{ wdTip.text }}</div>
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
const testFailed = computed(() => !!store.testResult && !store.testOk)
const expandedAdvanced = ref<string | null>(null)
const showPolicy = ref(false)
const localRootError = ref('')
const needRootNotice = ref('')
const refreshSpacesError = ref('')

// 悬浮提示
const wdTip = ref({ visible: false, text: '', left: 0, top: 0 })

function showWtip(e: MouseEvent | FocusEvent, text: string) {
  if (!text) return
  const el = e.currentTarget as HTMLElement
  const rect = el.getBoundingClientRect()
  const width = 232
  const left = Math.max(8, Math.min(rect.left + 20, window.innerWidth - width - 8))
  const top = Math.max(8, Math.min(rect.top + rect.height / 2 - 22, window.innerHeight - 72))
  wdTip.value = { visible: true, text, left, top }
}

function hideWtip() {
  wdTip.value.visible = false
}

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
  if (store.isSyncEnabled && !store.refreshingSpaces) {
    void sync.refreshRemoteSpaces().catch(() => {})
  }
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
  refreshSpacesError.value = ''
  await sync.syncAll()
}

async function onRefreshSpaces() {
  refreshSpacesError.value = ''
  try {
    await sync.refreshRemoteSpaces()
  } catch (e) {
    refreshSpacesError.value = e instanceof Error ? e.message : String(e)
  }
}

function toggleAdvanced(workspaceId: string) {
  expandedAdvanced.value = expandedAdvanced.value === workspaceId ? null : workspaceId
  if (pendingForce.value && pendingForce.value.spaceId !== workspaceId) {
    pendingForce.value = null
  }
}

const pendingForce = ref<{ spaceId: string; mode: WebdavForceMode } | null>(null)
const forceConfirmInput = ref('')

function askForce(ws: Workspace, mode: WebdavForceMode) {
  pendingForce.value = { spaceId: ws.id, mode }
  forceConfirmInput.value = ''
}

function cancelForce() {
  pendingForce.value = null
  forceConfirmInput.value = ''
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
  if (pending.mode === 'wipe' && forceConfirmInput.value.trim() !== ws.name) return
  pendingForce.value = null
  forceConfirmInput.value = ''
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
  gap: 16px;
}

.wd-group {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.wd-group-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 0 4px;
}

.wd-group-head-right {
  display: flex;
  align-items: center;
  gap: 8px;
}

.wd-group-label {
  padding-left: 4px;
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.02em;
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
}

.wd-group-head .wd-group-label {
  padding-left: 0;
}

.wd-panel {
  border-radius: 10px;
  background: var(--st-panel, #ffffff);
  border: 1px solid var(--st-panel-border, rgba(0, 0, 0, 0.07));
  box-shadow: var(--st-shadow, 0 1px 2px rgba(0, 0, 0, 0.05));
  overflow: hidden;
}

.wd-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  min-height: 42px;
  padding: 10px 14px;
}

.wd-row + .wd-row {
  border-top: 1px solid var(--st-divider, rgba(0, 0, 0, 0.065));
}

.wd-row-left {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.wd-title {
  font-size: 13px;
  font-weight: 450;
  color: var(--st-text, #1d1d1f);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.wd-title-strong {
  font-weight: 600;
}

.wd-master-row {
  padding: 11px 14px;
}

.wd-master-bar {
  padding: 8px 14px;
  background: color-mix(in srgb, var(--st-sunken, rgba(120, 120, 128, 0.12)) 50%, transparent);
}

.wd-warn-row {
  justify-content: flex-start;
  flex-wrap: wrap;
  gap: 8px;
  padding: 8px 14px;
  font-size: 11.5px;
  color: #b4690e;
  background: rgba(245, 158, 11, 0.09);
}

.wd-warn-row > i {
  font-size: 14px;
  flex-shrink: 0;
}

.wd-warn-text {
  flex: 1;
  min-width: 120px;
  line-height: 1.45;
}

.wd-pill {
  flex-shrink: 0;
  padding: 2px 8px;
  border-radius: 999px;
  background: var(--st-sunken, rgba(120, 120, 128, 0.12));
  color: var(--st-text-dim, rgba(60, 60, 67, 0.62));
  font-size: 11px;
  font-weight: 500;
  line-height: 1.4;
  white-space: nowrap;
}

.wd-pill.on {
  background: rgba(52, 199, 89, 0.14);
  color: #248a3d;
}

:global(.is-dark) .wd-pill.on {
  color: #30d158;
}

.wd-pill.syncing {
  background: rgba(10, 132, 255, 0.14);
  color: var(--st-accent, #007aff);
}

.wd-pill.warn {
  background: rgba(255, 149, 0, 0.14);
  color: #b25000;
}

:global(.is-dark) .wd-pill.warn {
  color: #ff9f0a;
}

.wd-pill.off {
  background: var(--st-sunken, rgba(120, 120, 128, 0.12));
  color: var(--st-text-dim, rgba(60, 60, 67, 0.62));
}

.wd-tip {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 15px;
  height: 15px;
  border-radius: 50%;
  background: var(--st-sunken, rgba(120, 120, 128, 0.12));
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
  font-size: 10px;
  font-weight: 600;
  line-height: 1;
  cursor: help;
  flex-shrink: 0;
  transition: background 0.14s, color 0.14s;
}

.wd-tip:hover {
  background: var(--st-accent-soft, rgba(0, 122, 255, 0.12));
  color: var(--st-accent, #007aff);
}

.wd-tooltip {
  position: fixed;
  z-index: 1000;
  width: 232px;
  padding: 7px 10px;
  border-radius: 8px;
  background: #1d1d1f;
  color: #ffffff;
  font-size: 11px;
  line-height: 1.45;
  white-space: normal;
  box-shadow: 0 8px 22px rgba(0, 0, 0, 0.25);
  pointer-events: none;
}

:global(.is-dark) .wd-tooltip {
  background: #f2f2f7;
  color: #1d1d1f;
}

.wd-seg {
  display: inline-flex;
  align-items: center;
  flex: none;
  gap: 2px;
  padding: 2px;
  border-radius: 7px;
  background: var(--st-sunken, rgba(120, 120, 128, 0.12));
}

.wd-seg-btn {
  padding: 4px 10px;
  border: none;
  border-radius: 5px;
  background: transparent;
  color: var(--st-text-dim, rgba(60, 60, 67, 0.62));
  font-size: 11.5px;
  font-weight: 500;
  white-space: nowrap;
  cursor: pointer;
  transition: background 0.14s, color 0.14s, box-shadow 0.14s;
}

.wd-seg-btn:hover:not(.active) {
  color: var(--st-text, #1d1d1f);
}

.wd-seg-btn.active {
  background: var(--st-panel, #ffffff);
  color: var(--st-text, #1d1d1f);
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.1);
}

.wd-input {
  height: 28px;
  padding: 0 9px;
  border-radius: 6px;
  border: 1px solid var(--st-panel-border, rgba(0, 0, 0, 0.07));
  background: var(--st-bg, #f5f5f7);
  color: var(--st-text, #1d1d1f);
  font-size: 12px;
  outline: none;
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  min-width: 0;
  transition: border-color 0.14s, box-shadow 0.14s;
}

.wd-input-url {
  width: 250px;
  max-width: 100%;
}

.wd-input-sm {
  flex: 1;
  min-width: 0;
}

.wd-input:focus {
  border-color: var(--st-accent, #007aff);
  box-shadow: 0 0 0 2px var(--st-accent-soft, rgba(0, 122, 255, 0.12));
}

.wd-input:disabled {
  opacity: 0.5;
}

.wd-input::placeholder {
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
}

.wd-password-wrap {
  position: relative;
  display: flex;
  align-items: center;
  min-width: 0;
}

.wd-input-pwd {
  padding-right: 30px;
}

.wd-pwd-toggle {
  position: absolute;
  right: 3px;
  top: 50%;
  transform: translateY(-50%);
  width: 24px;
  height: 24px;
  border: none;
  border-radius: 5px;
  background: transparent;
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}

.wd-pwd-toggle:hover {
  color: var(--st-text, #1d1d1f);
  background: var(--st-sunken, rgba(120, 120, 128, 0.12));
}

.wd-row-root {
  align-items: flex-start;
}

.wd-row-root > .wd-row-left {
  padding-top: 6px;
}

.wd-root-right {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 5px;
  flex: 1;
  min-width: 0;
}

.wd-dir-line {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  min-width: 0;
}

.wd-advanced-label {
  flex-shrink: 0;
}

.wd-actions {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
}

.wd-server-foot {
  padding: 8px 14px;
  background: color-mix(in srgb, var(--st-sunken, rgba(120, 120, 128, 0.12)) 40%, transparent);
}

.wd-sub {
  font-size: 11px;
  color: var(--st-text-dim, rgba(60, 60, 67, 0.62));
}

.wd-desc {
  margin: 0;
  font-size: 11px;
  line-height: 1.5;
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
}

.wd-badge {
  flex-shrink: 0;
  padding: 1px 6px;
  border-radius: 5px;
  background: var(--st-sunken, rgba(120, 120, 128, 0.12));
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
  font-size: 10px;
}

.wd-spacer {
  flex: 1;
}

.wd-space {
  padding: 10px 14px;
}

.wd-space + .wd-space {
  border-top: 1px solid var(--st-divider, rgba(0, 0, 0, 0.065));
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

.wd-space-title-line {
  display: flex;
  align-items: center;
  gap: 7px;
  min-width: 0;
}

.wd-space-meta {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-wrap: wrap;
}

.wd-icon-btn {
  width: 26px;
  height: 26px;
  border-radius: 6px;
  border: none;
  background: transparent;
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
  flex-shrink: 0;
}

.wd-icon-btn:hover {
  background: var(--st-hover, rgba(0, 0, 0, 0.045));
  color: var(--st-text, #1d1d1f);
}

.wd-advanced {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin-top: 9px;
  padding-top: 9px;
  border-top: 1px dashed var(--st-row-line, rgba(0, 0, 0, 0.07));
}

.wd-progress {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 8px;
}

.wd-progress-track {
  flex: 1;
  height: 4px;
  border-radius: 99px;
  overflow: hidden;
  background: var(--st-sunken, rgba(120, 120, 128, 0.12));
}

.wd-progress-fill {
  display: block;
  height: 100%;
  border-radius: 99px;
  background: var(--st-accent, #007aff);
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
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
}

.wd-error {
  margin: 0;
  font-size: 11px;
  color: #e0574a;
  line-height: 1.45;
}

.wd-summary {
  flex-shrink: 0;
  padding: 1px 6px;
  border-radius: 5px;
  color: var(--st-text-dim, rgba(60, 60, 67, 0.62));
  background: var(--st-sunken, rgba(120, 120, 128, 0.12));
  font-size: 10.5px;
  font-variant-numeric: tabular-nums;
}

.wd-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  height: 27px;
  padding: 0 10px;
  border-radius: 6px;
  cursor: pointer;
  color: var(--st-text, #1d1d1f);
  background: var(--st-sunken, rgba(120, 120, 128, 0.12));
  border: 1px solid var(--st-panel-border, rgba(0, 0, 0, 0.07));
  font-size: 12px;
  font-weight: 500;
  white-space: nowrap;
  transition: background 0.14s, border-color 0.14s, color 0.14s;
}

.wd-btn:hover:not(:disabled) {
  background: var(--st-hover, rgba(0, 0, 0, 0.045));
}

.wd-btn:disabled {
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
  opacity: 0.55;
  cursor: default;
}

.wd-btn-sm {
  font-size: 11.5px;
  height: 26px;
}

.wd-btn-xs {
  font-size: 11px;
  height: 24px;
  padding: 0 8px;
}

.wd-btn-primary {
  background: var(--st-accent, #007aff);
  color: #ffffff;
  border-color: transparent;
}

.wd-btn-primary:hover:not(:disabled) {
  background: var(--st-accent, #007aff);
  filter: brightness(1.06);
}

.wd-btn-danger {
  color: var(--st-danger, #ff3b30);
  background: var(--st-danger-soft, rgba(255, 59, 48, 0.12));
  border-color: transparent;
}

.wd-btn-danger:hover:not(:disabled) {
  background: var(--st-danger-soft, rgba(255, 59, 48, 0.12));
  filter: brightness(0.96);
}

.wd-force-line {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.wd-confirm {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  padding: 7px 9px;
  border-radius: 8px;
  background: var(--st-danger-soft, rgba(255, 59, 48, 0.12));
  border: 1px solid var(--st-danger-line, rgba(255, 59, 48, 0.32));
}

.wd-confirm-text {
  font-size: 11px;
  line-height: 1.45;
  color: var(--st-text, #1d1d1f);
}

.wd-confirm-input {
  flex: 1 1 150px;
  min-width: 140px;
}

.wd-status {
  font-size: 11px;
  color: #2f9e63;
  line-height: 1.4;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.wd-status.bad {
  color: #e0574a;
}

.wd-switch {
  position: relative;
  flex: none;
  width: 34px;
  height: 19px;
  padding: 0;
  border-radius: 999px;
  border: none;
  cursor: pointer;
  background: var(--st-track, rgba(120, 120, 128, 0.28));
  transition: background 0.16s ease;
}

.wd-switch.on {
  background: var(--st-accent, #007aff);
}

.wd-knob {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 15px;
  height: 15px;
  border-radius: 50%;
  background: #ffffff;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.2);
  transition: transform 0.16s ease;
}

.wd-switch.on .wd-knob {
  transform: translateX(15px);
}

.wd-collapse-head {
  width: 100%;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 10px 14px;
  border: 0;
  background: transparent;
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
  cursor: pointer;
}

.wd-collapse-head:hover {
  background: var(--st-hover, rgba(0, 0, 0, 0.045));
  color: var(--st-text, #1d1d1f);
}

.wd-policy {
  padding: 10px 14px 12px;
  display: flex;
  flex-direction: column;
  gap: 7px;
  border-top: 1px solid var(--st-divider, rgba(0, 0, 0, 0.065));
}

.wd-policy .wd-desc {
  display: flex;
  gap: 7px;
  align-items: flex-start;
}

.wd-policy .wd-desc i {
  font-size: 13px;
  margin-top: 1px;
  color: var(--st-text-soft, rgba(60, 60, 67, 0.42));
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
