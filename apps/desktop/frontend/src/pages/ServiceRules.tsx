import { useEffect, useRef, useState } from 'react'
import { downloadRules, installBundle, readRules, type RulesDocument } from '../ruleUpdates'
import { ImmediateOutletSelect } from '../components/ImmediateOutletSelect'
import { action, call, configuredPath, describe, endpoints, modes, ruleCriteria, serviceOutletOptions, type Profile } from '../api'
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
          ...request, url: latencyURLs[name] ?? latencyURLs.Other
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
      <button disabled={running} title={latencyURLs[name] ?? latencyURLs.Other} onClick={() => void run('latency')}>测延迟</button>
      <button disabled={running} onClick={() => void run('ip')}>查出口 IP</button>
      <span role="status">{[running && '检测中…', delay != null && delay + ' ms', ip, error].filter(Boolean).join(' · ')}</span>
    </div>
  )
}

export default function ServiceRules({ profile: p, ready, active }: { profile?: Profile; ready: boolean; active: boolean }) {
  const { busy, perform, status, prefs, savePrefs } = useDesk()
  const [latest, setLatest] = useState('')
  const [token, setToken] = useState('')
  const file = useRef<HTMLInputElement>(null)
  const [confirmRollback, setConfirmRollback] = useState(false)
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
  async function checkVersion() {
    const version = await call<string>('LatestRules')
    setLatest(version)
    return version
  }
  const importRules = () => perform(async () => {
    const { base } = doc ?? await readRules()
    const message = await downloadRules(base, await checkVersion())
    setDoc(undefined)
    return message
  }, true)
  const importLocal = (chosen: File) => perform(async () => {
    if (chosen.size > 6 * 1024 * 1024) throw new Error('规则包超过 6 MiB')
    const { base } = doc ?? await readRules()
    const source = (await chosen.text()).replace(/^\uFEFF/, '')
    const raw: unknown = JSON.parse(source)
    if (Array.isArray(raw)) {
      if (!raw.length || chosen.size > 256 * 1024) throw new Error('分类规则应为非空 JSON 数组，大小不超过 256 KiB')
      return saveRules(base, raw)
    }
    const message = await installBundle(base, source)
    setDoc(undefined)
    return message
  }, true)
  const rollback = () => perform(async () => {
    const { base } = doc ?? await readRules()
    const message = await action<string>('edit', { update_rules: { base, rollback: true } })
    setDoc(undefined)
    return '已恢复上一版系统规则。' + message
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
  const defaultOutlet = p?.service_entries.find(s => s.name === 'Other')?.default_outlet
  const inherited = p && defaultOutlet
    ? { value: '', label: '默认', selectedLabel: '默认-' + (labels.get(defaultOutlet) ?? configuredPath(p, defaultOutlet)) }
    : { value: '', label: '继续匹配后续规则' }
  const options = [inherited, ...(p ? serviceOutletOptions(p) : [])]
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
        <button disabled={busy} onClick={() => perform(async () => { await checkVersion() })}>检查更新</button>
        <button disabled={busy || dirty} onClick={() => file.current?.click()}>导入本地文件</button>
        <button disabled={busy} onClick={() => perform(() => call<void>('OpenRulesRelease'))}>打开发布页</button>
        <input type="file" hidden accept=".json,application/json" ref={file} onChange={e => {
          const chosen = e.target.files?.[0]
          e.target.value = ''
          if (chosen) void importLocal(chosen)
        }} />
        <button disabled={busy || dirty || !p?.rule_pack_rollback} onClick={() => setConfirmRollback(true)}>回退上一版</button>
        {imported && !p.service_entries.length && (
          <button disabled={busy} onClick={() => perform(
            () => action('edit', { changes: { enable_service_groups: true } }), true
          )}>启用已导入的服务规则</button>
        )}
      </SectionTitle>
      <ConfirmAction open={confirmRollback} title="用上一版分类与规则库替换当前系统规则？" label="确认回退"
        dismiss={() => setConfirmRollback(false)} confirm={rollback} />
      <div className="row">
        <strong>规则版本 · {p?.rule_pack_version || '尚未导入签名包'}</strong>
        {latest && <span>GitLab 最新 · {latest}</span>}
      </div>
      <p className="hint">完整规则包使用 wayloom-rules.json，单独导入 system-rules.json 只替换分类。飞连清单在「飞连内网」单独导入。</p>
      <div className="row">
        <label><input type="checkbox" disabled={busy} checked={!!prefs.checkRules}
          onChange={e => { const checkRules = e.target.checked; void perform(() => savePrefs({checkRules})) }} /> 启动时检查规则更新</label>
        <label><input type="checkbox" disabled={busy || !prefs.checkRules || !p?.rule_pack_version} checked={!!prefs.autoRules && !!prefs.checkRules}
          onChange={e => { const autoRules = e.target.checked; void perform(() => savePrefs({autoRules})) }} /> 自动应用新版本</label>
      </div>
      <details><summary>GitLab 下载凭据</summary>
        <div className="row">
          <input type="password" aria-label="GitLab 只读令牌" autoComplete="off" value={token}
            placeholder="read_api 令牌，仅本次运行有效" onChange={e => setToken(e.target.value)} />
          <button disabled={busy || !token.trim()} onClick={() => perform(async () => {
            await call<void>('SetRulesToken',token)
            setToken('')
            await checkVersion()
            return 'GitLab 下载已验证'
          })}>验证并使用</button>
          <button disabled={busy} onClick={() => perform(async () => {
            await call<void>('SetRulesToken','')
            setToken('')
            return '已清除本次运行的令牌'
          })}>清除</button>
        </div>
        <small>仅用于内部项目 yangyang/wayloom-rules，也可通过 WAYLOOM_RULES_TOKEN 提供。</small>
      </details>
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
        const target = service.target
        return (
          <div className="service-choice" key={service.tag}>
            <div>
              <strong>{service.label}</strong>
              {service.rules.length ? <details>
                <summary>{service.rules.length} 条分类规则</summary>
                <ul>
                  {service.rules.map((rule, index) => (
                    <li key={index}>{service.name === 'Other' ? '前面规则均未命中时使用' :
                      [String(rule.label || service.label), ruleCriteria(rule)].filter(Boolean).join(' · ')}</li>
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
              savedLabel={service.node ? configuredPath(p, service.node) : undefined}
              options={options}
            />
          </div>
        )
      })}
    </section>
  )
}
