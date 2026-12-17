import { Icon, type IconName } from './Icon'
import { states, type Profile, type Status } from '../api'

export const pages = {
  proxy: { name: '本地代理', icon: 'speedometer2', subtitle: '管理本机代理、TUN 和系统代理' },
  corp: {
    name: '飞连内网',
    icon: 'buildings',
    subtitle: '连接公司内网，管理飞连授权和本机 SOCKS5 出口'
  },
  mode: {
    name: '代理模式',
    icon: 'signpost-split',
    subtitle: '选择规则分流、全局代理或直连，并设置对应出口'
  },
  config: { name: '节点规则', icon: 'sliders', subtitle: '查看、导入并编辑代理节点和分流规则' },
  credentials: {
    name: '节点密码',
    icon: 'key-fill',
    subtitle: '管理个人配置中的节点密码和 VLESS UUID'
  },
  connections: {
    name: '活动连接',
    icon: 'diagram-3',
    subtitle: '实时查看经过代理的 TCP / UDP 连接'
  },
  speed: { name: '出口测速', icon: 'speedometer', subtitle: '通过本机直连或指定节点测量网络表现' },
  logs: { name: '运行日志', icon: 'text-left', subtitle: '查看最近的内核输出' },
  settings: { name: '设置', icon: 'gear-fill', subtitle: '桌面外观、后台服务与软件更新' }
} as const satisfies Record<string, { name: string; icon: IconName; subtitle: string }>
export type Page = keyof typeof pages
const groups: { name: string; pages: Page[] }[] = [
  { name: '代理服务', pages: ['proxy', 'corp'] },
  { name: '代理配置', pages: ['mode', 'config', 'credentials'] },
  { name: '网络诊断', pages: ['connections', 'speed', 'logs'] }
]
const logo = new URL('../../../assets/wayloom.png', import.meta.url).href
export function StatusDot({ state }: { state?: string }) {
  return <i className="status-dot" data-state={state} aria-hidden="true" />
}
export function Sidebar({
  page,
  select,
  collapsed,
  toggle,
  profile,
  status
}: {
  page: Page
  select: (page: Page) => void
  collapsed: boolean
  toggle: () => void
  profile?: Profile
  status?: Status
}) {
  const button = (item: Page) => (
    <button
      type="button"
      key={item}
      onClick={() => select(item)}
      aria-current={page === item ? 'page' : undefined}
    >
      <Icon name={pages[item].icon} size={18} />
      <span>{pages[item].name}</span>
    </button>
  )
  return (
    <>
      <div className="window-drag" aria-hidden="true" />
      <button
        className="sidebar-toggle"
        type="button"
        aria-label={collapsed ? '显示侧边栏' : '隐藏侧边栏'}
        aria-controls="navigation"
        aria-expanded={!collapsed}
        title={collapsed ? '显示侧边栏' : '隐藏侧边栏'}
        onClick={toggle}
      >
        <Icon name="layout-sidebar" size={19} />
      </button>
      <aside id="navigation" className="sidebar" hidden={collapsed}>
        <div className="brand">
          <img src={logo} alt="" width={38} height={38} />
          <div>
            <strong>Wayloom</strong>
            <small>
              <StatusDot state={status?.state} />
              {status ? states[status.state] || status.state : '读取中'}
            </small>
          </div>
        </div>
        <nav aria-label="桌面导航">
          {groups.map((g) => (
            <div className="nav-group" key={g.name}>
              <div className="nav-label">{g.name}</div>
              {g.pages.map(button)}
            </div>
          ))}
        </nav>
        <footer>
          {button('settings')}
          {profile?.version && <small>v{profile.version}</small>}
        </footer>
      </aside>
    </>
  )
}
