import { useId, useState } from 'react'
import { action, describe } from '../api'
import { useDesk } from './Workspace'

interface Props {
  field: 'group_selections' | 'service_selections'
  name: string
  label: string
  value: string
  savedLabel?: string
  options: { value: string; label: string; selectedLabel?: string }[]
}

export function ImmediateOutletSelect({ field, name, label, value, savedLabel, options }: Props) {
  const { busy, perform, reload } = useDesk()
  const id = useId()
  const [failed, setFailed] = useState(false)
  const selected = options.find((option) => option.value === value)
  const currentLabel = selected?.selectedLabel ?? selected?.label ?? savedLabel ?? value

  function select(next: string) {
    const option = options.find((option) => option.value === next)
    const resultLabel = option?.selectedLabel ?? option?.label ?? next
    void perform(async () => {
      setFailed(false)
      try {
        await action('edit', { changes: { [field]: { [name]: next } } })
      } catch (error) {
        try {
          await reload()
        } catch (readError) {
          throw new Error(`${describe(error)}。重新读取出口失败：${describe(readError)}`)
        }
        setFailed(true)
        throw error
      }
      const saved = `${label}已保存为「${resultLabel}」`
      const status = await reload().catch((error) => {
        throw new Error(`${saved}，刷新状态失败：${describe(error)}`)
      })
      if (status.state === 'stopped') {
        return saved + (field === 'service_selections' ? '，代理已停止，启动并使用规则分流时生效' : '，下次启动生效')
      }
      if (!status.ready || !status.mode) return saved + '，当前运行状态待确认'
      if (field === 'service_selections' && status.mode !== 'rule') return saved + '，进入规则分流后使用'
      return `${label}已应用「${resultLabel}」`
    })
  }

  return (
    <div>
      <label className="mzgui-select" htmlFor={id}>
        <span className="mzgui-select-label">{label}</span>
        <span className="outlet-select-control">
          <select id={id} value={value} disabled={busy} onChange={e => select(e.target.value)}
            aria-describedby={selected?.selectedLabel ? id + '-selection' : undefined}>
            {!selected && <option value={value} hidden disabled>{currentLabel}</option>}
            {options.map(o => <option key={o.value} value={o.value}>{o.label}</option>)}
          </select>
          {selected?.selectedLabel && <span className="outlet-selected-label" id={id + '-selection'} aria-hidden="true">
            {selected.selectedLabel}
          </span>}
        </span>
      </label>
      <small>{failed ? `当前保存的选择 · ${currentLabel}` : '选择后立即保存'}</small>
    </div>
  )
}
