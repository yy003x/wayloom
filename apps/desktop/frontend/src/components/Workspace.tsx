import { createContext, useContext, useEffect } from 'react'
import { Dialog } from '@mz-gui/ui-kit'
import type { Preferences, Profile, Status } from '../api'

export interface Workspace {
  profile?: Profile
  status?: Status
  prefs: Preferences
  busy: boolean
  perform: (op: () => Promise<string | void>, refresh?: boolean) => Promise<void>
  reload: () => Promise<void>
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
export function SectionTitle({ title, children }: { title: string; children?: React.ReactNode }) {
  return (
    <div className="section-title">
      <h2>{title}</h2>
      <div className="actions">{children}</div>
    </div>
  )
}
