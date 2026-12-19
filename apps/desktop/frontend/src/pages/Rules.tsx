import { useEffect, useRef, useState } from 'react'
import { Select, Tabs } from '@mz-gui/ui-kit'
import ServiceRules from './ServiceRules'
import { action, configuredPath, describe, lookupHost, modes, ruleCriteria, type Mode } from '../api'
import { Facts, SectionTitle, useDesk, type RulesView } from '../components/Workspace'
import RuleRuntime from '../components/RuleRuntime'

interface Lookup {
  revision: string
  first: number | null
  uncertain: boolean
  matches: { priority: number; certain: boolean; pending?: 'dns' | 'rule_set' }[]
  outlet: string | null
  fallback: string
  mode: Mode
}
const layers = ['个人规则', '飞连内网', '订阅与导入', '系统基础规则', '系统产品分类', '地区分类'] as const

interface OverviewRow {
  priority: number
  layer: typeof layers[number]
  title: string
  service: string
  serviceLabel: string
  criteria: string
  outlet: string
  path: string
}

function RuleLayer({ name, rows, total, range, searching, result }: {
  name: string
  rows: OverviewRow[]
  total: number
  range: string
  searching: boolean
  result?: Lookup
}) {
  const [limit, setLimit] = useState(12)
  const hits = new Map(result?.matches.map((m) => [m.priority, m.certain]))
  function verdict(priority: number) {
    if (!hits.has(priority)) return ''
    if (result?.first && priority > result.first) return '前序规则优先'
    if (!hits.get(priority)) return '可能优先匹配'
    return result?.uncertain ? '配置预测' : '首条命中'
  }
  return (
    <details className="rule-layer" open={searching || undefined}>
      <summary><strong>{name}</strong><span>{rows.length === total ? total + ' 条' : rows.length + ' / ' + total + ' 条'}</span><small>{range}</small></summary>
      <ol className="rule-items">
        {rows.slice(0, limit).map((r) => (
          <li key={r.priority}>
            <details className="rule-item">
              <summary>
                <span className="rule-rank">#{r.priority}</span>
                <span><strong>{r.title}</strong>{r.serviceLabel && <small>{r.serviceLabel}</small>}</span>
                <span className="rule-destination">{r.path}</span>
                {result && <small className={r.priority === result.first && !result.uncertain ? 'rule-winner' : ''}>{verdict(r.priority)}</small>}
              </summary>
              <div className="rule-criteria">{r.criteria}</div>
            </details>
          </li>
        ))}
      </ol>
      {rows.length > limit && <button onClick={() => setLimit(limit + 12)}>再显示 {Math.min(12, rows.length - limit)} 条</button>}
    </details>
  )
}

export default function RulesPage({ active }: { active: boolean }) {
  const { profile, status, rulesView: view, setRulesView: setView } = useDesk()
  return <>
    <Tabs<RulesView> ariaLabel="分流规则" value={view} onChange={setView} options={[
      { value: 'overview', label: '规则总览' }, { value: 'services', label: '系统服务' }, { value: 'personal', label: '个人规则' }
    ]} />
    <RuleOverview active={active && view === 'overview'} />
    {profile && <ServiceRules active={active && view === 'services'} profile={profile} ready={!!status?.ready} />}
  </>
}

