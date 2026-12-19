<script setup lang="ts">
import { t } from '../i18n'
import { computed, nextTick, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { open as pick } from '@tauri-apps/plugin-dialog'
import { ChevronDown, ChevronRight, FolderOpen, Check, GripVertical } from '@lucide/vue'
import type { Account, CatalogProvider } from '../types'
import { startReorder } from '../reorder'
import {
  choose,
  config,
  active,
  error,
  icon,
  name,
  message,
  notify,
  option,
  page,
  prefs,
  providers,
  platformEntries,
  reorderEntries,
  shortName,
  extraPins,
  toggleExtra,
} from '../state'

const emit = defineEmits<{ edit: [account?: Account, provider?: string, add?: boolean] }>()
const advanced = ref(false),
  adding = ref(false)
const visible = ref(false)
const dialog = ref<HTMLDialogElement>()
const query = ref('')
const provider = ref('')
const saving = ref(false)
const signingIn = ref(false)
const verified = ref(false)
let generation = 0
function cancelLogin() {
  generation++
  if (signingIn.value) void invoke('cancel_login', { provider: provider.value }).catch(notify)
  signingIn.value = false
  saving.value = false
  verified.value = false
}
async function signIn() {
  if (saving.value) return
  failure.value = ''
  saving.value = true
  const key = provider.value
  const run = ++generation
  try {
    if (signingIn.value) {
      await invoke('finish_login', {
        provider: key,
        accountId: current.value?.id,
        name: title.value,
        pinned: formPinned.value,
      })
      if (run === generation) {
        cancel()
        page.value = 'overview'
      }
    } else {
      await invoke('start_login', { provider: key })
      if (run !== generation) {
        await invoke('cancel_login', { provider: key })
        return
      }
      signingIn.value = true
    }
  } catch (e) {
    if (run === generation) failure.value = t(String(e))
  } finally {
    if (run === generation) saving.value = false
  }
}
const missingBrowserCredential = () =>
  ['workbuddy', 'mimo'].includes(provider.value) &&
  !current.value &&
  !fields.value.COOKIE?.trim()
async function verify() {
  failure.value = ''
  if (missingBrowserCredential()) {
    failure.value = t('请先点击“浏览器授权…”完成平台登录，再点“验证并保存”；也可手动填写 Cookie。')
    return
  }
  saving.value = true
  const run = ++generation
  try {
    await invoke('test_connection', {
      provider: provider.value,
      accountId: current.value?.id,
      fields: fields.value,
    })
    if (run === generation) verified.value = true
  } catch (e) {
    if (run === generation) failure.value = error(String(e))
  } finally {
    if (run === generation) saving.value = false
  }
}
const fields = ref<Record<string, string>>({})
function fieldChanged() {
  verified.value = false
  // 手动填写时验证新凭据，不能沿用已保存的浏览器会话。
  if (provider.value === 'openai') delete fields.value.OPENAI_PROFILE
}
const title = ref('')
const current = ref<Account>()
const removing = ref<Account>()
const search = ref<HTMLInputElement>()
const definitions: Record<string, string[]> = {
  codex: ['HOME'],
  cursor: ['GLOBAL_STORAGE'],
  claude: ['ACCESS_TOKEN', 'CREDENTIALS_FILE', 'STATUSLINE_FILE'],
  antigravity: [
    'STATUSLINE_FILE',
    'ACCESS_TOKEN',
    'CREDENTIALS_FILE',
    'PROJECT_ID',
    'MAGPIE_USER',
    'WEB_MAGPIE_USER',
  ],
  openai: ['AUTH', 'ORGANIZATION'],
  workbuddy: ['COOKIE', 'USER_AGENT'],
  mimo: ['COOKIE', 'API_PLATFORM_PH'],
  nayuto: ['AUTH'],
  deepseek: ['API_KEY', 'AUTH', 'COOKIE'],
}
const fieldNames: Record<string, string> = {
  MAGPIE_USER: 'Antigravity · Magpie 账号',
  WEB_MAGPIE_USER: 'Gemini Web · Magpie 账号',
  HOME: 'Codex 主目录',
  GLOBAL_STORAGE: 'Cursor 存储目录',
  ACCESS_TOKEN: 'OAuth Access Token',
  CREDENTIALS_FILE: 'CLI 凭据文件',
  STATUSLINE_FILE: '状态栏快照',
  PROJECT_ID: 'Google Cloud 项目 ID',
  AUTH: 'Authorization',
  ORGANIZATION: 'OpenAI-Organization',
  COOKIE: 'Cookie',
  USER_AGENT: 'User-Agent',
  API_PLATFORM_PH: 'api-platform_ph',
  API_KEY: 'API Key',
}
const hints: Record<string, string> = {
  codex: '先在 Codex 登录，然后点击“测试连接”。默认读取本机登录，无需填写凭据。',
  cursor: '默认使用本机 Cursor 登录。可指定包含 state.vscdb 的 globalStorage 目录。',
  claude: '可直接使用 Claude Code 本机登录。指定状态栏快照时优先读取快照。',
  antigravity:
    '桌面版未运行时，可通过已登录的 Antigravity CLI（agy）独立查询额度。也可指定用量快照或 Magpie 账号。',
  deepseek: '仅查余额可使用官方 API Key。查询消费摘要需要平台授权。',
  workbuddy: '点击“浏览器授权…”，在弹出的独立登录窗口完成 WorkBuddy 登录后，回到这里点“验证并保存”。',
  mimo: '请填写小米 MiMo 平台 Cookie。已包含 api-platform_ph 时可留空第二项。',
  openai: '登录后选择组织，等待账单页显示余额，再回来验证并保存。也可手动填写两项凭据。',
  nayuto: '使用你自己的 NayutoAI 平台授权。',
}
const secret = (k: string) =>
  ['AUTH', 'ORGANIZATION', 'COOKIE', 'API_KEY', 'ACCESS_TOKEN', 'API_PLATFORM_PH'].includes(k)
const isPath = (k: string) => k.endsWith('_FILE') || ['HOME', 'GLOBAL_STORAGE'].includes(k)
const aliases: Record<string, string> = {
  deepseek: '深度求索 深度搜索',
  mimo: 'Xiaomi MiMo 小米 米模',
  codex: 'OpenAI ChatGPT GPT coding 编程',
  cursor: 'Anysphere IDE 编辑器',
  nayuto: 'Nayuto AI 中转 聚合',
  claude: 'Anthropic Claude Code 克劳德 编程',
  openai: 'ChatGPT Open AI 开放平台',
  workbuddy: '腾讯 Buddy AI 积分',
  antigravity: 'Google Gemini CLI Gemini Web Code Assist Magpie agy 谷歌 反重力 双子座 网页版',
}
function matches(a: Account) {
  const terms = [name(a), a.provider, providers[a.provider], aliases[a.provider]].join(' ').toLowerCase()
  return query.value
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .every((word) => terms.includes(word))
}
const connected = computed(() => platformEntries.value.filter((a) => a.revision))
const existing = computed(() => connected.value.filter(matches))
const available = computed(() => platformEntries.value.filter((a) => !a.revision && matches(a)))
const rows = computed(() => [...existing.value, ...available.value])
const selected = ref('')
const list = ref<HTMLElement>()
function showRow(a?: Account) {
  selected.value = a?.id || ''
  const button = Array.from(list.value?.querySelectorAll<HTMLElement>('.provider-entry') || []).find(
    (el) => el.dataset.entry === selected.value,
  )
  button?.scrollIntoView({ block: 'nearest' })
}
function shift(a: Account, offset: number) {
  const group = a.revision ? existing.value : available.value
  const other = group[group.indexOf(a) + offset]
  if (other) void reorderEntries(group, a, other)
}
function handleListKey(e: KeyboardEvent) {
  if (removing.value || e.isComposing) return
  const index = Math.max(
    0,
    rows.value.findIndex((a) => a.id === selected.value),
  )
  const a = rows.value[index]
  if (!a) return
  const searching = e.target === search.value
  if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
    e.preventDefault()
    const delta = e.key === 'ArrowUp' ? -1 : 1
    if (e.altKey) {
      shift(a, delta)
      return
    }
    showRow(searching ? a : rows.value[index + delta] || a)
    list.value?.focus({ preventScroll: true })
  } else if (e.key === 'Enter' && (searching || e.target === list.value)) {
    e.preventDefault()
    if (a.revision) selectAccount(a)
    else selectNew(a.provider)
  } else if (e.key === 'Delete' && !searching && a.revision) {
    e.preventDefault()
    removing.value = a
  } else if (e.ctrlKey && e.key.toLowerCase() === 'd') {
    e.preventDefault()
    if (a.revision) void option(a, { pinned: !a.pinned })
    else void toggleExtra(a.provider, !a.pinned)
  }
}
const formLocal = computed(() => ['codex', 'cursor', 'claude', 'antigravity'].includes(provider.value))
const builtIn = computed(() => !!current.value?.fields.CC_SWITCH_ACCOUNT_ID)
const endpoints: Record<string, string> = {
  deepseek: 'https://platform.deepseek.com',
  mimo: 'https://platform.xiaomimimo.com',
  nayuto: 'https://nayutoai.xyz',
}
const formPinned = computed(() =>
  current.value
    ? config.value?.accounts.find((a) => a.id === current.value?.id)?.pinned
    : extraPins.value.includes(provider.value),
)
const headings: Record<string, string> = {
  API_KEY: 'API Key（可选）',
  API_PLATFORM_PH: 'api-platform_ph',
}
async function setPinned(event: Event, a?: Account) {
  const field = event.target as HTMLInputElement
  const next = field.checked
  const ok = a?.revision
    ? await option(a, { pinned: next })
    : await toggleExtra(a?.provider || provider.value, next)
  // IPC 失败后没有新的配置事件会触发渲染，必须撤销浏览器先行切换的勾选。
  if (!ok) field.checked = !next
}
function editExisting(a: Account) {
  emit('edit', a)
  advanced.value = true
}
function resetSelection() {
  selected.value = ''
  if (list.value) list.value.scrollTop = 0
}
function open() {
  visible.value = true
  failure.value = ''
  removing.value = undefined
  query.value = ''
  if (!dialog.value?.open) dialog.value?.showModal()
  nextTick(() => {
    search.value?.focus()
    if (list.value) list.value.scrollTop = 0
    selected.value = active.value?.id || rows.value[0]?.id || ''
  })
}
function close() {
  dialog.value?.close()
  visible.value = false
}
function cancel() {
  cancelLogin()
  fields.value = {}
  close()
}
function edit(account?: Account, id = '', add = false) {
  cancel()
  quotaPage.value = false
  quotaEditing.value = undefined
  quotaAccount.value = undefined
  failure.value = ''
  adding.value = add
  current.value = account
  title.value = account?.name || ''
  provider.value = account?.provider || id
  fields.value = { ...account?.fields }
  advanced.value = !!account?.profile || !!Object.keys(fields.value).length
  page.value = 'connections'
}
function setSource(event: Event) {
  const source = (event.target as HTMLSelectElement).value
  if (source) fields.value.ANTIGRAVITY_SOURCE = source
  else delete fields.value.ANTIGRAVITY_SOURCE
  verified.value = false
}
function selectSource(id: string) {
  const existing = adding.value
    ? undefined
    : connected.value.find((a) => a.provider === id && !a.profile)
  edit(existing, id, adding.value)
}
function selectAccount(a: Account) {
  close()
  if (page.value === 'connections') edit(a)
  else void choose(a)
}
function selectNew(id: string) {
  close()
  if (page.value === 'connections') selectSource(id)
  else emit('edit', undefined, id)
}
function nameFor(id: string) {
  return ({ claude: 'Claude', mimo: 'MiMo' } as Record<string, string>)[id] || providers[id]
}
async function browse(k: string) {
  const path = await pick({ directory: !k.endsWith('_FILE'), multiple: false })
  if (path) {
    fields.value[k] = path
    verified.value = false
  }
}
async function submit() {
  if (saving.value || signingIn.value) return
  if (missingBrowserCredential()) {
    failure.value = t('请先点击“浏览器授权…”完成平台登录，再点“验证并保存”；也可手动填写 Cookie。')
    return
  }
  if (provider.value === 'openai' && !verified.value) {
    await verify()
    if (!verified.value) return
  }
  saving.value = true
  try {
    await invoke('save_connection', {
      accountId: current.value?.id,
      provider: provider.value,
      name: title.value,
      pinned: formPinned.value,
      fields: fields.value,
    })
    cancel()
    page.value = 'overview'
  } catch (e) {
    notify(e)
    failure.value = String(e)
  } finally {
    saving.value = false
  }
}
const failure = ref('')
// ===== Quota 扩展额度源（M2）：内置 provider 目录 + 浏览器登录窗口 + 自定义 JSON 映射 =====
const catalog = ref<CatalogProvider[]>([])
const quotaPage = ref(false)
const quotaEditing = ref<CatalogProvider>()
const quotaAccount = ref<Account>()
const quotaFields = ref<Record<string, string>>({})
const quotaTitle = ref('')
const quotaFailure = ref('')
const quotaSaving = ref(false)
const quotaTesting = ref(false)
const quotaVerified = ref(false)
const quotaQuery = ref('')
const browserState = ref<{ has_session: boolean; paused: boolean }>()
const credentialLabel: Record<string, string> = {
  api_key: 'API Key',
  cookie: 'Cookie',
  browser_session: '浏览器登录窗口',
  custom: '自定义 JSON 映射',
  local_login: '本机登录',
}
const customTemplate = `{
  "name": "我的中转站",
  "url": "https://example.com/api/usage",
  "method": "GET",
  "headers": { "Authorization": "Bearer {key}" },
  "key": "",
  "quota": { "path": "data.remaining", "type": "balance", "currency": "USD" },
  "windows": [
    { "key": "5h", "label": "5 小时", "total": "data.limit", "used": "data.used" }
  ]
}`
async function loadCatalog() {
  try {
    catalog.value = await invoke<CatalogProvider[]>('quota_catalog')
  } catch {
    catalog.value = []
  }
}
function openQuotaPage() {
  cancelLogin()
  failure.value = ''
  quotaPage.value = true
  quotaEditing.value = undefined
  quotaAccount.value = undefined
  quotaQuery.value = ''
  page.value = 'connections'
  void loadCatalog()
}
function closeQuotaPage() {
  quotaPage.value = false
  quotaEditing.value = undefined
  quotaAccount.value = undefined
  quotaFailure.value = ''
  void invoke('configuration')
    .then((next) => (config.value = next as typeof config.value))
    .catch(() => {})
}
const quotaCatalog = computed(() => {
  const words = quotaQuery.value.trim().toLowerCase().split(/\s+/).filter(Boolean)
  return catalog.value.filter((p) => {
    const hay = [p.name, p.id, p.description].join(' ').toLowerCase()
    return words.every((w) => hay.includes(w))
  })
})
function quotaAccounts(id: string) {
  return (config.value?.accounts || []).filter((a) => a.provider === id)
}
async function refreshBrowserState() {
  if (!quotaAccount.value) {
    browserState.value = undefined
    return
  }
  try {
    browserState.value = await invoke<{ has_session: boolean; paused: boolean }>('quota_browser_state', {
      id: quotaAccount.value.id,
    })
  } catch {
    browserState.value = undefined
  }
}
function startQuota(p: CatalogProvider, a?: Account) {
  cancelLogin()
  quotaEditing.value = p
  quotaAccount.value = a
  quotaFields.value = { ...(a?.fields || {}) }
  if (p.credential === 'custom' && !quotaFields.value.CONFIG) quotaFields.value.CONFIG = customTemplate
  quotaTitle.value = a?.name || ''
  quotaFailure.value = ''
  quotaVerified.value = false
  browserState.value = undefined
  if (a && p.credential === 'browser_session') void refreshBrowserState()
}
function backToQuotaList() {
  quotaEditing.value = undefined
  quotaAccount.value = undefined
  quotaFailure.value = ''
  void loadCatalog()
}
function quotaFieldChanged() {
  quotaVerified.value = false
}
async function quotaVerify() {
  if (!quotaEditing.value || quotaTesting.value) return
  quotaFailure.value = ''
  quotaTesting.value = true
  try {
    await invoke('quota_test_connection', {
      provider: quotaEditing.value.id,
      accountId: quotaAccount.value?.id,
      fields: quotaFields.value,
    })
    quotaVerified.value = true
  } catch (e) {
    quotaFailure.value = error(String(e)) === t('获取失败，请检查账户连接') ? String(e) : error(String(e))
  } finally {
    quotaTesting.value = false
  }
}
async function quotaSave(keepOpen = false) {
  if (!quotaEditing.value || quotaSaving.value) return
  quotaFailure.value = ''
  quotaSaving.value = true
  const p = quotaEditing.value
  const wasNew = !quotaAccount.value
  try {
    await invoke('save_connection', {
      accountId: quotaAccount.value?.id,
      provider: p.id,
      name: quotaTitle.value || p.name,
      pinned: true,
      fields: quotaFields.value,
    })
    // 配置通过事件广播到达前端，轮询找到刚保存 / 更新后的账号。
    let found: Account | undefined
    for (let i = 0; i < 20 && !found; i++) {
      found = (config.value?.accounts || []).find(
        (a) =>
          a.provider === p.id &&
          (quotaAccount.value ? a.id === quotaAccount.value.id : (a.name || p.name) === (quotaTitle.value || p.name)),
      )
      if (!found) await new Promise((r) => setTimeout(r, 50))
    }
    if (found) quotaAccount.value = found
    if (!keepOpen) {
      backToQuotaList()
      if (wasNew) page.value = 'overview'
    }
  } catch (e) {
    quotaFailure.value = String(e)
  } finally {
    quotaSaving.value = false
  }
}
async function quotaBrowserOpen() {
  if (!quotaEditing.value) return
  quotaFailure.value = ''
  if (!quotaAccount.value) {
    await quotaSave(true)
    if (!quotaAccount.value) return
  }
  try {
    await invoke('quota_browser_open', { id: quotaAccount.value.id })
    await refreshBrowserState()
  } catch (e) {
    quotaFailure.value = error(String(e))
  }
}
async function quotaBrowserComplete() {
  if (!quotaAccount.value) return
  try {
    await invoke('quota_browser_complete', { id: quotaAccount.value.id })
    await refreshBrowserState()
    quotaVerified.value = true
  } catch (e) {
    quotaFailure.value = String(e)
  }
}
async function quotaRemove(a: Account) {
  try {
    await invoke('remove_connection', { id: a.id })
    if (quotaAccount.value?.id === a.id) quotaAccount.value = undefined
  } catch (e) {
    quotaFailure.value = String(e)
  }
}
async function remove() {
  try {
    await invoke('remove_connection', { id: removing.value!.id })
    removing.value = undefined
  } catch (e) {
    failure.value = String(e)
  }
}
defineExpose({ open, edit, visible, cancel, close })
</script>
<template>
  <!-- Quota 扩展额度源（M2）：26 家内置 provider -->
  <form v-if="page === 'connections' && quotaPage && !quotaEditing" class="settings-page connection quota-page" @submit.prevent>
    <section class="card">
      <div class="row source">
        <button type="button" class="link" @click="closeQuotaPage">← {{ t('返回连接') }}</button>
        <b class="push">{{ t('扩展额度源') }} · {{ catalog.length }}</b>
      </div>
      <p>{{ t('内置 QuotaPanel 的 30 家平台接口：API Key、控制台 Cookie、浏览器登录窗口与自定义 JSON 映射。凭据存入 Windows 凭据管理器。') }}</p>
      <input v-model="quotaQuery" :placeholder="t('搜索平台名称或说明')" />
    </section>
    <section class="card quota-list">
      <div v-for="p in quotaCatalog" :key="p.id" class="quota-row">
        <div class="quota-info">
          <strong>{{ p.name }}</strong>
          <small class="muted">{{ credentialLabel[p.credential] || p.credential }}</small>
          <p>{{ p.description }}</p>
          <div v-if="quotaAccounts(p.id).length" class="quota-chips">
            <span v-for="a in quotaAccounts(p.id)" :key="a.id" class="quota-chip">
              <button type="button" class="link" @click="startQuota(p, a)">{{ a.name || p.name }} · {{ t('编辑') }}</button>
              <button type="button" class="link danger-text" @click="quotaRemove(a)">{{ t('删除') }}</button>
            </span>
          </div>
        </div>
        <button type="button" class="outline" @click="startQuota(p)">{{ t('添加连接') }}</button>
      </div>
      <p v-if="!quotaCatalog.length">{{ t('没有找到匹配的平台') }}</p>
    </section>
  </form>
  <form v-else-if="page === 'connections' && quotaPage && quotaEditing" class="settings-page connection quota-page" @submit.prevent="quotaSave(false)">
    <section class="card">
      <div class="row source">
        <button type="button" class="link" @click="backToQuotaList">← {{ t('返回扩展列表') }}</button>
        <b class="push">{{ quotaEditing.name }}</b>
      </div>
      <p>{{ quotaEditing.description }}</p>
      <small class="muted">{{ credentialLabel[quotaEditing.credential] || quotaEditing.credential }}</small>
    </section>
    <section class="card account-fields">
      <label>{{ t('显示名称') }}<input v-model="quotaTitle" :placeholder="quotaEditing.name" maxlength="80" /></label>
      <template v-if="quotaEditing.credential === 'browser_session'">
        <p>
          {{
            quotaAccount
              ? browserState?.has_session
                ? browserState.paused
                  ? t('已暂停（等待验证）。点击“验证登录”恢复自动查询。')
                  : t('已取得浏览器会话。可重新打开登录窗口或点击“验证登录”。')
                : t('尚未取得会话。点击“打开登录窗口”，在独立浏览器窗口中登录后回到这里点“验证登录”。')
              : t('先保存账号，再打开独立登录窗口完成登录或人机验证。登录态保存在独立浏览器档案中。')
          }}
        </p>
        <div class="row">
          <button type="button" class="action" :disabled="quotaSaving" @click="quotaBrowserOpen">
            {{ t('打开登录窗口') }}
          </button>
          <button type="button" class="outline" :disabled="!quotaAccount" @click="quotaBrowserComplete">
            {{ t('验证登录') }}
          </button>
          <button type="button" class="link" :disabled="!quotaAccount" @click="refreshBrowserState">
            {{ t('刷新状态') }}
          </button>
        </div>
      </template>
      <template v-else>
        <label v-for="f in quotaEditing.fields" :key="f.name" class="quota-field">
          {{ f.label }}<span v-if="f.required" class="required">*</span>
          <textarea
            v-if="f.multiline"
            v-model="quotaFields[f.name]"
            rows="8"
            spellcheck="false"
            :disabled="quotaSaving"
            :placeholder="f.hint"
            @input="quotaFieldChanged"
          ></textarea>
          <input
            v-else
            v-model="quotaFields[f.name]"
            :type="f.secret ? 'password' : 'text'"
            autocomplete="off"
            spellcheck="false"
            :disabled="quotaSaving"
            :placeholder="quotaAccount && f.secret ? t('留空不修改') : f.hint || f.label"
            @input="quotaFieldChanged"
          />
          <small v-if="f.hint" class="muted">{{ f.hint }}</small>
        </label>
        <small v-if="quotaEditing.docs_url" class="muted">{{ t('官方用量页面') }}：{{ quotaEditing.docs_url }}</small>
      </template>
    </section>
    <p class="notice" v-if="quotaFailure">{{ quotaFailure }}</p>
    <div class="row controls">
      <button
        v-if="quotaEditing.credential !== 'browser_session'"
        type="button"
        class="action"
        :disabled="quotaSaving || quotaTesting"
        @click="quotaVerify"
      >
        {{ t(quotaVerified ? '验证通过' : '测试连接') }}
      </button>
      <button v-if="quotaEditing.credential !== 'browser_session'" class="action" :disabled="quotaSaving || quotaTesting">
        {{ t('保存并连接') }}
      </button>
      <button v-else-if="!quotaAccount" type="button" class="action" :disabled="quotaSaving" @click="quotaSave(true)">
        {{ t('保存账号') }}
      </button>
    </div>
  </form>
  <form v-else-if="page === 'connections'" class="settings-page connection" @submit.prevent="submit">
    <section class="card">
      <div class="row source">
        <label>{{ t('数据来源') }}</label>
        <button type="button" class="outline" :disabled="!!current?.profile" @click="open">
          <img class="logo" :class="provider" :src="icon(provider)" alt="" />{{ nameFor(provider)
          }}<ChevronDown class="push" />
        </button>
        <button
          type="button"
          class="outline quota-entry"
          :title="t('扩展额度源')"
          @click="openQuotaPage"
        >
          {{ t('更多平台') }}
        </button>
        <button
          type="button"
          class="outline"
          @click="
            () => {
              cancelLogin()
              page = 'multi'
            }
          "
        >
          {{ t('管理多账户') }}
        </button>
      </div>
      <p v-if="!formLocal">{{ t('选择平台并按提示配置，再点“测试连接”。凭据仅在本机保存。') }}</p>
    </section>
    <section class="card account-fields">
      <h2>{{ formLocal ? t('本机登录') : providers[provider] + ' ' + t('凭据') }}</h2>
      <p v-if="formLocal">{{ builtIn ? 'CC Switch' : t(hints[provider]) }}</p>
      <p v-else-if="provider === 'nayuto'">{{ t(hints[provider]) }}</p>
      <button
        v-if="['claude', 'antigravity', 'openai', 'workbuddy'].includes(provider)"
        class="link disclosure"
        type="button"
        @click="invoke('provider_home', { provider }).catch(notify)"
      >
        {{ t('打开官方用量页面') }}
      </button>
      <label v-if="provider === 'antigravity'">
        {{ t('额度来源') }}
        <select :value="fields.ANTIGRAVITY_SOURCE || ''" :disabled="saving" @change="setSource">
          <option value="">{{ t('自动识别') }}</option>
          <option value="desktop">Antigravity {{ t('桌面版') }}</option>
          <option value="cli">Antigravity CLI (agy)</option>
        </select>
      </label>
      <button
        type="button"
        v-if="formLocal && !builtIn"
        class="link disclosure"
        @click="advanced = !advanced"
      >
        <ChevronRight :class="{ down: advanced }" />{{ t('高级设置') }}
      </button>
      <label v-if="advanced || adding || current?.profile || current?.name || prefs.multi"
        >{{ t('显示名称') }}<input v-model="title" :placeholder="providers[provider]" maxlength="80"
      /></label>
      <template v-if="(!formLocal || advanced) && !builtIn">
        <template
          v-for="k in provider === 'antigravity' && fields.ANTIGRAVITY_SOURCE
            ? []
            : definitions[provider]"
          :key="k"
        >
          <label>
            {{
              k === 'AUTH' && provider === 'deepseek' ? 'Bearer Token' : t(headings[k] || fieldNames[k])
            }}
            <span class="row">
              <input
                v-model="fields[k]"
                :type="secret(k) ? 'password' : 'text'"
                autocomplete="off"
                spellcheck="false"
                :disabled="saving || signingIn"
                :class="{ cookie: k === 'COOKIE' }"
                @input="fieldChanged"
                :placeholder="
                  secret(k) && current
                    ? t('留空不修改，清空已输入内容可移除')
                    : isPath(k)
                      ? t('自动识别')
                      : t(fieldNames[k])
                "
              />
              <button
                type="button"
                v-if="isPath(k)"
                class="outline"
                :title="t('选择路径')"
                @click="browse(k)"
              >
                <FolderOpen />
              </button>
            </span>
          </label>
          <div
            class="between"
            v-if="
              (provider === 'deepseek' && k === 'AUTH') ||
              (provider === 'openai' && k === 'ORGANIZATION') ||
              (['mimo', 'workbuddy'].includes(provider) && k === 'COOKIE')
            "
          >
            <small>{{
              t(
                signingIn
                  ? provider === 'openai'
                    ? '登录后，在此验证并保存本次会话。'
                    : '请在独立登录窗口中完成登录，然后点“验证并保存”。'
                  : hints[provider],
              )
            }}</small>
            <button type="button" class="outline" :disabled="saving" @click="signIn">
              {{ t(signingIn ? '验证并保存' : '浏览器授权…') }}
            </button>
            <button v-if="signingIn" type="button" class="link" @click="cancelLogin">
              {{ t('手动填写') }}
            </button>
          </div>
        </template>
        <label v-if="endpoints[provider]"
          >{{ t('平台地址') }}<input :value="endpoints[provider]" readonly
        /></label>
      </template>
    </section>
    <p class="notice" v-if="failure">{{ failure }}</p>
    <div class="row controls">
      <button
        v-if="!builtIn && !(provider === 'openai' && signingIn)"
        type="button"
        class="action"
        :disabled="saving || signingIn"
        @click="verify"
      >
        {{ t(verified ? '验证通过' : '测试连接') }}
      </button>
      <button
        v-if="
          !builtIn && !(provider === 'openai' && signingIn) &&
          (!current || advanced || !formLocal || current.profile || provider === 'antigravity')
        "
        class="action"
        :disabled="saving || signingIn"
      >
        {{ t(provider === 'openai' ? '验证并保存' : '保存并连接') }}
      </button>
      <label class="push"
        >{{ t('在顶部和细环显示')
        }}<input
          type="checkbox"
          class="switch"
          :checked="formPinned"
          @change="setPinned($event, current)"
      /></label>
    </div>
  </form>
  <dialog
    ref="dialog"
    class="picker"
    :class="{ confirming: removing }"
    @cancel.prevent="removing ? (removing = undefined) : close()"
    @keydown="handleListKey"
    @click.self="close"
  >
    <div v-if="removing" class="confirm">
      <h2>{{ t('删除连接') }}</h2>
      <p v-if="failure" class="notice">{{ failure }}</p>
      <p>{{ t('删除') }} {{ name(removing) }} {{ t('的连接？本机 CLI 登录和用量历史会保留。') }}</p>
      <div class="row end">
        <button class="outline" @click="removing = undefined">{{ t('取消') }}</button>
        <button class="primary danger" @click="remove">{{ t('删除') }}</button>
      </div>
    </div>
    <div class="picker-body" v-else>
      <div class="between picker-title">
        <h1>{{ t('切换 AI 平台') }}</h1>
        <input ref="search" :placeholder="t('搜索 AI 平台')" v-model="query" @input="resetSelection" />
      </div>
      <small v-if="message" role="status" class="notice">{{ message }}</small>
      <div class="provider-list" ref="list" tabindex="0" :aria-label="t('切换 AI 平台')">
        <template v-for="(group, i) in [existing, available]" :key="i">
          <div v-if="group.length" class="group heading">
            <b>{{ t(i ? '可添加' : '已配置') }} · {{ group.length }}</b>
            <b :title="t('在顶部和细环显示')">{{ t('显示') }}</b>
          </div>
          <div
            v-for="a in group"
            :key="a.id"
            class="group provider-entry"
            :data-entry="a.id"
            :class="{ highlighted: selected === a.id }"
            @focusin="selected = a.id"
            @pointerdown="startReorder($event, a, group)"
          >
            <button
              class="grip"
              :title="t('拖动排序，调整顶部选项卡顺序')"
              :aria-label="t('排序') + ' ' + shortName(a)"
              :disabled="group.length < 2"
            >
              <GripVertical />
            </button>
            <button
              class="identity"
              :disabled="!!a.fields.CC_SWITCH_ACCOUNT_ID && !prefs.cc_switch"
              @click="a.revision ? selectAccount(a) : selectNew(a.provider)"
            >
              <img class="logo" :class="a.provider" :src="icon(a.provider)" alt="" />
              <strong class="clip">{{ shortName(a) }}</strong>
              <span v-if="active?.id === a.id">{{ t('当前') }}</span>
            </button>
            <input
              type="checkbox"
              class="switch"
              :aria-label="shortName(a) + ' ' + t('显示')"
              :checked="a.pinned"
              @pointerdown.stop
              @change="setPinned($event, a)"
            />
            <template v-if="a.revision">
              <button @pointerdown.stop @click="editExisting(a)">{{ t('编辑') }}</button>
              <button @pointerdown.stop @click="removing = a">{{ t('删除') }}</button>
            </template>
            <button v-else class="add link" @pointerdown.stop @click="selectNew(a.provider)">
              {{ t('添加连接') }}
            </button>
          </div>
        </template>
        <p v-if="!available.length && !existing.length">{{ t('没有找到匹配的平台') }}</p>
      </div>
    </div>
  </dialog>
