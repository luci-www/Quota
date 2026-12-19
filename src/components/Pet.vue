<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { currentMonitor, getCurrentWindow, PhysicalPosition } from '@tauri-apps/api/window'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { t } from '../i18n'
import {
  active,
  amount,
  duration,
  icon,
  prefs,
  providerLabel,
  save,
  status,
} from '../state'
import PetArt from './PetArt.vue'

type FrameAction = { frames: string[]; interval_ms: number }
type CustomPet = {
  id: string
  name: string
  author: string
  intro: string
  preview: string
  canvas_w: number
  canvas_h: number
  actions: Record<string, FrameAction>
}
type CustomSummary = {
  id: string
  role: string
  name: string
  preview: string
}
const ROLES = [
  { key: 'bean', name: '小豆' },
  { key: 'cat', name: '小橘猫' },
  { key: 'whale', name: '小鲸鱼' },
]
const win = getCurrentWindow()
const slot = computed(() => {
  const matched = win.label.match(/^pet-(\d+)$/)
  return matched ? Number(matched[1]) : 0
})
const role = computed(() => {
  const current = prefs.value?.pets?.[slot.value] || 'bean'
  if (ROLES.some((r) => r.key === current)) return current
  if (current.startsWith('dyber:')) return current
  return 'bean'
})
const artRole = computed(() => (ROLES.some((r) => r.key === role.value) ? role.value : 'bean'))
const customId = computed(() => (role.value.startsWith('dyber:') ? role.value.slice(6) : ''))
const customPet = ref<CustomPet | null>(null)
const customList = ref<CustomSummary[]>([])
const menuRoles = computed(() => [
  ...ROLES.map((r) => ({ key: r.key, name: r.name, builtin: true })),
  ...customList.value.map((p) => ({ key: p.role, name: p.name, builtin: false })),
])
const account = computed(() => active.value)
const reading = computed(() => status(account.value)?.data)
const providerName = computed(() => (account.value ? providerLabel(account.value.provider) : 'Quota'))
const value = computed(() => amount(reading.value, true, account.value?.provider).replace('—', '--'))
const subtitle = computed(() => {
  if (!account.value) return t('还没有连接平台')
  if (status(account.value)?.error) return t('暂时无法更新')
  const window = reading.value?.windows?.[0]
  if (window?.reset) {
    const left = window.reset - Date.now() / 1000
    if (left > 0) return t('重置') + ' ' + duration(left)
  }
  if (reading.value?.balance != null) return t('当前余额')
  return t('等待采集')
})
const hovered = ref(false)
const menu = ref(false)
const bounce = ref(false)
const bubbleEnabled = ref(localStorage.getItem('quota.pet.bubble') !== '0')
const bubbleVisible = computed(() => bubbleEnabled.value || hovered.value || menu.value)
const positionKey = computed(() => `quota.pet.pos.${slot.value}`)

// ── 自定义桌宠帧动画 ──────────────────────────────────────────────
const actionName = ref('default')
const frameIndex = ref(0)
const currentAction = computed<FrameAction | null>(() => {
  const pet = customPet.value
  if (!pet) return null
  const wanted = pet.actions[actionName.value]
  if (wanted?.frames?.length) return wanted
  return pet.actions['default']?.frames?.length ? pet.actions['default'] : null
})
const currentFrame = computed(() => {
  const action = currentAction.value
  if (!action?.frames.length) return ''
  return action.frames[frameIndex.value % action.frames.length]
})
let frameTimer: number | undefined
let idleTimer: number | undefined
let unlistenCustom: UnlistenFn | undefined
function stopFrames() {
  if (frameTimer !== undefined) {
    window.clearTimeout(frameTimer)
    frameTimer = undefined
  }
}
function playAction(name: string, loop: boolean) {
  const pet = customPet.value
  if (!pet) return
  stopFrames()
  const next = pet.actions[name]?.frames?.length ? name : 'default'
  actionName.value = next
  frameIndex.value = 0
  const action = pet.actions[next]
  if (!action?.frames.length) return
  let i = 0
  const step = () => {
    const current = customPet.value?.actions[actionName.value]
    if (!current?.frames.length) return
    frameIndex.value = i
    i += 1
    if (i >= current.frames.length) {
      if (loop) i = 0
      else {
        playAction('default', true)
        return
      }
    }
    frameTimer = window.setTimeout(step, Math.max(20, current.interval_ms || 60))
  }
  step()
}
function preloadFrames(frames: string[]) {
  for (const src of frames) {
    const img = new Image()
    img.src = src
  }
}
function scheduleIdle() {
  clearTimeout(idleTimer)
  idleTimer = window.setTimeout(() => {
    const pet = customPet.value
    if (
      pet &&
      !drag &&
      !menu.value &&
      actionName.value === 'default' &&
      prefs.value.pets[slot.value] === role.value
    ) {
      const candidates = ['lookleft', 'lookright', 'patpat', 'nap_loop', 'play_phone_loop'].filter(
        (key) => pet.actions[key]?.frames.length,
      )
      if (candidates.length) {
        const pick = candidates[Math.floor(Math.random() * candidates.length)]
        playAction(pick, false)
      }
    }
    scheduleIdle()
  }, 14000 + Math.random() * 10000)
}
watch(
  customId,
  async (id, _, onCleanup) => {
    stopFrames()
    customPet.value = null
    actionName.value = 'default'
    frameIndex.value = 0
    if (!id) return
    let cancelled = false
    onCleanup(() => {
      cancelled = true
    })
    try {
      const data = await invoke<CustomPet>('custom_pet', { id })
      if (cancelled) return
      customPet.value = data
      preloadFrames([
        ...(data.actions['default']?.frames || []),
        ...(data.actions['drag']?.frames || []),
        ...(data.actions['patpat']?.frames || []),
      ])
      playAction('default', true)
    } catch {
      if (!cancelled) customPet.value = null
    }
  },
  { immediate: true },
)

