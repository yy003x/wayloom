export type Mode = 'rule' | 'global' | 'direct'
export const modes: Record<Mode, string> = {
  rule: '规则分流',
  global: '全局代理',
  direct: '全部直连'
}
export type Theme = 'system' | 'light' | 'dark'
export type DnsUpstream = { type: 'local'; server?: never } | { type: 'udp' | 'https'; server: string }
export interface Preferences {
  theme: Theme
  daily: boolean
  checkRules?: boolean
  autoRules?: boolean
}
export interface Node {
  corplink: boolean
  tag: string
  label: string
  protocol: string
  server: string
  port: number
  has_password: boolean
  account: string | null
}
export interface Group {
  tag: string
  label?: string
  outbounds: string[]
  selected: string
  url_test?: { url: string }
}
export interface Profile {
  profile_path: string
  system_rules_path: string
  rule_pack_version?: string | null
  rule_pack_rollback?: boolean
  rule_revision: string
  version: string
  revision: string
  platform: string
  mode: Mode
  tun: boolean
  system_proxy: boolean
  mixed_port: number
  api_port: number
  selected: string
  fallback: string
  nodes: Node[]
  groups: number
  rules: number
  group_entries: Group[]
  ordinary_rule_count: number
  personal_rule_count: number
  service_names: string[]
  service_outlets: string[]
  uses_shared_outlet: boolean
  uses_corplink: boolean
  probe_error?: string | null
  tun_checks?: { company_url?: string }
  imported_service_rule_count: number | null
  service_entries: { name: string; label: string; tag: string; node: string | null; default_outlet: string | null; target: string | null; rules: Record<string, unknown>[] }[]
  rule_entries: Record<string, unknown>[]
  local_rules: Record<string, unknown>[]
  dns: DnsUpstream | null
  subscription: { id: string; updated: number } | null
}
export interface Status {
  state: string
  ready: boolean
  mode?: Mode
  tun: boolean | null
  tun_ipv6?: boolean | null
  dns_upstream?: { type?: string; server?: string } | null
  system_proxy: boolean | null
  version?: string
  mixed_port: number | null
  cleanup_detail?: string
  can_resume_tun?: boolean
  needs_helper_update?: boolean
  tun_error?: string
  system_proxy_error?: string
}
export const states: Record<string, string> = {
  stopped: '已停止',
  running: '运行中',
  local_only: '仅本地端口',
  cleanup_required: '停止未完成',
  unhealthy: '代理异常'
}
export function tunCloseResult(current: Status, released: boolean, failure?: string) {
  if (failure !== undefined) {
    let detail = current.cleanup_detail || current.tun_error
    if (current.tun && current.ready && current.state === 'running') {
      detail = released ? '已恢复原 TUN' : '当前 TUN 仍在运行'
    }
    throw new Error(['关闭 TUN 失败', detail, failure].filter(Boolean).join('。'))
  }
  if (current.tun !== false || !current.ready || !['local_only', 'running'].includes(current.state)) {
    throw new Error(current.cleanup_detail || current.tun_error || '尚未确认 TUN 已释放且本地代理已就绪')
  }
  return 'TUN 已关闭，本地代理已就绪'
}
export interface Preview {
  format: string
  base: string
  nodes: number
  groups: number
  mode: Mode
  effective_rules: number
  fallback: string
  selection_default: string | null
  selection_live: string | null
  selection_note: string | null
  empty_refresh: boolean
  issues: string[]
  missing: { tag: string; account: string; server: string; port: number }[]
}
export interface ImportRequest {
  data: string
  base?: string
  url?: string
  source_id?: string
  confirm_empty?: boolean
  refresh?: boolean
  template: string
  credentials?: Record<string, string>
}
declare global {
  interface Window {
    wails: {
      Call: { ByName<T>(method: string, ...args: unknown[]): Promise<T> }
      Events: { On<T = unknown>(name: string, callback: (event: { data: T }) => void): () => void }
    }
  }
}
export function call<T>(method: string, ...args: unknown[]) {
  return window.wails.Call.ByName<T>('main.DesktopService.' + method, ...args)
}
export function action<T>(name: string, request: unknown = null) {
  return call<T>('Action', name, request)
}
export function describe(e: unknown) {
  if (e instanceof Error) {
    const cause = e.cause as { message?: string } | undefined
    return cause?.message || e.message
  }
  if (e && typeof e === 'object' && 'message' in e) return String(e.message)
  return String(e)
}

