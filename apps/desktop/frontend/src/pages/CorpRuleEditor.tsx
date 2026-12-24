import { useEffect, useRef, useState } from 'react'
import { previewNetworks } from '../ruleNetworks'
import { action, call, describe } from '../api'
import { SectionTitle, useDesk, useDraft } from '../components/Workspace'

const labels = {
  domain: '精确域名',
  domain_suffix: '域名后缀',
  ip_cidr: 'IP 网段',
  direct_domain_suffix: '直连后缀'
}
type Field = keyof typeof labels
type Rules = Record<Field, string[]> & { tun_checks?: { company_url: string } }
interface RuleDocument {
  company?: string | null
  text: string
  base: string
  path: string
  exists: boolean
  issue?: string
}
const fields = Object.keys(labels) as Field[]
const maxBytes = 256 * 1024
function pretty(rules: Rules) {
  const text = JSON.stringify(rules, null, 2)
  return new TextEncoder().encode(text).length <= maxBytes ? text : JSON.stringify(rules)
}
const read = () => action<RuleDocument>('corp-rules-read')

function formRules(text: string): Rules | undefined {
  try {
    const value = JSON.parse(text.replace(/^\uFEFF/, ''))
    if (!value || typeof value !== 'object' || Array.isArray(value)) return
    if (Object.keys(value).some(k => k !== 'tun_checks' && !Object.hasOwn(labels, k))) return
    const checks = value.tun_checks
    if (checks != null && (typeof checks.company_url !== 'string' ||
      Object.keys(checks).some(k => k !== 'company_url'))) return
    for (const key of fields) {
      const items = value[key]
      if (items === undefined && (key === 'domain' || key === 'direct_domain_suffix')) continue
      if (!Array.isArray(items) || !items.every(item => typeof item === 'string')) return
    }
    return { domain: [], direct_domain_suffix: [], ...value }
  } catch {
    return undefined
  }
}

function changes(before: Rules, after: Rules) {
  const delta = fields.flatMap(key => {
    const oldValues = new Set(before[key].filter(Boolean))
    const newValues = new Set(after[key].filter(Boolean))
    const removed = [...oldValues].filter(v => !newValues.has(v))
    const added = [...newValues].filter(v => !oldValues.has(v))
    return [
      ...removed.map(v => '− ' + labels[key] + ' · ' + v),
      ...added.map(v => '+ ' + labels[key] + ' · ' + v)
    ]
  })
  const oldUrl = before.tun_checks?.company_url
  const newUrl = after.tun_checks?.company_url
  if (oldUrl !== newUrl) {
    if (oldUrl) delta.push('− 企业探测地址 · ' + oldUrl)
    if (newUrl) delta.push('+ 企业探测地址 · ' + newUrl)
  }
  return delta
}

type CorpRuleEditorProps = {
  active: boolean
  company?: string
  viaCorp: boolean
}

