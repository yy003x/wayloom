import { useCallback, useEffect, useRef, useState } from 'react'
import { DataTable, Select, Tabs } from '@mz-gui/ui-kit'
import { action, call, describe, endpoints, lookupHost } from '../api'
import { Icon } from '../components/Icon'
import { EmptyState, Facts, SectionTitle, useDesk } from '../components/Workspace'

type Measurement = {
  node: string
  delay_ms?: number
  reused?: boolean
  idle_latency_ms?: number
  download?: { mbps: number }
  upload?: { mbps: number }
  error?: string
}
export function SpeedPage() {
  const { profile: p } = useDesk()
  const [running, setRunning] = useState(false),
    [message, setMessage] = useState('')
  const [target, setTarget] = useState('direct'),
    [kind, setKind] = useState('latency'),
    [url, setUrl] = useState(''),
    [report, setReport] = useState<{ revision: string; results: Measurement[] } | null>(null)
  const [progress, setProgress] = useState<{ revision: string; completed: number; total: number }>()
  useEffect(
    () =>
      window.wails.Events.On<{ revision: string; completed: number; total: number }>(
        'wayloom:speed',
        (e) => setProgress(e.data)
      ),
    []
  )
  const [groupURLs, setGroupURLs] = useState<Record<string, string>>({})
  useEffect(() => {
    setGroupURLs({})
    setReport(null)
  }, [p?.subscription?.id])
  if (!p) return null
  const choices = endpoints(p),
    selected = choices.some((o) => o.value === target) ? target : 'direct'
  const group = p.group_entries.find((g) => g.tag === selected)
  const key = kind + ':' + selected
  const targetURL = group
    ? (groupURLs[key] ?? (kind === 'latency' ? group.url_test?.url : '') ?? '')
    : url
  async function run(revision: string) {
    if (running) return
    setRunning(true)
    setMessage('')
    setReport(null)
    setProgress(undefined)
    try {
      const result = await action<{ revision: string; results: Measurement[] } | null>('speed', {
        target: selected,
        kind,
        revision,
        url: targetURL.trim() || null
      })
      setReport(result)
      if (!result) setMessage('测速期间配置已改变，请重新测试')
    } catch (e) {
      setMessage(describe(e))
    } finally {
      setRunning(false)
    }
  }
  return (
    <section>
      <SectionTitle title="测试出口节点或组" icon="speedometer" tone="violet" />
      <div className="row">
        <Select
          label="测速出口"
          disabled={running}
          value={selected}
          options={choices}
          onChange={(v) => {
            setTarget(v)
            setReport(null)
          }}
        />
        <Select
          label="测试项目"
          disabled={running}
          value={kind}
          options={[
            { value: 'latency', label: 'HTTP 延迟' },
            { value: 'bandwidth', label: '上下行带宽' }
          ]}
          onChange={(v) => {
            setKind(v)
            setUrl('')
            setReport(null)
          }}
        />
      </div>
      <label className="field">
        {kind === 'latency'
          ? '延迟目标网址（可留空）'
          : 'Network Quality 配置 HTTPS 地址（可留空）'}
        <input
          type="url"
          disabled={running}
          value={targetURL}
          onChange={(e) => {
            const v = e.target.value
            if (group) setGroupURLs({ ...groupURLs, [key]: v })
            else setUrl(v)
            setReport(null)
          }}
        />
      </label>
      <button className="primary" disabled={running} onClick={() => void run(p.revision)}>
        开始测速
      </button>
      {message && <p role="status">{message}</p>}
      {running && progress?.revision === p.revision && (
        <p role="status">
          已测 {progress.completed} / {progress.total}
        </p>
      )}
      {report?.revision === p.revision && (
        <DataTable
          caption="本次测速"
          columns={[
            { key: 'node', header: '节点' },
            { key: 'latency', header: '延迟' },
            { key: 'down', header: '下载' },
            { key: 'up', header: '上传' },
            { key: 'error', header: '错误' }
          ]}
          rows={report.results.map((n) => ({
            node: n.node,
            latency: n.error
              ? '—'
              : (n.delay_ms ?? n.idle_latency_ms) +
                ' ms' +
                (n.reused === false ? '（含建连）' : ''),
            down: n.download ? n.download.mbps + ' Mbps' : '—',
            up: n.upload ? n.upload.mbps + ' Mbps' : '—',
            error: n.error || '—'
          }))}
        />
      )}
    </section>
  )
}

