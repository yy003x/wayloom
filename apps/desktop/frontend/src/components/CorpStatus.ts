import { useCallback, useEffect, useReducer, useState } from 'react'
import { action, describe } from '../api'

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
  company_url?: string | null
  probe_error?: string
  vm?: string
}
export const corpLabels: Record<string, string> = {
  ready: '隧道已就绪',
  pending: '等待本人授权',
  failed: '登录失败',
  connecting: '正在连接',
  stopped: '已停止',
  unconfigured: '尚未配置',
  unknown: '状态未知'
}
export function useCorpStatus(active: boolean, busy: boolean) {
  const [corp, setState] = useState<Corp>()
  const [err, setErr] = useState('')
  const [lastRead, setLastRead] = useState('')
  const [request, refresh] = useReducer((id: number) => id + 1, 0)
  const setCorp = useCallback((next: Corp) => {
    setState(next)
    setLastRead(new Date().toLocaleTimeString())
    setErr('')
  }, [])
  useEffect(() => {
    if (!active) {
      setState(undefined)
      setErr('')
      return
    }
    if (busy) return
    let live = true
    let timer: number | undefined
    async function poll() {
      try {
        const next = await action<Corp>('corp-status')
        if (!live) return
        setCorp(next)
        const connecting = next.state === 'connecting' || next.state === 'pending'
        timer = window.setTimeout(poll, connecting ? 3000 : 30000)
      } catch (e) {
        if (!live) return
        setState(undefined)
        setErr(describe(e))
        timer = window.setTimeout(poll, 5000)
      }
    }
    void poll()
    return () => {
      live = false
      window.clearTimeout(timer)
    }
  }, [active, busy, request, setCorp])
  const phase = err ? 'unknown' : corp?.state || ''
  return { corp, setCorp, phase, err, lastRead, refresh }
}
