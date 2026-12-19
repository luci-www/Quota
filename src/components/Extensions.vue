<script setup lang="ts">
import { t } from '../i18n'
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { getVersion } from '@tauri-apps/api/app'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { Check, Download, Minus, Plus, RefreshCw, Trash2 } from '@lucide/vue'
import { notify, prefs, save } from '../state'
import { update, checking, checkUpdates } from '../updates'
import { open } from '@tauri-apps/plugin-dialog'
// Quota：按决策不内置任何角色动画素材，角色素材由使用者自行上传 zip 安装。
// 角色列表中的图标统一用中性占位图，取代上游的角色预览图。
import placeholder from '../../assets/pet/placeholder.svg'
defineProps<{ pets: boolean }>()
const roles = computed(() => [
  { key: 'vpet', name: '萝莉斯', icon: placeholder },
  { key: 'whale', name: '鲸鱼娘', icon: placeholder },
  { key: 'bailong', name: '小龙娘', icon: placeholder },
  { key: 'custom', name: installed.value?.custom_name || '自定义桌宠', icon: placeholder },
])
const selected = ref((localStorage.getItem('quota.pet.default') || localStorage.getItem('tokenmeter.pet.default')) || 'vpet')
function selectRole(role: string) {
  selected.value = role
  localStorage.setItem('quota.pet.default', role)
  save({ pets: [role, ...prefs.value.pets.slice(1)] })
}
function enable() {
  if (prefs.value.pets.length) save({ pets: [] })
  else if (installed.value?.roles.length)
    selectRole(
      installed.value.roles.includes(selected.value) ? selected.value : installed.value.roles[0],
    )
}
const installed = ref<{ roles: string[]; version: string; active: boolean; custom_name?: string }>()
/// 导入 DyberPet 主题素材（zip）：后端转换成本工具 WPF 桌宠的 custom 角色（APNG 动画）。
async function importDyberpet() {
  try {
    const picked = await open({
      title: '选择 DyberPet 主题素材包（zip）',
      multiple: false,
      filters: [{ name: 'DyberPet 主题（zip）', extensions: ['zip'] }],
    })
    if (!picked || Array.isArray(picked)) return
    busy.value = 'custom'
    progress.value = 100
    const result = await invoke<{ name: string; animations: number; frames: number; bytes: number }>(
      'import_dyberpet_pet',
      { path: picked },
    )
    await reload()
    selectRole('custom')
    notify(
      `已导入「${result.name}」：${result.animations} 段动作 / ${result.frames} 帧（${(result.bytes / 1048576).toFixed(1)} MB）`,
    )
  } catch (e) {
    notify(String(e))
  } finally {
    busy.value = ''
  }
}
/// 导入本地桌宠扩展包（zip，独立 WPF 宿主，不联网下载）。
async function importHost() {
  try {
    const picked = await open({
      title: '选择桌宠扩展包（zip）',
      multiple: false,
      filters: [{ name: '桌宠扩展包（zip）', extensions: ['zip'] }],
    })
    if (!picked || Array.isArray(picked)) return
    busy.value = 'host'
    progress.value = 100
    const ver = await invoke<string>('import_pet_host', { path: picked })
    await reload()
    selectRole('custom')
    notify(`桌宠扩展已安装 v${ver}`)
  } catch (e) {
    notify(String(e))
  } finally {
    busy.value = ''
  }
}
const version = ref('')
const confirm = ref('')
const busy = ref('')
const progress = ref(0)
const downloading = computed(() => busy.value !== '')
let unlisten: UnlistenFn | undefined
async function reload() {
  installed.value = await invoke('pet_state')
}
onMounted(async () => {
  unlisten = await listen<number>('download_progress', (e) => {
    progress.value = e.payload
  })
  version.value = await getVersion()
  await reload()
})
onUnmounted(() => unlisten?.())
function count(role: string) {
  return prefs.value.pets.filter((v) => v === role).length
}
function adjust(role: string, add: boolean) {
  const list = prefs.value.pets.slice()
  if (add) list.push(role)
  else if (list.includes(role)) list.splice(list.lastIndexOf(role), 1)
  save({ pets: list })
}
async function change(role: string, remove = false) {
  if (remove && confirm.value !== role) {
    confirm.value = role
    return
  }
  confirm.value = ''
  busy.value = role
  progress.value = 0
  try {
    await invoke('change_pet', { role, remove })
    await reload()
    notify(remove ? '已移除角色' : '角色安装完成')
  } catch (e) {
    notify(e)
  } finally {
    busy.value = ''
  }
}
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
  <template v-if="pets">
    <p>{{ t('下载安装桌宠扩展包后可启用。扩展独立更新，不影响主程序。') }}</p>
    <section class="card">
      <label class="entry"
        ><span
          ><h2>{{ t('启用桌宠') }}</h2>
          <small>{{ t('启用后显示桌宠，可选择同时显示悬浮球。') }}</small></span
        >
        <input
          type="checkbox"
          class="switch"
          :aria-label="t('启用桌宠')"
          :disabled="!installed?.roles.length"
          :checked="!!prefs.pets.length"
          @change="enable"
      /></label>
    </section>
    <section class="card">
      <label class="entry"
        ><span
          ><h2>{{ t('同时显示悬浮球') }}</h2>
          <small>{{ t('开启后，桌宠运行时仍显示悬浮球。') }}</small></span
        ><input
          type="checkbox"
          class="switch"
          :checked="prefs.pet_show_ball"
          @change="save({ pet_show_ball: !prefs.pet_show_ball })"
      /></label>
    </section>
    <section class="card">
      <h2>{{ t('角色') }}</h2>
      <div v-for="role in roles" :key="role.key" class="role row">
        <img :src="role.icon" alt="" />{{ t(role.name) }}
        <div class="push row" v-if="installed?.roles.includes(role.key)">
          <button
            :disabled="!count(role.key) || downloading"
            :title="t('减少实例')"
            @click="adjust(role.key, false)"
          >
            <Minus />
          </button>
          {{ count(role.key)
          }}<button :title="t('新增实例')" :disabled="downloading" @click="adjust(role.key, true)">
            <Plus />
          </button>
          <button :title="t(role.key === 'custom' ? '更新素材' : '更新角色')" :disabled="downloading" @click="role.key === 'custom' ? importDyberpet() : change(role.key)">
            <RefreshCw />
          </button>
          <button :title="t('移除角色')" :disabled="downloading" @click="change(role.key, true)">
            <Trash2 />{{ confirm === role.key ? t('确认删除') : '' }}
          </button>
        </div>
        <button class="outline push" v-else :disabled="downloading" @click="role.key === 'custom' ? importDyberpet() : change(role.key)">
          {{ t(role.key === 'custom' ? '导入素材' : '安装') }}
        </button>
        <button
          class="outline"
          :disabled="!installed?.roles.includes(role.key) || downloading"
          @click="selectRole(role.key)"
        >
          <Check v-if="prefs.pets[0] === role.key" />{{
            t(prefs.pets[0] === role.key ? '默认' : '设为默认')
          }}
        </button>
      </div>
      <button v-if="prefs.pets.length" class="link push" @click="save({ pets: [] })">
        {{ t('关闭全部桌宠') }}
      </button>
      <small v-else>{{ t('多开请使用桌宠右键菜单。') }}</small>
    </section>
    <section class="card">
      <h2>{{ t('桌宠更新') }}</h2>
      <div class="between">
        {{ t('当前版本') }}<span>{{ installed?.version || t('未安装') }}</span>
      </div>
      <button class="outline push" :disabled="downloading" @click="importHost">
        <Download />{{ t('导入桌宠扩展包（zip）') }}
      </button>
      <small>{{ t('选择独立 WPF 桌宠宿主 zip 离线安装；角色素材请在上方「自定义桌宠」导入 DyberPet 主题包。') }}</small>
      <label
        >{{ t('更新通道')
        }}<select
          :value="prefs.pet_preview ? 'preview' : 'stable'"
          @change="save({ pet_preview: !prefs.pet_preview })"
        >
          <option value="stable">{{ t('正式版') }}</option>
          <option value="preview">{{ t('体验版') }}</option>
        </select></label
      >
    </section>
  </template>
  <template v-else>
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
      <p>{{ t('本地优先的 Windows 用量与额度面板：30 家在线额度源、16 家本机 CLI 统计与可选的 WPF 桌宠扩展。') }}</p>
    </section>
  </template>
  <div v-if="busy" class="toast row">
    {{ progress === 100 ? t('正在处理文件…') : t('正在下载 ') + progress + '%' }}
    <button v-if="progress < 100" @click="invoke('cancel_download')">{{ t('取消') }}</button>
  </div>
</template>
<style scoped>
.role {
  min-height: 32px;
}
.role img {
  width: 28px;
  height: 28px;
  object-fit: contain;
}
.role .row {
  gap: 2px;
}
.role .row button {
  padding-inline: 5px;
}
.notes {
  white-space: pre-wrap;
  overflow: auto;
  max-height: 145px;
}
</style>