interface Connection {
  id: string
  metadata?: {
    host?: string
    destinationIP?: string
    destinationPort?: string
    network?: string
    process?: string
    processPath?: string
  }
  rule?: string
  rulePayload?: string
  chains?: string[]
  upload?: number
  download?: number
}
function useDiagnosticSnapshot<T>(
  load: () => Promise<T>,
  active: boolean,
  auto: boolean,
  interval: number
) {
  const [snapshot, setSnapshot] = useState<T>()
  const [error, setError] = useState('')
  const pending = useRef<{ automatic: boolean } | null>(null)
  const read = useCallback(
    async (automatic = false) => {
      if (pending.current) {
        if (!automatic) pending.current.automatic = false
        return
      }
      const request = { automatic }
      pending.current = request
      try {
        const value = await load()
        if (pending.current === request) {
          setSnapshot(value)
          setError('')
        }
      } catch (e) {
        if (pending.current === request) setError(describe(e))
      } finally {
        if (pending.current === request) pending.current = null
      }
    },
    [load]
  )
  useEffect(() => {
    if (!active) return
    void read()
    return () => {
      pending.current = null
    }
  }, [active, read])
  useEffect(() => {
    if (!active || !auto) return
    const timer = window.setInterval(() => void read(true), interval)
    return () => {
      window.clearInterval(timer)
      // 暂停时保留当前快照，仍允许用户主动请求的结果返回。
      if (pending.current?.automatic) pending.current = null
    }
  }, [active, auto, interval, read])
  return { snapshot, error, refresh: () => void read() }
}

async function loadConnections() {
  const result = await action<{ connections: Connection[] | null }>('connections')
  return result.connections ?? []
}
const loadLogs = () => action<string>('logs')

