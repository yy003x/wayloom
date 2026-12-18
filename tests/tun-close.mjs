import assert from 'node:assert/strict'
import test from 'node:test'
import { tunCloseResult } from '../apps/desktop/frontend/src/api.ts'

test('本地代理就绪且已释放 TUN 才能显示成功', () => {
  for (const state of ['local_only', 'running']) {
    assert.match(tunCloseResult({ state, tun: false, ready: true }, true), /TUN 已关闭/)
  }
  for (const status of [
    { state: 'stopped', tun: false, ready: false },
    { state: 'cleanup_required', tun: false, ready: true },
    { state: 'running', tun: null, ready: true },
    { state: 'running', tun: true, ready: true },
    { state: 'unhealthy', tun: false, ready: false }
  ]) {
    assert.throws(() => tunCloseResult(status, true))
  }
})

test('切换失败时以实际路由和内核状态区分回滚与待清理', () => {
  const running = { state: 'running', tun: true, ready: true }
  assert.throws(() => tunCloseResult(running, false, '暂停失败'), /当前 TUN 仍在运行。暂停失败/)
  assert.throws(() => tunCloseResult(running, true, '端口占用'), /已恢复原 TUN。端口占用/)
  const pending = { state: 'cleanup_required', tun: true, ready: false, cleanup_detail: '路由仍占用' }
  assert.throws(() => tunCloseResult(pending, true, '恢复失败'), /路由仍占用。恢复失败/)
  assert.throws(() => tunCloseResult({ state: 'local_only', tun: false, ready: true }, true, '保存失败'), /关闭 TUN 失败。保存失败/)
})