export function CorpRuleEditor({ active, viaCorp, company }: CorpRuleEditorProps) {
  const { busy, perform } = useDesk()
  const [doc, setDoc] = useState<RuleDocument>()
  const [text, setText] = useState('')
  const [jsonMode, setJsonMode] = useState(false)
  const [sourceRules, setIncoming] = useState<Rules>()
  const [keepLocal, setKeepLocal] = useState(true)
  const draft = formRules(text)
  const saved = doc && formRules(doc.text)
  const baseline = draft ?? saved
  const { incoming, extraNetworks } = previewNetworks(sourceRules, baseline, keepLocal)
  const [error, setError] = useState('')
  const [copy, setCopy] = useState('')
  const file = useRef<HTMLInputElement>(null)
  const dirty = !!doc && text !== doc.text
  const editing = useRef(false)
  editing.current = dirty || !!incoming
  useDraft('corp-rules', editing.current)
  function load(value: RuleDocument) {
    setDoc(value)
    setText(value.text)
    setIncoming(undefined)
    setCopy('')
    setError(value.issue || '')
    if (!formRules(value.text)) setJsonMode(true)
  }
  useEffect(() => {
    if (!active || editing.current) return
    let live = true
    void read().then(value => { if (live && !editing.current) load(value) })
      .catch(e => { if (live) setError(describe(e)) })
    return () => { live = false }
  }, [active, company])
  const changedCompany = !!doc && company !== undefined && (doc.company || '') !== company
  const parsed = incoming || draft
  const delta = incoming && baseline ? changes(baseline, incoming) : undefined
  function edit(next: string) {
    setText(next)
    setError('')
    setIncoming(undefined)
  }
  async function preview(source: Promise<string>) {
    const rules = await action<Rules>('corp-rules-validate', await source)
    // 导入始终先展示相对当前草稿的差异；取消时仍能继续原来的编辑。
    setKeepLocal(true)
    setIncoming(rules)
    setError('')
  }
  const save = () => perform(async () => {
    if (!doc) return
    let candidate = incoming ? pretty(incoming) : text
    if (!jsonMode && parsed) {
      const clean = { ...parsed }
      for (const k of fields) clean[k] = clean[k].map(s => s.trim()).filter(Boolean)
      candidate = pretty(clean)
    }
    try {
      const msg = await action<string>('corp-rules-save', { base: doc.base, text: candidate })
      load(await read())
      return msg
    } catch (e) { setError(describe(e)); throw e }
  }, true)
  return <section>
    <SectionTitle title="内网分流规则" icon="signpost-split" tone="violet" subtitle={
      doc?.exists ? <button type="button" className="file-link" title="打开本地规则文件" disabled={busy}
        onClick={() => perform(() => call<void>('OpenCorpRules'))}>{doc.path}</button>
        : doc?.path || 'corplink-rules.json'
    } />
    {error && <p role="alert">{error}</p>}
    {changedCompany && <p role="alert">飞连企业已切换。请保留需要的草稿内容，再重新读取当前企业的清单。</p>}
    {!doc ? <button disabled={busy} onClick={() => perform(async () => load(await read()))}>重新读取规则</button> : <>
      <div className="actions">
        <button disabled={busy} onClick={() => perform(() => preview(call<string>('FetchCorpRules', viaCorp)))}>从 GitLab 导入</button>
        <button disabled={busy} onClick={() => file.current?.click()}>导入本地 JSON</button>
        <button disabled={busy} onClick={() => perform(() => call<void>('OpenRulesRelease'))}>打开发布页</button>
        <input type="file" accept=".json,application/json" hidden ref={file} onChange={e => {
          const chosen = e.target.files?.[0]; e.target.value = ''
          if (chosen) void perform(async () => {
            if (chosen.size > maxBytes) throw new Error('内网规则文件超过 256 KiB')
            await preview(chosen.text())
          })
        }} />
      </div>
      {incoming && <div role="region" aria-label="导入差异">
        <h3>导入预览</h3>
        {extraNetworks.length > 0 && <label>
          <input type="checkbox" checked={keepLocal} disabled={busy} onChange={e => setKeepLocal(e.target.checked)} />
          保留本地额外网段（{extraNetworks.join('、')}）
        </label>}
        {!draft && saved && <p>当前 JSON 草稿无效，以下差异相对于已保存的清单。使用此清单将替换草稿。</p>}
        {delta === undefined ? <p>草稿和已保存的清单均无法解析，无法比较差异。保存后将采用导入的清单。</p>
          : delta.length ? <pre>{delta.join('\n')}</pre> : <p>规则和企业探测地址均无变化。</p>}
        <div className="actions">
          <button disabled={busy} onClick={() => { edit(pretty(incoming)) }}>继续编辑此清单</button>
          <button disabled={busy} onClick={() => setIncoming(undefined)}>取消导入</button>
        </div>
      </div>}
      <label className="field">编辑方式<select value={jsonMode ? 'json' : 'form'} disabled={busy || !!incoming}
        onChange={e => { setJsonMode(e.target.value === 'json') }}>
        <option value="form" disabled={!parsed}>表单</option><option value="json">JSON</option>
      </select></label>
      {jsonMode ? <label className="field">规则 JSON<textarea rows={14} value={incoming ? pretty(incoming) : text} spellCheck={false}
        disabled={busy || !!incoming} onChange={e => edit(e.target.value)} /></label> :
        parsed && fields.map(k => <label key={k} className="field">{labels[k]}（每行一项）
          <textarea rows={3} spellCheck={false} value={parsed[k].join('\n')} disabled={busy || !!incoming}
            onChange={e => edit(pretty({ ...parsed, [k]: e.target.value.split('\n') }))} />
        </label>)}
      <h3>内网探测</h3>
      {parsed && <label className="field">企业探测地址（HTTP(S)，可留空）
        <input type="url" value={parsed.tun_checks?.company_url ?? ''} disabled={busy || !!incoming || jsonMode}
          onChange={e => {
            const next = { ...parsed }
            const url = e.target.value.trim()
            if (url) next.tun_checks = { company_url: url }
            else delete next.tun_checks
            edit(pretty(next))
          }} />
      </label>}
      <div className="actions">
        <button disabled={busy || changedCompany || !viaCorp || !parsed?.tun_checks?.company_url}
          onClick={() => perform(() => action<string>('corp-probe', { company, url: parsed?.tun_checks?.company_url }))}>通过飞连测试</button>
        <button className="primary" disabled={busy || changedCompany || (!dirty && !incoming && doc.exists)} onClick={save}>保存并应用</button>
        <button disabled={busy} onClick={() => perform(async () => load(await read()))}>{dirty || incoming ? '放弃草稿并重新读取' : '重新读取'}</button>
      </div>
      {saved && fields.some(k => saved[k].length) && <div className="actions">
        <label className="field">复制已保存的条目<select value={copy} disabled={busy} onChange={e => setCopy(e.target.value)}>
          <option value="">选择一项</option>
          {fields.map(k => <optgroup key={k} label={labels[k]}>{[...new Set(saved[k])].map(v =>
            <option key={v} value={JSON.stringify([k,v])}>{v}</option>)}</optgroup>)}
        </select></label>
        <button disabled={busy || !copy} onClick={() => perform(async () => {
          const [field,value] = JSON.parse(copy) as [Field,string]
          return action<string>('edit', { copy_corp_rule: { field, value } })
        }, true)}>复制为个人规则</button>
      </div>}
    </>}
  </section>
}
