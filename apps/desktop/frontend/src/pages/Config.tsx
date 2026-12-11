import { useState } from 'react'
import { DataTable, Dialog, Select, Tabs } from '@mz-gui/ui-kit'
import { action } from '../api'
import { ConfirmAction, SectionTitle, useDesk, useDraft } from '../components/Workspace'
import Import from './Import'

type View = 'overview' | 'editor' | 'import'
type Collection = 'nodes' | 'groups' | 'rules' | 'local_rules'
type Row = Record<string, unknown>
interface Editable {
  nodes: Row[]
  groups?: Row[]
  rules: Row[]
  local_rules?: Row[]
  dns?: Row
  [key: string]: unknown
}
const names = { nodes: '节点', groups: '出口组', rules: '分流规则', local_rules: '个人规则' }
const blank: Record<Collection, Row> = {
  nodes: { tag: '', protocol: 'socks5', server: '', port: 1080 },
  groups: { tag: '', outbounds: ['direct'], selected: 'direct' },
  rules: { domain_suffix: [], outbound: 'direct' },
  local_rules: { domain_suffix: [], outbound: 'direct' }
}
function Editor() {
  const { busy, perform } = useDesk()
  const [base, setBase] = useState<string | null>(null),
    [text, setText] = useState(''),
    [mode, setMode] = useState<'form' | 'json'>('form')
  const [discarding, setDiscarding] = useState(false)
  function closeEditor() {
    setBase(null)
    setText('')
  }
  const [kind, setKind] = useState<Collection>('nodes'),
    [index, setIndex] = useState(0),
    [policy, setPolicy] = useState('basic')
  useDraft('config', base !== null && base !== text)
  async function open() {
    const raw = await action<string>('raw-profile')
    setBase(raw)
    setText(raw)
    setIndex(0)
  }
  let obj: Editable | undefined
  try {
    const parsed = JSON.parse(text)
    if (
      parsed &&
      typeof parsed === 'object' &&
      !Array.isArray(parsed) &&
      Object.keys(names).every((key) => {
        const rows = parsed[key]
        return (
          rows === undefined ||
          (Array.isArray(rows) &&
            rows.every((row) => row && typeof row === 'object' && !Array.isArray(row)))
        )
      })
    )
      obj = parsed
  } catch {}
  const list = obj?.[kind] || [],
    idx = Math.max(0, Math.min(index, list.length - 1)),
    item = list[idx]
  function write(value: Editable) {
    if (busy) return
    setText(JSON.stringify(value, null, 2))
  }
  function replace(row: Row) {
    if (obj) write({ ...obj, [kind]: list.map((r, i) => (i === idx ? row : r)) })
  }
  function field(
    name: string,
    label: string,
    type: 'text' | 'number' | 'array' | 'password' = 'text'
  ) {
    if (!item) return null
    const v = item[name]
    return (
      <label className="field" key={name}>
        {label}
        <input
          type={type === 'array' ? 'text' : type}
          value={Array.isArray(v) ? v.join(', ') : String(v ?? '')}
          onChange={(e) => {
            const s = e.target.value
            const row = { ...item }
            if (!s) delete row[name]
            else
              row[name] =
                type === 'number'
                  ? Number(s)
                  : type === 'array'
                    ? s.split(',').map((v) => v.trim())
                    : s
            replace(row)
          }}
        />
      </label>
    )
  }
  return (
    <section>
      <SectionTitle title="编辑个人配置" />
      {base === null ? (
        <>
          <p className="hint">编辑器会读取完整配置，包含已有的节点凭据和订阅地址。</p>
          <button disabled={busy} onClick={() => perform(open)}>
            打开编辑器
          </button>
        </>
      ) : (
        <fieldset className="editor-fields" disabled={busy}>
          <Tabs
            ariaLabel="编辑方式"
            value={mode}
            options={[
              { value: 'form', label: '可视化编辑' },
              { value: 'json', label: '完整 JSON' }
            ]}
            onChange={setMode}
          />
          {mode === 'json' ? (
            <label className="field">
              配置 JSON
              <textarea
                rows={18}
                spellCheck={false}
                value={text}
                onChange={(e) => setText(e.target.value)}
              />
            </label>
          ) : !obj ? (
            <p role="alert">草稿格式有误，请在完整 JSON 中修复。</p>
          ) : (
            <>
              <Select
                label="编辑对象"
                value={kind}
                options={(Object.keys(names) as Collection[]).map((value) => ({
                  value,
                  label: names[value]
                }))}
                onChange={(v) => {
                  setKind(v)
                  setIndex(0)
                }}
              />
              <div className="actions">
                {list.length > 0 && (
                  <Select
                    label={names[kind]}
                    value={String(idx)}
                    options={list.map((r, i) => ({
                      value: String(i),
                      label: String(r.label || r.tag || names[kind] + ' ' + (i + 1))
                    }))}
                    onChange={(v) => setIndex(Number(v))}
                  />
                )}
                <button
                  onClick={() => {
                    write({ ...obj, [kind]: [...list, blank[kind]] })
                    setIndex(list.length)
                  }}
                >
                  添加{names[kind]}
                </button>
                {item && (
                  <button
                    onClick={() => {
                      write({ ...obj, [kind]: list.filter((_, i) => i !== idx) })
                      setIndex(Math.max(0, idx - 1))
                    }}
                  >
                    移除{names[kind]}
                  </button>
                )}
              </div>
              {item &&
                (kind === 'nodes' ? (
                  <>
                    <div className="row">
                      {field('tag', '标识')}
                      {field('label', '显示名称')}
                      {field('protocol', '协议')}
                    </div>
                    <div className="row">
                      {field('server', '服务器')}
                      {field('port', '端口', 'number')}
                      {field('username', '账号')}
                      {field('password', '密码或 UUID', 'password')}
                    </div>
                  </>
                ) : kind === 'groups' ? (
                  <>
                    <div className="row">
                      {field('tag', '标识')}
                      {field('label', '显示名称')}
                    </div>
                    {field('outbounds', '成员（逗号分隔）', 'array')}
                    {field('selected', '默认成员')}
                  </>
                ) : (
                  <>
                    <div className="row">
                      {field('label', '名称')}
                      {field('outbound', '出口')}
                    </div>
                    {field('domain_suffix', '域名后缀（逗号分隔）', 'array')}
                    {field('ip_cidr', 'IP 网段（逗号分隔）', 'array')}
                  </>
                ))}
              <h3>DNS 上游</h3>
              <Select
                label="解析方式"
                value={String(obj.dns?.type || 'default')}
                options={[
                  { value: 'default', label: '跟随配置默认值' },
                  { value: 'local', label: '本地 DNS' },
                  { value: 'udp', label: 'UDP' },
                  { value: 'https', label: 'HTTPS' }
                ]}
                onChange={(v) => {
                  const next = { ...obj }
                  if (v === 'default') delete next.dns
                  else
                    next.dns =
                      v === 'local' ? { type: v } : { type: v, server: obj.dns?.server || '' }
                  write(next)
                }}
              />
              {['udp', 'https'].includes(String(obj.dns?.type)) && (
                <label className="field">
                  DNS 服务器 IP
                  <input
                    value={String(obj.dns?.server || '')}
                    onChange={(e) => write({ ...obj, dns: { ...obj.dns, server: e.target.value } })}
                  />
                </label>
              )}
              <div className="actions">
                <Select
                  label="重设草稿规则"
                  value={policy}
                  options={[
                    { value: 'basic', label: '基础分流' },
                    { value: 'china', label: '国内直连' }
                  ]}
                  onChange={setPolicy}
                />
                <button
                  disabled={busy}
                  onClick={() =>
                    perform(async () =>
                      setText(await action<string>('template', { text, template: policy }))
                    )
                  }
                >
                  套用模板
                </button>
              </div>
            </>
          )}
          <div className="actions">
            <button
              className="primary"
              disabled={busy || text === base}
              onClick={() =>
                perform(async () => {
                  const msg = await action<string>('edit', { replace: { base, text } })
                  closeEditor()
                  return msg
                }, true)
              }
            >
              验证并保存
            </button>
            <button
              disabled={busy}
              onClick={() => {
                if (text === base) closeEditor()
                else setDiscarding(true)
              }}
            >
              关闭编辑器
            </button>
          </div>
        </fieldset>
      )}
      <ConfirmAction
        title="放弃此配置草稿？"
        label="放弃草稿"
        open={discarding}
        dismiss={() => setDiscarding(false)}
        confirm={closeEditor}
      />
    </section>
  )
}
export default function ConfigPage() {
  const { profile: p, busy, perform } = useDesk()
  const [share, setShare] = useState('')
  const [view, setView] = useState<View>('overview')
  return (
    <>
      <Tabs<View>
        ariaLabel="节点规则导航"
        value={view}
        options={[
          { value: 'overview', label: '当前配置' },
          { value: 'editor', label: '编辑配置' },
          { value: 'import', label: '导入与订阅' }
        ]}
        onChange={setView}
      />
      <div hidden={view !== 'overview'}>
        <section>
          <SectionTitle title="已保存的节点">
            <button
              disabled={busy || !p}
              onClick={() => perform(async () => setShare(await action<string>('share-profile')))}
            >
              分享节点与规则
            </button>
          </SectionTitle>
          {p && (
            <>
              <DataTable
                caption="代理节点"
                columns={[
                  { key: 'name', header: '节点' },
                  { key: 'protocol', header: '协议' },
                  { key: 'server', header: '服务器' }
                ]}
                rows={p.nodes.map((n) => ({
                  name: n.label || n.tag,
                  protocol: n.protocol,
                  server: (n.server.includes(':') ? '[' + n.server + ']' : n.server) + ':' + n.port
                }))}
              />
              <p>
                {p.groups} 个出口组 · {p.rules} 条规则 · 默认出口 {p.fallback}
              </p>
            </>
          )}
        </section>
      </div>
      <Dialog open={!!share} title="可分享的配置" onDismiss={() => setShare('')}>
        <p>已省略节点密码、UUID 和订阅信息。</p>
        <textarea readOnly rows={12} value={share} aria-label="可分享的 JSON" />
        <button
          onClick={() =>
            perform(async () => {
              await navigator.clipboard.writeText(share)
              return '已复制分享配置'
            })
          }
        >
          复制 JSON
        </button>
      </Dialog>
      <div hidden={view !== 'editor'}>
        <Editor />
      </div>
      <div hidden={view !== 'import'}>
        <Import />
      </div>
    </>
  )
}
