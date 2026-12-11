import { useCallback, useEffect, useRef, useState } from 'react'
import { Select } from '@mz-gui/ui-kit'
import { action, describe } from '../api'
import { Facts, SectionTitle, useDesk, useDraft } from '../components/Workspace'

interface Corp {
  state: string
  configured: boolean
  method: string
  company: string
  notice: string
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
  const { busy, perform } = useDesk()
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
  return (
    <>
      <section>
        <SectionTitle title="企业连接">
          <button disabled={busy} onClick={() => perform(refresh)}>
            刷新状态
          </button>
        </SectionTitle>
        {err && <p role="alert">{err}</p>}
        {corp && (
          <Facts
            items={{
              连接状态: labels[corp.state] || corp.state,
              企业: corp.company || '待配置',
              登录方式: corp.method === 'password' ? '账号密码' : '飞书授权'
            }}
          />
        )}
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
        <SectionTitle title="内网分流规则" />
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
        <SectionTitle title="内网探测" />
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
