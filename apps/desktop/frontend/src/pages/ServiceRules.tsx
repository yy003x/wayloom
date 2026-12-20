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
  Models: 'https://api.ipify.org/',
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
  const [doc, setDoc] = useState<RulesDocument>()
  const [text, setText] = useState('')
  const [confirmImport, setConfirmImport] = useState(false)
  const dirty = !!doc && text !== doc.text
  useDraft('system-rules', dirty)
  function load(next: RulesDocument) { setDoc(next); setText(next.text) }
  const open = () => perform(async () => { if (!doc) load(await readRules()) })
  async function saveRules(base: string, rules: unknown[]) {
    const message = await action<string>('edit', { save_system_rules: { base, rules } })
    setDoc(undefined)
    return message
  }
  const importRules = () => perform(async () => {
    const { base } = doc ?? await readRules()
    let rules: unknown
    try {
      rules = JSON.parse(await call<string>('FetchSystemRules'))
      if (!Array.isArray(rules) || !rules.length) throw new Error('下载的服务分类必须是非空规则数组')
    } catch (e) {
      throw new Error(`${describe(e)}。已保留原系统服务规则。`)
    }
    const message = await saveRules(base, rules)
    return `已导入 ${rules.length} 条系统服务规则。${message}`
  }, true)
  const save = () => perform(async () => {
    if (!doc) return
    const rules: unknown = JSON.parse(text)
    if (!Array.isArray(rules)) throw new Error('系统服务规则必须是 JSON 数组')
    return saveRules(doc.base, rules)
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
  const groupTags = new Set(p?.group_entries.map((g) => g.tag))
  const options = (p?.service_outlets ?? []).map((value) => ({
    value,
    label: value === 'direct' ? '直连' :
      (groupTags.has(value) ? '个人组 · ' : '节点 · ') + (labels.get(value) || value)
  }))
  const imported = p?.imported_service_rule_count != null
  let description = '尚未导入服务分类'
  if (!p) description = '可打开系统配置文件修正分类，或重新导入。'
  else if (imported) description = `已导入 ${p.imported_service_rule_count} 条分类规则`
  const services = p?.service_entries.filter((service) => service.rules.length > 0 || service.node) ?? []
  return (
    <section>
      <SectionTitle
        title="系统服务规则"
        subtitle={description}
        icon="signpost-split"
        tone="mint"
      >
        <button disabled={busy} title="用 GitLab 最新规则替换全部本地系统服务规则"
          onClick={() => dirty ? setConfirmImport(true) : void importRules()}>
          从 GitLab 导入服务规则
        </button>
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
        <label className="field">系统服务规则 JSON
          <textarea rows={16} spellCheck={false} value={text} onChange={e => setText(e.target.value)} />
        </label>
        <div className="actions">
          <button className="primary" disabled={!dirty} onClick={save}>保存并应用</button>
          <button onClick={() => perform(async () => load(await readRules()))}>放弃草稿并重新读取</button>
          {!dirty && <button onClick={() => setDoc(undefined)}>关闭编辑器</button>}
        </div>
      </fieldset>}
      <ConfirmAction title="用 GitLab 规则替换全部系统服务规则并放弃当前草稿？" label="替换并导入"
        open={confirmImport} dismiss={() => setConfirmImport(false)} confirm={importRules} />
      {services.length > 0 && runningMode && runningMode !== 'rule' && <p role="status">
        当前运行「{modes[runningMode]}」，服务出口将在进入规则分流后使用。
      </p>}
      {error && <p role="alert">{error}</p>}
      {p && services.map((service) => {
        const current = live?.[service.name]
        const node = current?.chain?.at(-1)
        const target = service.node ? service.tag : service.default_outlet
        let followLabel = '跟随默认'
        const fallback = service.default_outlet
        if (!fallback) followLabel = '不指定出口，继续匹配'
        else if (!p.service_outlets.includes(fallback)) {
          followLabel += ' · ' + (fallback === 'selected' ? '规则共用出口' : labels.get(fallback) || fallback)
        }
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
              defaultOutlet={fallback}
              options={[{ value: '', label: followLabel }, ...options]}
            />
          </div>
        )
      })}
    </section>
  )
}
