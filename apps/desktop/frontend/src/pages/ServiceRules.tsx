import { useEffect, useState } from 'react'
import { ImmediateOutletSelect } from '../components/ImmediateOutletSelect'
import { action, call, describe, endpoints, modes, ruleCriteria, type Profile } from '../api'
import { ConfirmAction, SectionTitle, useDesk, useDraft } from '../components/Workspace'

interface LiveSelection {
  target?: string
  revision?: string
  chain?: string[]
  error?: string
}
const latencyURLs: Record<string, string> = {
  Anthropic: 'https://claude.ai/robots.txt',
  Models: 'https://www.google.com/generate_204',
  General: 'https://github.com/robots.txt',
  Leisure: 'https://www.netflix.com/robots.txt',
  Checks: 'https://speed.cloudflare.com/robots.txt',
  Mainland: 'https://www.baidu.com/robots.txt',
  Overseas: 'https://www.wikipedia.org/robots.txt',
  Other: 'https://www.apple.com/robots.txt'
}

function ServiceProbe({ name, live }: { name: string; live: LiveSelection }) {
  const [running, setRunning] = useState(false)
  const [delay, setDelay] = useState<number>()
  const [ip, setIP] = useState('')
  const [error, setError] = useState('')
  async function run(kind: 'latency' | 'ip') {
    if (running) return
    setRunning(true)
    setError('')
    const request = {
      service: name, target: live.target, revision: live.revision, chain: live.chain, node: live.chain?.at(-1)
    }
    try {
      if (kind === 'latency') {
        setDelay(undefined)
        const result = await action<{ delay_ms: number }>('service-latency', {
          ...request, url: latencyURLs[name]
        })
        setDelay(result.delay_ms)
      } else {
        setIP('')
        const result = await action<{ ip: string }>('exit-ip', request)
        setIP(result.ip)
      }
    } catch (e) {
      setError(describe(e))
    } finally {
      setRunning(false)
    }
  }
  return (
    <div className="row">
      <button disabled={running} title={latencyURLs[name]} onClick={() => void run('latency')}>测延迟</button>
      <button disabled={running} onClick={() => void run('ip')}>查出口 IP</button>
      <span role="status">{[running && '检测中…', delay != null && delay + ' ms', ip, error].filter(Boolean).join(' · ')}</span>
    </div>
  )
}
interface RulesDocument { base: string; text: string; path: string; issue?: string }
const readRules = () => action<RulesDocument>('system-rules-read')

