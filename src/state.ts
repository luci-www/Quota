import { t, locale } from './i18n'
import { computed, ref, shallowRef, watchEffect } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { Account, CatalogProvider, Config, Preferences, Reading, Status } from './types'

export const providers: Record<string, string> = {
  codex: 'Codex',
  claude: 'Claude Code',
  cursor: 'Cursor',
  antigravity: 'Gemini',
  deepseek: 'DeepSeek',
  mimo: '小米 MiMo',
  nayuto: 'NayutoAI',
  openai: 'OpenAI API',
  workbuddy: 'WorkBuddy',
}
export const local: Record<string, string> = {
  codex: 'Codex',
  claude: 'Claude Code',
  gemini: 'Gemini CLI',
  antigravity: 'Antigravity',
  zcode: 'ZCode 桌面端',
  'zcode-cli': 'ZCode CLI',
  qwen: 'Qwen Code',
  'qoder-cn': 'Qoder CN CLI',
  codebuddy: 'CodeBuddy Code',
  dsh: 'DeepSeek Harness',
  kimi: 'Kimi Code CLI',
  minimax: 'MiniMax Code CLI',
  mimo: 'MiMo Code',
  trae: 'TRAE CLI',
  doubao: '豆包 CLI',
  deepcode: 'Deep Code',
}
const logos = import.meta.glob('../assets/providers/*.svg', {
  eager: true,
  import: 'default',
  query: '?url',
})
const files: Record<string, string> = {
  codex: 'openai',
  openai: 'openai',
  'openai-api': 'openai',
  claude: 'claude-color',
  'claude-web': 'claude-color',
  cursor: 'cursor',
  'cursor-web': 'cursor',
  deepseek: 'deepseek-color',
  antigravity: 'gemini-color',
  gemini: 'gemini-color',
  workbuddy: 'workbuddy',
  mimo: 'xiaomimimo',
  doubao: 'doubao-color',
  'doubao-work': 'doubao-color',
  'trae-cn': 'trae-color',
  'qoder-cn': 'qoder-color',
  volcengine: 'volcengine-color',
  kimi: 'kimi-color',
  'kimi-code': 'kimi-color',
  minimax: 'minimax-color',
  'qwen-cloud': 'qwen-color',
  'alibaba-coding': 'bailian-color',
  zai: 'zhipu-color',
  copilot: 'copilot-color',
  openrouter: 'openrouter',
  chutes: 'chutes',
  custom: 'custom',
}
export function icon(provider: string) {
  return logos['../assets/providers/' + (files[provider] || 'generic') + '.svg'] as string
}
export const quotaNames = ref<Record<string, string>>({})
export const quotaCatalogProviders = ref<CatalogProvider[]>([])
export function providerLabel(id: string) {
  return providers[id] || quotaNames.value[id] || id
}
/** 拉取扩展额度源目录（显示名 + 表单字段 + 凭据类型；后端不可用时静默忽略）。 */
export async function loadQuotaCatalog() {
  try {
    const list = await invoke<CatalogProvider[]>('quota_catalog')
    quotaCatalogProviders.value = list
    quotaNames.value = Object.fromEntries(list.map((p) => [p.id, p.name]))
  } catch {
    /* e2e 或旧后端无此命令时保持空表 */
  }
}
export const config = shallowRef<Config>()
export const prefs = computed(() => config.value!.prefs)
export const accounts = computed(() =>
  config.value!.accounts.filter(
    (a) =>
      (!a.profile || prefs.value.multi) && (!a.fields.CC_SWITCH_ACCOUNT_ID || prefs.value.cc_switch),
  ),
)
export const active = computed(() => accounts.value.find((a) => a.id === prefs.value.active))
export const readings = ref<Record<string, Status>>({})
export function status(a?: Account) {
  const item = a && readings.value[a.id]
  // 连接编辑完成后旧请求仍可能到达，只有当前这一版配置能展示读数。
  return item && item.revision === a?.revision ? item : undefined
}
export const current = computed(() => status(active.value))
interface Notices {
  peak?: boolean
  reference?: number
  estimate?: [number, number]
  announced?: number
  expires?: number
}
export const notices = ref<Notices>({})
export const message = ref('')
export const now = ref(Date.now())
export const page = ref('overview')
export const analyticalDate = ref<{ day: string; provider: string }>()
export const analyticsFilter = shallowRef<{
  provider: string
  model: string
  project: string
  start: string
  end: string
  period: number
}>()
export const dark = ref(true)
export const material = ref<'glass' | 'solid' | 'basic'>('basic')
export const surfaceLevel = computed(() => {
  const p = prefs.value
  return material.value === 'basic'
    ? dark.value
      ? (p.dark_transparency ?? 16)
      : (p.light_transparency ?? 12)
    : ((dark.value ? p.dark_opacity : p.light_opacity) ?? p.opacity)
})

