import { useEffect, useState } from 'react'
import { Select, Switch } from '@mz-gui/ui-kit'
import { action, call, endpoints, modes, states, type Mode, type Theme } from '../api'
import { ConfirmAction, Facts, SectionTitle, useDesk, useDraft } from '../components/Workspace'
import { NetworkChecks } from './Diagnostics'

const yes = (v: boolean | null | undefined) => (v == null ? '未知' : v ? '开启' : '关闭')
export function ProxyPage({ active }: { active: boolean }) {
  const { profile: p, status: s, busy, perform, reload } = useDesk()
  const network = (entry: 'set-tun' | 'set-system-proxy', enabled: boolean) =>
    perform(() => action<string>(entry, enabled), true)
  return (
    <>
      <section>
        <SectionTitle title="代理服务">
          <button disabled={busy} onClick={() => perform(reload)}>
            刷新
          </button>
        </SectionTitle>
        <Facts
          items={{
            运行状态: s ? states[s.state] || s.state : '读取中',
            '实际 TUN': yes(s?.tun),
            实际系统代理: yes(s?.system_proxy),
            监听端口: s?.mixed_port ?? '—'
          }}
        />
        {[s?.cleanup_detail, s?.tun_error, s?.system_proxy_error].filter(Boolean).map((v, i) => (
          <p role="alert" key={i}>
            {v}
          </p>
        ))}
        <div className="actions">
          {s?.needs_helper_update && (
            <button
              disabled={busy}
              onClick={() => perform(() => action<string>('helper-install'), true)}
            >
              修复 TUN 后台
            </button>
          )}
          {(s?.state !== 'cleanup_required' || s.can_resume_tun) && (
            <button
              className="primary"
              disabled={busy || !p || !s || (s.ready && !s.can_resume_tun)}
              onClick={() => perform(() => action<string>('start'), true)}
            >
              {s?.can_resume_tun ? '恢复 TUN' : '启动代理'}
            </button>
          )}
          {(s?.ready || s?.state === 'unhealthy') && (
            <button disabled={busy} onClick={() => perform(() => action<string>('restart'), true)}>
              重启代理
            </button>
          )}
          <button
            disabled={busy || !s || s.state === 'stopped'}
            onClick={() => perform(() => action<string>('stop'), true)}
          >
            {s?.state === 'cleanup_required' ? '重试清理' : '停止代理'}
          </button>
        </div>
      </section>
      {p && (
        <section>
          <SectionTitle title="已保存的入口设置" />
          <Switch
            label="使用系统代理"
            checked={p.system_proxy}
            disabled={busy}
            onChange={(v) => void network('set-system-proxy', v)}
          />
          <Switch
            label="使用 TUN 接管网络"
            checked={p.tun}
            disabled={busy}
            onChange={(v) => void network('set-tun', v)}
          />
          <Facts
            items={{ 本地端口: p.mixed_port, 控制端口: p.api_port, 已保存的模式: modes[p.mode] }}
          />
          {p.platform === 'windows' && (
            <p className="hint">修改入口前请停止代理。启用 TUN 需要以管理员身份运行。</p>
          )}
        </section>
      )}
      <NetworkChecks active={active} />
    </>
  )
}
export function ModePage() {
  const { profile: p, status, busy, perform } = useDesk()
  if (!p) return null
  const save = (changes: Record<string, unknown>) =>
    perform(() => action<string>('edit', { changes }), true)
  return (
    <>
      <section>
        <SectionTitle title="路由策略" />
        <Select
          label="已保存的模式"
          value={p.mode}
          disabled={busy}
          options={Object.entries(modes).map(([v, label]) => ({ value: v as Mode, label }))}
          onChange={(mode) => void save({ mode })}
        />
        <Facts
          items={{
            当前运行模式: status?.ready && status.mode ? modes[status.mode] : '—',
            规则默认出口: p.fallback
          }}
        />
        <Select
          label="所选出口"
          value={p.selected}
          options={endpoints(p)}
          disabled={busy}
          onChange={(selected) => void save({ selected })}
        />
      </section>
      {p.group_entries.length > 0 && (
        <section>
          <SectionTitle title="出口组" />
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
export function CredentialPage() {
  const { profile: p, busy, perform } = useDesk()
  const [selected, setSelected] = useState(''),
    [password, setPassword] = useState('')
  const [removing, setRemoving] = useState<string | null>(null)
  const nodes = p?.nodes.filter((n) => n.account) || []
  const node = nodes.find((n) => n.account === selected) || nodes[0]
  useEffect(() => setPassword(''), [node?.account])
  useDraft('credential', password !== '')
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
      <SectionTitle title="节点凭据" />
      {node ? (
        <>
          <Select
            label="认证端点"
            value={node.account!}
            options={nodes.map((n) => ({ value: n.account!, label: n.label || n.tag }))}
            disabled={busy}
            onChange={(v) => {
              setPassword('')
              setSelected(v)
            }}
          />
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
        <p>当前配置没有需要密码的节点。</p>
      )}
    </section>
  )
}
interface Updates {
  supported: boolean
  automatic?: boolean
  available?: string
  checking?: boolean
  message: string
}
export function SettingsPage({ active }: { active: boolean }) {
  const { profile: p, prefs, busy, perform, savePrefs } = useDesk()
  const [about, setAbout] = useState<{ version: string; platform: string }>()
  const [uninstalling, setUninstalling] = useState(false)
  const [helper, setHelper] = useState(''),
    [update, setUpdate] = useState<Updates>()
  const [error, setError] = useState('')
  useEffect(() => {
    if (!active) return
    let live = true
    const read = async () => {
      try {
        const info = await action<{ version: string; platform: string }>('about')
        if (live) setAbout(info)
        const v = await call<Updates>('Updates', 'state', false)
        if (live) setUpdate(v)
        if (p?.platform === 'macos') {
          const v = await action<string>('helper-status')
          if (live) setHelper(v)
        }
      } catch (e) {
        if (live) setError(String(e))
      }
    }
    void read()
    const interval = setInterval(read, 12000)
    return () => {
      live = false
      clearInterval(interval)
    }
  }, [active, p?.platform])
  const changeUpdate = (op: string, value = false) =>
    perform(async () => {
      setUpdate(await call<Updates>('Updates', op, value))
    })
  return (
    <>
      <section>
        <SectionTitle title="桌面偏好" />
        <Select
          label="外观"
          value={prefs.theme}
          options={[
            { value: 'system', label: '跟随系统' },
            { value: 'light', label: '浅色' },
            { value: 'dark', label: '深色' }
          ]}
          disabled={busy}
          onChange={(v) => void perform(() => savePrefs({ theme: v as Theme }))}
        />
        <Switch
          label="每天自动刷新已保存的订阅"
          checked={prefs.daily}
          disabled={busy}
          onChange={(v) => void perform(() => savePrefs({ daily: v }))}
        />
      </section>
      {p?.platform === 'macos' && (
        <section>
          <SectionTitle title="TUN 后台服务" />
          <p>{helper || '读取中'}</p>
          <div className="actions">
            <button
              disabled={busy}
              onClick={() =>
                perform(async () => {
                  const msg = await action<string>('helper-install')
                  setHelper(await action<string>('helper-status'))
                  return msg
                })
              }
            >
              安装或更新后台
            </button>
            <button disabled={busy} onClick={() => setUninstalling(true)}>
              卸载后台
            </button>
          </div>
          <ConfirmAction
            title="卸载系统 TUN 后台服务？"
            label="卸载后台"
            open={uninstalling}
            dismiss={() => setUninstalling(false)}
            confirm={() =>
              void perform(async () => {
                const msg = await action<string>('helper-remove')
                setHelper(await action<string>('helper-status'))
                return msg
              })
            }
          />
        </section>
      )}
      <section>
        <SectionTitle title="关于 Wayloom" />
        <Facts
          items={{
            'Rust 后端版本': about ? 'v' + about.version : '读取中',
            平台: about?.platform === 'macos' ? 'macOS' : about?.platform || '—'
          }}
        />
        {error && <p role="alert">{error}</p>}
        {update && (
          <>
            <p>{update.message || '使用 Sparkle 检查已签名的更新'}</p>
            {update.supported && (
              <>
                <Switch
                  label="自动检查并下载更新"
                  checked={!!update.automatic}
                  disabled={busy}
                  onChange={(v) => void changeUpdate('automatic', v)}
                />
                <button disabled={busy || update.checking} onClick={() => changeUpdate('check')}>
                  检查更新
                </button>
              </>
            )}
          </>
        )}
      </section>
    </>
  )
}
