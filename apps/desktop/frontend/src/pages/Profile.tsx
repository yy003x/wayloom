import { useCallback, useEffect, useState } from 'react'
import { Select, Switch, Tabs } from '@mz-gui/ui-kit'
import {
  action,
  call,
  configuredPath,
  endpoints,
  modes,
  describe,
  type Node,
  type Profile,
  type Mode,
  type Theme
} from '../api'
import { ConfirmAction, Facts, SectionTitle, useDesk, useDraft } from '../components/Workspace'
import { Icon, IconTile } from '../components/Icon'

interface LiveSelection {
  chain?: string[]
  error?: string
}

function Services({ profile: p, ready }: { profile: Profile; ready: boolean }) {
  const { busy, perform } = useDesk()
  const [live, setLive] = useState<Record<string, LiveSelection>>()
  const [error, setError] = useState('')
  const enabled = p.service_entries.length > 0
  const groups = enabled
    ? p.service_entries
    : p.service_names.map((name) => ({ name, tag: name, node: null }))
  useEffect(() => {
    if (!ready || !enabled) return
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
  }, [ready, enabled, p.revision])
  const labels = new Map(endpoints(p).map((e) => [e.value, e.label]))
  const label = (tag: string) => labels.get(tag) || tag
  return (
    <section>
      <SectionTitle title="服务分组" icon="signpost-split" tone="mint">
        {!enabled && (
          <button
            disabled={busy}
            onClick={() =>
              void perform(
                () => action<string>('edit', { changes: { enable_service_groups: true } }),
                true
              )
            }
          >
            启用内置服务分流
          </button>
        )}
      </SectionTitle>
      {!enabled && <p>启用后，五组系统规则排在个人、公司内网和导入规则之后。</p>}
      {p.mode !== 'rule' && (
        <p role="status">当前保存的是{modes[p.mode]}模式，以下分组在规则分流模式使用。</p>
      )}
      {error && <p role="alert">{error}</p>}
      {groups.map((service) => {
        const outlet = service.node ?? p.selected
        const chain = live?.[service.name]
        const currentNode = chain?.chain?.at(-1)
        return (
          <div className="service-choice" key={service.tag}>
            <div>
              <strong>{service.name}</strong>
              <span className="selection-type">
                {enabled ? (service.node ? '单独指定' : '跟随默认出口') : '未启用'}
              </span>
              <p>
                默认个人出口 · {label(p.selected)}
                {service.node ? '（此组已覆盖）' : ''}
              </p>
              <p>
                {service.node ? '指定节点' : '配置路径'} · {configuredPath(p, outlet)}
              </p>
              <small>
                当前节点 ·{' '}
                {!enabled
                  ? '未启用'
                  : ready
                    ? currentNode
                      ? label(currentNode)
                      : chain?.error ||
                        (error ? '无法读取' : live ? '运行配置未启用此组' : '等待读取')
                    : '内核未就绪'}
              </small>
              {ready && chain?.chain && chain.chain.length > 2 && (
                <small className="live-path">
                  实际路径 · {chain.chain.slice(1).map(label).join(' → ')}
                </small>
              )}
            </div>
            <Select
              label={service.name + ' 节点选择'}
              value={service.node ?? 'selected'}
              options={[
                { value: 'selected', label: '跟随 · ' + label(p.selected) },
                ...p.nodes
                  .filter((n) => !n.corplink)
                  .map((n) => ({ value: n.tag, label: n.label || n.tag }))
              ]}
              disabled={busy || !enabled}
              onChange={(node) =>
                void perform(
                  () =>
                    action<string>('edit', {
                      changes: { service_selections: { [service.name]: node } }
                    }),
                  true
                )
              }
            />
          </div>
        )
      })}
    </section>
  )
}