let surfaceRevision = 0
export async function applySurface(outline: number[][] = []) {
  const revision = ++surfaceRevision
  const result = await invoke<'glass' | 'solid' | 'basic'>('apply_surface', {
    glass: prefs.value.glass,
    outline,
  }).catch(() => 'basic' as const)
  // 快速换样式或主题时较早的回调可能晚到，不能覆盖正在显示的材质。
  if (revision === surfaceRevision) material.value = result || 'basic'
}
let timer: number
export function notify(text: unknown) {
  message.value = t(String(text))
  clearTimeout(timer)
  timer = window.setTimeout(() => {
    message.value = ''
  }, 4200)
}
export async function rendered(selector: string) {
  const ready = () => {
    const box = document.querySelector(selector)?.getBoundingClientRect()
    return !!box && box.width > 0 && box.height > 0
  }
  const off = await listen('render-check', () => {
    off()
    void invoke('rendered', { ok: ready(), echoed: true })
  })
  const smoke = await invoke<boolean>('rendered', { ok: ready(), echoed: false })
  if (!smoke) off()
  return smoke
}
export async function start() {
  await listen<Config>('configuration', (e) => (config.value = e.payload))
  await listen<[string, Status]>('reading', (e) => {
    const [id, item] = e.payload
    // 已切号的旧任务可能在新快照之后回调，丢弃它以免有效的新值被挤掉。
    if (config.value && !config.value.accounts.some((a) => a.id === id && a.revision === item.revision))
      return
    readings.value[id] = item
  })
  await listen<Notices>('notices', (e) => (notices.value = e.payload))
  notices.value = await invoke<Notices>('notices')
  config.value = await invoke<Config>('configuration')
  void loadQuotaCatalog()
  readings.value = { ...(await invoke<Record<string, Status>>('snapshots')), ...readings.value }
  const media = matchMedia('(prefers-color-scheme: dark)')
  const osDark = ref(media.matches)
  media.onchange = (e) => (osDark.value = e.matches)
  watchEffect(() => {
    const p = prefs.value
    locale.value = p.language || 'system'
    const root = document.documentElement
    root.lang = locale.value === 'system' ? navigator.language : locale.value
    dark.value = p.theme === 'system' ? osDark.value : p.theme === 'dark'
    root.dataset.theme = dark.value ? 'dark' : 'light'
    root.style.setProperty(
      '--accent',
      p.sync_accent === false ? (dark.value ? p.dark_accent : p.light_accent) : p.accent,
    )
    // 背景不透明度支持 0–100：0 = 完全透明，100 = 完全不透明（实色）。
    const minimum = dark.value ? 56 : 76
    const maximum = dark.value ? 240 : 248
    const alpha =
      material.value === 'glass'
        ? (minimum + ((maximum - minimum) * Math.min(100, Math.max(0, surfaceLevel.value))) / 100) / 255
        : material.value === 'solid'
          ? 1
          : 1 - Math.min(100, Math.max(0, surfaceLevel.value)) / 100
    root.dataset.material = material.value
    root.style.setProperty('--surface-alpha', String(alpha))
  })
  setInterval(() => {
    now.value = Date.now()
  }, 15000)
}
export function save(patch: Partial<Preferences>) {
  return invoke('save_preferences', { patch }).then(
    () => true,
    (e) => {
      notify(e)
      return false
    },
  )
}
export function choose(a: Account) {
  page.value = 'overview'
  return save({ active: a.id })
}
export function refresh(id?: string) {
  return invoke('refresh', { id }).catch(notify)
}
export function option(
  a: Account,
  options: { pinned?: boolean; background?: boolean; position?: number },
) {
  return invoke('account_options', { id: a.id, ...options }).then(
    () => true,
    (e) => {
      notify(e)
      return false
    },
  )
}
export function name(a: Account) {
  return a.name || t(providers[a.provider] || quotaNames.value[a.provider] || a.provider)
}
export function compact(n: number) {
  if (n >= 1e9) return (n / 1e9).toFixed(2) + 'B'
  if (n >= 1e6) return (n / 1e6).toFixed(2) + 'M'
  if (n >= 1e3) return (n / 1e3).toFixed(1) + 'K'
  return n.toLocaleString()
}
export function amount(data?: Reading, short = false, provider?: string) {
  if (data?.windows.length) return Math.round(data.windows[0].remaining) + '%'
  if (data?.unlimited) return short ? '∞' : t('不限量')
  if (provider === 'antigravity' && data?.metrics) {
    const count = Object.values(data.metrics)[0]
    if (count != null) return short ? compact(count) : count.toLocaleString()
  }
  if (data?.balance == null) return '—'
  const value = data.balance
  if (data.currency === 'credits') return short ? compact(value) : value.toLocaleString() + t(' 积分')
  return (
    (data.currency === 'USD' ? '$' : '¥') +
    (short && value >= 100 ? compact(Math.round(value)) : value.toFixed(2))
  )
}
export function duration(s: number) {
  const minutes = Math.ceil(s / 60)
  if (minutes < 1) return t('即将重置')
  if (minutes < 60) return minutes + t(' 分钟')
  if (minutes < 1440) return Math.floor(minutes / 60) + t(' 小时 ') + (minutes % 60) + t(' 分钟')
  return Math.floor(minutes / 1440) + t(' 天 ') + Math.floor((minutes % 1440) / 60) + t(' 小时')
}
export function error(code: string) {
  return (
    (
      {
        AUTH_EXPIRED: t('登录已过期，请重新连接'),
        NOT_CONFIGURED: t('未找到可用凭据，请检查连接'),
        CC_SWITCH_OFFLINE: t('CC Switch 未连接'),
        CC_SWITCH_NOT_CONFIGURED: t('未找到 CC Switch 托管账户'),
        CC_SWITCH_NOT_INSTALLED: t('未安装 CC Switch'),
        CC_SWITCH_RESTART_REQUIRED: t('请先从托盘退出 CC Switch 后重新连接'),
        RATE_LIMITED: t('请求频繁，稍后自动重试'),
        NETWORK_ERROR: t('网络连接失败'),
        NETWORK_TIMEOUT: t('连接超时'),
        PERMISSION_DENIED: t('账户没有访问权限'),
        NO_DATA: t('未返回可用额度'),
        PROJECT_REQUIRED: t('请填写 Google Cloud 项目 ID'),
        STALE_DATA: t('本机快照已过期'),
        AGY_ERROR: t('请检查 Antigravity CLI 登录和网络连接'),
        AGY_MISSING: t('未安装 agy，可选择自动识别或桌面版'),
        DESKTOP_ERROR: t('Antigravity 暂时无法读取额度'),
        INVALID_RESPONSE: t('平台返回的数据格式异常'),
        ACCOUNT_INACTIVE: t('账户暂不可用'),
        SERVER_ERROR: t('平台服务暂不可用'),
      } as Record<string, string>
    )[code] || t('获取失败，请检查账户连接')
  )
}

