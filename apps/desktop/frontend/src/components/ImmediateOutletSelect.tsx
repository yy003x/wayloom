import { useId, useState } from 'react'
import { Select } from '@mz-gui/ui-kit'
import { action, describe } from '../api'
import { useDesk } from './Workspace'

interface Props {
  field: 'group_selections' | 'service_selections'
  name: string
  label: string
  value: string
  defaultOutlet?: string | null
  options: { value: string; label: string }[]
}

export function ImmediateOutletSelect({ field, name, label, value, defaultOutlet, options }: Props) {
  const { busy, perform, reload } = useDesk()
  const id = useId()
  const [failed, setFailed] = useState(false)
  const optionLabel = (tag: string) => options.find((option) => option.value === tag)?.label ?? tag
  const displayedOptions = field === 'service_selections' ? options.map((option) => ({
    value: option.value,
    label: (option.value === value ? '✓ ' : '') + option.label + (option.value === defaultOutlet ? '（默认）' : '')
  })) : options

  function select(next: string) {
    if (next === value) return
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
      const saved = `${label}已保存为「${optionLabel(next)}」`
      const status = await reload().catch((error) => {
        throw new Error(`${saved}，刷新状态失败：${describe(error)}`)
      })
      if (status.state === 'stopped') {
        return saved + (field === 'service_selections' ? '，代理已停止，启动并使用规则分流时生效' : '，下次启动生效')
      }
      if (!status.ready || !status.mode) return saved + '，当前运行状态待确认'
      if (field === 'service_selections' && status.mode !== 'rule') return saved + '，进入规则分流后使用'
      return `${label}已应用「${optionLabel(next)}」`
    })
  }

  return (
    <div>
      <Select id={id} label={label} value={value} options={displayedOptions} disabled={busy} onChange={select} />
      <small>{failed ? `当前保存的选择 · ${optionLabel(value)}` : '选择后立即保存'}</small>
    </div>
  )
}
