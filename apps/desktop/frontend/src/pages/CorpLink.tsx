import { useCallback, useEffect, useRef, useState } from 'react'
import { Select } from '@mz-gui/ui-kit'
import { action, call, describe } from '../api'
import { Icon } from '../components/Icon'
import { SectionTitle, useDesk, useDraft } from '../components/Workspace'

interface Corp {
  state: string
  configured: boolean
  method: string
  company: string
  notice: string
  auth?: string
  container?: string
  vm?: string
}
const labels: Record<string, string> = {
  ready: '隧道已就绪',
  pending: '等待本人授权',
  failed: '登录失败',
  connecting: '正在连接',
  stopped: '已停止',
  unconfigured: '尚未配置'
}
export default function CorpPage({ active }: { active: boolean }) {
  const { busy, perform, profile } = useDesk()
  const [corp, setCorp] = useState<Corp>(),
    [err, setErr] = useState(''),
    [editing, setEditing] = useState(false)
  const [company, setCompany] = useState(''),
    [method, setMethod] = useState('tps'),
    [username, setUsername] = useState(''),
    [password, setPassword] = useState(''),
    [url, setUrl] = useState('')
  const [domains, setDomains] = useState(''),
    [cidrs, setCidrs] = useState('')
  const [rulesTag, setRulesTag] = useState('internal-rules-v1.0.1'),
    [rulesToken, setRulesToken] = useState('')
  useDraft('corp-routes', !!(domains || cidrs))
  const pending = useRef<Promise<Corp> | null>(null)
  const read = useCallback(() => {
    if (!pending.current)
      pending.current = action<Corp>('corp-status').finally(() => {
        pending.current = null
      })
    return pending.current
  }, [])
  async function refresh() {
    setCorp(await read())
    setErr('')
  }
  useEffect(() => {
    if (!active || busy) return
    let live = true
    let timer: number | undefined
    async function poll() {
      try {
        const value = await read()
        if (live) {
          setCorp(value)
          setErr('')
        }
      } catch (e) {
        if (live) setErr(describe(e))
      } finally {
        if (live) timer = window.setTimeout(poll, 5000)
      }
    }
    void poll()
    return () => {
      live = false
      window.clearTimeout(timer)
    }
  }, [active, busy, read])
  const setup = editing || !corp?.configured
  useDraft('corp', !!(company || password || username || editing))
  function reset() {
    setCompany('')
    setPassword('')
    setUsername('')
    setEditing(false)
  }
  const start = () =>
    perform(async () => {
      const state = await action<Corp>(editing ? 'corp-reconfigure' : 'corp-start', {
        company,
        method,
        username,
        password
      })
      setCorp(state)
      reset()
      return labels[state.state]
    })
  const instructions: Record<string, string> = {
    ready: '本机 127.0.0.1:1080 已可用于公司内网分流',
    pending: '在浏览器完成本人授权后会自动进入就绪状态',
    failed: '请检查登录信息并重新连接',
    connecting: '正在等待隧道握手',
    stopped: '启动后提供 SOCKS5 1080 出口',
    unconfigured: '输入企业识别码，选择登录方式'
  }
  const phase = corp?.state || ''
  const stepLabels: Record<string, string> = {
    Running: '运行中',
    Stopped: '已停止',
    Absent: '尚未创建',
    running: '运行中',
    stopped: '已停止',
    exited: '已退出'
  }
  return (
    <>
      <section className="corp-hero">
        <div className="corp-symbol">
          <Icon name="buildings" size={27} />
        </div>
        <div>
          <div className="hero-state">
            <i
              className="status-dot"
              data-state={phase === 'ready' ? 'running' : phase === 'failed' ? 'unhealthy' : phase}
            />
            {labels[phase] || '读取中'}
            {profile && <span>· {profile.platform === 'windows' ? 'QEMU' : 'Docker'}</span>}
          </div>
          <h2>{instructions[phase] || '正在查询飞连状态'}</h2>
          <div className="actions">
            <div className="hero-pill">
              <Icon name="globe2" />
              <div>
                <small>SOCKS5</small>
                <strong>127.0.0.1:1080</strong>
              </div>
            </div>
            {corp?.configured && (
              <div className="hero-pill">
                <Icon name="key-fill" />
                <div>
                  <small>登录方式</small>
                  <strong>{corp.method === 'password' ? '账号密码' : '飞书授权'}</strong>
                </div>
              </div>
            )}
          </div>
        </div>
      </section>
      {corp && (corp.vm || corp.container) && (
        <div className="corp-steps">
          {[
            [profile?.platform === 'windows' ? 'QEMU 虚拟机' : 'Colima 虚拟机', corp.vm],
            ['飞连容器', corp.container],
            ['飞连登录', labels[phase]]
          ].map(
            ([name, value]) =>
              value && (
                <div className="item-card" key={name}>
                  <span>{name}</span>
                  <strong>{stepLabels[value] || value}</strong>
                </div>
              )
          )}
        </div>
      )}
      <section>
        <SectionTitle
          title="企业连接"
          subtitle={corp?.company || undefined}
          icon="buildings"
          tone="mint"
        >
          <button disabled={busy} onClick={() => perform(refresh)}>
            刷新状态
          </button>
        </SectionTitle>
        {err && <p role="alert">{err}</p>}
        {corp?.notice && <p role="alert">{corp.notice}</p>}
        {setup && (
          <>
            <label className="field">
              企业识别码
              <input
                value={company}
                onChange={(e) => {
                  setCompany(e.target.value)
                  setPassword('')
                  setUsername('')
                }}
              />
            </label>
            <Select
              label="登录方式"
              value={method}
              options={[
                { value: 'tps', label: '飞书授权' },
                { value: 'password', label: '账号密码' }
              ]}
              onChange={(v) => {
                setMethod(v)
                setPassword('')
                setUsername('')
              }}
            />
            {method === 'password' && (
              <>
                <label className="field">
                  企业账号
                  <input
                    autoComplete="off"
                    value={username}
                    onChange={(e) => setUsername(e.target.value)}
                  />
                </label>
                <label className="field">
                  企业密码
                  <input
                    type="password"
                    autoComplete="off"
                    value={password}
                    onChange={(e) => setPassword(e.target.value)}
                  />
                </label>
              </>
            )}
          </>
        )}
        <div className="actions">
          <button
            className="primary"
            disabled={
              busy ||
              !corp ||
              (setup && (!company.trim() || (method === 'password' && (!username || !password))))
            }
            onClick={start}
          >
            {editing ? '保存并连接' : '启动飞连'}
          </button>
          {corp?.state === 'pending' && corp.method === 'tps' && (
            <button disabled={busy} onClick={() => perform(() => action<string>('corp-authorize'))}>
              打开本人授权页
            </button>
          )}
          <button
            disabled={busy}
            onClick={() =>
              perform(async () => {
                const msg = await action<string>('corp-stop')
                await refresh()
                return msg
              })
            }
          >
            停止飞连
          </button>
          {corp?.configured && !editing && (
            <button
              onClick={() => {
                setCompany(corp.company)
                setMethod(corp.method)
                setEditing(true)
              }}
            >
              更换企业或登录方式
            </button>
          )}
          {setup && (
            <button disabled={busy} onClick={reset}>
              放弃编辑
            </button>
          )}
        </div>
      </section>
      <section>
        <SectionTitle title="内网分流规则" icon="signpost-split" tone="violet" />
        <label className="field">
          GitLab 规则标签
          <input value={rulesTag} onChange={(e) => setRulesTag(e.target.value)} />
        </label>
        <label className="field">
          GitLab 仓库读取令牌（仅本次使用）
          <input
            type="password"
            autoComplete="off"
            spellCheck={false}
            value={rulesToken}
            onChange={(e) => setRulesToken(e.target.value)}
          />
        </label>
        <button
          disabled={busy || !rulesTag.trim() || !rulesToken.trim()}
          onClick={() =>
            perform(async () => {
              const token = rulesToken
              setRulesToken('')
              return call<string>('ImportCorpRules', rulesTag.trim(), token, corp?.state === 'ready')
            }, true)
          }
        >
          从 GitLab 导入内网规则
        </button>
        <label className="field">
          公司域名后缀
          <input value={domains} onChange={(e) => setDomains(e.target.value)} />
        </label>
        <label className="field">
          公司 CIDR 网段
          <input value={cidrs} onChange={(e) => setCidrs(e.target.value)} />
        </label>
        <p className="hint">多项可用逗号分隔。匹配的 TCP 流量转给飞连，UDP 流量会被拒绝。</p>
        <button
          disabled={busy || !(domains.trim() || cidrs.trim())}
          onClick={() =>
            perform(async () => {
              const msg = await action<string>('edit', { corp_routes: { domains, cidrs } })
              setDomains('')
              setCidrs('')
              return msg
            }, true)
          }
        >
          添加飞连节点和个人规则
        </button>
      </section>
      <section>
        <SectionTitle title="内网探测" icon="activity" tone="mint" />
        <label className="field">
          企业站点 HTTP(S) 地址
          <input type="url" value={url} onChange={(e) => setUrl(e.target.value)} />
        </label>
        <button
          disabled={busy || !url.trim() || corp?.state !== 'ready'}
          onClick={() => perform(() => action<string>('corp-probe', { url }))}
        >
          通过飞连测试
        </button>
      </section>
    </>
  )
}
