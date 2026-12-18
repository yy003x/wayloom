import { useEffect, useState } from 'react'
import { Select } from '@mz-gui/ui-kit'
import { action, call, describe, endpoints, modes, ruleCriteria, type Profile } from '../api'
import { ConfirmAction, SectionTitle, useDesk } from '../components/Workspace'

interface LiveSelection {
  target?: string
  revision?: string
  chain?: string[]
  error?: string
}
const latencyURLs: Record<string, string> = {
  Anthropic: 'https://claude.ai/robots.txt',
  Models: 'https://www.google.com/generate_204',
  General: 'https://github.com/robots.txt',
  Leisure: 'https://www.netflix.com/robots.txt',
  Checks: 'https://speed.cloudflare.com/robots.txt',
  Mainland: 'https://www.baidu.com/robots.txt',
  Overseas: 'https://www.wikipedia.org/robots.txt',
  Other: 'https://www.apple.com/robots.txt'
}

function ServiceProbe({ name, live }: { name: string; live: LiveSelection }) {
  const [running, setRunning] = useState(false)
  const [delay, setDelay] = useState<number>()
  const [ip, setIP] = useState('')
  const [error, setError] = useState('')
  async function run(kind: 'latency' | 'ip') {
    if (running) return
    setRunning(true)
    setError('')
    const request = {
      service: name, target: live.target, revision: live.revision, chain: live.chain, node: live.chain?.at(-1)
    }
    try {
      if (kind === 'latency') {
        setDelay(undefined)
        const result = await action<{ delay_ms: number }>('service-latency', {
          ...request, url: latencyURLs[name]
        })
        setDelay(result.delay_ms)
      } else {
        setIP('')
        const result = await action<{ ip: string }>('exit-ip', request)
        setIP(result.ip)
      }
    } catch (e) {
      setError(describe(e))
    } finally {
      setRunning(false)
    }
  }
  return (
    <div className="row">
      <button disabled={running} title={latencyURLs[name]} onClick={() => void run('latency')}>测延迟</button>
      <button disabled={running} onClick={() => void run('ip')}>查出口 IP</button>
      <span role="status">{[running && '检测中…', delay != null && delay + ' ms', ip, error].filter(Boolean).join(' · ')}</span>
    </div>
  )
}
export default function ServiceRules({ profile: p, ready }: { profile: Profile; ready: boolean }) {
  const { busy, perform } = useDesk()
  const [migration, setMigration] = useState<'import' | 'skip'>()
  const importRules = () => perform(() => call('ImportSystemSettings'), true)
  const [live, setLive] = useState<Record<string, LiveSelection>>()
  const [error, setError] = useState('')
  const configured = p.mode === 'rule' && p.service_entries.some((service) => service.node || service.default_outlet)
  useEffect(() => {
    if (!ready || !configured) return
    let cancelled = false
    let timer: number
    async function read() {
      try {
        const next = await action<Record<string, LiveSelection>>('service-chains')
        if (!cancelled) {
          setLive(next)
          setError('')
        }
      } catch (e) {
        if (!cancelled) {
          setLive(undefined)
          setError(describe(e))
        }
      } finally {
        if (!cancelled) timer = window.setTimeout(read, 5000)
      }
    }
    void read()
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  }, [ready, configured, p.revision])
  const labels = new Map(endpoints(p).map((entry) => [entry.value, entry.label]))
  const options = [
    { value: 'direct', label: '直连' },
    ...p.nodes.filter((n) => !n.corplink).map((n) => ({ value: n.tag, label: n.label || n.tag }))
  ]
  const imported = p.imported_service_rule_count != null
  const services = p.service_entries.filter((service) => service.rules.length > 0 || service.node)
  return (
    <section>
      <SectionTitle
        title="系统服务规则"
        subtitle={imported ? `已导入 ${p.imported_service_rule_count} 条分类规则` : '尚未导入服务分类'}
        icon="signpost-split"
        tone="mint"
      >
        <button disabled={busy} onClick={() => p.pending_service_migration ? setMigration('import') : importRules()}>
          从 GitLab 导入服务规则
        </button>
        {imported && !p.service_entries.length && (
          <button disabled={busy} onClick={() => perform(
            () => action('edit', { changes: { enable_service_groups: true } }), true
          )}>启用已导入的服务规则</button>
        )}
      </SectionTitle>
      {p.pending_service_migration && (
        <div role="alert">
          <p>旧版使用安装包内的分类。导入新版分类会保留已指定的服务出口，并按新规则重新匹配。跳过导入时，原内置分类停止生效，流量按其余规则和兜底出口「{p.fallback}」转发。</p>
          <button disabled={busy} onClick={() => setMigration('skip')}>继续使用现有规则</button>
        </div>
      )}
      <ConfirmAction
        title={migration === 'import' ? '确认使用 GitLab 新版服务分类？' : '确认停用旧版内置分类并按现有规则转发？'}
        label={migration === 'import' ? '确认并导入' : '确认切换'}
        open={migration != null} dismiss={() => setMigration(undefined)}
        confirm={() => migration === 'import' ? importRules() : perform(
          () => action('edit', { confirm_service_migration: { revision: p.revision } }), true
        )}
      />
      {p.mode !== 'rule' && <p role="status">当前为{modes[p.mode]}模式，服务分类在规则分流模式下生效。</p>}
      {error && <p role="alert">{error}</p>}
      {services.map((service) => {
        const current = live?.[service.name]
        const node = current?.chain?.at(-1)
        const target = service.node ? service.tag : service.default_outlet
        const defaultLabel = service.default_outlet === 'selected' ? '规则共用出口' :
          labels.get(service.default_outlet || '') || service.default_outlet
        return (
          <div className="service-choice" key={service.tag}>
            <div>
              <strong>{service.name}</strong>
              {service.rules.length ? <details>
                <summary>{service.rules.length} 条分类规则</summary>
                <ul>
                  {service.rules.map((rule, index) => (
                    <li key={index}>{[String(rule.label || service.name), ruleCriteria(rule)].filter(Boolean).join(' · ')}</li>
                  ))}
                </ul>
              </details> : <small>没有系统分类，个人规则仍可引用此出口。</small>}
              {!target && <small>未选出口，匹配时将继续检查后续规则。</small>}
              {target && ready && p.mode === 'rule' && (
                <small>当前出口 · {node ? labels.get(node) || node : current?.error || '等待读取'}</small>
              )}
              {ready && configured && current?.target === target && current?.chain?.length && (
                <ServiceProbe key={JSON.stringify([p.revision, current.revision, current.chain])}
                  name={service.name} live={current} />
              )}
            </div>
            <Select
              label={service.name + ' 的出口'}
              value={service.node ?? ''}
              options={[
                { value: '', label: defaultLabel ? '默认 · ' + defaultLabel : '待选择出口' },
                ...options,
                ...(service.name === 'Overseas'
                  ? p.overseas_groups.map((tag) => ({ value: tag, label: '出口组 · ' + (labels.get(tag) || tag) }))
                  : [])
              ]}
              disabled={busy}
              onChange={(value) => perform(
                () => action('edit', { changes: { service_selections: { [service.name]: value } } }), true
              )}
            />
          </div>
        )
      })}
    </section>
  )
}