</template>
<style scoped>
.picker {
  position: fixed;
  top: 49px;
  bottom: auto;
  margin: 0 auto;
  padding: 0;
  max-height: calc(100vh - 49px);
  width: 440px;
  max-width: calc(100% - 14px);
  color: var(--text);
  border: 1px solid var(--stroke);
  border-radius: 15px;
  background: var(--popup);
  box-shadow: 0 10px 40px var(--shadow);
  overflow: hidden;
}
.picker::backdrop {
  background: transparent;
}
.picker.confirming {
  inset: 0;
  margin: auto;
  width: 355px;
}
.confirm {
  padding: 20px;
}
.confirm p {
  margin: 14px 0;
}
.picker-body {
  padding: 14px;
  display: flex;
  flex-direction: column;
  max-height: calc(100vh - 51px);
}
.picker-title {
  padding-left: 10px;
  margin-bottom: 8px;
}
.picker-title input {
  height: 33px;
  width: 50%;
  background: var(--control);
}
.provider-list {
  overflow: auto;
  min-height: 90px;
}
.group {
  display: grid;
  align-items: center;
  grid-template-columns: minmax(0, 1fr) 42px 65px 65px;
  padding: 0 8px 0 10px;
}
.group.heading {
  height: 30px;
  background: var(--control);
  border-radius: 8px;
}
.heading b {
  color: var(--muted);
}
.heading b + b {
  text-align: center;
}
.provider-entry {
  grid-template-columns: 19px minmax(0, 1fr) 42px 65px 65px;
  padding-left: 3px;
  height: 44px;
  border-radius: 8px;
}
.provider-list:focus {
  outline: none;
}
.provider-entry .grip {
  width: 18px;
  padding: 0;
  color: var(--muted);
  cursor: grab;
  opacity: 0.66;
  touch-action: none;
}
.provider-entry.sorting .grip {
  cursor: grabbing;
}
.provider-list:focus .highlighted,
.provider-entry:hover {
  background: var(--control);
}
.identity {
  min-width: 0;
  padding: 0;
  gap: 10px;
  justify-content: start;
}
.provider-entry .identity:hover:not(:disabled) {
  background: transparent;
}
.identity strong {
  font-size: 13px;
  line-height: 18px;
}
.identity span {
  font-size: 11px;
  color: var(--link);
  padding: 1px 10px;
  border-radius: 12px;
  background: var(--tint);
  margin-left: -3px;
}
.identity .logo {
  width: 22px;
  height: 22px;
}
.provider-entry .switch {
  transform: scale(0.86);
  transform-origin: left center;
}
.provider-entry .add {
  grid-column: 4/6;
}
.source .outline:first-of-type {
  flex: 1;
  justify-content: start;
  font-size: 13px;
}
.source .logo {
  width: 20px;
  height: 20px;
}
.connection .card {
  padding-block: 14.5px;
}
.connection .account-fields {
  gap: 10px;
}
.connection {
  gap: 8px;
}
.account-fields label {
  align-items: stretch;
  flex-direction: column;
  gap: 4px;
}
.account-fields input {
  width: 100%;
}
.account-fields .row input {
  flex: 1;
}
.account-fields input.cookie {
  height: 60px;
}
.controls label {
  font-size: 12px;
}
.disclosure {
  align-self: start;
}
.down {
  transform: rotate(90deg);
}
.quota-page {
  overflow: auto;
}
.quota-row {
  display: flex;
  align-items: flex-start;
  gap: 10px;
  padding: 8px 0;
  border-bottom: 1px solid var(--stroke);
}
.quota-row:last-child {
  border-bottom: none;
}
.quota-info {
  flex: 1;
  min-width: 0;
}
.quota-info p {
  margin: 2px 0 0;
  font-size: 12px;
  color: var(--muted);
}
.quota-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-top: 4px;
}
.quota-chip {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 1px 8px;
  border-radius: 10px;
  background: var(--control);
  font-size: 12px;
}
.danger-text {
  color: var(--danger, #e5484d);
}
.quota-field {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.quota-field textarea {
  width: 100%;
  font-family: ui-monospace, Consolas, monospace;
  font-size: 12px;
  resize: vertical;
}
.required {
  color: var(--danger, #e5484d);
  margin-left: 2px;
}
.muted {
  color: var(--muted);
}
.quota-entry {
  white-space: nowrap;
}
</style>
