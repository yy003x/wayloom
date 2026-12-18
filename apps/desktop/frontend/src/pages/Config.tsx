import { useState } from 'react'
import { Dialog, Select, Tabs } from '@mz-gui/ui-kit'
import { action, call, endpoints, type Node } from '../api'
import { ConfirmAction, EmptyState, Facts, SectionTitle, useDesk, useDraft, type ConfigView } from '../components/Workspace'
import Import from './Import'

function NodeCredential({ node }: { node: Node }) {
  const { busy, perform } = useDesk()
  const [password, setPassword] = useState('')
  const [removing, setRemoving] = useState<string | null>(null)
  useDraft('credential-' + node.tag, password !== '')
  const save = (value: string | null) =>
    perform(async () => {
      const msg = await action<string>('credential', {
        tag: node.tag,
        account: node.account,
        password: value
      })
      setPassword('')
      return msg
    }, true)
  return (
    <section>
      <SectionTitle title="节点凭据" icon="key-fill" tone="amber" />
      {node.account ? (
        <>
          <Facts
            items={{
              服务器: node.server,
              端口: node.port,
              凭据: node.has_password ? '已保存' : '待补录'
            }}
          />
          <label className="field">
            新密码或 UUID
            <input
              type="password"
              value={password}
              disabled={busy}
              autoComplete="off"
              onChange={(e) => setPassword(e.target.value)}
            />
          </label>
          <div className="actions">
            <button className="primary" disabled={busy || !password} onClick={() => save(password)}>
              保存凭据
            </button>
            <button disabled={busy || !password} onClick={() => setPassword('')}>
              放弃编辑
            </button>
            <button
              disabled={busy || !node.has_password}
              onClick={() => {
                setRemoving(node.account)
              }}
            >
              删除凭据
            </button>
          </div>
          <ConfirmAction
            title={'删除 ' + (node.label || node.tag) + ' 的已保存凭据？'}
            label="删除凭据"
            open={removing !== null && removing === node.account}
            dismiss={() => setRemoving(null)}
            confirm={() => void save(null)}
          />
        </>
      ) : (
        <p>该节点无需认证。</p>
      )}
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
  const labels = new Map(p && endpoints(p).map(option => [option.value, option.label]))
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
        ariaLabel="订阅节点"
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
                <button className="primary" disabled={busy} onClick={() => openConfig('editor', 'nodes', { add: true })}>
                  添加节点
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
                      <button className="link" disabled={busy} aria-label={'编辑节点：' + (n.label || n.tag)}
                        onClick={() => openConfig('editor', 'nodes', { tag: n.tag })}>
                        编辑节点
                      </button>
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
                subtitle="选择手动组的成员，查看自动测速组"
                icon="diagram-3"
                tone="violet"
              ><button onClick={() => openConfig('editor', 'groups')}>添加或编辑</button></SectionTitle>
              {groups.length ? (
                <div className="item-grid">
                  {groups.map((g) => (
                    <div className="item-card" key={g.tag}>
                      <strong>{g.label || g.tag}</strong>
                      {g.url_test ? <span>内核自动选择 · {g.url_test.url}</span> : <Select
                        label={(g.label || g.tag) + ' 的组内出口'} value={g.selected} disabled={busy}
                        options={g.outbounds.map(value => ({ value, label: labels.get(value) || value }))}
                        onChange={value => perform(() => action('edit', { changes: { group_selections: { [g.tag]: value } } }), true)}
                      />}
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
      <div hidden={view !== 'import'}>
        <Import />
      </div>
    </>
  )
}
