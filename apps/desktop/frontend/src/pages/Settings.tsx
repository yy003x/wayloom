import { useCallback, useEffect, useState } from 'react'
import { Switch, Tabs } from '@mz-gui/ui-kit'
import { action, call, type DnsUpstream, type Theme } from '../api'
import { DnsFields } from '../components/DnsFields'
import { ConfirmAction, Facts, SectionTitle, useDesk, useDraft } from '../components/Workspace'

interface Updates {
  supported: boolean
  revision?: number
  automatic?: boolean
  available?: string
  checking?: boolean
  phase?: 'idle' | 'checking' | 'downloading' | 'retrying' | 'downloadFailed' | 'preparing' | 'waitingToRestart' | 'installing'
  message: string
}
export function SettingsPage({ active }: { active: boolean }) {
  const { profile: p, prefs, busy, perform, savePrefs, helper } = useDesk()
  const [about, setAbout] = useState<{ version: string; platform: string }>()
  const [uninstalling, setUninstalling] = useState(false)
  const [update, setUpdate] = useState<Updates>()
  const [requestingCheck, setRequestingCheck] = useState(false)
  const [error, setError] = useState('')
  const [draftDns, setDraftDns] = useState<DnsUpstream | null>()
  const dns = draftDns === undefined ? p?.dns : draftDns
  const dnsChanged = draftDns !== undefined && (dns?.type !== p?.dns?.type || dns?.server !== p?.dns?.server)
  useDraft('settings-dns', dnsChanged)
  function editDns(next: DnsUpstream | null) {
    const saved = p?.dns
    setDraftDns(next?.type === saved?.type && next?.server === saved?.server ? undefined : next)
  }
  function applyDns() {
    if (!dnsChanged || draftDns === undefined) return
    void perform(async () => {
      const message = await action<string>('edit', { dns: draftDns })
      setDraftDns(undefined)
      return message
    }, true)
  }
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
  const canRetry = update?.phase === 'retrying' || update?.phase === 'downloadFailed'
  const updateInProgress = checking || (update?.phase !== undefined && update.phase !== 'idle' && !canRetry)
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
      {p && (
        <section>
          <SectionTitle title="代理上游 DNS" icon="globe2" />
          <DnsFields value={dns} disabled={busy} onChange={editDns} />
          <div className="actions">
            <button className="primary" disabled={busy || !dnsChanged || dns?.server === ''} onClick={applyDns}>
              应用 DNS
            </button>
            {dnsChanged && <button disabled={busy} onClick={() => setDraftDns(undefined)}>取消更改</button>}
          </div>
        </section>
      )}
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
            {update.phase === 'downloading' && <progress className="update-progress" aria-label="正在下载更新" />}
            {update.supported && (
              <>
                <Switch
                  id="automatic-updates"
                  label="自动检查并下载更新"
                  checked={!!update.automatic}
                  disabled={busy}
                  onChange={(v) => void changeUpdate('automatic', v)}
                />
                <button disabled={busy || updateInProgress} onClick={() => changeUpdate('check')}>
                  {checking ? '正在检查更新…' : canRetry ? '立即重试' : '检查更新'}
                </button>
              </>
            )}
          </>
        )}
      </section>
    </>
  )
}
