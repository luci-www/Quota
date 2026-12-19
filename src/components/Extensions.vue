<script setup lang="ts">
import { t } from '../i18n'
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { getVersion } from '@tauri-apps/api/app'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { notify, prefs, save } from '../state'
import { update, checking, checkUpdates } from '../updates'

const version = ref('')
const confirm = ref('')
const busy = ref('')
const progress = ref(0)
const downloading = computed(() => busy.value !== '')
let unlisten: UnlistenFn | undefined
onMounted(async () => {
  unlisten = await listen<number>('download_progress', (e) => {
    progress.value = e.payload
  })
  version.value = await getVersion()
})
onUnmounted(() => {
  unlisten?.()
})
function togglePreview() {
  update.value = undefined
  save({ preview: !prefs.value.preview })
}
function skip() {
  if (update.value) save({ skipped: update.value.hash })
  update.value = undefined
}
async function install() {
  if (!update.value) return
  if (confirm.value !== 'app') {
    confirm.value = 'app'
    return
  }
  confirm.value = ''
  busy.value = 'app'
  progress.value = 0
  try {
    await invoke('install_update', { version: update.value.version, hash: update.value.hash })
  } catch (e) {
    notify(e)
  } finally {
    busy.value = ''
  }
}
</script>
<template>
  <section class="card">
    <h2>{{ t('软件更新') }}</h2>
    <div class="between">
      {{ t('当前版本') }}<span>v{{ version }}</span>
    </div>
    <label
      >{{ t('启动后自动检查')
      }}<input
        class="switch"
        type="checkbox"
        :checked="prefs.updates"
        @change="save({ updates: !prefs.updates })"
    /></label>
    <label
      >{{ t('更新通道')
      }}<select :value="prefs.preview ? 'preview' : 'stable'" @change="togglePreview">
        <option value="stable">{{ t('正式版') }}</option>
        <option value="preview">{{ t('体验版') }}</option>
      </select></label
    >
    <template v-if="update?.newer"
      ><b>{{ t('发现 v') }}{{ update.version }}</b>
      <p class="notes">{{ update.notes }}</p></template
    >
    <div class="row end">
      <button class="outline" :disabled="!update?.newer" @click="skip">{{ t('跳过此版本') }}</button>
      <button class="action" :disabled="checking || downloading" @click="checkUpdates(false)">
        {{ t('检查更新') }}
      </button>
      <button v-if="update?.newer" class="primary" :disabled="downloading" @click="install">
        {{ t(confirm === 'app' ? '确认退出并安装' : '下载并安装') }}
      </button>
    </div>
  </section>
  <section class="card">
    <h2>Quota</h2>
    <p>{{ t('本地优先的 Windows 用量与额度面板：30 家在线额度源与 16 家本机 CLI 统计。') }}</p>
  </section>
  <div v-if="busy" class="toast row">
    {{ progress === 100 ? t('正在处理文件…') : t('正在下载 ') + progress + '%' }}
    <button v-if="progress < 100" @click="invoke('cancel_download')">{{ t('取消') }}</button>
  </div>
</template>
<style scoped>
.notes {
  white-space: pre-wrap;
  overflow: auto;
  max-height: 145px;
}
</style>