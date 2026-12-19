<script setup lang="ts">
import { t } from '../i18n'
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { getVersion } from '@tauri-apps/api/app'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { Check, Download, Minus, Plus } from '@lucide/vue'
import { notify, prefs, save } from '../state'
import { update, checking, checkUpdates } from '../updates'
import PetArt from './PetArt.vue'

defineProps<{ pets: boolean }>()
// v0.0.5：桌宠改为 Quota 内置原生窗口，无需下载安装扩展包或角色素材。
const roles = [
  { key: 'bean', name: '小豆', desc: '蓝紫水滴精灵，元气满满' },
  { key: 'cat', name: '小橘猫', desc: '爱打盹的橘猫，尾巴摇不停' },
  { key: 'whale', name: '小鲸鱼', desc: '会喷水的小鲸鱼，安静陪伴' },
]
const initial = localStorage.getItem('quota.pet.default') || 'bean'
const selected = ref(roles.some((r) => r.key === initial) ? initial : 'bean')
function selectRole(role: string) {
  selected.value = role
  localStorage.setItem('quota.pet.default', role)
  const list = prefs.value.pets.slice()
  if (list.length) list[0] = role
  else list.push(role)
  void save({ pets: list })
}
function enable() {
  if (prefs.value.pets.length) void save({ pets: [] })
  else selectRole(selected.value)
}
function count(role: string) {
  return prefs.value.pets.filter((v) => v === role).length
}
function adjust(role: string, add: boolean) {
  const list = prefs.value.pets.slice()
  if (add) {
    if (list.length < 12) list.push(role)
  } else {
    const index = list.lastIndexOf(role)
    if (index >= 0) list.splice(index, 1)
  }
  void save({ pets: list })
}
// 下列状态仅用于“系统与数据 → 更新与关于”的主程序更新。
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
onUnmounted(() => unlisten?.())
watch(
  () => prefs.value.pets.length,
  () => {
    busy.value = ''
  },
)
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
    <p>{{ t('内置 3 款动态桌宠，无需下载安装。开启后会出现在桌面右下角，可拖动、点击互动、右键打开菜单。') }}</p>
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
        <PetArt :role="role.key" class="thumb" />
        <div class="role-name">
          <b>{{ t(role.name) }}</b>
          <small>{{ t(role.desc) }}</small>
        </div>
        <div class="push row stepper">
          <button
            :title="t('减少实例')"
            :disabled="!count(role.key)"
            @click="adjust(role.key, false)"
          >
            <Minus />
          </button>
          <span class="count">{{ count(role.key) }}</span>
          <button
            :title="t('新增实例')"
            :disabled="prefs.pets.length >= 12"
            @click="adjust(role.key, true)"
          >
            <Plus />
          </button>
        </div>
        <button
          class="outline"
          :class="{ selected: prefs.pets[0] === role.key }"
          @click="selectRole(role.key)"
        >
          <Check v-if="prefs.pets[0] === role.key" />{{
            t(prefs.pets[0] === role.key ? '默认' : '设为默认')
          }}
        </button>
      </div>
      <div class="row between footer">
        <small>{{ prefs.pets.length ? t('已启用 {n} 只桌宠').replace('{n}', String(prefs.pets.length)) : t('桌宠未启用') }}</small>
        <button v-if="prefs.pets.length" class="link" @click="save({ pets: [] })">
          {{ t('关闭全部桌宠') }}
        </button>
      </div>
    </section>
    <section class="card">
      <h2>{{ t('桌宠互动') }}</h2>
      <ul class="tips">
        <li>{{ t('按住角色拖动到屏幕任意位置，位置会自动记住。') }}</li>
        <li>{{ t('单击角色会开心跳动，双击打开 Quota 主面板。') }}</li>
        <li>{{ t('右键角色可显示/隐藏用量气泡、切换形象、再来一只、打开设置或关闭桌宠。') }}</li>
      </ul>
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
      <p>{{ t('本地优先的 Windows 用量与额度面板：30 家在线额度源、16 家本机 CLI 统计与 3 款内置动态桌宠。') }}</p>
    </section>
  </template>
  <div v-if="busy && !pets" class="toast row">
    {{ progress === 100 ? t('正在处理文件…') : t('正在下载 ') + progress + '%' }}
    <button v-if="progress < 100" @click="invoke('cancel_download')">{{ t('取消') }}</button>
  </div>
</template>
<style scoped>
.role {
  min-height: 48px;
  gap: 8px;
  flex-wrap: wrap;
}
.thumb {
  width: 42px !important;
  height: 42px !important;
  flex: none;
  filter: none;
}
.role-name {
  display: flex;
  flex-direction: column;
  min-width: 86px;
  gap: 1px;
}
.role-name small {
  color: var(--muted, #93a5c8);
  font-size: 11px;
  line-height: 1.25;
}
.stepper {
  gap: 2px;
  align-items: center;
}
.stepper button {
  padding-inline: 5px;
}
.stepper .count {
  min-width: 18px;
  text-align: center;
  font-variant-numeric: tabular-nums;
}
.role > button.outline.selected {
  border-color: var(--accent, #3478f6);
  color: var(--accent, #3478f6);
}
.footer {
  margin-top: 8px;
}
.tips {
  margin: 0;
  padding-left: 18px;
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: 12px;
  color: var(--muted, #93a5c8);
  line-height: 1.5;
}
.notes {
  white-space: pre-wrap;
  overflow: auto;
  max-height: 145px;
}
</style>