let bounceTimer: number | undefined
function tap() {
  bounce.value = false
  window.requestAnimationFrame(() => {
    bounce.value = true
  })
  clearTimeout(bounceTimer)
  bounceTimer = window.setTimeout(() => (bounce.value = false), 620)
  if (!bubbleEnabled.value) {
    bubbleEnabled.value = true
    localStorage.setItem('quota.pet.bubble', '1')
  }
  if (customPet.value?.actions['patpat']?.frames.length) {
    playAction('patpat', false)
  }
}
function openPanel() {
  menu.value = false
  void invoke('show_panel', { page: null })
}
function openSettings() {
  menu.value = false
  void invoke('show_panel', { page: 'settings' })
}
function toggleBubble() {
  bubbleEnabled.value = !bubbleEnabled.value
  localStorage.setItem('quota.pet.bubble', bubbleEnabled.value ? '1' : '0')
  menu.value = false
}
function switchRole(key: string) {
  const list = prefs.value.pets.slice()
  list[slot.value] = key
  menu.value = false
  void save({ pets: list })
}
function addOne() {
  menu.value = false
  if (prefs.value.pets.length >= 12) return
  void save({ pets: [...prefs.value.pets, role.value] })
}
function closeOne() {
  menu.value = false
  void save({ pets: prefs.value.pets.filter((_, i) => i !== slot.value) })
}
function closeAll() {
  menu.value = false
  void save({ pets: [] })
}
function openMenu() {
  menu.value = !menu.value
}

// 按住角色拖动；未超过 4px 视为单击，双击打开主面板。
const position = ref<PhysicalPosition | undefined>()
const scale = ref(1)
let drag:
  | { startX: number; startY: number; wx: number; wy: number; moved: boolean }
  | undefined
function pointerDown(e: PointerEvent) {
  if (e.button !== 0 || !position.value) return
  drag = {
    startX: e.screenX,
    startY: e.screenY,
    wx: position.value.x,
    wy: position.value.y,
    moved: false,
  }
  ;(e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId)
}
function pointerMove(e: PointerEvent) {
  if (!drag) return
  const dx = e.screenX - drag.startX
  const dy = e.screenY - drag.startY
  if (!drag.moved && Math.hypot(dx, dy) < 4) return
  if (!drag.moved && customPet.value?.actions['drag']?.frames.length) {
    playAction('drag', true)
  }
  drag.moved = true
  const x = Math.round(drag.wx + dx * scale.value)
  const y = Math.round(drag.wy + dy * scale.value)
  position.value = new PhysicalPosition(x, y)
  void win.setPosition(position.value)
}
function pointerUp() {
  if (!drag) return
  const moved = drag.moved
  drag = undefined
  if (moved) {
    const saved = position.value
    if (saved) localStorage.setItem(positionKey.value, JSON.stringify([saved.x, saved.y]))
    if (customPet.value) playAction('default', true)
  } else {
    tap()
  }
}
function pointerCancel() {
  drag = undefined
  if (customPet.value) playAction('default', true)
}

