import { useCallback, useEffect, useRef, useState } from 'react'
import { ThemeProvider } from '@mz-gui/ui-kit'
import { action, call, describe, type Preferences, type Profile, type Status } from './api'
import { Context, type Collection, type ConfigView } from './components/Workspace'
import { ModePage, SettingsPage } from './pages/Profile'
import { ProxyPage, ProxyActions } from './pages/Proxy'
import { pages, Sidebar, type Page } from './components/Navigation'
import { Icon } from './components/Icon'
import ConfigPage from './pages/Config'
import CorpPage from './pages/CorpLink'
import RulesPage from './pages/Rules'
import { ConnectionsPage, DiagnosticsPage } from './pages/Diagnostics'

const views = {
  proxy: ProxyPage,
  mode: ModePage,
  config: ConfigPage,
  rules: RulesPage,
  corp: CorpPage,
  diagnostics: DiagnosticsPage,
  connections: ConnectionsPage,
  settings: SettingsPage
}

function useWindowVisible() {
  const [visible, setVisible] = useState(() => !document.hidden)
  useEffect(() => {
    let shown = true
    let minimised = false
    const sync = () => setVisible(shown && !minimised && !document.hidden)
    const events = window.wails.Events
    const off = [
      events.On('common:WindowHide', () => {
        shown = false
        sync()
      }),
      events.On('common:WindowShow', () => {
        shown = true
        sync()
      }),
      events.On('common:WindowMinimise', () => {
        minimised = true
        sync()
      }),
      events.On('common:WindowUnMinimise', () => {
        minimised = false
        sync()
      })
    ]
    document.addEventListener('visibilitychange', sync)
    sync()
    return () => {
      off.forEach((unsubscribe) => unsubscribe())
      document.removeEventListener('visibilitychange', sync)
    }
  }, [])
  return visible
}

export default function App() {
  const [page, setPage] = useState<Page>('proxy'),
    [visited, setVisited] = useState<Page[]>(['proxy'])
  const [profile, setProfile] = useState<Profile>(),
    [status, setStatus] = useState<Status>()
  const [configView, setConfigView] = useState<ConfigView>('overview')
  const [lookupNetwork, setLookupNetwork] = useState('tcp')
  const [domainQuery, setDomainQuery] = useState('')
  const [editorCollection, setEditorCollection] = useState<Collection>('nodes')
  const [collapsed, setCollapsed] = useState(false)
  const visible = useWindowVisible()
  const [helper, setHelper] = useState<string>()
  const main = useRef<HTMLElement>(null)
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
    if (value) {
      drafts.current.add(id)
      setNotice('')
    } else drafts.current.delete(id)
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
      onStatus()
      onStatusError()
      onQuit()
    }
  }, [perform, reload])
  useEffect(() => {
    if (!visible) return
    let live = true
    let reading = false
    async function read() {
      if (active.current || reading) return
      reading = true
      try {
        const next = await call<Profile>('GetProfile')
        if (live) setProfile((old) => (old?.revision === next.revision ? old : next))
      } catch (e) {
        if (live) setError(describe(e))
      } finally {
        reading = false
      }
    }
    void read()
    const timer = window.setInterval(read, 10000)
    return () => {
      live = false
      window.clearInterval(timer)
    }
  }, [visible])
  useEffect(() => {
    void call('SetActivity', dirty, busy).catch((e) => setError(describe(e)))
  }, [dirty, busy])
  const showHelper =
    visible && profile?.platform === 'macos' && (page === 'proxy' || page === 'settings')
  useEffect(() => {
    if (!showHelper || busy) return
    let live = true,
      timer: number | undefined
    async function read() {
      try {
        const value = await action<string>('helper-status')
        if (live) setHelper(value)
      } catch (e) {
        if (live) setHelper(describe(e))
      } finally {
        if (live) timer = window.setTimeout(read, 30000)
      }
    }
    void read()
    return () => {
      live = false
      window.clearTimeout(timer)
    }
  }, [showHelper, busy])
  const select = (next: Page) => {
    if (page !== next) main.current?.scrollTo({ top: 0 })
    setPage(next)
    setVisited((v) => (v.includes(next) ? v : [...v, next]))
    setNotice('')
  }
  return (
    <ThemeProvider mode={prefs.theme} prefersDark={prefersDark} locale="zh-CN">
      <Context.Provider
        value={{
          profile,
          status,
          prefs,
          busy,
          perform,
          reload,
          setDraft,
          savePrefs,
          helper,
          navigate: select,
          configView,
          domainQuery,
          setDomainQuery,
          lookupNetwork,
          setLookupNetwork,
          editorCollection,
          openConfig: (view, collection) => {
            if (collection) setEditorCollection(collection)
            setConfigView(view)
            select('config')
          }
        }}
      >
        <div className="shell" data-collapsed={collapsed} data-platform={profile?.platform}>
          <Sidebar
            page={page}
            select={select}
            collapsed={collapsed}
            toggle={() => setCollapsed((v) => !v)}
            profile={profile}
            status={status}
          />
          <main ref={main} id="content">
            <header className="page-title">
              <div>
                <h1>{pages[page].name}</h1>
                <p>
                  {page === 'proxy' && profile
                    ? '管理本机代理、TUN 和 ' +
                      (profile.platform === 'macos' ? 'macOS' : 'Windows') +
                      ' 系统代理'
                    : pages[page].subtitle}
                </p>
              </div>
              {page === 'proxy' && <ProxyActions />}
            </header>
            {(error || notice || busy || dirty) && (
              <div
                className={'feedback' + (error ? ' error' : '')}
                role={error ? 'alert' : 'status'}
              >
                <Icon name={error ? 'exclamation-triangle' : 'info-circle'} />
                <span>
                  {[error || notice || (busy && '操作进行中'), dirty && '有未保存的编辑']
                    .filter(Boolean)
                    .join(' · ')}
                </span>
                {(error || notice) && (
                  <button
                    aria-label="关闭提示"
                    onClick={() => {
                      setError('')
                      setNotice('')
                    }}
                  >
                    <Icon name="x-lg" size={12} />
                  </button>
                )}
              </div>
            )}
            {visited.map((k) => {
              const View = views[k]
              return (
                <div key={k} hidden={page !== k}>
                  <View active={visible && page === k} />
                </div>
              )
            })}
          </main>
        </div>
      </Context.Provider>
    </ThemeProvider>
  )
}
