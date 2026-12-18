import { Select } from '@mz-gui/ui-kit'
import type { DnsUpstream } from '../api'

const defaultServer = '223.5.5.5'

export function DnsFields({ value, disabled, onChange }: {
  value?: DnsUpstream | null
  disabled: boolean
  onChange: (dns: DnsUpstream | null) => void
}) {
  return (
    <>
      <Select
        label="解析方式"
        value={value?.type ?? 'default'}
        disabled={disabled}
        options={[
          { value: 'default', label: '默认 · UDP ' + defaultServer },
          { value: 'local', label: '跟随当前网络' },
          { value: 'udp', label: '自定义 UDP' },
          { value: 'https', label: '自定义 HTTPS' }
        ]}
        onChange={(type) => {
          if (type === 'local') onChange({ type })
          else if (type === 'udp' || type === 'https') onChange({ type, server: value?.server ?? defaultServer })
          else onChange(null)
        }}
      />
      {value && (value.type === 'udp' || value.type === 'https') && (
        <label className="field">
          DNS 服务器 IP
          <input
            value={value.server}
            disabled={disabled}
            spellCheck={false}
            placeholder={defaultServer}
            onChange={(e) => onChange({ ...value, server: e.target.value.trim() })}
          />
        </label>
      )}
    </>
  )
}
