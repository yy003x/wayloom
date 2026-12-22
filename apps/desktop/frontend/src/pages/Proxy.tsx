import { useEffect, useState } from 'react'
import { Switch } from '@mz-gui/ui-kit'
import { action, call, describe, modes, states, type Status } from '../api'
import { SectionTitle, useDesk } from '../components/Workspace'
import { Icon, IconTile, type IconName, type Tone } from '../components/Icon'
import { StatusDot } from '../components/Navigation'
import { type Corp, corpLabels } from '../components/CorpStatus'

function activeKernel(status?: Status) {
  return status?.state === 'running' || status?.state === 'local_only'
}
function tunLabel(s?: Status, progress?: string) {
  if (progress) return progress
  if (s?.tun == null) return '状态未知'
  if (!s.tun) return '已释放'
  return s.tun_ipv6 == null ? '接管中' : s.tun_ipv6 ? 'IPv4 + IPv6' : '仅 IPv4'
}
function systemLabel(s?: Status) {
  return s?.system_proxy == null ? '状态未知' : s.system_proxy ? '已开启' : '已关闭'
}
export function ProxyActions() {
  const { status, busy, reload, perform } = useDesk()
  return (
    <div className="actions header-actions">
      {status?.can_resume_tun && (
        <button disabled={busy} onClick={() => perform(() => action<string>('start'), true)}>
          恢复 TUN
        </button>
      )}
      {(activeKernel(status) || status?.state === 'unhealthy') && (
        <button disabled={busy} onClick={() => perform(() => action<string>('restart'), true)}>
          重启
        </button>
      )}
      <button disabled={busy} onClick={() => perform(reload)}>
        <Icon name="arrow-clockwise" size={14} />
        刷新
      </button>
    </div>
  )
}

function StatusHero() {
  const { profile: p, status: s, busy, perform, tunCloseProgress } = useDesk()
  const port = s?.state === 'stopped' ? p?.mixed_port : s?.mixed_port
  const address = port ? '127.0.0.1:' + port : ''
  const [copied, setCopied] = useState('')
  const [copyError, setCopyError] = useState('')
  async function copyAddress() {
    try {
      await call('CopyText', address)
      setCopied(address)
      setCopyError('')
    } catch (e) {
      setCopied('')
      setCopyError(describe(e))
    }
  }
  useEffect(() => {
    if (!copied) return
    const timer = window.setTimeout(() => setCopied(''), 1500)
    return () => clearTimeout(timer)
  }, [copied])
  const descriptions: Record<string, [string, string]> = {
    running: ['代理正在运行', s?.mode ? '当前代理模式为' + modes[s.mode] : '代理模式未知'],
    local_only: ['仅本地代理端口开放', '可在「当前流量入口」开启 TUN 或系统代理'],
    stopped: ['代理已停止', '启动本地端口，并沿用已保存的网络接管设置'],
    unhealthy: [
      '代理状态异常',
      s?.system_proxy_error ||
        s?.tun_error ||
        (s?.ready === false ? '内核未返回控制接口，请查看运行日志' : '请查看运行日志')
    ],
    cleanup_required: [
      '停止尚未完成',
      s?.needs_helper_update
        ? '更新后台后可恢复 TUN 或重试清理'
        : '重试清理本项目的 TUN 路由和系统代理'
    ]
  }
  const [headline, detail] = descriptions[s?.state || ''] || [
    '正在读取状态',
    '正在连接本机控制程序'
  ]
  const repair = !!s?.needs_helper_update
  const stop = activeKernel(s) || s?.state === 'cleanup_required' || s?.state === 'unhealthy'
  const label = repair
    ? '修复 TUN 服务'
    : s?.state === 'cleanup_required'
      ? '重试清理'
      : s?.state === 'unhealthy'
        ? '停止服务'
        : stop
          ? '停止'
          : '启动'
  return (
    <section className="status-hero" aria-label="代理服务">
      <div className="hero-top">
        <div className="hero-copy">
          <div className="hero-state">
            <StatusDot state={s?.state} />
            {s ? states[s.state] || s.state : '读取中'}
            <span>· sing-box</span>
          </div>
          <h2>{headline}</h2>
          <p>{detail}</p>
        </div>
        <button
          className="power"
          aria-label={label}
          disabled={busy || !s || (!stop && !p)}
          onClick={() =>
            perform(() => action<string>(repair ? 'helper-install' : stop ? 'stop' : 'start'), true)
          }
        >
          <span>
            <Icon name={repair ? 'download' : stop ? 'stop-fill' : 'play-fill'} size={32} />
          </span>
          {label}
        </button>
      </div>
      <div className="hero-details">
        <div className="address">
          <small>本地代理地址 · HTTP / SOCKS5</small>
          <strong>{address || '—'}</strong>
        </div>
        <button className="copy-address" disabled={!address} onClick={copyAddress}>
          <Icon name={copied && copied === address ? 'check-lg' : 'copy'} size={13} />
          {copied && copied === address ? '已复制' : '复制地址'}
        </button>
        <div className="hero-pill">
          <Icon name="globe2" />
          <div>
            <small>TUN</small>
            <strong>{tunLabel(s, tunCloseProgress)}</strong>
          </div>
        </div>
        <div className="hero-pill">
          <Icon name="display" />
          <div>
            <small>系统代理</small>
            <strong>{systemLabel(s)}</strong>
          </div>
        </div>
      </div>
      {copyError && <p role="alert">{copyError}</p>}
      {s?.cleanup_detail && <p className="hero-warning">{s.cleanup_detail}</p>}
    </section>
  )
}