export function lookupHost(input: string): string {
  const value = input.trim()
  // 保留裸域名和 IP 的输入语义，活动连接也用它做部分匹配。
  if (/^[a-z\d.-]+$/i.test(value)) return value.toLowerCase().replace(/\.$/, '')

  let address = value
  if (value.startsWith('//')) {
    address = 'https:' + value
  } else if (!/^(?:https?|wss?|ftp):/i.test(value) && !/^[a-z][a-z\d+.-]*:\/\//i.test(value)) {
    const authority = value.split(/[/?#]/, 1)[0]
    if (!authority || authority.includes('@')) return ''
    // URL 的 IPv6 主机需要方括号，查询框也接受直接粘贴的 IPv6。
    const bareIPv6 = authority === value && !value.startsWith('[') && value.indexOf(':') !== value.lastIndexOf(':')
    address = 'https://' + (bareIPv6 ? '[' + value + ']' : value)
  }
  try {
    const url = new URL(address)
    if (!['http:', 'https:', 'ws:', 'wss:', 'ftp:'].includes(url.protocol)) return ''
    return url.hostname.replace(/^\[|\]$/g, '').replace(/\.$/, '')
  } catch {
    return ''
  }
}

const ruleFields = {
  domain: '精确域名', domain_suffix: '域名后缀', domain_keyword: '域名关键词',
  ip_cidr: 'IP 网段', rule_set: '规则集', network: '协议'
}
export function ruleCriteria(rule: Record<string, unknown>): string {
  return Object.entries(ruleFields).filter(([key]) => rule[key] != null).map(([key, name]) => {
    const value = rule[key]
    return name + '：' + (Array.isArray(value) ? value.join('、') : String(value))
  }).join(' · ')
}

export function endpoints(p: Profile) {
  return [
    { value: 'direct', label: '直连' },
    ...p.nodes.map((n) => ({ value: n.tag, label: n.label || n.tag })),
    ...p.group_entries.map((g) => ({ value: g.tag, label: g.label || g.tag }))
  ]
}

export function serviceOutletOptions(p: Profile) {
  const allowed = new Set(p.service_outlets)
  const groups = new Set(p.group_entries.map((g) => g.tag))
  return endpoints(p).filter((o) => allowed.has(o.value)).map(({ value, label }) => ({
    value, label: (groups.has(value) ? '分组-' : '节点-') + label
  }))
}

export function configuredPath(p: Profile, tag: string): string {
  const labels = new Map(endpoints(p).map((e) => [e.value, e.label]))
  const path: string[] = []
  const seen = new Set<string>()
  while (!seen.has(tag)) {
    seen.add(tag)
    if (tag === 'selected') {
      path.push(p.mode === 'global' ? '全局代理出口' : '规则共用出口')
      tag = p.selected
      continue
    }
    const service = p.service_entries.find((s) => s.tag === tag)
    path.push(service?.label || labels.get(tag) || (tag === 'reject' ? '拒绝' : tag))
    if (service) {
      const target = service.node ?? service.default_outlet
      if (!target) return [...path, '待选择出口'].join(' → ')
      tag = target
      continue
    }
    const group = p.group_entries.find((g) => g.tag === tag)
    if (!group) break
    if (group.url_test) {
      path.push('内核自动选择')
      break
    }
    tag = group.selected
  }
  return path.join(' → ')
}
