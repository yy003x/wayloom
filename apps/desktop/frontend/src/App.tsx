import { useCallback, useEffect, useRef, useState } from 'react'
import { ThemeProvider } from '@mz-gui/ui-kit'
import { action, call, describe, states, type Preferences, type Profile, type Status } from './api'
import { Context } from './components/Workspace'
import { ProxyPage, ModePage, CredentialPage, SettingsPage } from './pages/Profile'
import ConfigPage from './pages/Config'
import CorpPage from './pages/CorpLink'
import { SpeedPage, ConnectionsPage, LogsPage } from './pages/Diagnostics'

const pages = {
  proxy: '本地代理',
  mode: '代理模式',
  config: '节点规则',
  credentials: '节点密码',
  corp: '飞连内网',
  speed: '出口测速',
  connections: '活动连接',
  logs: '运行日志',
  settings: '设置'
} as const
type Page = keyof typeof pages
const views = {
  proxy: ProxyPage,
  mode: ModePage,
  config: ConfigPage,
  credentials: CredentialPage,
  corp: CorpPage,
  speed: SpeedPage,
  connections: ConnectionsPage,
  logs: LogsPage,
  settings: SettingsPage
}
export default function App() {
  const [page, setPage] = useState<Page>('proxy'),
    [visited, setVisited] = useState<Page[]>(['proxy'])
  const [profile, setProfile] = useState<Profile>(),
    [status, setStatus] = useState<Status>()
  const [prefs, setPrefs] = useState<Preferences>({ theme: 'system', daily: false })
  const [busy, setBusy] = useState(false),
    [dirty, setDirty] = useState(false),
    [notice, setNotice] = useState(''),
    [error, setError] = useState('')
  const [prefersDark, setPrefersDark] = useState(
    () => window.matchMedia('(prefers-color-scheme: dark)').matches
  )
  useEffect(() => {
    const media = window.matchMedia('(prefers-color-scheme: dark)')
    const sync = () => setPrefersDark(media.matches)
    media.addEventListener('change', sync)
    return () => media.removeEventListener('change', sync)
  }, [])
  const active = useRef(false),
    drafts = useRef(new Set<string>()),
    daily = useRef(false),
    statusReading = useRef(false)
  const setDraft = useCallback((id: string, value: boolean) => {
    if (value) drafts.current.add(id)
    else drafts.current.delete(id)
    setDirty(drafts.current.size > 0)
  }, [])
  const loadStatus = useCallback(async () => {
    if (statusReading.current) return
    statusReading.current = true
    try {
      setStatus(await action<Status>('status'))
    } catch (e) {
      setStatus(undefined)
      throw e
    } finally {
      statusReading.current = false
    }
  }, [])
  const reload = useCallback(async () => {
    const values = await Promise.allSettled([
      call<Profile>('GetProfile')
        .then(setProfile)
        .catch((e) => {
          setProfile(undefined)
          throw e
        }),
      loadStatus(),
      action<Preferences>('preferences').then((v) => {
        setPrefs(v)
        daily.current = v.daily
      })
    ])
    const errors = values.filter((v) => v.status === 'rejected')
    if (errors.length) throw new Error(errors.map((v) => describe(v.reason)).join(' · '))
  }, [loadStatus])
  const perform = useCallback(
    async (op: () => Promise<string | void>, refresh = false) => {
      if (active.current) return
      active.current = true
      setBusy(true)
      setError('')
      setNotice('')
      try {
        const message = await op()
        if (message) setNotice(message)
        if (refresh) await reload()
      } catch (e) {
        setError(describe(e))
      } finally {
        active.current = false
        setBusy(false)
      }
    },
    [reload]
  )
  const savePrefs = async (changes: Partial<Preferences>) => {
    const v = await action<Preferences>('preferences', changes)
    setPrefs(v)
    daily.current = v.daily
  }
  useEffect(() => {
    void perform(reload)
    let alive = true,
      checking = false
    async function refreshDue() {
      if (checking || !daily.current || active.current || drafts.current.size) return
      checking = true
      try {
        const id = await action<string | null>('refresh-due')
        if (!id || active.current || drafts.current.size || !alive) return
        if (daily.current) await perform(() => call<string>('RefreshSubscription', id), true)
      } catch (e) {
        if (alive) setError(describe(e))
      } finally {
        checking = false
      }
    }
    const poll = window.setInterval(() => {
      if (!active.current && !document.hidden)
        void call<Profile>('GetProfile')
          .then((v) => setProfile((old) => (old?.revision === v.revision ? old : v)))
          .catch((e) => setError(describe(e)))
    }, 10000)
    const onStatus = window.wails.Events.On<Status>('wayloom:status', (e) => {
      if (!active.current) setStatus(e.data)
    })
    const onStatusError = window.wails.Events.On<string>('wayloom:status-error', (e) => {
      if (!active.current) {
        setStatus(undefined)
        setError(e.data)
      }
    })
    const onRefresh = window.wails.Events.On('wayloom:subscription-tick', () => void refreshDue())
    const onQuit = window.wails.Events.On('wayloom:quit-pending', () =>
      setError('请先保存或放弃草稿，并等待当前操作结束后退出')
    )
    return () => {
      alive = false
      onRefresh()
      clearInterval(poll)
      onStatus()
      onStatusError()
      onQuit()
    }
  }, [perform, reload])
  useEffect(() => {
    void call('SetActivity', dirty, busy).catch((e) => setError(describe(e)))
  }, [dirty, busy])
  const select = (next: Page) => {
    setPage(next)
    setVisited((v) => (v.includes(next) ? v : [...v, next]))
    setNotice('')
  }
  return (
    <ThemeProvider mode={prefs.theme} prefersDark={prefersDark} locale="zh-CN">
      <Context.Provider
        value={{ profile, status, prefs, busy, perform, reload, setDraft, savePrefs }}
      >
        <div className="shell">
          <aside>
            <header>
              <span className="app-mark" aria-hidden="true">
                织
              </span>
              <div>
                <strong>Wayloom</strong>
                <small>织路</small>
              </div>
            </header>
            <nav aria-label="桌面导航">
              {(Object.keys(pages) as Page[]).map((k) => (
                <button
                  key={k}
                  aria-current={page === k ? 'page' : undefined}
                  onClick={() => select(k)}
                >
                  {pages[k]}
                </button>
              ))}
            </nav>
            <footer>
              <i data-ready={status?.ready} />
              {status ? states[status.state] || status.state : '读取状态中'}
            </footer>
          </aside>
          <main>
            <div className="page-title">
              <h1>{pages[page]}</h1>
              <span>{busy ? '操作进行中' : dirty ? '有未保存的编辑' : ''}</span>
            </div>
            {error && (
              <p className="feedback error" role="alert">
                {error}
                <button aria-label="关闭提示" onClick={() => setError('')}>
                  ×
                </button>
              </p>
            )}
            {notice && (
              <p className="feedback" role="status">
                {notice}
              </p>
            )}
            {visited.map((k) => {
              const View = views[k]
              return (
                <div key={k} hidden={page !== k}>
                  <View active={page === k} />
                </div>
              )
            })}
          </main>
        </div>
      </Context.Provider>
    </ThemeProvider>
  )
}