function RuleOverview({ active }: { active: boolean }) {
  const {
    profile: p,
    status,
    domainQuery,
    setDomainQuery,
    lookupNetwork: network,
    setLookupNetwork: setNetwork,
    openConfig,
    navigate
  } = useDesk()
  const [group, setGroup] = useState('')
  const [filter, setFilter] = useState('')
  const [lookup, setLookup] = useState<{ key: string; result?: Lookup; error?: string }>()
  const inFlight = useRef<Promise<Lookup> | null>(null)
  const host = lookupHost(domainQuery)
  const revision = p?.rule_revision
  const key = JSON.stringify([host, network, revision])
  useEffect(() => {
    if (!host || !active || !revision) return
    let live = true
    const timer = window.setTimeout(async () => {
      try {
        if (inFlight.current) await inFlight.current.catch(() => undefined)
        if (!live) return
        const request = action<Lookup>('lookup-rule', { host, network })
        inFlight.current = request
        const result = await request.finally(() => {
          inFlight.current = null
        })
        if (live)
          setLookup(
            result.revision === revision
              ? { key, result }
              : { key, error: '配置已改变，等待读取最新版本。' }
          )
      } catch (e) {
        if (live) setLookup({ key, error: describe(e) })
      }
    }, 350)
    return () => {
      live = false
      clearTimeout(timer)
    }
  }, [active, host, key, network, revision])
  if (!p || !active) return null
  const answer = lookup?.key === key ? lookup : undefined
  const result = answer?.result
  const serviceLabels = new Map(p.service_entries.map((s) => [s.name, s.label]))
  const serviceLabel = (id: string) => serviceLabels.get(id) || id
  const matches = new Map(result?.matches.map((m) => [m.priority, m.certain]))
  const outletOptions = new Map<string, string>()
  function outletPath(tag: string) {
    const known = outletOptions.get(tag)
    if (known !== undefined) return known
    const path = configuredPath(p!, tag)
    outletOptions.set(tag, path)
    return path
  }
  const ordered: OverviewRow[] = [...p.local_rules, ...p.rule_entries].map((r, i) => {
    const service = String(r.service || '')
    const tag = String(r.outbound || r.action || '—')
    const outlet = p.service_entries.find((s) => s.name === service && s.tag === tag)?.node || tag
    let layer: OverviewRow['layer']
    if (r.source === 'personal') layer = '个人规则'
    else if (r.source === 'internal') layer = '飞连内网'
    else if (r.source === 'import') layer = '订阅与导入'
    else if (r.source !== 'classification') layer = '系统基础规则'
    else if (service === 'Mainland' || service === 'Overseas') layer = '地区分类'
    else layer = '系统产品分类'
    return { priority: i + 1, layer, title: String(r.label || '分流规则'), service,
      serviceLabel: serviceLabel(service), criteria: ruleCriteria(r), outlet, path: outletPath(outlet) }
  })
  const first = result?.first ? ordered[result.first - 1] : undefined
  const preceding = result?.matches.filter((hit) => !hit.certain &&
    (result.first === null || hit.priority < result.first)) ?? []
  const ruleQuery = !!host && p.mode === 'rule'
  const other = p.service_entries.some((s) => s.name === 'Other' && s.rules.length)
  const otherPin = p.service_entries.find((s) => s.name === 'Other' && s.tag === p.fallback)?.node
  const fallbackTag = otherPin || p.fallback
  const fallbackPath = outletPath(fallbackTag)
  const fallbackName = other ? serviceLabel('Other') + ' · 兜底出口' : '兜底出口'
  const service = first?.service || p.service_entries.find((s) => s.tag === result?.outlet)?.name ||
    (!first && result?.mode === 'rule' && other ? 'Other' : '')
  const facts: Record<string, string> = {}
  if (result) {
    facts['查询目标'] = host + ' · ' + network.toUpperCase()
    facts['匹配规则'] = first ? '#' + first.priority + ' ' + first.title
      : result.mode === 'rule' ? '使用兜底出口' : modes[result.mode]
    if (first) facts['规则来源'] = first.layer
    if (service) facts['服务组'] = serviceLabel(service)
    const path = result.outlet ? configuredPath(p, result.outlet) : '拒绝连接'
    facts['配置转发路径'] = service && result.outlet && p.service_entries.find((s) => s.name === service)?.tag !== result.outlet
      ? serviceLabel(service) + ' → ' + path : path
  }
  const services = new Set(ordered.map((r) => r.service).filter(Boolean))
  if (other) services.add('Other')
  const needle = filter.trim().toLowerCase()
  const visible = ordered.filter((r) =>
    (!ruleQuery || matches.has(r.priority)) &&
    (!group || group === 'outlet:' + r.outlet || group === 'service:' + r.service) &&
    (!needle || [r.title, r.serviceLabel, r.service, r.criteria, r.outlet, r.path, r.layer, '#' + r.priority]
      .some((s) => s.toLowerCase().includes(needle)))
  )
  const showFallback = p.mode === 'rule' && (!ruleQuery || (!!result && !first)) &&
    (!group || group === 'outlet:' + fallbackTag || (other && group === 'service:Other')) &&
    (!needle || (fallbackName + ' ' + fallbackPath).toLowerCase().includes(needle))

  return (
    <>
      <section>
        <SectionTitle title="查询地址去向" icon="signpost-split" />
        <div className="row">
          <label className="field">
            网址、域名或 IP 地址
            <input type="search" placeholder="例如 https://www.disneyplus.com/zh/" value={domainQuery}
              onChange={(e) => setDomainQuery(e.target.value)}
              onBlur={() => { if (host) setDomainQuery(host) }} />
          </label>
          <Select label="连接协议" value={network}
            options={['tcp', 'udp'].map((value) => ({ value, label: value.toUpperCase() }))}
            onChange={setNetwork} />
          {host && <button onClick={() => navigate('connections')}>查看活动连接</button>}
        </div>
        {domainQuery.trim() && !host && <p role="alert">请输入包含主机名的网址、域名或 IP 地址。</p>}
        {host && <div className="rule-result" role={answer?.error ? 'alert' : 'status'}>
          {answer?.error || (!result ? '正在查询…'
            : <>
              <strong>{result.uncertain ? '按配置预测的去向' : '按配置确定的去向'}</strong>
              <Facts items={facts} />
              {preceding.length > 0 && <details>
                <summary>有 {preceding.length} 条更优先的规则需核对{[...new Set(preceding.map((hit) =>
                  hit.pending === 'dns' ? 'DNS 返回的 IP' : '运行中的规则集'))].join('和')}，展开查看</summary>
                <p>连接时先检查以下规则。命中任一条就用它的出口，全部跳过才使用上方路径。</p>
                <ul>{preceding.map((hit) => {
                  const row = ordered[hit.priority - 1]
                  return <li key={hit.priority}>#{hit.priority} {row?.title} · {hit.pending === 'rule_set'
                    ? '需要内核运行时的规则集' : '需要 DNS 实际返回的 IP'} → {row?.path}</li>
                })}</ul>
              </details>}
              <RuleRuntime key={JSON.stringify([key, status?.ready])} profile={p} ready={!!status?.ready}
                host={host} network={network} outlet={result.outlet} uncertain={result.uncertain} />
            </>)}
        </div>}
        {first?.layer === '飞连内网' && <button onClick={() => navigate('corp')}>编辑飞连规则</button>}
      </section>

      <section>
        <SectionTitle title="规则优先级" icon="card-list"
          subtitle={p.mode === 'rule' ? '个人规则 → 飞连内网 → 普通导入 → 模板 → 系统服务。按顺序匹配，首条命中决定出口。'
            : modes[p.mode] + '模式已跳过以下规则。'} />
        <div className="row rule-profile">
          <span>个人配置文件</span>
          <button type="button" className="link mono" title="在 JSON 编辑器中打开" onClick={() => openConfig('json')}>
            {p.profile_path}
          </button>
        </div>
        <div className="row rule-filters">
          <label className="field">
            筛选规则
            <input type="search" placeholder="名称、域名或序号" value={filter}
              onChange={(e) => setFilter(e.target.value)} />
          </label>
          <Select label="按服务或出口筛选" value={group} onChange={setGroup}
            options={[{ value: '', label: '全部服务与出口' },
              ...[...services].map((s) => ({ value: 'service:' + s, label: '服务 · ' + serviceLabel(s) })),
              ...Array.from(outletOptions, ([tag, path]) => ({ value: 'outlet:' + tag, label: '出口 · ' + path }))]} />
        </div>
        {layers.map((layer) => {
          const rows = visible.filter((r) => r.layer === layer)
          if (!rows.length) return null
          const all = ordered.filter((r) => r.layer === layer)
          const range = '#' + all[0].priority + (all.length > 1 ? '–#' + all[all.length - 1].priority : '')
          return <RuleLayer key={JSON.stringify([layer, host, network, needle, group, revision])}
            name={layer} rows={rows} total={all.length} range={range} searching={ruleQuery || !!needle || !!group} result={ruleQuery ? result : undefined} />
        })}
        {showFallback && <div className="rule-fallback"><strong>{fallbackName}</strong>
          <span>前面均未命中 → {fallbackPath}</span></div>}
        {!visible.length && !showFallback && (!ruleQuery || result) && <p className="hint">没有符合当前条件的规则。</p>}
      </section>
    </>
  )
}
