import { useEffect, useRef, useState } from 'react'
import { DataTable, Select, Tabs } from '@mz-gui/ui-kit'
import ServiceRules from './ServiceRules'
import { action, configuredPath, describe, modes, ruleCriteria, type Mode } from '../api'
import { SectionTitle, useDesk, type RulesView } from '../components/Workspace'

interface Lookup {
  revision: string
  first: number | null
  uncertain: boolean
  matches: { priority: number; certain: boolean }[]
  fallback: string
  mode: Mode
}
const pageSize = 50

export default function RulesPage({ active }: { active: boolean }) {
  const { profile, status, rulesView: view, setRulesView: setView } = useDesk()
  return <>
    <Tabs<RulesView> ariaLabel="分流规则" value={view} onChange={setView} options={[
      { value: 'overview', label: '规则总览' }, { value: 'services', label: '系统服务' }, { value: 'personal', label: '个人规则' }
    ]} />
    <RuleOverview active={active && view === 'overview'} />
    {active && view === 'services' && profile && <ServiceRules key={profile.revision} profile={profile} ready={!!status?.ready} />}
  </>
}

function RuleOverview({ active }: { active: boolean }) {
  const {
    profile: p,
    domainQuery,
    setDomainQuery,
    lookupNetwork: network,
    setLookupNetwork: setNetwork,
    navigate
  } = useDesk()
  const [group, setGroup] = useState('')
  const [filter, setFilter] = useState('')
  const [page, setPage] = useState(0)
  const [lookup, setLookup] = useState<{ key: string; result?: Lookup; error?: string }>()
  const inFlight = useRef<Promise<Lookup> | null>(null)
  const host = domainQuery.trim().toLowerCase().replace(/\.$/, '')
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
  const matches = new Map(result?.matches.map((m) => [m.priority, m.certain]))
  const ordered = [...p.local_rules, ...p.rule_entries].map((r, i) => ({
    priority: i + 1,
    number: '#' + (i + 1),
    source:
      i < p.personal_rule_count
        ? '个人规则'
        : i < p.local_rules.length
          ? '飞连内网 · corplink-rules.json'
          : i < p.local_rules.length + p.ordinary_rule_count
            ? '导入规则'
            : '系统规则',
    title: String(r.label || '分流规则'),
    criteria: ruleCriteria(r),
    outlet: String(r.outbound || r.action || '—'),
    hit:
      matches.get(i + 1) === false
        ? '待运行时确认'
        : i + 1 === result?.first
          ? '首条确定匹配'
          : '也匹配'
  }))
  const outletLabels = new Map(p.service_entries.map((s) => [s.tag, s.name]))
  for (const row of ordered) {
    if (!outletLabels.has(row.outlet))
      outletLabels.set(
        row.outlet,
        row.outlet === 'reject' ? '拒绝' : row.outlet === 'direct' ? '直连' : row.outlet
      )
  }
  const filtered = ordered.filter(
    (row) =>
      (!group || row.outlet === group) &&
      (!host || matches.has(row.priority)) &&
      [row.title, row.criteria, row.outlet, row.source].some((text) =>
        text.toLowerCase().includes(filter.trim().toLowerCase())
      )
  )
  const pages = Math.ceil(filtered.length / pageSize)
  const current = Math.max(0, Math.min(page, pages - 1))
  const first = result?.first ? ordered[result.first - 1] : undefined
  const resolvedOutlet = (tag: string) => configuredPath(p, tag)
  return (
    <>
      <section>
        <SectionTitle title="查询配置出口" icon="signpost-split" />
        <div className="row">
          <label className="field">
            域名或 IP 地址
            <input
              type="search"
              placeholder="api.anthropic.com"
              value={domainQuery}
              onChange={(e) => {
                setDomainQuery(e.target.value)
                setPage(0)
              }}
            />
          </label>
          <Select
            label="连接协议"
            value={network}
            options={['tcp', 'udp'].map((value) => ({ value, label: value.toUpperCase() }))}
            onChange={(v) => {
              setNetwork(v)
              setPage(0)
            }}
          />
          <button disabled={!host} onClick={() => navigate('connections')}>
            查看该地址的活动连接
          </button>
        </div>
        {host && (
          <p role={answer?.error ? 'alert' : 'status'}>
            {answer?.error ||
              (!result
                ? '正在查询…'
                : result.mode !== 'rule'
                  ? modes[result.mode] + ' · 配置出口 ' + resolvedOutlet(result.fallback)
                  : result.uncertain
                    ? '需运行时确认。若前面的候选规则未命中，将使用' +
                      (first
                        ? ' ' + first.number + ' → ' + resolvedOutlet(first.outlet)
                        : '默认出口 ' + resolvedOutlet(result.fallback))
                    : first
                      ? '按配置命中 ' +
                        first.number +
                        ' ' +
                        first.title +
                        ' → ' +
                        resolvedOutlet(first.outlet)
                      : '未匹配显式规则 → ' + resolvedOutlet(result.fallback))}
          </p>
        )}
        {host && (
          <small>按已保存规则推断。依赖 DNS、远程规则集或系统入口的转发，以实际连接为准。</small>
        )}
        {first?.source.startsWith('飞连内网') && <button onClick={() => navigate('corp')}>去飞连内网编辑</button>}
      </section>
      <section>
        <SectionTitle
          title="规则优先级"
          subtitle={
            p.mode === 'rule'
              ? '从上往下匹配 · 未命中走 ' + resolvedOutlet(p.fallback)
              : modes[p.mode] + '模式下跳过以下规则'
          }
          icon="card-list"
        >
          <button onClick={() => navigate('corp')}>编辑内网规则</button>
        </SectionTitle>
        <div className="row">
          <Select
            label="服务组或出口"
            value={group}
            options={[
              { value: '', label: '全部出口' },
              ...Array.from(outletLabels, ([value, label]) => ({ value, label }))
            ]}
            onChange={(v) => {
              setGroup(v)
              setPage(0)
            }}
          />
          <label className="field">
            筛选列表
            <input
              type="search"
              value={filter}
              placeholder="规则名称、条件或出口"
              onChange={(e) => {
                setFilter(e.target.value)
                setPage(0)
              }}
            />
          </label>
        </div>
        <DataTable
          caption="配置规则（按原始优先级）"
          columns={[
            { key: 'number', header: '优先级' },
            { key: 'source', header: '来源' },
            { key: 'title', header: '规则' },
            { key: 'criteria', header: '匹配条件' },
            { key: 'outlet', header: '出口 / 动作' },
            ...(host ? [{ key: 'hit' as const, header: '查询结果' }] : [])
          ]}
          rows={filtered.slice(current * pageSize, (current + 1) * pageSize)}
        />
        {!filtered.length && (!host || result) && <p className="hint">当前筛选条件下没有规则。</p>}
        {pages > 1 && (
          <nav className="actions" aria-label="规则分页">
            <button disabled={current === 0} onClick={() => setPage(current - 1)}>
              上一页
            </button>
            <span>
              {current + 1} / {pages}
            </span>
            <button disabled={current + 1 >= pages} onClick={() => setPage(current + 1)}>
              下一页
            </button>
          </nav>
        )}
      </section>
    </>
  )
}
