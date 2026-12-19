import { useEffect, useState } from 'react'
import { action, describe, endpoints, type Profile } from '../api'
import { Facts } from './Workspace'

interface Selection { target: string; revision: string; chain: string[] }
interface Runtime {
  connection?: { chain: string[]; rule?: string; payload?: string } | null
  connection_error?: string
  probe?: Selection
  error?: string
}
export default function RuleRuntime({ profile, ready, host, network, outlet, uncertain }: {
  profile: Profile; ready: boolean; host: string; network: string; outlet: string | null; uncertain: boolean
}) {
  const [live, setLive] = useState<Runtime>()
  const revision = profile.rule_revision
  useEffect(() => {
    if (!ready) return
    let current = true
    let timer: number
    async function read() {
      try {
        const state = await action<Runtime>('lookup-runtime', { host, network, outlet, rule_revision: revision })
        if (current) setLive(state)
      } catch (e) {
        if (current) setLive({ error: describe(e) })
      } finally {
        if (current) timer = window.setTimeout(read, 5000)
      }
    }
    timer = window.setTimeout(read, 350)
    return () => { current = false; window.clearTimeout(timer) }
  }, [host, network, outlet, ready, revision])

  if (!ready) return <p>代理未就绪，暂时无法读取活动连接或检测出口 IP。</p>
  if (!live) return <p role="status">正在读取运行中的出口…</p>
  return <RuntimeResult key={JSON.stringify(live.probe)} live={live} profile={profile}
    network={network} uncertain={uncertain} />
}

function RuntimeResult({ live, profile, network, uncertain }: {
  live: Runtime; profile: Profile; network: string; uncertain: boolean
}) {
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState('')
  async function measure(selection: Selection) {
    setBusy(true)
    try {
      const { ip } = await action<{ ip: string }>('exit-ip', {
        ...selection, node: selection.chain.at(-1), rule_outlet: true
      })
      setResult(ip + ' · ' + new Date().toLocaleTimeString())
    } catch (e) {
      setResult(describe(e))
    } finally {
      setBusy(false)
    }
  }
  const labels = new Map(endpoints(profile).map((e) => [e.value, e.label]))
  for (const group of profile.service_entries) labels.set(group.tag, group.label)
  labels.set('selected', '共用出口')
  const label = (tag: string) => live.error ? tag : labels.get(tag) || tag
  const observed = live.connection
  const chain = observed?.chain ?? live.probe?.chain ?? []
  const items: Record<string, string> = {}
  if (observed) items['内核匹配规则'] = [observed.rule, observed.payload].filter(Boolean).join(' · ') || '内核未提供'
  if (chain.length) {
    items['转发路径'] = chain.map(label).join(' → ')
    items['最终节点'] = label(chain[chain.length - 1])
  }
  const probe = live.probe
  let ipStatus = '配置匹配拒绝规则，无出口 IP'
  if (live.error) ipStatus = live.error
  else if (probe) ipStatus = busy ? '检测中…' : result || '尚未检测'
  else if (observed) ipStatus = '内核未提供出口链'
  else if (live.connection_error) ipStatus = '无法确认实际出口'
  else if (uncertain) ipStatus = '暂无活动连接，实际出口待确认'
  items['出口 IP（HTTPS 实测）'] = ipStatus
  return <div className="lookup-runtime">
    <strong>{observed ? '已观察到该地址的一条 ' + network.toUpperCase() + ' 连接' : '配置出口探测'}</strong>
    {!observed && <p className="hint">{live.connection_error ? '活动连接读取失败：' + live.connection_error
      : live.connection === null ? '当前没有该地址的活动连接。' : ''}{probe && ' 下方探测使用配置预测的出口。'}</p>}
    <Facts items={items} />
    {probe && <>
      <p className="hint">点击检测将通过上方出口向 Cloudflare 发送 HTTPS 请求。</p>
      <button disabled={busy} onClick={() => measure(probe)}>{result ? '重新检测出口 IP' : '检测出口 IP'}</button>
    </>}
  </div>
}
