import { action, call } from './api'

export interface RulesDocument { base: string; text: string; path: string; issue?: string }
export const readRules = () => action<RulesDocument>('system-rules-read')

export async function installBundle(base: string, bundle: string, version?: string, autoCheck?: AbortSignal) {
  if (autoCheck?.aborted) return
  const pack = await action<{version: string}>('verify-rule-pack', { bundle, version })
  if (autoCheck?.aborted) return
  const automatic = autoCheck !== undefined
  const result = await action<string>('edit', { update_rules: { base, bundle, automatic } })
  return `已导入规则 ${pack.version}。${result}`
}

export async function downloadRules(base: string, version: string, autoCheck?: AbortSignal) {
  if (autoCheck?.aborted) return
  const bundle = await call<string>('FetchSystemRules', version)
  return installBundle(base, bundle, version, autoCheck)
}

export function isNewer(candidate: string, current: string) {
  const other = current.split('.').map(Number)
  for (const [i, part] of candidate.split('.').entries()) {
    if (Number(part) !== other[i]) return Number(part) > other[i]
  }
  return false
}