// 1.x 允许尚未连接的平台也显示快捷入口，不能为此创建空凭据或发起采集。
const pinKey = 'quota.provider.shortcuts'
function loadExtra(): string[] {
  try {
    const value = JSON.parse(localStorage.getItem(pinKey) || 'null')
    if (Array.isArray(value))
      return value.filter((id) => typeof id === 'string' && Object.hasOwn(providers, id))
  } catch {
    /* 本地布局损坏时保留已配置的平台 */
  }
  return config.value?.accounts.length ? [] : ['codex', 'claude', 'cursor']
}
// 旧版 2.0 的未连接入口存在 WebView，首次修改后统一由桌面配置广播到两个窗口。
export const extraPins = computed(() => prefs.value.extra_pins ?? loadExtra())
export function toggleExtra(id: string, on: boolean) {
  const ids = new Set(extraPins.value)
  if (on) ids.add(id)
  else ids.delete(id)
  return save({ extra_pins: [...ids] })
}

// 连接重新保存会更换 revision，未连接平台还没有账户 ID。使用平台和档案的稳定标识。
export const entryKey = (a: Account) => (a.profile ? 'profile:' + a.id : a.provider)
function sorted(entries: Account[], keys: string[] = []) {
  const rank = new Map(keys.map((key, index) => [key, index]))
  return entries.sort(
    (a, b) => (rank.get(entryKey(a)) ?? keys.length) - (rank.get(entryKey(b)) ?? keys.length),
  )
}
// 平台列表默认排序：Claude、GPT（Codex / OpenAI）、Cursor 置顶，其后优先中国厂商，再其他海外平台，自定义平台垫底。
const preferredProviders = [
  'claude',
  'codex',
  'cursor',
  'openai',
  'deepseek',
  'doubao',
  'doubao-work',
  'trae-cn',
  'qoder-cn',
  'workbuddy',
  'mimo',
  'nayuto',
  'kimi',
  'kimi-code',
  'minimax',
  'qwen-cloud',
  'alibaba-coding',
  'zai',
  'volcengine',
  'antigravity',
  'claude-web',
  'codex-web',
  'openai-api',
  'cursor-web',
  'copilot',
  'openrouter',
  'opencode',
  'opendesign',
  'commandcode',
  'factory',
  'devin',
  'devpass',
  'clinepass',
  'codebuff',
  'chutes',
  'grok',
  'ibmbob',
  'synthetic',
  'warp',
  'custom',
]
function preferredRank(id: string) {
  const index = preferredProviders.indexOf(id)
  return index < 0 ? preferredProviders.length : index
}
export const platformEntries = computed(() => {
  const connected = config.value!.accounts.filter((a) => !a.profile || prefs.value.multi)
  const allIds = [...new Set([...Object.keys(providers), ...Object.keys(quotaNames.value)])]
  const available = allIds
    .filter((id) => !connected.some((a) => a.provider === id))
    .sort((a, b) => preferredRank(a) - preferredRank(b) || a.localeCompare(b))
    .map((provider) => ({
      provider,
      id: 'add-' + provider,
      revision: '',
      pinned: extraPins.value.includes(provider),
      name: '',
      fields: {},
      background: false,
      profile: false,
      legacy: false,
    }))
  const connectedSorted = sorted([...connected], prefs.value.provider_order)
  return [...connectedSorted, ...available]
})
export const shortcuts = computed(() =>
  platformEntries.value.filter((a) => a.pinned && (!a.revision || accounts.value.includes(a))),
)
export const railItems = computed(() => {
  const visible = shortcuts.value.filter((a) => !a.profile)
  // 额外账户随所属平台开关显示，长按排序只修改细环，不重排顶部。
  const profiles = accounts.value.filter(
    (a) => a.profile && a.background && visible.some((p) => p.provider === a.provider),
  )
  return sorted([...visible, ...profiles], prefs.value.ring_order)
})
export function reorderEntries(items: Account[], from: Account, to: Account, ring = false) {
  const key = ring ? 'ring_order' : 'provider_order'
  const ids = items.map(entryKey)
  const start = ids.indexOf(entryKey(from)),
    end = ids.indexOf(entryKey(to))
  if (start < 0 || end < 0 || start === end) return
  // 只交换当前筛选结果占用的位置，隐藏项和另一分组保留自己的顺序。
  const all = (ring ? railItems.value : platformEntries.value).map(entryKey)
  const order = [...new Set([...(prefs.value[key] || []), ...all])]
  if (
    all.filter((id) => ids.includes(id)).some((id, i) => id !== ids[i]) ||
    ids.some((id) => !all.includes(id))
  )
    return
  ids.splice(end, 0, ...ids.splice(start, 1))
  let i = 0
  return save({ [key]: order.map((id) => (ids.includes(id) ? ids[i++] : id)) })
}
export function shortName(a: Account) {
  return a.name || ({ claude: 'Claude', mimo: 'MiMo' } as Record<string, string>)[a.provider] || providerLabel(a.provider)
}
export function dayKey(offset = 0) {
  const d = new Date(now.value)
  d.setDate(d.getDate() + offset)
  return [
    d.getFullYear(),
    String(d.getMonth() + 1).padStart(2, '0'),
    String(d.getDate()).padStart(2, '0'),
  ].join('-')
}
export const interval = computed(() => prefs.value.minute_interval || 5)
export const chartType = computed(() => prefs.value.minute_chart || 'bar')
