import { useState } from 'react'
import { Select } from '@mz-gui/ui-kit'
import { action, configuredPath, describe, endpoints, modes, serviceOutletOptions, type Mode } from '../api'
import { Facts, SectionTitle, useDesk, useDraft } from '../components/Workspace'
import { Icon, IconTile } from '../components/Icon'

export function ModePage() {
  const { profile: p, status, busy, perform, reload } = useDesk()
  const [pendingMode, setPendingMode] = useState<Mode>()
  const [pendingOutlet, setPendingOutlet] = useState<string>()
  const [pendingDefault, setPendingDefault] = useState<string>()
  const mode = pendingMode ?? p?.mode
  const selected = pendingOutlet ?? p?.selected
  const showOutlet = mode === 'global' || (mode === 'rule' && p?.uses_shared_outlet)
  const modeChanged = pendingMode !== undefined && pendingMode !== p?.mode
  const outletChanged = !!showOutlet && pendingOutlet !== undefined && pendingOutlet !== p?.selected
  const defaultChanged = mode === 'rule' && pendingDefault !== undefined && pendingDefault !== p?.fallback
  const changed = modeChanged || outletChanged || defaultChanged
  useDraft('routing-policy', changed)
  if (!p) return null
  const outlets = endpoints(p)
  const selectedOption = outlets.find((option) => option.value === selected)
  const ruleOptions = serviceOutletOptions(p)
  if (!ruleOptions.some((o) => o.value === p.fallback)) {
    ruleOptions.push({ value: p.fallback, label: configuredPath(p, p.fallback) })
  }
  const ruleDefault = pendingDefault ?? p.fallback
  const missingOutlet = (showOutlet && !selectedOption) ||
    (mode === 'rule' && !ruleOptions.some((o) => o.value === ruleDefault))
  function reset() {
    setPendingMode(undefined)
    setPendingOutlet(undefined)
    setPendingDefault(undefined)
  }
  function apply() {
    if (!changed || busy || missingOutlet) return
    const changes = {
      ...(modeChanged && { mode: pendingMode }),
      ...(outletChanged && { selected: pendingOutlet }),
      ...(defaultChanged && { final: pendingDefault })
    }
    void perform(async () => {
      const message = await action<string>('edit', { changes })
      reset()
      const current = await reload().catch((error) => {
        throw new Error(`${message}，刷新状态失败：${describe(error)}`)
      })
      return current.state === 'stopped' ? '策略已保存，下次启动生效' : message
    })
  }
  return (
    <>
      <section>
        <SectionTitle
          title="路由策略"
          subtitle="模式和出口可一起调整。点击「应用策略」后生效，代理已停止时将在下次启动生效。"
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
                if (option !== 'rule') setPendingDefault(undefined)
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
            当前运行: status?.ready && status.mode ? modes[status.mode] :
              status?.state === 'stopped' ? '代理已停止' : '待确认',
            ...(!status?.ready && { 已保存模式: modes[p.mode] }),
            ...(defaultChanged && { 已保存的默认出口: ruleOptions.find(o => o.value === p.fallback)?.label ?? p.fallback }),
            ...(outletChanged && { 已保存的策略出口: outlets.find((o) => o.value === p.selected)?.label ?? p.selected }),
            ...(modeChanged && pendingMode && { 待应用模式: modes[pendingMode] }),
            ...(outletChanged && { 待应用出口: selectedOption?.label ?? selected ?? '待选择' })
          }}
        />
        {mode === 'rule' && <Select
          id="rule-default-outlet"
          label="默认出口"
          value={ruleDefault}
          options={ruleOptions}
          disabled={busy}
          onChange={(value) => setPendingDefault(value === p.fallback ? undefined : value)}
        />}
        {showOutlet && <Select
          id="policy-outlet"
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