export function ModePage({ active }: { active: boolean }) {
  const { profile: p, status, busy, perform } = useDesk()
  if (!p) return null
  const save = (changes: Record<string, unknown>) =>
    perform(() => action<string>('edit', { changes }), true)
  return (
    <>
      <section>
        <SectionTitle
          title="路由策略"
          subtitle="规则分流按优先级选择出口，全局代理使用默认个人出口"
          icon="signpost-split"
          tone="violet"
        />
        <div className="mode-options" role="group" aria-label="已保存的模式">
          {(['rule', 'global', 'direct'] as Mode[]).map((mode) => (
            <button
              key={mode}
              className="mode-card"
              aria-pressed={mode === p.mode}
              disabled={busy}
              onClick={() => {
                if (mode !== p.mode) void save({ mode })
              }}
            >
              <span>
                <IconTile
                  name={
                    mode === 'rule'
                      ? 'signpost-split'
                      : mode === 'global'
                        ? 'globe2'
                        : 'lightning-charge'
                  }
                  tone={mode === 'rule' ? 'violet' : mode === 'global' ? 'sky' : 'mint'}
                />
                {mode === p.mode && <Icon name="check-circle-fill" />}
              </span>
              <strong>{modes[mode]}</strong>
              <small>
                {mode === 'rule'
                  ? '按节点与规则选择出口'
                  : mode === 'global'
                    ? '所有流量走选定出口'
                    : '流量直接通过本机网络'}
              </small>
            </button>
          ))}
        </div>
        <Facts
          items={{
            当前运行模式: status?.ready && status.mode ? modes[status.mode] : '—',
            规则默认出口: p.fallback
          }}
        />
        <Select
          label="默认个人出口"
          value={p.selected}
          options={endpoints(p)}
          disabled={busy}
          onChange={(selected) => void save({ selected })}
        />
      </section>
      <Services
        key={p.revision + String(active && status?.ready)}
        profile={p}
        ready={active && !!status?.ready}
      />
      {p.group_entries.length > 0 && (
        <section>
          <SectionTitle title="个人出口组" icon="diagram-3" tone="mint" />
          {p.group_entries.map((g) => (
            <div key={g.tag}>
              {g.url_test ? (
                <p>
                  {g.label || g.tag} · 内核自动选择 · {g.url_test.url}
                </p>
              ) : (
                <Select
                  label={g.label || g.tag}
                  value={g.selected}
                  disabled={busy}
                  options={g.outbounds.map((v) => ({
                    value: v,
                    label: endpoints(p).find((o) => o.value === v)?.label || v
                  }))}
                  onChange={(v) => void save({ group_selections: { [g.tag]: v } })}
                />
              )}
            </div>
          ))}
        </section>
      )}
    </>
  )
}
export function NodeCredential({ node }: { node: Node }) {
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
interface Updates {
  supported: boolean
  revision?: number
  automatic?: boolean
  available?: string
  checking?: boolean
  message: string
}
export function SettingsPage({ active }: { active: boolean }) {
  const { profile: p, prefs, busy, perform, savePrefs, helper } = useDesk()
  const [about, setAbout] = useState<{ version: string; platform: string }>()
  const [uninstalling, setUninstalling] = useState(false)
  const [update, setUpdate] = useState<Updates>()
  const [requestingCheck, setRequestingCheck] = useState(false)
  const [error, setError] = useState('')
  const receiveUpdate = useCallback((next: Updates) => {
    // 按钮响应和原生事件分别送达，较早的快照不能覆盖已显示的结果。
    setUpdate((current) => ((current?.revision ?? -1) > (next.revision ?? 0) ? current : next))
  }, [])
  useEffect(() => {
    if (!active) return
    let live = true
    const unsubscribe = window.wails.Events.On<Updates>('wayloom:update', (e) => {
      if (live) receiveUpdate(e.data)
    })
    setError('')
    void Promise.all([
      action<{ version: string; platform: string }>('about').then((info) => {
        if (live) setAbout(info)
      }),
      call<Updates>('Updates', 'state', false).then((state) => {
        if (live) receiveUpdate(state)
      })
    ]).catch((e) => {
      if (live) setError(String(e))
    })
    return () => {
      live = false
      unsubscribe()
    }
  }, [active, receiveUpdate])
  const changeUpdate = (op: 'check' | 'automatic', value = false) =>
    perform(async () => {
      if (op === 'check') setRequestingCheck(true)
      try {
        receiveUpdate(await call<Updates>('Updates', op, value))
      } finally {
        if (op === 'check') setRequestingCheck(false)
      }
    })
  const checking = requestingCheck || update?.checking
  return (
    <>
      <section>
        <SectionTitle title="桌面偏好" icon="circle-half" tone="violet" />
        <div className="setting-row">
          <span>外观</span>
          <Tabs<Theme>
            ariaLabel="外观"
            value={prefs.theme}
            options={[
              { value: 'system', label: '跟随系统' },
              { value: 'light', label: '浅色' },
              { value: 'dark', label: '深色' }
            ]}
            disabled={busy}
            onChange={(theme) => void perform(() => savePrefs({ theme }))}
          />
        </div>
        <Switch
          id="daily-subscription"
          label="每天自动刷新已保存的订阅"
          checked={prefs.daily}
          disabled={busy}
          onChange={(v) => void perform(() => savePrefs({ daily: v }))}
        />
      </section>
      {p?.platform === 'macos' && (
        <section>
          <SectionTitle title="TUN 后台服务" icon="shield-shaded" tone="mint" />
          <p>{helper || '读取中'}</p>
          <div className="actions">
            <button
              disabled={busy}
              onClick={() =>
                perform(async () => {
                  const msg = await action<string>('helper-install')
                  return msg
                })
              }
            >
              安装
            </button>
            <button disabled={busy} onClick={() => setUninstalling(true)}>
              卸载
            </button>
          </div>
          <ConfirmAction
            title="卸载系统 TUN 后台服务？"
            label="卸载"
            open={uninstalling}
            dismiss={() => setUninstalling(false)}
            confirm={() =>
              void perform(async () => {
                const msg = await action<string>('helper-remove')
                return msg
              })
            }
          />
        </section>
      )}
      <section>
        <SectionTitle title="关于 Wayloom" icon="info-circle" />
        <Facts
          items={{
            'Rust 后端版本': about ? 'v' + about.version : '读取中',
            平台: about?.platform === 'macos' ? 'macOS' : about?.platform || '—'
          }}
        />
        {error && <p role="alert">{error}</p>}
        {update && (
          <>
            <p role="status">
              {requestingCheck
                ? '正在检查更新…'
                : update.message || '使用 Sparkle 检查已签名的更新'}
            </p>
            {update.supported && (
              <>
                <Switch
                  id="automatic-updates"
                  label="自动检查并下载更新"
                  checked={!!update.automatic}
                  disabled={busy}
                  onChange={(v) => void changeUpdate('automatic', v)}
                />
                <button disabled={busy || checking} onClick={() => changeUpdate('check')}>
                  {checking ? '正在检查更新…' : '检查更新'}
                </button>
              </>
            )}
          </>
        )}
      </section>
    </>
  )
}