function Metric({
  title,
  value,
  detail,
  icon,
  tone
}: {
  title: string
  value: string
  detail: string
  icon: IconName
  tone: Tone
}) {
  return (
    <div className="metric">
      <IconTile name={icon} tone={tone} />
      <strong title={value}>{value}</strong>
      <div>
        <span>{title}</span>
        <small>{detail}</small>
      </div>
    </div>
  )
}

function CorpOverview({ active }: { active: boolean }) {
  const { busy, navigate, perform, corpStatus } = useDesk()
  const { corp, err, setCorp, phase, lastRead } = corpStatus
  const url = corp?.company_url
  const company = corp?.company
  const [probe, setProbe] = useState<{ company: string; url: string; result: string; failed: boolean }>()
  const [retry, setRetry] = useState(0)
  const status = corpLabels[phase] || '读取中'
  const ready = phase === 'ready'
  useEffect(() => {
    setProbe(undefined)
    if (!active || !url || !company || !ready) return
    let live = true
    let timer: number | undefined
    async function check(site: string, owner: string) {
      try {
        const result = await action<string>('corp-probe', { company: owner, url: site, automatic: true })
        if (live) setProbe({ company: owner, url: site, result, failed: false })
      } catch (e) {
        if (live) setProbe({ company: owner, url: site, result: describe(e), failed: true })
      } finally {
        if (live) timer = window.setTimeout(() => check(site, owner), 60000)
      }
    }
    void check(url, company)
    return () => {
      live = false
      window.clearTimeout(timer)
    }
  }, [active, ready, company, url, retry])
  const current = ready && probe?.company === company && probe?.url === url ? probe : undefined
  const canStart = corp?.can_start && corp.configured && !err
  return (
    <section className="corp-overview" aria-label="飞连出口">
      <div className="row">
        <IconTile name="buildings" tone="mint" />
        <div>
          <strong>飞连出口 · {status}</strong>
          <p aria-live="polite" className={current?.failed || err || corp?.probe_error ? 'error' : ''}>
            {err || corp?.probe_error || (!ready ? '企业站点未检测' : !url ? '未配置企业探测地址' :
              current?.result || '正在探测企业站点…')}
          </p>
          {lastRead && <small>上次成功读取 · {lastRead}</small>}
        </div>
      </div>
      <div className="actions">
        {err && <button disabled={busy} onClick={() => void corpStatus.refresh()}>刷新状态</button>}
        {canStart && <button className="primary" disabled={busy} onClick={() => perform(async () => {
          const state = await action<Corp>('corp-start')
          setCorp(state)
          return corpLabels[state.state]
        })}>启动飞连</button>}
        {current && <button disabled={busy} onClick={() => setRetry(value => value + 1)}>重新探测</button>}
        <button disabled={busy} onClick={() => navigate('corp')}>
          {corp?.state === 'pending' ? '前往授权' : '飞连内网'}
        </button>
      </div>
    </section>
  )
}