export function ConnectionsPage({ active }: { active: boolean }) {
  const {
    status,
    busy,
    domainQuery: search,
    setDomainQuery: setSearch,
    navigate,
    setLookupNetwork
  } = useDesk()
  const [auto, setAuto] = useState(true)
  const enabled = active && !busy && !!status?.ready
  const {
    snapshot: rows = [],
    error,
    refresh
  } = useDiagnosticSnapshot(loadConnections, enabled, auto, 4000)
  const [detailFilter, setDetailFilter] = useState('')
  const detail = detailFilter.trim().toLowerCase()
  const host = lookupHost(search)
  const query = host || search.trim().toLowerCase()
  const shown = rows
    .map((r) => ({
      id: r.id,
      host: r.metadata?.host || r.metadata?.destinationIP || '',
      ip: r.metadata?.destinationIP || '',
      rule: [r.rule, r.rulePayload].filter(Boolean).join(' · ') || '内核未提供',
      port: r.metadata?.destinationPort || '—',
      process: r.metadata?.process || r.metadata?.processPath?.split(/[\\/]/).pop() || '—',
      net: r.metadata?.network || '—',
      chain: r.chains?.slice().reverse().join(' → ') || '内核未提供',
      bytes: (r.upload || 0) + ' / ' + (r.download || 0)
    }))
    .filter(
      (row) =>
        [row.host, row.ip].some((value) => value.toLowerCase().includes(query)) &&
        [row.process, row.chain].some((value) => value.toLowerCase().includes(detail))
    )
  return (
    <section>
      <SectionTitle title="实际连接" icon="diagram-3" tone="mint">
        <label>
          <input type="checkbox" checked={auto} onChange={(e) => setAuto(e.target.checked)} />{' '}
          自动刷新
        </label>
        <button disabled={!enabled} onClick={refresh}>
          刷新
        </button>
      </SectionTitle>
      <div className="row">
        <label className="field">
          网址、域名或 IP 地址
          <input
            type="search"
            placeholder="api.anthropic.com"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            onBlur={() => { if (host) setSearch(host) }}
          />
        </label>
        <label className="field">
          进程或出口
          <input
            type="search"
            value={detailFilter}
            onChange={(e) => setDetailFilter(e.target.value)}
          />
        </label>
        <button disabled={!host} onClick={() => navigate('rules')}>
          查看该地址的分流规则
        </button>
      </div>
      {error && <p role="alert">{error}</p>}
      {!status?.ready ? (
        <EmptyState
          icon="diagram-3"
          title={status?.state === 'stopped' ? '代理已停止' : '代理尚未就绪'}
          detail="启动代理后可查看活动连接。"
        />
      ) : !shown.length ? (
        <EmptyState
          icon="diagram-3"
          title={query || detail ? '没有匹配的连接' : '当前没有活动连接'}
          detail={
            query || detail
              ? '只显示仍然活跃的连接。可访问目标后刷新。'
              : '浏览网页或运行网络程序后，连接会显示在这里。'
          }
        />
      ) : (
        <div className="connection-table">
          <table>
            <caption>{shown.length} 条活动连接</caption>
            <thead>
              <tr>
                {['目标', '进程 / 协议', '实际命中规则', '实际出口链', '上传 / 下载（字节）'].map(
                  (h) => (
                    <th key={h} scope="col">
                      {h}
                    </th>
                  )
                )}
              </tr>
            </thead>
            <tbody>
              {shown.map((row) => (
                <tr key={row.id}>
                  <td>
                    <button
                      className="link"
                      disabled={!row.host}
                      title="查询该连接的配置规则"
                      onClick={() => {
                        setSearch(row.host)
                        if (['tcp', 'udp'].includes(row.net.toLowerCase()))
                          setLookupNetwork(row.net.toLowerCase())
                        navigate('rules')
                      }}
                    >
                      {(row.host.includes(':') ? '[' + row.host + ']' : row.host || '—') +
                        ':' +
                        row.port}
                    </button>
                  </td>
                  <td>
                    {row.process} · {row.net.toUpperCase()}
                  </td>
                  <td>{row.rule}</td>
                  <td>{row.chain}</td>
                  <td>{row.bytes}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  )
}
export function LogsPage({ active }: { active: boolean }) {
  const { busy, perform } = useDesk()
  const [auto, setAuto] = useState(false)
  const { snapshot: log, error, refresh } = useDiagnosticSnapshot(loadLogs, active, auto, 5000)
  return (
    <section>
      <SectionTitle title="最近的服务日志" icon="text-left">
        <label>
          <input type="checkbox" checked={auto} onChange={(e) => setAuto(e.target.checked)} />{' '}
          自动刷新
        </label>
        <button disabled={busy} onClick={refresh}>
          <Icon name="arrow-clockwise" size={13} />
          刷新
        </button>
        <button
          disabled={!log || busy}
          onClick={() =>
            perform(async () => {
              await call('CopyText', log)
              return '已复制日志'
            })
          }
        >
          <Icon name="copy" size={13} />
          复制
        </button>
      </SectionTitle>
      {error && <p role="alert">{error}</p>}
      {log ? (
        <pre className="log-output">{log}</pre>
      ) : (
        !error && (
          <EmptyState
            icon="text-left"
            title="暂无日志"
            detail="启动代理并产生流量后，内核输出会显示在这里。"
          />
        )
      )}
    </section>
  )
}

interface Outlet {
  target: string
  chain?: string[]
  error?: string
  ip?: string
}
interface OutletSnapshot {
  revision: string
  selections: Outlet[]
}
const sameOutlet = (a: Outlet, b: Outlet) =>
  a.target === b.target &&
  !!a.chain &&
  !!b.chain &&
  a.chain.length === b.chain.length &&
  a.chain.every((n, i) => n === b.chain?.[i])
interface Health {
  id: string
  result: { summary: string; detail?: string }
}
export function NetworkChecks({ active }: { active: boolean }) {
  const { profile, status, perform, busy } = useDesk()
  const [outlets, setOutlets] = useState<OutletSnapshot>(),
    [outletError, setOutletError] = useState(''),
    [watch, setWatch] = useState(0),
    [physical, setPhysical] = useState<{ interface: string; ip: string }>(),
    [health, setHealth] = useState<Health[]>([])
  const [interfaces, setInterfaces] = useState<string[]>([]),
    [iface, setIface] = useState(''),
    [interfaceError, setInterfaceError] = useState('')
  async function readInterfaces() {
    try {
      const list = await action<string[]>('interfaces')
      setInterfaces(list)
      setIface((current) => (list.includes(current) ? current : list[0] || ''))
      setInterfaceError(list.length ? '' : '没有可用的物理网卡')
    } catch (e) {
      setInterfaces([])
      setIface('')
      setInterfaceError(describe(e))
    }
  }
  const checks: Record<string, string> = {
    company: '公司内网',
    domestic: '国内网站',
    overseas: '国外网站',
    public: '其他网站'
  }
  useEffect(() => {
    setPhysical(undefined)
    setHealth([])
  }, [status?.ready, status?.mode, status?.mixed_port, status?.tun])
  useEffect(() => {
    setOutlets(undefined)
    setOutletError('')
    if (!active || !watch || !status?.ready) return
    let live = true
    let timer: number | undefined
    async function read() {
      try {
        const next = await action<OutletSnapshot>('outlets')
        if (!live) return
        setOutlets((previous) => ({
          revision: next.revision,
          selections: next.selections.map((row) => ({
            ...row,
            ip:
              previous?.revision === next.revision
                ? previous.selections.find((old) => sameOutlet(old, row))?.ip
                : undefined
          }))
        }))
        setOutletError('')
      } catch (e) {
        if (live) {
          setOutlets(undefined)
          setOutletError(describe(e))
        }
      } finally {
        if (live) timer = window.setTimeout(read, 5000)
      }
    }
    void read()
    return () => {
      live = false
      window.clearTimeout(timer)
    }
  }, [
    active,
    watch,
    profile?.revision,
    status?.ready,
    status?.mode,
    status?.mixed_port,
    status?.tun
  ])
  return (
    <div className="network-checks">
      <div className="network-heading">
        <h3>出口 IP</h3>
        <span>{iface}</span>
      </div>
      <div className="actions">
        <button disabled={busy} onClick={() => perform(readInterfaces)}>
          {interfaces.length ? '刷新网卡' : '读取网卡'}
        </button>
        {interfaces.length > 0 && (
          <Select
            label="物理网卡"
            value={iface}
            options={interfaces.map((value) => ({ value, label: value }))}
            onChange={(v) => {
              setIface(v)
              setPhysical(undefined)
            }}
          />
        )}
        <button
          disabled={busy}
          onClick={() =>
            perform(async () => {
              const r = await action<{ ip: string; interface: string }>('exit-ip', {
                physical: true,
                interface: iface || undefined
              })
              setPhysical(r)
            })
          }
        >
          查询物理网卡出口 IP
        </button>
        <button disabled={busy || !status?.ready} onClick={() => setWatch((v) => v + 1)}>
          读取运行中的出口
        </button>
      </div>
      {interfaceError && <p role="alert">{interfaceError}</p>}
      {physical && (!iface || physical.interface === iface) && (
        <p>
          物理网卡 · {physical.interface} · {physical.ip}
        </p>
      )}
      {outletError && <p role="alert">{outletError}</p>}
      {outlets?.selections.map((row) => (
        <div className="row" key={row.target}>
          <span>{row.chain?.join(' → ') || row.target}</span>
          {row.error || row.ip}
          {row.chain && (
            <button
              disabled={busy}
              onClick={() =>
                perform(async () => {
                  const r = await action<{ ip: string }>('exit-ip', {
                    revision: outlets.revision,
                    target: row.target,
                    chain: row.chain,
                    node: row.chain?.at(-1)
                  })
                  setOutlets((current) =>
                    current?.revision === outlets.revision
                      ? {
                          ...current,
                          selections: current.selections.map((now) =>
                            sameOutlet(row, now) ? { ...now, ip: r.ip } : now
                          )
                        }
                      : current
                  )
                })
              }
            >
              查询节点出口 IP
            </button>
          )}
        </div>
      ))}
      <div className="network-heading">
        <h3>网站健康</h3>
        <button
          disabled={busy || !status?.ready}
          onClick={() =>
            perform(async () => {
              setHealth([])
              setHealth(await action<Health[]>('health'))
            })
          }
        >
          检查网站健康
        </button>
      </div>
      {health.map((h) => (
        <p key={h.id}>
          {checks[h.id] || h.id} · {h.result.summary} {h.result.detail}
        </p>
      ))}
      <details>
        <summary>运行详情</summary>
        <Facts items={{ 内核控制端口: profile ? `${profile.api_port}（配置值）` : '—' }} />
      </details>
    </div>
  )
}

type DiagnosticTab = 'network' | 'speed' | 'logs'
export function DiagnosticsPage({ active }: { active: boolean }) {
  const [tab, setTab] = useState<DiagnosticTab>('network')
  return (
    <>
      <Tabs<DiagnosticTab>
        ariaLabel="网络诊断"
        value={tab}
        onChange={setTab}
        options={[
          { value: 'network', label: '网络检查' },
          { value: 'speed', label: '出口测速' },
          { value: 'logs', label: '运行日志' }
        ]}
      />
      <section hidden={tab !== 'network'}>
        <NetworkChecks active={active && tab === 'network'} />
      </section>
      <div hidden={tab !== 'speed'}>
        <SpeedPage />
      </div>
      <div hidden={tab !== 'logs'}>
        <LogsPage active={active && tab === 'logs'} />
      </div>
    </>
  )
}
