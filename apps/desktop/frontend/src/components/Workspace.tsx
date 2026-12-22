import { createContext, useContext, useEffect } from 'react'
import { Dialog } from '@mz-gui/ui-kit'
import { IconTile, type IconName, type Tone } from './Icon'
import type { Page } from './Navigation'
import type { Preferences, Profile, Status } from '../api'
import type { useCorpStatus } from './CorpStatus'

export type ConfigView = 'overview' | 'editor' | 'import'
export type EditorMode = 'form' | 'json'
export type Collection = 'nodes' | 'groups' | 'rules'
export type NodeEditorTarget = { tag: string } | { add: true }
export type RulesView = 'overview' | 'services' | 'personal'
export interface Workspace {
  domainQuery: string
  setDomainQuery: (value: string) => void
  lookupNetwork: string
  setLookupNetwork: (network: string) => void
  configView: ConfigView
  rulesView: RulesView
  setRulesView: (view: RulesView) => void
  openConfig: (view: ConfigView | 'json', collection?: Collection, node?: NodeEditorTarget) => void
  profile?: Profile
  status?: Status
  corpStatus: ReturnType<typeof useCorpStatus>
  prefs: Preferences
  busy: boolean
  closeTun: () => Promise<void>
  tunCloseProgress: string
  helper?: string
  navigate: (page: Page) => void
  perform: (op: () => Promise<unknown>, refresh?: boolean) => Promise<void>
  reload: () => Promise<Status>
  setDraft: (id: string, dirty: boolean) => void
  savePrefs: (changes: Partial<Preferences>) => Promise<void>
}
export const Context = createContext<Workspace | null>(null)
export function useDesk() {
  return useContext(Context)!
}
export function useDraft(id: string, dirty: boolean) {
  const { setDraft } = useDesk()
  useEffect(() => {
    setDraft(id, dirty)
    return () => setDraft(id, false)
  }, [id, dirty, setDraft])
}
export function ConfirmAction({
  title,
  label,
  open,
  dismiss,
  confirm
}: {
  title: string
  label: string
  open: boolean
  dismiss: () => void
  confirm: () => void
}) {
  return (
    <Dialog title={title} open={open} onDismiss={dismiss}>
      <div className="actions">
        <button onClick={dismiss}>取消</button>
        <button
          className="primary"
          onClick={() => {
            dismiss()
            confirm()
          }}
        >
          {label}
        </button>
      </div>
    </Dialog>
  )
}

export function Facts({ items }: { items: Record<string, string | number> }) {
  return (
    <dl className="facts">
      {Object.entries(items).map(([key, value]) => (
        <div key={key}>
          <dt>{key}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  )
}
export function EmptyState({
  icon,
  title,
  detail
}: {
  icon: IconName
  title: string
  detail?: string
}) {
  return (
    <div className="empty-state">
      <IconTile name={icon} />
      <strong>{title}</strong>
      {detail && <p>{detail}</p>}
    </div>
  )
}

export function SectionTitle({
  title,
  subtitle,
  icon,
  tone,
  children
}: {
  title: string
  subtitle?: React.ReactNode
  icon?: IconName
  tone?: Tone
  children?: React.ReactNode
}) {
  return (
    <div className="section-title">
      {icon && <IconTile name={icon} tone={tone} />}
      <div className="section-label">
        <h2>{title}</h2>
        {subtitle && <p>{subtitle}</p>}
      </div>
      {children && <div className="actions">{children}</div>}
    </div>
  )
}