export function ProxyPage({ active }: { active: boolean }) {
  const {
    profile: p, status: s, helper, busy, perform, navigate, openConfig, closeTun, tunCloseProgress
  } = useDesk()
  const platform = p?.platform === 'windows' ? 'Windows' : p?.platform === 'macos' ? 'macOS' : ''
  const stopped = s?.state === 'stopped'
  const mode = stopped ? p?.mode : s?.mode
  const currentMode = mode ? modes[mode] : '—'
  const running = activeKernel(s)
  const dns = s?.dns_upstream
  const network = (op: string, value: boolean) => {
    if (op === 'set-tun' && !value && running && p?.platform === 'macos') {
      void closeTun()
    } else {
      void perform(() => action<string>(op, value), true)
    }
  }
  const entries = [
    {
      key: 'set-tun',
      label: 'TUN 虚拟网卡',
      subtitle: tunCloseProgress || '接管 TCP / UDP，按当前代理模式选择出口',
      icon: 'globe2',
      tone: 'mint',
      value: stopped ? p?.tun : s?.tun
    },
    {
      key: 'set-system-proxy',
      label: platform + ' 系统代理',
      subtitle:
        '让遵循' + (platform ? ' ' + platform + ' ' : '系统') + '代理设置的应用使用本地端口',
      icon: 'display',
      tone: 'amber',
      value: stopped ? p?.system_proxy : s?.system_proxy
    }
  ] as const
  const blocked =
    busy ||
    !p ||
    !s ||
    (p.platform === 'windows' && running) ||
    s.state === 'cleanup_required' ||
    s.state === 'unhealthy'
  return (
    <div className="proxy-page">
      <StatusHero />
      {(p?.uses_corplink || p?.tun_checks?.company_url || p?.probe_error) &&
        <CorpOverview active={active} />}
      {p?.nodes.length === 0 && (
        <section className="onboarding">
          <SectionTitle
            title="连接第一个代理节点"
            subtitle="可以导入配置、添加 HTTPS 订阅或手动填写节点。"
            icon="diagram-3"
          />
          <div className="actions">
            <button className="primary" onClick={() => openConfig('import')}>
              导入节点或订阅
            </button>
            <button onClick={() => openConfig('editor', 'nodes', { add: true })}>手动添加节点</button>
          </div>
        </section>
      )}
      <div className="metrics">
        <Metric
          title="代理模式"
          value={currentMode}
          detail={stopped ? '启动时生效' : running ? '当前生效' : '运行快照'}
          icon="signpost-split"
          tone="violet"
        />
        <Metric title="TUN" value={tunLabel(s, tunCloseProgress)} detail="虚拟网卡" icon="globe2" tone="mint" />
        <Metric
          title="系统代理"
          value={systemLabel(s)}
          detail={platform + ' 全局代理'}
          icon="display"
          tone="amber"
        />
        <Metric
          title="节点 / 规则"
          value={p ? p.nodes.length + ' / ' + p.rules : '—'}
          detail={p ? p.groups + ' 个节点组' : '读取中'}
          icon="card-list"
          tone="violet"
        />
        <Metric title="内核" value={s?.version || '—'} detail="sing-box" icon="cpu" tone="sky" />
      </div>
      <div className="dashboard-grid">
        <section>
          <SectionTitle
            title={stopped ? '启动时的流量入口' : '当前流量入口'}
            subtitle={
              stopped
                ? '代理已停止，开关显示已保存的入口设置'
                : running
                  ? '本地端口独立运行，可按需启用系统代理和 TUN'
                  : undefined
            }
            icon="arrow-left-right"
          />
          {entries.map((row) => (
            <div className="entry-row" key={row.key}>
              <IconTile name={row.icon} tone={row.tone} />
              <div>
                <strong>{row.label}</strong>
                <small>{row.subtitle}</small>
              </div>
              {row.value == null ? (
                <span>状态未知</span>
              ) : (
                <Switch
                  id={row.key}
                  label={row.label}
                  checked={row.key === 'set-tun' && tunCloseProgress ? true : row.value}
                  disabled={blocked}
                  onChange={(v) => network(row.key, v)}
                />
              )}
            </div>
          ))}
          {p?.platform === 'windows' && (
            <p className="hint">修改入口前请停止代理。启用 TUN 需要管理员权限。</p>
          )}
          <footer className="dashboard-footer">
            <span className="chip" data-tone="violet">
              {mode ? currentMode : '模式未知'}
            </span>
            <button onClick={() => navigate('mode')}>
              调整代理模式
            </button>
          </footer>
        </section>
        <section>
          <SectionTitle
            title="服务健康"
            subtitle="后台、DNS 与分流探测"
            icon="heart-pulse"
            tone="mint"
          />
          {p?.platform === 'macos' && (
            <div className="key-value">
              <Icon name="shield-shaded" />
              <span>TUN 服务</span>
              <b>{helper || '读取中'}</b>
            </div>
          )}
          <div className="key-value">
            <Icon name="globe2" />
            <span>代理上游 DNS</span>
            <b className="mono">
              {dns?.type === 'local'
                ? '跟随当前网络'
                : dns?.server
                  ? (dns.type || 'udp').toUpperCase() + ' · ' + dns.server
                  : '—'}
            </b>
          </div>
          {[s?.tun_error, s?.system_proxy_error].filter(Boolean).map((msg, i) => (
            <p role="alert" key={i}>
              {msg}
            </p>
          ))}
          <footer className="dashboard-footer">
            <button onClick={() => navigate('diagnostics')}>查看网络诊断</button>
          </footer>
        </section>
        <section>
          <SectionTitle
            title="个人配置"
            subtitle="节点、出口组与分流规则"
            icon="file-text"
            tone="violet"
          />
          <div className="count-grid">
            {[
              ['节点', p?.nodes.length],
              ['出口组', p?.groups],
              ['规则', p?.rules]
            ].map(([title, count]) => (
              <div key={title}>
                <b>{count ?? '—'}</b>
                <small>{title}</small>
              </div>
            ))}
          </div>
          <footer className="dashboard-footer">
            <button onClick={() => openConfig('overview')}>查看与编辑</button>
          </footer>
        </section>
        <section>
          <SectionTitle title="软件更新" subtitle="版本与更新设置" icon="download" tone="amber" />
          <dl className="dashboard-version">
            <dt>当前版本</dt>
            <dd>{p?.version || '—'}</dd>
          </dl>
          <footer className="dashboard-footer">
            <button onClick={() => navigate('settings')}>打开设置</button>
          </footer>
        </section>
      </div>
    </div>
  )
}
