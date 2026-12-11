import { useEffect, useState } from 'react'
import { DataTable, Select } from '@mz-gui/ui-kit'
import { action, describe, endpoints } from '../api'
import { SectionTitle, useDesk } from '../components/Workspace'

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
      <SectionTitle title="测试出口节点或组" />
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
  metadata?: { host?: string; destinationIP?: string; destinationPort?: string; network?: string }
  chains?: string[]
  upload?: number
  download?: number
}
export function ConnectionsPage({ active }: { active: boolean }) {
  const { status, busy } = useDesk(),
    [rows, setRows] = useState<Connection[]>([]),
    [error, setError] = useState(''),
    [epoch, setEpoch] = useState(0)
  useEffect(() => {
    if (!active || busy || !status?.ready) {
      setRows([])
      return
    }
    let live = true,
      reading = false
    const read = async () => {
      if (reading) return
      reading = true
      try {
        const v = await action<{ connections: Connection[] | null }>('connections')
        if (live) {
          setRows(v.connections || [])
          setError('')
        }
      } catch (e) {
        if (live) setError(describe(e))
      } finally {
        reading = false
      }
    }
    void read()
    const id = setInterval(read, 4000)
    return () => {
      live = false
      clearInterval(id)
    }
  }, [active, status?.ready, epoch, busy])
  return (
    <section>
      <SectionTitle title="内核连接">
        <button disabled={busy} onClick={() => setEpoch((v) => v + 1)}>
          刷新
        </button>
      </SectionTitle>
      {error && <p role="alert">{error}</p>}
      {!status?.ready ? (
        <p>启动代理后可查看活动连接。</p>
      ) : (
        <DataTable
          caption={rows.length + ' 条活动连接'}
          columns={[
            { key: 'target', header: '目标' },
            { key: 'net', header: '协议' },
            { key: 'chain', header: '出口链' },
            { key: 'bytes', header: '上传 / 下载（字节）' }
          ]}
          rows={rows.map((r) => ({
            target:
              (r.metadata?.host || r.metadata?.destinationIP || '—') +
              ':' +
              (r.metadata?.destinationPort || '—'),
            net: r.metadata?.network || '—',
            chain: r.chains?.join(' → ') || '—',
            bytes: (r.upload || 0) + ' / ' + (r.download || 0)
          }))}
        />
      )}
    </section>
  )
}
export function LogsPage({ active }: { active: boolean }) {
  const { busy, perform } = useDesk(),
    [log, setLog] = useState(''),
    [error, setError] = useState('')
  useEffect(() => {
    if (!active) return
    let live = true
    void action<string>('logs')
      .then((v) => {
        if (live) {
          setLog(v)
          setError('')
        }
      })
      .catch((e) => {
        if (live) setError(describe(e))
      })
    return () => {
      live = false
    }
  }, [active])
  return (
    <section>
      <SectionTitle title="最近的服务日志">
        <button
          disabled={busy}
          onClick={() =>
            perform(async () => {
              setLog(await action<string>('logs'))
              setError('')
            })
          }
        >
          刷新
        </button>
      </SectionTitle>
      {error && <p role="alert">{error}</p>}
      <pre>{log}</pre>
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
    [physical, setPhysical] = useState(''),
    [health, setHealth] = useState<Health[]>([])
  const [interfaces, setInterfaces] = useState<string[]>([]),
    [iface, setIface] = useState('')
  const checks: Record<string, string> = {
    company: '公司内网',
    domestic: '国内网站',
    overseas: '国外网站',
    public: '其他网站'
  }
  useEffect(() => {
    setPhysical('')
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
    <section>
      <SectionTitle title="网络诊断" />
      <div className="actions">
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
        <button
          disabled={busy}
          onClick={() =>
            perform(async () => {
              const list = await action<string[]>('interfaces')
              setInterfaces(list)
              setIface(list[0] || '')
              if (!list.length) return '没有可用的物理网卡'
            })
          }
        >
          读取物理网卡
        </button>
        {interfaces.length > 0 && (
          <Select
            label="物理网卡"
            value={iface}
            options={interfaces.map((value) => ({ value, label: value }))}
            onChange={(v) => {
              setIface(v)
              setPhysical('')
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
              setPhysical(r.interface + ' · ' + r.ip)
            })
          }
        >
          查询物理网卡出口 IP
        </button>
        <button disabled={busy || !status?.ready} onClick={() => setWatch((v) => v + 1)}>
          读取运行中的出口
        </button>
      </div>
      {physical && <p>物理网卡 · {physical}</p>}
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
      {health.map((h) => (
        <p key={h.id}>
          {checks[h.id] || h.id} · {h.result.summary} {h.result.detail}
        </p>
      ))}
    </section>
  )
}
