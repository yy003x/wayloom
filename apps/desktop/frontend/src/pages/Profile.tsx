import { Select } from '@mz-gui/ui-kit'
import { action, configuredPath, endpoints, modes, type Mode } from '../api'
import { Facts, SectionTitle, useDesk } from '../components/Workspace'
import { Icon, IconTile } from '../components/Icon'


export function ModePage() {
  const { profile: p, status, busy, perform } = useDesk()
  if (!p) return null
  const save = (changes: Record<string, unknown>) =>
    perform(() => action<string>('edit', { changes }), true)
  return (
    <>
      <section>
        <SectionTitle
          title="路由策略"
          subtitle="规则分流按优先级选择出口，全局代理使用默认个人出口"
          icon="signpost-split"
          tone="violet"
        />
        <div className="mode-options" role="group" aria-label="已保存的模式">
          {(['rule', 'global', 'direct'] as Mode[]).map((mode) => (
            <button
              key={mode}
              className="mode-card"
              aria-pressed={mode === p.mode}
              disabled={busy}
              onClick={() => {
                if (mode !== p.mode) void save({ mode })
              }}
            >
              <span>
                <IconTile
                  name={
                    mode === 'rule'
                      ? 'signpost-split'
                      : mode === 'global'
                        ? 'globe2'
                        : 'lightning-charge'
                  }
                  tone={mode === 'rule' ? 'violet' : mode === 'global' ? 'sky' : 'mint'}
                />
                {mode === p.mode && <Icon name="check-circle-fill" />}
              </span>
              <strong>{modes[mode]}</strong>
              <small>
                {mode === 'rule'
                  ? '按节点与规则选择出口'
                  : mode === 'global'
                    ? '所有流量走选定出口'
                    : '流量直接通过本机网络'}
              </small>
            </button>
          ))}
        </div>
        <Facts
          items={{
            当前运行模式: status?.ready && status.mode ? modes[status.mode] : '—',
            分流未命中出口: configuredPath(p, p.fallback)
          }}
        />
        <Select
          label="默认个人出口"
          value={p.selected}
          options={endpoints(p)}
          disabled={busy}
          onChange={(selected) => void save({ selected })}
        />
      </section>
    </>
  )
}
