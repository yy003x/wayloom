import { useEffect, useState } from 'react'
import { Dialog, Select, Tabs } from '@mz-gui/ui-kit'
import { action, call, describe } from '../api'
import {
  ConfirmAction,
  EmptyState,
  SectionTitle,
  useDesk,
  useDraft,
  type Collection,
  type ConfigView
} from '../components/Workspace'
import Import from './Import'
import { NodeCredential } from './Profile'
type Row = Record<string, unknown>
interface Editable {
  nodes: Row[]
  groups?: Row[]
  rules: Row[]
  internal_rules?: Row[]
  system_rules?: Row[]
  dns?: Row
  [key: string]: unknown
}
const names = { nodes: '节点', groups: '出口组', rules: '个人规则' }
const blank: Record<Collection, Row> = {
  nodes: { tag: '', protocol: 'socks5', server: '', port: 1080 },
  groups: { tag: '', outbounds: ['direct'], selected: 'direct' },
  rules: { domain_suffix: [], outbound: 'direct' }
}
function Editor({ active }: { active: boolean }) {
  const { busy, perform, openConfig, editorCollection, profile } = useDesk()
  const [base, setBase] = useState<string | null>(null),
    [initialText, setInitialText] = useState(''),
    [text, setText] = useState(''),
    [mode, setMode] = useState<'form' | 'json'>('form')
  const [discarding, setDiscarding] = useState(false)
  const [issue, setIssue] = useState('')
  const [retry, setRetry] = useState(0)
  function closeEditor() {
    openConfig('overview')
    setIssue('')
    setBase(null)
    setText('')
  }
  const [kind, setKind] = useState<Collection>(editorCollection),
    [index, setIndex] = useState(0),
    [policy, setPolicy] = useState('services')
  useDraft('config', base !== null && initialText !== text)
  useEffect(() => {
    if (!active || base !== null) return
    let current = true
    setIssue('')
    action<{ base: string; text: string }>('editor-profile')
      .then((draft) => {
        if (current) {
          setBase(draft.base)
          setInitialText(draft.text)
          setText(draft.text)
          setIndex(0)
          setKind(editorCollection)
        }
      })
      .catch((err) => {
        if (current) setIssue(describe(err))
      })
    return () => {
      current = false
    }
  }, [active, base, editorCollection, retry])
  useEffect(() => {
    setKind(editorCollection)
    setIndex(0)
  }, [editorCollection])
  if (!active) return null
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
  const collection = obj?.[kind] || []
  const imported = kind === 'rules' ? collection.filter((r) => r.source === 'import') : []
  const list = kind === 'rules' ? collection.filter((r) => r.source !== 'import') : collection,
    idx = Math.max(0, Math.min(index, list.length - 1)),
    item = list[idx]
  function write(value: Editable) {
    if (busy) return
    setIssue('')
    setText(JSON.stringify(value, null, 2))
  }
  function writeList(rows: Row[]) {
    if (!obj) return
    write({ ...obj, [kind]: [...rows, ...imported] })
  }
  function replace(row: Row) {
    writeList(list.map((r, i) => (i === idx ? row : r)))
  }
  function moveRule(offset: number) {
    if (!obj) return
    const rows = [...list]
    const next = idx + offset
    rows[idx] = rows[next]
    rows[next] = item
    writeList(rows)
    setIndex(next)
  }
  function field(
    name: string,
    label: string,
    type: 'text' | 'number' | 'array' | 'password' = 'text'
  ) {
    if (!item) return null
    const v = item[name]
    if (type === 'array') {
      const values = Array.isArray(v) ? v.map(String) : []
      return (
        <label className="field" key={name}>
          {label}
          <textarea
            rows={3}
            spellCheck={false}
            value={values.join('\n')}
            onChange={(e) => setField(name, e.target.value.split(/[\n,，]/))}
            onBlur={() => {
              const clean = values.map((s) => s.trim()).filter(Boolean)
              if (clean.join('\n') !== values.join('\n')) setField(name, clean)
            }}
          />
        </label>
      )
    }
    return (
      <label className="field" key={name}>
        {label}
        <input
          type={type}
          value={Array.isArray(v) ? v.join(', ') : String(v ?? '')}
          onChange={(e) => {
            const s = e.target.value
            const row = { ...item }
            if (!s) delete row[name]
            else row[name] = type === 'number' ? Number(s) : s
            replace(row)
          }}
        />
      </label>
    )
  }
  function setField(name: string, value: unknown) {
    if (!item) return
    const next = { ...item, [name]: value }
    if (value === '') delete next[name]
    replace(next)
  }
  const nodeOptions: Row =
    item?.options && typeof item.options === 'object' && !Array.isArray(item.options)
      ? (item.options as Row)
      : {}
  const personalTags = [...(obj?.nodes ?? []), ...(obj?.groups ?? [])]
    .map((r) => String(r.tag || ''))
    .filter(Boolean)
  const choices = (values: string[], current: string) =>
    [...new Set([...values, ...(current ? [current] : [])])].map((value) => ({
      value,
      label: value.startsWith('service:') ? '服务组 · ' + value.slice(8) : value || '不限'
    }))
  const ruleOutlets = ['direct', 'selected', ...personalTags]
  if (obj?.service_groups) {
    const used = new Set(personalTags)
    const generated = (base: string) => {
      let name = base
      for (let i = 1; used.has(name); i++) name = 'wayloom-' + base + '-' + i
      used.add(name)
      return name
    }
    const corp = obj.nodes?.find(
      (n) =>
        (n.tag === 'corplink' || /^wayloom-corplink-\d+$/.test(String(n.tag))) &&
        (n.protocol ?? 'socks5') === 'socks5' &&
        n.port === 1080 &&
        ['localhost', '127.0.0.1', '::1'].includes(String(n.server))
    )
    ruleOutlets.push(corp ? String(corp.tag) : generated('corplink'))
    for (const name of profile?.service_names ?? []) ruleOutlets.push('service:' + name)
  }
  return (
    <section>
      <SectionTitle title="编辑个人配置" icon="sliders" tone="violet" />
      {base === null ? (
        <>
          {issue ? (
            <>
              <p role="alert">{issue}</p>
              <button onClick={() => setRetry((v) => v + 1)}>重新读取</button>
            </>
          ) : (
            <p role="status">正在读取配置…</p>
          )}
        </>
      ) : (
        <fieldset className="editor-fields" disabled={busy}>
          <Tabs
            ariaLabel="编辑方式"
            value={mode}
            options={[
              { value: 'form', label: '可视化编辑' },
              { value: 'json', label: 'JSON 编辑' }
            ]}
            onChange={(next) => {
              if (next === 'form' && !obj) {
                setIssue('请先修复 JSON，再切换到可视化编辑。')
                return
              }
              setMode(next)
            }}
          />
          {mode === 'json' ? (
            <label className="field">
              配置 JSON（含节点凭据）
              <textarea
                rows={18}
                spellCheck={false}
                value={text}
                onChange={(e) => {
                  setText(e.target.value)
                  setIssue('')
                }}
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
                {imported.length > 0 && (
                  <Select
                    label="复制导入规则为个人规则"
                    value=""
                    options={[
                      { value: '', label: '选择一条导入规则' },
                      ...imported.map((r, i) => ({ value: String(i), label: String(r.label || '导入规则 ' + (i + 1)) }))
                    ]}
                    onChange={(value) => {
                      if (!value) return
                      const copy = { ...imported[Number(value)] }
                      delete copy.source
                      delete copy.corplink_rules_tag
                      writeList([copy, ...list])
                      setIndex(0)
                    }}
                  />
                )}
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
                    writeList([...list, blank[kind]])
                    setIndex(list.length)
                  }}
                >
                  添加{names[kind]}
                </button>
                {item && kind === 'rules' && (
                  <>
                    <button disabled={idx === 0} onClick={() => moveRule(-1)}>
                      上移规则
                    </button>
                    <button disabled={idx === list.length - 1} onClick={() => moveRule(1)}>
                      下移规则
                    </button>
                  </>
                )}
                {item && (
                  <button
                    onClick={() => {
                      writeList(list.filter((_, i) => i !== idx))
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
                      <Select
                        label="节点协议"
                        value={String(item.protocol ?? 'socks5')}
                        options={choices(
                          ['socks5', 'http', 'shadowsocks', 'trojan', 'vless'],
                          String(item.protocol ?? '')
                        )}
                        onChange={(v) => setField('protocol', v)}
                      />
                    </div>
                    <div className="row">
                      {field('server', '服务器')}
                      {field('port', '端口', 'number')}
                      {['socks5', 'http'].includes(String(item.protocol ?? 'socks5')) &&
                        field('username', '账号')}
                      {field('password', item.protocol === 'vless' ? 'UUID' : '密码', 'password')}
                      {item.protocol === 'shadowsocks' && (
                        <label className="field">
                          加密方式
                          <input
                            value={String(nodeOptions.method ?? '')}
                            placeholder="aes-256-gcm"
                            onChange={(e) =>
                              setField('options', { ...nodeOptions, method: e.target.value })
                            }
                          />
                        </label>
                      )}
                    </div>
                  </>
                ) : kind === 'groups' ? (
                  <>
                    <div className="row">
                      {field('tag', '标识')}
                      {field('label', '显示名称')}
                    </div>
                    <fieldset>
                      <legend>组内成员</legend>
                      <div className="member-options">
                        {choices(
                          [
                            'direct',
                            ...personalTags.filter((t) => t !== item.tag),
                            ...(Array.isArray(item.outbounds) ? item.outbounds.map(String) : [])
                          ],
                          ''
                        ).map((o) => {
                          const members = Array.isArray(item.outbounds)
                            ? item.outbounds.map(String)
                            : []
                          return (
                            <label key={o.value}>
                              <input
                                type="checkbox"
                                checked={members.includes(o.value)}
                                onChange={(e) => {
                                  const outbounds = e.target.checked
                                    ? [...members, o.value]
                                    : members.filter((v) => v !== o.value)
                                  replace({
                                    ...item,
                                    outbounds,
                                    selected: outbounds.includes(String(item.selected))
                                      ? item.selected
                                      : outbounds[0] || ''
                                  })
                                }}
                              />{' '}
                              {o.label}
                            </label>
                          )
                        })}
                      </div>
                    </fieldset>
                    <Select
                      label="默认成员"
                      value={String(item.selected ?? '')}
                      options={choices(
                        Array.isArray(item.outbounds) ? item.outbounds.map(String) : [],
                        String(item.selected ?? '')
                      )}
                      onChange={(v) => setField('selected', v)}
                    />
                  </>
                ) : (
                  <>
                    <div className="row">
                      {field('label', '名称')}
                      <Select
                        label="动作"
                        value={String(item.action || 'route')}
                        options={[
                          { value: 'route', label: '转发' },
                          { value: 'reject', label: '拒绝' }
                        ]}
                        onChange={(action) => {
                          const row: Row = { ...item, action }
                          if (action === 'reject') delete row.outbound
                          else row.outbound = item.outbound || 'direct'
                          replace(row)
                        }}
                      />
                      {item.action !== 'reject' && (
                        <Select
                          label="转发出口"
                          value={String(item.outbound || '')}
                          options={choices(ruleOutlets, String(item.outbound || ''))}
                          onChange={(v) => setField('outbound', v)}
                        />
                      )}
                    </div>
                    <Select
                      label="网络协议"
                      value={String(item.network || '')}
                      options={choices(['', 'tcp', 'udp'], String(item.network || ''))}
                      onChange={(v) => setField('network', v)}
                    />
                    {field('domain', '精确域名（每行一项）', 'array')}
                    {field('domain_suffix', '域名后缀（每行一项）', 'array')}
                    {field('domain_keyword', '域名关键词（每行一项）', 'array')}
                    {field('rule_set', '规则集（每行一项）', 'array')}
                    {field('ip_cidr', 'IP 网段（每行一项）', 'array')}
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
                    { value: 'services', label: '内置服务分流（使用个人出口）' },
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
          {issue && <p role="alert">{issue}</p>}
          <div className="actions">
            <button
              className="primary"
              disabled={busy || text === initialText}
              onClick={() =>
                perform(async () => {
                  try {
                    const msg = await action<string>('edit', { replace: { base, text } })
                    closeEditor()
                    return msg
                  } catch (e) {
                    setIssue(
                      describe(e).replace(/at line (\d+) column (\d+)/g, '（第 $1 行，第 $2 列）')
                    )
                    throw e
                  }
                }, true)
              }
            >
              验证并保存
            </button>
            <button
              disabled={busy}
              onClick={() => {
                if (text === initialText) closeEditor()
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
function matches(query: string, ...terms: string[]) {
  return terms.some((value) => value.toLocaleLowerCase().includes(query))
}

export default function ConfigPage({ active }: { active: boolean }) {
  const { profile, busy, perform, configView: view, openConfig } = useDesk()
  const overview = active && view === 'overview'
  const p = profile
  const [share, setShare] = useState('')
  const [search, setSearch] = useState('')

  const query = search.trim().toLocaleLowerCase()
  const nodes =
    p?.nodes.filter((n) => matches(query, n.tag, n.label || '', n.server, n.protocol)) ?? []
  const groups = p
    ? p.group_entries.filter((g) => matches(query, g.tag, g.label || '', ...g.outbounds))
    : []
  return (
    <>
      <Tabs<ConfigView>
        ariaLabel="节点订阅"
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
            aria-label="搜索节点或出口组"
            placeholder="搜索节点、服务器或出口组"
            value={search}
            onChange={(e) => {
              setSearch(e.target.value)
            }}
          />
        </section>
        {p && (
          <>
            <section>
              <SectionTitle title="代理节点" subtitle="上游协议、地址与认证状态" icon="hdd-network">
                <button className="link" onClick={() => openConfig('editor', 'nodes')}>
                  添加或编辑
                </button>
              </SectionTitle>
              {p.nodes.length > 0 && (
                <div className="item-grid">
                  {p.nodes.map((n) => (
                    <div
                      className="item-card"
                      key={n.tag}
                      hidden={!matches(query, n.tag, n.label || '', n.server, n.protocol)}
                    >
                      <strong>{n.label || n.tag}</strong>
                      <span>
                        {n.protocol.toUpperCase()} ·{' '}
                        {(n.server.includes(':') ? '[' + n.server + ']' : n.server) + ':' + n.port}
                      </span>
                      {n.account && <small>{n.has_password ? '凭据已保存' : '待补录凭据'}</small>}
                      <details>
                        <summary>节点详情</summary>
                        <NodeCredential key={n.account ?? n.tag} node={n} />
                      </details>
                    </div>
                  ))}
                </div>
              )}
              {!nodes.length && (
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
                title="个人出口组"
                subtitle="在代理策略页切换组内节点"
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