async function loadCustomList() {
  customList.value = await invoke<CustomSummary[]>('custom_pets').catch(() => [])
}
onMounted(async () => {
  void loadCustomList()
  unlistenCustom = await listen<CustomSummary[]>('custom_pets', (e) => {
    customList.value = e.payload
  }).catch(() => undefined)
  scheduleIdle()
  await nextTick()
  scale.value = await win.scaleFactor().catch(() => 1)
  let saved: number[] = []
  try {
    const raw = JSON.parse(localStorage.getItem(positionKey.value) || '[]')
    if (Array.isArray(raw) && raw.length === 2 && raw.every(Number.isFinite)) saved = raw
  } catch {
    // 保存的位置损坏时退回右下角默认位置。
  }
  if (saved.length === 2) {
    await win.setPosition(new PhysicalPosition(saved[0], saved[1])).catch(() => {})
  } else {
    const monitor = await currentMonitor().catch(() => null)
    if (monitor) {
      const area = monitor.workArea
      const width = 250 * scale.value
      const height = 300 * scale.value
      const margin = 20 * scale.value
      const spacing = 210 * scale.value
      const columns = Math.max(
        1,
        Math.floor((area.size.width - width - margin * 2) / spacing) + 1,
      )
      const column = slot.value % columns
      const row = Math.floor(slot.value / columns)
      const x = area.position.x + area.size.width - width - margin - column * spacing
      const y =
        area.position.y +
        area.size.height -
        height -
        margin -
        row * 230 * scale.value
      await win
        .setPosition(new PhysicalPosition(Math.round(x), Math.round(y)))
        .catch(() => {})
    }
  }
  position.value = await win.outerPosition().catch(() => undefined)
  await win.show().catch(() => {})
  await invoke('pet_ready', { slot: slot.value }).catch(() => {})
})
onUnmounted(() => {
  stopFrames()
  clearTimeout(idleTimer)
  clearTimeout(bounceTimer)
  unlistenCustom?.()
})
</script>

<template>
  <div
    class="pet-window"
    :class="[artRole, { custom: !!customPet, bouncing: bounce, dragging: !!drag, 'menu-open': menu }]"
    @click="menu = false"
    @contextmenu.prevent="openMenu"
  >
    <div v-show="bubbleVisible" class="bubble" :class="{ boss: !!status(account)?.error }">
      <div class="bubble-head">
        <img class="logo" :src="icon(account?.provider || 'generic')" alt="" />
        <span class="name">{{ providerName }}</span>
      </div>
      <b class="value">{{ value }}</b>
      <small class="sub">{{ subtitle }}</small>
    </div>
    <div
      class="pet-stage"
      @pointerdown="pointerDown"
      @pointermove="pointerMove"
      @pointerup="pointerUp"
      @pointercancel="pointerCancel"
      @mouseenter="hovered = true"
      @mouseleave="hovered = false"
      @dblclick.stop="openPanel"
    >
      <img
        v-if="customPet && currentFrame"
        class="custom-frame"
        :src="currentFrame"
        :alt="customPet.name"
        draggable="false"
      />
      <PetArt v-else :role="artRole" />
    </div>
    <div v-if="menu" class="pet-menu" @click.stop>
      <button type="button" @click="openPanel">{{ t('打开 Quota 面板') }}</button>
      <button type="button" @click="openSettings">{{ t('打开设置') }}</button>
      <button type="button" @click="toggleBubble">
        {{ t(bubbleEnabled ? '隐藏用量气泡' : '显示用量气泡') }}
      </button>
      <div class="sep"></div>
      <div class="caption">{{ t('切换形象') }}</div>
      <div class="roles" :class="{ many: menuRoles.length > 3 }">
        <button
          v-for="item in menuRoles"
          :key="item.key"
          type="button"
          :class="{ selected: item.key === role }"
          :title="item.name"
          @click="switchRole(item.key)"
        >
          {{ item.builtin ? t(item.name) : item.name }}
        </button>
      </div>
      <div class="sep"></div>
      <button type="button" @click="addOne">{{ t('再来一只') }}</button>
      <button type="button" class="danger" @click="closeOne">{{ t('关闭这只桌宠') }}</button>
      <button type="button" class="danger" @click="closeAll">{{ t('关闭全部桌宠') }}</button>
    </div>
  </div>
</template>

<style>
html.pet,
html.pet body {
  background: transparent !important;
  overflow: hidden !important;
}
</style>

