import { useCallback, useEffect, useRef, useState } from 'react'
import { action, describe } from '../api'
import { useDesk } from './Workspace'

export interface Corp {
  state: string
  can_start: boolean
  configured: boolean
  method: string
  company: string
  notice: string
  auth?: string
  container?: string
  probe_count?: number | null
  vm?: string
}
export const corpLabels: Record<string, string> = {
  ready: '隧道已就绪',
  pending: '等待本人授权',
  failed: '登录失败',
  connecting: '正在连接',
  stopped: '已停止',
  unconfigured: '尚未配置'
}
export function useCorpStatus(active: boolean) {
  const { busy } = useDesk()
  const [corp, setCorp] = useState<Corp>()
  const [err, setErr] = useState('')
  const pending = useRef<Promise<Corp> | null>(null)
  const read = useCallback(() => {
    if (!pending.current)
      pending.current = action<Corp>('corp-status').finally(() => {
        pending.current = null
      })
    return pending.current
  }, [])
  async function refresh() {
    setCorp(await read())
    setErr('')
  }
  useEffect(() => {
    if (!active) {
      setCorp(undefined)
      setErr('')
      return
    }
    if (busy) return
    let live = true
    let timer: number | undefined
    async function poll() {
      try {
        const value = await read()
        if (live) {
          setCorp(value)
          setErr('')
        }
      } catch (e) {
        if (live) setErr(describe(e))
      } finally {
        if (live) timer = window.setTimeout(poll, 5000)
      }
    }
    void poll()
    return () => {
      live = false
      window.clearTimeout(timer)
    }
  }, [active, busy, read])
  return { corp, setCorp, err, refresh }
}