export default function ServiceRules({ profile: p, ready, active }: { profile?: Profile; ready: boolean; active: boolean }) {
  const { busy, perform, status } = useDesk()
  const [skip, setSkip] = useState(false)
  const [doc, setDoc] = useState<RulesDocument>()
  const [text, setText] = useState('')
  const [incoming, setIncoming] = useState<string>()
  const dirty = !!doc && (text !== doc.text || incoming !== undefined)
  useDraft('system-rules', dirty)
  function load(next: RulesDocument) { setDoc(next); setText(next.text); setIncoming(undefined) }
  const open = () => perform(async () => { if (!doc) load(await readRules()) })
  const fetchRules = () => perform(async () => {
    const base = doc || await readRules()
    const value: unknown = JSON.parse(await call<string>('FetchSystemRules'))
    if (!Array.isArray(value) || !value.length) throw new Error('下载的服务分类必须是非空规则数组')
    if (!doc) load(base)
    setIncoming(JSON.stringify(value, null, 2))
  })
  const save = () => perform(async () => {
    if (!doc) return
    const rules: unknown = JSON.parse(incoming ?? text)
    if (!Array.isArray(rules)) throw new Error('系统服务规则必须是 JSON 数组')
    const message = await action<string>('edit', { save_system_rules: { base: doc.base, rules } })
    setDoc(undefined)
    setIncoming(undefined)
    return message
  }, true)
  const [live, setLive] = useState<Record<string, LiveSelection>>()
  const [error, setError] = useState('')
  const runningMode = ready ? status?.mode : undefined
  const configured = runningMode === 'rule' && p?.service_entries.some((service) => service.node || service.default_outlet)
  useEffect(() => {
    setLive(undefined)
    setError('')
    if (!active || !ready || !configured) return
    let cancelled = false
    let timer: number
    async function read() {
      try {
        const next = await action<Record<string, LiveSelection>>('service-chains')
        if (!cancelled) {
          setLive(next)
          setError('')
        }
      } catch (e) {
        if (!cancelled) {
          setLive(undefined)
          setError(describe(e))
        }
      } finally {
        if (!cancelled) timer = window.setTimeout(read, 5000)
      }
    }
    void read()
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  }, [active, ready, configured, p?.revision])
  if (!active) return null
  const labels = new Map((p ? endpoints(p) : []).map((entry) => [entry.value, entry.label]))
  const options = [
    { value: 'direct', label: '直连' },
    ...(p?.nodes ?? []).filter((n) => !n.corplink).map((n) => ({ value: n.tag, label: n.label || n.tag }))
  ]
  const imported = p?.imported_service_rule_count != null
  const services = p?.service_entries.filter((service) => service.rules.length > 0 || service.node) ?? []
  return (
    <section>
      <SectionTitle
        title="系统服务规则"
        subtitle={!p ? '可打开系统配置文件修正分类，或重新导入。' : imported ? `已导入 ${p.imported_service_rule_count} 条分类规则` : '尚未导入服务分类'}
        icon="signpost-split"
        tone="mint"
      >
        <button disabled={busy} onClick={fetchRules}>
          从 GitLab 导入服务规则
        </button>
        {p?.pending_service_migration && (
          <button disabled={busy} onClick={() => setSkip(true)}>继续使用现有规则</button>
        )}
        {imported && !p.service_entries.length && (
          <button disabled={busy} onClick={() => perform(
            () => action('edit', { changes: { enable_service_groups: true } }), true
          )}>启用已导入的服务规则</button>
        )}
      </SectionTitle>
      <div className="row rule-profile"><span>系统配置文件</span>
        <button className="link mono" disabled={busy} onClick={open}>{doc?.path ?? p?.system_rules_path ?? '打开 system-rules.json'}</button>
      </div>
      {doc && <fieldset className="editor-fields" disabled={busy}>
        {doc.issue && <p role="alert">{doc.issue}</p>}
        <label className="field">{incoming === undefined ? '系统服务规则 JSON' : '从 GitLab 导入的规则草稿'}
          <textarea rows={16} spellCheck={false} value={incoming ?? text}
            onChange={e => incoming === undefined ? setText(e.target.value) : setIncoming(e.target.value)} />
        </label>
        <div className="actions">
          <button className="primary" disabled={!dirty} onClick={save}>保存并应用</button>
          {incoming !== undefined && <button onClick={() => setIncoming(undefined)}>取消导入</button>}
          <button onClick={() => perform(async () => load(await readRules()))}>放弃草稿并重新读取</button>
          {!dirty && <button onClick={() => setDoc(undefined)}>关闭编辑器</button>}
        </div>
      </fieldset>}
      {p && <ConfirmAction
        title="跳过导入并按现有规则分流？" label="确认切换"
        open={skip} dismiss={() => setSkip(false)}
        confirm={() => perform(
          () => action('edit', { confirm_service_migration: { revision: p.revision } }), true
        )}
      />}
      {services.length > 0 && runningMode && runningMode !== 'rule' && <p role="status">
        当前运行「{modes[runningMode]}」，服务出口将在进入规则分流后使用。
      </p>}
      {error && <p role="alert">{error}</p>}
      {p && services.map((service) => {
        const current = live?.[service.name]
        const node = current?.chain?.at(-1)
        const target = service.node ? service.tag : service.default_outlet
        const defaultLabel = service.default_outlet === 'selected' ? '规则共用出口' :
          labels.get(service.default_outlet || '') || service.default_outlet
        return (
          <div className="service-choice" key={service.tag}>
            <div>
              <strong>{service.label}</strong>
              {service.rules.length ? <details>
                <summary>{service.rules.length} 条分类规则</summary>
                <ul>
                  {service.rules.map((rule, index) => (
                    <li key={index}>{[String(rule.label || service.label), ruleCriteria(rule)].filter(Boolean).join(' · ')}</li>
                  ))}
                </ul>
              </details> : <small>没有系统分类，个人规则仍可引用此出口。</small>}
              {!target && <small>未选出口，匹配时将继续检查后续规则。</small>}
              {target && runningMode === 'rule' && (
                <small>当前出口 · {node ? labels.get(node) || node : current?.error || '等待读取'}</small>
              )}
              {ready && configured && current?.target === target && current?.chain?.length && (
                <ServiceProbe key={JSON.stringify([p.revision, current.revision, current.chain])}
                  name={service.name} live={current} />
              )}
            </div>
            <ImmediateOutletSelect
              field="service_selections"
              name={service.name}
              label={service.label + '的出口'}
              value={service.node ?? ''}
              options={[
                { value: '', label: defaultLabel ? '默认 · ' + defaultLabel : '不指定出口，继续匹配' },
                ...options,
                ...(service.name === 'Overseas'
                  ? p.overseas_groups.map((tag) => ({ value: tag, label: '出口组 · ' + (labels.get(tag) || tag) }))
                  : [])
              ]}
            />
          </div>
        )
      })}
    </section>
  )
}