<style scoped>
.pet-window {
  position: relative;
  width: 100vw;
  height: 100vh;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: flex-end;
  background: transparent;
  user-select: none;
  -webkit-user-select: none;
  overflow: hidden;
  font-family: 'Segoe UI', 'Microsoft YaHei UI', sans-serif;
}
.bubble {
  position: absolute;
  top: 5px;
  left: 50%;
  transform: translateX(-50%);
  width: 196px;
  padding: 7px 11px 8px;
  border-radius: 15px;
  background: rgba(17, 24, 43, 0.9);
  border: 1px solid rgba(148, 180, 255, 0.3);
  box-shadow: 0 8px 22px rgba(0, 0, 0, 0.35);
  color: #eef4ff;
  backdrop-filter: blur(10px);
  z-index: 3;
  pointer-events: none;
}
.bubble::after {
  content: '';
  position: absolute;
  left: 50%;
  bottom: -6px;
  width: 12px;
  height: 12px;
  transform: translateX(-50%) rotate(45deg);
  background: rgba(17, 24, 43, 0.9);
  border-right: 1px solid rgba(148, 180, 255, 0.3);
  border-bottom: 1px solid rgba(148, 180, 255, 0.3);
}
.bubble.boss {
  border-color: rgba(255, 150, 110, 0.55);
}
.bubble-head {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: #b9c8e8;
}
.bubble-head .logo {
  width: 16px;
  height: 16px;
  object-fit: contain;
}
.bubble-head .name {
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.bubble .value {
  display: block;
  font-size: 23px;
  line-height: 1.15;
  letter-spacing: 0.2px;
  color: #ffffff;
}
.bubble .sub {
  display: block;
  font-size: 11px;
  color: #93a5c8;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.pet-stage {
  width: 170px;
  height: 184px;
  display: grid;
  place-items: center;
  cursor: grab;
  touch-action: none;
  margin-bottom: 2px;
  z-index: 2;
}
.pet-window.dragging .pet-stage {
  cursor: grabbing;
}
.pet-stage :deep(.pet-art) {
  width: 160px;
  height: 160px;
  transition: filter 0.2s ease;
}
.pet-stage .custom-frame {
  width: 160px;
  height: 180px;
  object-fit: contain;
  pointer-events: none;
  -webkit-user-drag: none;
  user-select: none;
  transition: filter 0.2s ease;
}
.pet-window.custom .pet-stage:hover .custom-frame {
  filter: drop-shadow(0 10px 16px rgba(52, 120, 246, 0.45));
}
.pet-stage:hover :deep(.pet-art) {
  filter: drop-shadow(0 10px 16px rgba(52, 120, 246, 0.45));
}
.pet-window.bouncing .pet-stage {
  animation: petHop 0.6s cubic-bezier(0.3, 1.5, 0.5, 1);
}
@keyframes petHop {
  0% {
    transform: translateY(0) scale(1);
  }
  35% {
    transform: translateY(-14px) scale(1.06, 0.96);
  }
  70% {
    transform: translateY(2px) scale(0.97, 1.04);
  }
  100% {
    transform: translateY(0) scale(1);
  }
}
.pet-menu {
  position: absolute;
  top: 6px;
  right: 6px;
  width: 152px;
  padding: 6px;
  border-radius: 12px;
  background: rgba(17, 24, 43, 0.96);
  border: 1px solid rgba(148, 180, 255, 0.28);
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.45);
  display: flex;
  flex-direction: column;
  gap: 2px;
  z-index: 10;
  color: #eef4ff;
}
.pet-menu button {
  border: 0;
  background: transparent;
  color: inherit;
  font-size: 12px;
  text-align: left;
  padding: 5px 8px;
  border-radius: 7px;
  cursor: pointer;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.pet-menu button:hover {
  background: rgba(96, 145, 255, 0.24);
}
.pet-menu button.danger:hover {
  background: rgba(248, 113, 113, 0.25);
  color: #fecaca;
}
.pet-menu .sep {
  height: 1px;
  background: rgba(148, 180, 255, 0.16);
  margin: 3px 2px;
}
.pet-menu .caption {
  font-size: 11px;
  color: #93a5c8;
  padding: 0 8px 2px;
}
.pet-menu .roles {
  display: flex;
  gap: 3px;
}
.pet-menu .roles.many {
  flex-wrap: wrap;
}
.pet-menu .roles button {
  flex: 1;
  min-width: 0;
  text-align: center;
  padding: 4px 2px;
  border: 1px solid rgba(148, 180, 255, 0.2);
}
.pet-menu .roles.many button {
  flex: 0 0 calc(50% - 2px);
}
.pet-menu .roles button.selected {
  background: rgba(52, 120, 246, 0.45);
  border-color: rgba(129, 169, 255, 0.7);
}
</style>