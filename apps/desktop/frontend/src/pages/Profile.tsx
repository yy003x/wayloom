import { useState } from 'react'
import { Select } from '@mz-gui/ui-kit'
import { action, configuredPath, endpoints, modes, type Mode } from '../api'
import { Facts, SectionTitle, useDesk, useDraft } from '../components/Workspace'
import { Icon, IconTile } from '../components/Icon'

export function ModePage() {
  const { profile: p, status, busy, perform } = useDesk()
  const [pendingMode, setPendingMode] = useState<Mode>()
  const [pendingOutlet, setPendingOutlet] = useState<string>()
  const mode = pendingMode ?? p?.mode
  const selected = pendingOutlet ?? p?.selected
  const showOutlet = mode === 'global' || (mode === 'rule' && p?.uses_shared_outlet)
  const modeChanged = pendingMode !== undefined && pendingMode !== p?.mode
  const outletChanged = !!showOutlet && pendingOutlet !== undefined && pendingOutlet !== p?.selected
  const changed = modeChanged || outletChanged
  useDraft('routing-policy', changed)
  if (!p) return null
  const outlets = endpoints(p)
  const missingOutlet = showOutlet && !outlets.some((o) => o.value === selected)
  function reset() {
    setPendingMode(undefined)
    setPendingOutlet(undefined)
  }
  function apply() {
    if (!changed || busy || missingOutlet) return
    const changes = {
      ...(modeChanged && { mode: pendingMode }),
      ...(outletChanged && { selected: pendingOutlet })
    }
    void perform(async () => {
      const message = await action<string>('edit', { changes })
      reset()
      return message
    }, true)
  }
  return (
    <>
      <section>
        <SectionTitle
          title="路由策略"
          subtitle="选择模式和出口后，点击「应用策略」生效。"
          icon="signpost-split"
          tone="violet"
        />
        <div className="mode-options" role="group" aria-label="选择路由模式">
          {(['rule', 'global', 'direct'] as Mode[]).map((option) => (
            <button
              key={option}
              className="mode-card"
              aria-pressed={option === mode}
              disabled={busy}
              onClick={() => {
                setPendingMode(option === p.mode ? undefined : option)
                if (option === 'direct' || (option === 'rule' && !p.uses_shared_outlet)) setPendingOutlet(undefined)
              }}
            >
              <span>
                <IconTile
                  name={
                    option === 'rule'
                      ? 'signpost-split'
                      : option === 'global'
                        ? 'globe2'
                        : 'lightning-charge'
                  }
                  tone={option === 'rule' ? 'violet' : option === 'global' ? 'sky' : 'mint'}
                />
                {option === mode && <Icon name="check-circle-fill" />}
              </span>
              <strong>{modes[option]}</strong>
              <small>
                {option === 'rule'
                  ? '按节点与规则选择出口'
                  : option === 'global'
                    ? '所有流量走选定出口'
                    : '流量直接通过本机网络'}
              </small>
            </button>
          ))}
        </div>
        <Facts
          items={{
            当前运行模式: status?.ready && status.mode ? modes[status.mode] : '—',
            ...(p.mode === 'rule' ? { 分流未命中出口: configuredPath(p, p.fallback) } : {})
          }}
        />
        {showOutlet && <Select
          label={mode === 'global' ? '全局代理出口' : '规则共用出口'}
          value={selected ?? p.selected}
          options={outlets}
          disabled={busy}
          onChange={(value) => setPendingOutlet(value === p.selected ? undefined : value)}
        />}
        {missingOutlet && <p role="alert">所选出口已不在当前配置中，请重新选择。</p>}
        <div className="actions">
          <button className="primary" disabled={busy || !changed || !!missingOutlet} onClick={apply}>应用策略</button>
          {changed && <button disabled={busy} onClick={reset}>取消更改</button>}
        </div>
      </section>
    </>
  )
}
