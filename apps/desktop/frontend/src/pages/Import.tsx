import { useState } from 'react'
import { Dialog, Select, Tabs } from '@mz-gui/ui-kit'
import { call, describe, modes, type ImportRequest, type Preview } from '../api'
import { Facts, SectionTitle, useDesk, useDraft } from '../components/Workspace'

type Source = 'file' | 'paste' | 'url' | 'refresh'
export default function Import() {
  const { profile, busy, perform } = useDesk()
  const [source, setSource] = useState<Source>('file'),
    [selectedTemplate, setTemplate] = useState<string>()
  const hasSystemRules = profile?.imported_service_rule_count != null
  const template = selectedTemplate ?? (hasSystemRules && profile?.service_entries.length ? 'services' : 'original')
  const [file, setFile] = useState<File>(),
    [fileKey, setFileKey] = useState(0),
    [paste, setPaste] = useState(''),
    [url, setUrl] = useState('')
  const [pending, setPending] = useState<{ request: ImportRequest; preview: Preview }>(),
    [credentials, setCredentials] = useState<Record<string, string>>({})
  const [applyError, setApplyError] = useState('')
  useDraft('import', !!(pending || file || paste || url))
  function clear() {
    setPending(undefined)
    setCredentials({})
    setFile(undefined)
    setFileKey((k) => k + 1)
    setUrl('')
    setPaste('')
  }
  function dismiss() {
    setApplyError('')
    setPending(undefined)
    setCredentials({})
  }
  async function preview() {
    let data: string
    const sourceId = profile?.subscription?.id
    if (source === 'file') {
      if (!file) throw Error('请选择配置文件')
      if (file.size > 4 * 1024 * 1024) throw Error('导入文件超过 4 MiB')
      data = await file.text()
    } else if (source === 'paste') data = paste
    else
      data = await call<string>(
        'FetchSubscription',
        source === 'url' ? url.trim() : '',
        source === 'refresh' ? sourceId : ''
      )
    const request: ImportRequest = {
      data,
      template,
      ...(source === 'refresh' ? { refresh: true, source_id: sourceId } : {}),
      ...(source === 'url' ? { url: url.trim() } : {})
    }
    setApplyError('')
    setCredentials({})
    setPending({ request, preview: await call<Preview>('PreviewImport', request) })
  }
  async function recheck() {
    if (!pending) return
    const request = { ...pending.request, base: pending.preview.base, credentials }
    setPending({ request, preview: await call<Preview>('PreviewImport', request) })
  }
  async function apply() {
    if (!pending) return
    try {
      const msg = await call<string>('ApplyImport', {
        ...pending.request,
        confirm_empty: pending.preview.empty_refresh,
        base: pending.preview.base
      })
      clear()
      return msg
    } catch (e) {
      setApplyError(describe(e))
    }
  }
  const allowed =
    source === 'file'
      ? !!file
      : source === 'url'
        ? !!url.trim()
        : source === 'paste'
          ? !!paste.trim()
          : !!profile?.subscription
  return (
    <section>
      <SectionTitle title="配置导入" icon="folder2-open" tone="violet" />
      <Tabs<Source>
        ariaLabel="导入来源"
        value={source}
        options={[
          { value: 'file', label: '本地文件' },
          { value: 'paste', label: '粘贴配置' },
          { value: 'url', label: 'HTTPS 订阅' },
          { value: 'refresh', label: '刷新订阅' }
        ]}
        onChange={(v) => {
          setSource(v)
          dismiss()
        }}
      />
      {source === 'file' && (
        <label className="field">
          Wayloom JSON 或 Clash YAML
          <input
            key={fileKey}
            type="file"
            accept=".json,.yaml,.yml"
            onChange={(e) => setFile(e.target.files?.[0])}
          />
        </label>
      )}
      {source === 'paste' && (
        <label className="field">
          Wayloom JSON 或 Clash YAML
          <textarea
            rows={5}
            value={paste}
            spellCheck={false}
            onChange={(e) => setPaste(e.target.value)}
          />
        </label>
      )}
      {source === 'url' && (
        <label className="field">
          私有订阅地址
          <input
            type="password"
            autoComplete="off"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
          />
        </label>
      )}
      {source === 'refresh' && (
        <p>
          {profile?.subscription
            ? '上次更新于 ' + new Date(profile.subscription.updated * 1000).toLocaleString()
            : '尚未保存 HTTPS 订阅'}
        </p>
      )}
      {source !== 'refresh' && (
        <Select
          label="路由模板"
          value={template}
          options={[
            { value: 'services', label: hasSystemRules ? '按已配置的服务出口分流' : '服务分流（需先导入服务分类）' },
            { value: 'original', label: '沿用原规则' },
            { value: 'basic', label: '基础分流' },
            { value: 'china', label: '国内直连' }
          ]}
          onChange={setTemplate}
        />
      )}
      <div className="actions">
        <button className="primary" disabled={busy || !allowed} onClick={() => perform(preview)}>
          预览导入
        </button>
        <button disabled={busy || !(url || file || paste)} onClick={clear}>
          清空
        </button>
      </div>
      <Dialog title="确认导入配置" open={!!pending} onDismiss={dismiss} disabled={busy}>
        {pending && (
          <>
            <Facts
              items={{
                格式: pending.preview.format,
                节点: pending.preview.nodes,
                出口组: pending.preview.groups,
                生效规则: pending.preview.effective_rules,
                代理模式: modes[pending.preview.mode],
                默认出口: pending.preview.fallback
              }}
            />
            {pending.preview.selection_default && (
              <p>默认选择 · {pending.preview.selection_default}</p>
            )}
            {(pending.preview.selection_live || pending.preview.selection_note) && (
              <p>运行时出口 · {pending.preview.selection_live || pending.preview.selection_note}</p>
            )}
            {applyError && <p role="alert">{applyError}</p>}
            {pending.preview.pending_service_migration && (
              <p role="status">这份配置使用旧版服务分类。可以先保存配置，在「分流规则 → 系统服务」确认后应用。</p>
            )}
            {pending.preview.empty_refresh && (
              <p role="alert">订阅返回了空列表。继续将移除该订阅的已有节点。</p>
            )}
            {pending.preview.issues.map((s, i) => (
              <p role="alert" key={i}>
                {s}
              </p>
            ))}
            {pending.preview.missing.map((n) => (
              <label key={n.account} className="field">
                {n.tag} · {n.server}:{n.port} 的密码或 UUID
                <input
                  type="password"
                  autoComplete="off"
                  value={credentials[n.account] || ''}
                  onChange={(e) => setCredentials({ ...credentials, [n.account]: e.target.value })}
                />
              </label>
            ))}
            <div className="actions">
              <button disabled={busy} onClick={dismiss}>
                取消
              </button>
              {pending.preview.missing.length > 0 && (
                <button disabled={busy} onClick={() => perform(recheck)}>
                  补录并重新预览
                </button>
              )}
              {applyError && (
                <button disabled={busy} onClick={() => perform(preview)}>
                  重新预览
                </button>
              )}
              <button
                className="primary"
                disabled={busy || !!applyError || pending.preview.issues.length > 0}
                onClick={() => perform(apply, true)}
              >
                {pending.preview.empty_refresh ? '确认移除订阅节点' : '应用配置'}
              </button>
            </div>
          </>
        )}
      </Dialog>
    </section>
  )
}
