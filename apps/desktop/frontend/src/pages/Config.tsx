import { useMemo, useState } from 'react'
import { DataTable, Dialog, Select, Tabs } from '@mz-gui/ui-kit'
import { action, call } from '../api'
import {
  ConfirmAction,
  EmptyState,
  SectionTitle,
  useDesk,
  useDraft,
  type ConfigView
} from '../components/Workspace'
import Import from './Import'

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
function Editor({ active }: { active: boolean }) {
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
  if (!active) return null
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
      <SectionTitle title="编辑个人配置" icon="sliders" tone="violet" />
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
const ruleConditions = [
  ['domain', '精确域名'],
  ['domain_suffix', '域名后缀'],
  ['domain_keyword', '域名关键词'],
  ['ip_cidr', 'IP 网段'],
  ['rule_set', '规则集'],
  ['network', '网络协议']
] as const
function ruleRow(rule: Row) {
  const criteria = ruleConditions.flatMap(([key, label]) => {
    const field = rule[key]
    const value = Array.isArray(field) ? field.join('、') : field
    return value ? [label + '：' + value] : []
  })
  return {
    title: String(rule.label || '分流规则'),
    criteria: criteria.join(' · '),
    outlet: String(rule.outbound || rule.action || '—')
  }
}
const rulesPerPage = 50
function matches(query: string, ...terms: string[]) {
  return terms.some((value) => value.toLocaleLowerCase().includes(query))
}

export default function ConfigPage({ active }: { active: boolean }) {
  const { profile, busy, perform, configView: view, openConfig } = useDesk()
  const overview = active && view === 'overview'
  const p = overview ? profile : undefined
  const [share, setShare] = useState('')
  const [search, setSearch] = useState('')
  const [rulePage, setRulePage] = useState(0)
  const query = search.trim().toLocaleLowerCase()
  const nodes = p?.nodes.filter((n) => matches(query, n.tag, n.label || '', n.server, n.protocol)) ?? []
  const groups = p?.group_entries.filter((g) => matches(query, g.tag, g.label || '', ...g.outbounds)) ?? []
  const rules = useMemo(
    () => [...(p?.local_rules ?? []), ...(p?.rule_entries ?? [])].map(ruleRow),
    [p]
  )
  const filteredRules = useMemo(
    () => query ? rules.filter((r) => matches(query, r.title, r.criteria, r.outlet)) : rules,
    [query, rules]
  )
  const pageCount = Math.ceil(filteredRules.length / rulesPerPage)
  const page = Math.min(rulePage, Math.max(0, pageCount - 1))
  return (
    <>
      <Tabs<ConfigView>
        ariaLabel="节点规则导航"
        value={view}
        options={[
          { value: 'overview', label: '当前配置' },
          { value: 'editor', label: '编辑配置' },
          { value: 'import', label: '导入与订阅' }
        ]}
        onChange={openConfig}
      />
      <div hidden={!overview}>
        <section>
          <SectionTitle
            title="个人配置"
            subtitle={
              p
                ? p.nodes.length + ' 个节点 · ' + p.groups + ' 个出口组 · ' + p.rules + ' 条规则'
                : undefined
            }
            icon="file-text"
            tone="violet"
          >
            <button
              disabled={busy || !p}
              onClick={() => perform(async () => setShare(await action<string>('share-profile')))}
            >
              分享节点与规则
            </button>
          </SectionTitle>
          <input
            type="search"
            aria-label="搜索节点、域名或出口"
            placeholder="搜索节点、域名或出口"
            value={search}
            onChange={(e) => {
              setSearch(e.target.value)
              setRulePage(0)
            }}
          />
        </section>
        {p && (
          <>
            <section>
              <SectionTitle title="代理节点" subtitle="上游协议、地址与认证状态" icon="hdd-network">
                <button className="link" onClick={() => openConfig('editor')}>
                  添加或编辑
                </button>
              </SectionTitle>
              {nodes.length ? (
                <div className="item-grid">
                  {nodes.map((n) => (
                    <div className="item-card" key={n.tag}>
                      <strong>{n.label || n.tag}</strong>
                      <span>
                        {n.protocol.toUpperCase()} ·{' '}
                        {(n.server.includes(':') ? '[' + n.server + ']' : n.server) + ':' + n.port}
                      </span>
                      {n.account && <small>{n.has_password ? '凭据已保存' : '待补录凭据'}</small>}
                    </div>
                  ))}
                </div>
              ) : (
                <EmptyState
                  icon="hdd-network"
                  title={query ? '没有匹配的节点' : '尚未配置节点'}
                  detail={
                    query
                      ? '尝试更换搜索关键词。'
                      : '可以导入配置文件、添加订阅或手动填写代理节点。'
                  }
                />
              )}
            </section>
            <section>
              <SectionTitle
                title="出口组"
                subtitle="在一个组内切换具体节点"
                icon="diagram-3"
                tone="violet"
              />
              {groups.length ? (
                <div className="item-grid">
                  {groups.map((g) => (
                    <div className="item-card" key={g.tag}>
                      <strong>{g.label || g.tag}</strong>
                      <span>{g.outbounds.join(' · ')}</span>
                    </div>
                  ))}
                </div>
              ) : (
                <p className="hint">{query ? '没有匹配的出口组' : '当前没有命名出口组。'}</p>
              )}
            </section>
            <section>
              <SectionTitle
                title="分流规则"
                subtitle={'默认出口 ' + p.fallback}
                icon="signpost-split"
                tone="mint"
              />
              {filteredRules.length ? (
                <DataTable
                  caption="分流规则"
                  columns={[
                    { key: 'title', header: '规则' },
                    { key: 'criteria', header: '匹配条件' },
                    { key: 'outlet', header: '出口 / 动作' }
                  ]}
                  rows={filteredRules.slice(page * rulesPerPage, (page + 1) * rulesPerPage)}
                />
              ) : (
                <p className="hint">{query ? '没有匹配的规则' : '当前没有分流规则。'}</p>
              )}
              {pageCount > 1 && (
                <nav className="actions" aria-label="分流规则分页">
                  <button disabled={page === 0} onClick={() => setRulePage(page - 1)}>
                    上一页
                  </button>
                  <span>
                    第 {page + 1} / {pageCount} 页 · 共 {filteredRules.length} 条
                  </span>
                  <button disabled={page + 1 === pageCount} onClick={() => setRulePage(page + 1)}>
                    下一页
                  </button>
                </nav>
              )}
            </section>
          </>
        )}
      </div>
      <Dialog open={!!share} title="可分享的配置" onDismiss={() => setShare('')}>
        <p>已省略节点密码、UUID 和订阅信息。</p>
        <textarea readOnly rows={12} value={share} aria-label="可分享的 JSON" />
        <button
          onClick={() =>
            perform(async () => {
              await call('CopyText', share)
              return '已复制分享配置'
            })
          }
        >
          复制 JSON
        </button>
      </Dialog>
      <Editor active={active && view === 'editor'} />
      <div hidden={view !== 'import'}>
        <Import />
      </div>
    </>
  )
}
