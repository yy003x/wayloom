import { useCallback, useEffect, useRef, useState } from 'react'
import { ThemeProvider } from '@mz-gui/ui-kit'
import { action, call, describe, tunCloseResult, type Preferences, type Profile, type Status } from './api'
import { Context, type Collection, type ConfigView, type EditorMode, type NodeEditorTarget, type RulesView } from './components/Workspace'
import { ModePage } from './pages/Profile'
import { useCorpStatus } from './components/CorpStatus'
import { SettingsPage } from './pages/Settings'
import { ProxyPage, ProxyActions } from './pages/Proxy'
import { pages, Sidebar, type Page } from './components/Navigation'
import { Icon } from './components/Icon'
import ProfileEditor from './components/ProfileEditor'
import ConfigPage from './pages/Config'
import CorpPage from './pages/CorpLink'
import RulesPage from './pages/Rules'
import { downloadRules, isNewer, readRules } from './ruleUpdates'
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

interface OperationStatus {
  id: string
  phase: string
  seconds: number
  stopping: boolean
}

function FeedbackMessage({ text, error = false, dismiss }: {
  text: string
  error?: boolean
  dismiss?: () => void
}) {
  return (
    <div className={error ? 'feedback error' : 'feedback'}>
      <Icon name={error ? 'exclamation-triangle' : 'info-circle'} />
      <span role={error ? 'alert' : 'status'}>{text}</span>
      {dismiss && <button aria-label="关闭提示" onClick={dismiss}><Icon name="x-lg" size={12} /></button>}
    </div>
  )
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
    [status, setStatus] = useState<Status>(),
    [pollError, setPollError] = useState('')
  const [configView, setConfigView] = useState<ConfigView>('overview')
  const [rulesView, setRulesView] = useState<RulesView>('overview')
  const [lookupNetwork, setLookupNetwork] = useState('tcp')
  const [domainQuery, setDomainQuery] = useState('')
  const [editorCollection, setEditorCollection] = useState<Collection>('nodes')
  const [editorMode, setEditorMode] = useState<EditorMode>('form')
  const [nodeTarget, setNodeTarget] = useState<NodeEditorTarget>()
  const [collapsed, setCollapsed] = useState(false)
  const visible = useWindowVisible()
  const [helper, setHelper] = useState<string>()
  const [tunCloseProgress, setTunCloseProgress] = useState('')
  const [operation, setOperation] = useState<OperationStatus>()
  const main = useRef<HTMLElement>(null)
  const [prefs, setPrefs] = useState<Preferences>({ theme: 'system', daily: false })
  const [busy, setBusy] = useState(false),
    [showBusy, setShowBusy] = useState(false),
    [quitPending, setQuitPending] = useState(false),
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
    daily = useRef(false)
  const profileStamp = useRef('')
  const showCorp = !!(profile?.uses_corplink || profile?.tun_checks?.company_url || profile?.probe_error)
  const corpStatus = useCorpStatus(visible && (page === 'corp' || (page === 'proxy' && showCorp)), busy)
  const profileRead = useRef(0)
  const readProfile = useCallback(async (force = false) => {
    const id = ++profileRead.current
    const result = await call<{ stamp: string; profile?: Profile }>('ReadProfile', force ? '' : profileStamp.current)
    if (id !== profileRead.current || (!force && active.current)) return
    if (result.profile) {
      const next = result.profile
      setProfile(old => old?.revision === next.revision && old.rule_revision === next.rule_revision &&
        old.probe_error === next.probe_error ? old : next)
      profileStamp.current = result.stamp
    }
  }, [])
  const setDraft = useCallback((id: string, value: boolean) => {
    if (value) {
      drafts.current.add(id)
      setNotice('')
    } else drafts.current.delete(id)
    setDirty(drafts.current.size > 0)
  }, [])
  const reload = useCallback(async () => {
    const values = await Promise.allSettled([
      readProfile(true)
        .catch((e) => {
          profileStamp.current = ''
          if (!drafts.current.size) setProfile(undefined)
          throw e
        }),
      action<Status>('status')
        .then((next) => {
          setStatus(next)
          setPollError('')
          return next
        })
        .catch((e) => {
          setStatus(undefined)
          throw e
        }),
      action<Preferences>('preferences').then((v) => {
        setPrefs(v)
        daily.current = v.daily
      })
    ])
    const errors = values.filter((v) => v.status === 'rejected')
    const status = values[1]
    if (status.status === 'rejected' || errors.length)
      throw new Error(errors.map((v) => describe(v.reason)).join(' · '))
    return status.value
  }, [readProfile])
  const perform = useCallback(
    async (op: () => Promise<unknown>, refresh = false) => {
      if (active.current) return
      active.current = true
      setBusy(true)
      setError('')
      setNotice('')
      const timer = window.setTimeout(() => setShowBusy(true), 400)
      try {
        const message = await op()
        if (typeof message === 'string' && message) setNotice(message)
        if (refresh) await reload()
      } catch (e) {
        const message = describe(e)
        if (message === '操作已强制停止') {
          setNotice(message)
          if (refresh) await reload().catch(failure => setError(describe(failure)))
        } else setError(message)
      } finally {
        window.clearTimeout(timer)
        setShowBusy(false)
        active.current = false
        setBusy(false)
      }
    },
    [reload]
  )
  const closeTun = () =>
    perform(async () => {
      let released = false
      const off = window.wails.Events.On<{ phase: string }>('wayloom:close-tun', ({ data }) => {
        if (data.phase === 'restoring-proxy') {
          released = true
          setTunCloseProgress('正在恢复本地代理…')
        }
      })
      setTunCloseProgress('正在关闭 TUN…')
      try {
        let failure: string | undefined
        try {
          await action<string>('close-tun')
        } catch (e) {
          failure = describe(e)
        }
        const current = await reload().catch((e) => {
          throw new Error([failure, '读取切换结果失败：' + describe(e)].filter(Boolean).join('。'))
        })
        return tunCloseResult(current, released, failure)
      } finally {
        off()
        setTunCloseProgress('')
      }
    })
  const ruleCheck = useRef<AbortController>()
  const savePrefs = async (changes: Partial<Preferences>) => {
    if (changes.checkRules === false || changes.autoRules === false) ruleCheck.current?.abort()
    const v = await action<Preferences>('preferences', changes)
    setPrefs(v)
    daily.current = v.daily
  }
  // 偏好变化和退出页面可撤销待处理的检查，常规状态轮询和 busy 变化不影响检查。
  useEffect(() => () => ruleCheck.current?.abort(), [prefs.checkRules, prefs.autoRules])
  useEffect(() => {
    if (!prefs.checkRules || !profile || busy || dirty || ruleCheck.current) return
    ruleCheck.current = new AbortController()
    const { signal } = ruleCheck.current
    const current = profile.rule_pack_version
    void (async () => {
      const { base } = await readRules()
      if (signal.aborted) return
      const latest = await call<string>('LatestRules')
      if (signal.aborted || (current && !isNewer(latest, current))) return
      if (current && prefs.autoRules && !active.current && !drafts.current.size) {
        await perform(() => downloadRules(base, latest, signal), true)
      } else {
        setNotice(`可在「分流规则 → 系统服务」导入规则 ${latest}`)
      }
    })().catch(e => { if (!signal.aborted) setError('检查系统规则失败。' + describe(e)) })
  }, [profile, prefs.checkRules, prefs.autoRules, busy, dirty, perform])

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
      if (!active.current) {
        setStatus(e.data)
        setPollError('')
      }
    })
    const onStatusError = window.wails.Events.On<string>('wayloom:status-error', (e) => {
      if (!active.current) {
        setStatus(undefined)
        setPollError(e.data)
      }
    })
    const onRefresh = window.wails.Events.On('wayloom:subscription-tick', () => void refreshDue())
    let receivedOperation = false
    const onOperation = window.wails.Events.On<OperationStatus>('wayloom:operation', ({ data }) => {
      receivedOperation = true
      setOperation(current => data.phase ? data : current?.id === data.id ? undefined : current)
    })
    void call<OperationStatus>('OperationStatus').then(current => {
      if (alive && !receivedOperation && current.phase) setOperation(current)
    }).catch(e => { if (alive) setError(describe(e)) })
    const onQuit = window.wails.Events.On('wayloom:quit-pending', () =>
      setQuitPending(active.current || drafts.current.size > 0)
    )
    return () => {
      alive = false
      onRefresh()
      onStatus()
      onStatusError()
      onQuit()
      onOperation()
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
        await readProfile()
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
  }, [visible, readProfile])
  useEffect(() => {
    if (!dirty && !busy) setQuitPending(false)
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
        if (live) timer = window.setTimeout(read, 120000)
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
  const phase = operation?.stopping ? '正在强制停止并清理' : operation?.phase || tunCloseProgress
  const showQuit = quitPending && (dirty || busy)
  const tray = profile?.platform === 'macos' ? '菜单栏' : profile?.platform === 'windows' ? '托盘' : '状态栏或托盘'
  const quitHint = busy ? '请等当前操作结束后再退出。' : '请先保存或放弃编辑，再退出。'
  const statusHint = !phase && !showQuit && (busy ? showBusy && '操作进行中…' : dirty && '有未保存的编辑')
  const feedback = error || notice || statusHint
  return (
    <ThemeProvider mode={prefs.theme} prefersDark={prefersDark} locale="zh-CN">
      <Context.Provider
        value={{
          profile,
          corpStatus,
          status,
          prefs,
          busy,
          closeTun,
          tunCloseProgress,
          perform,
          reload,
          setDraft,
          savePrefs,
          helper,
          navigate: (target) => {
            if (target === 'rules') setRulesView('overview')
            select(target)
          },
          rulesView,
          setRulesView,
          configView,
          domainQuery,
          setDomainQuery,
          lookupNetwork,
          setLookupNetwork,
          openConfig: (view, collection, node) => {
            if (collection) setEditorCollection(collection)
            setNodeTarget(node)
            if (node) main.current?.scrollTo({ top: 0 })
            if (view === 'json') setEditorMode('json')
            setConfigView(view === 'json' ? 'editor' : view)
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
            {visited.map((k) => {
              const View = views[k]
              return (
                <div key={k} hidden={page !== k}>
                  <View active={visible && page === k} />
                </div>
              )
            })}
            <ProfileEditor
              active={visible && ((page === 'config' && configView === 'editor') ||
                (page === 'rules' && rulesView === 'personal'))}
              collection={page === 'rules' ? 'rules' : editorCollection}
              mode={editorMode}
              setMode={setEditorMode}
              nodeTarget={page === 'config' ? nodeTarget : undefined}
              onClose={() => page === 'rules' ? setRulesView('overview') : setConfigView('overview')}
            />
          </main>
          <div className="feedback-stack">
            {phase && <div className="feedback">
              <progress className="operation-progress" aria-label="操作进度" />
              <span role="status">{phase}</span>
              {operation && <>
                <small>已用 {operation.seconds} 秒</small>
                <button disabled={operation.stopping} onClick={() =>
                  void call('CancelOperation', operation.id).catch(e => setError(describe(e)))
                }>强制停止</button>
              </>}
            </div>}
            {showQuit && <FeedbackMessage
              text={quitHint + `右键${tray}图标可强制退出。` + (dirty ? '强制退出会丢失未保存的修改。' : '')}
              dismiss={() => setQuitPending(false)} />}
            {feedback && <FeedbackMessage text={feedback} error={!!error}
              dismiss={error ? () => setError('') : notice ? () => setNotice('') : undefined} />}
            {!busy && !phase && pollError && <FeedbackMessage text={pollError} error
              dismiss={() => setPollError('')} />}
          </div>
        </div>
      </Context.Provider>
    </ThemeProvider>
  )
}
