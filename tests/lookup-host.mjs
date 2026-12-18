import assert from 'node:assert/strict'
import test from 'node:test'
import { lookupHost } from '../apps/desktop/frontend/src/api.ts'

test('从网址提取实际主机，保留子域名', () => {
  const host = 'fuck-claude.vercel.app'
  for (const input of [
    'https://fuck-claude.vercel.app/zh/',
    ' HTTPS://Fuck-Claude.Vercel.App.:8443/zh/?next=https://example.org/#top ',
    '//fuck-claude.vercel.app/zh/',
    'fuck-claude.vercel.app:8080/中文',
    'fuck-claude.vercel.app/zh',
    'https://example.org@fuck-claude.vercel.app/zh/',
    host
  ]) assert.equal(lookupHost(input), host, input)
  assert.equal(lookupHost('https://例子.测试/文档'), 'xn--fsqu00a.xn--0zwm56d')
})

test('支持 IP、端口和内网主机，保留活动连接的部分地址搜索', () => {
  for (const [input, host] of [
    ['192.0.2.1', '192.0.2.1'],
    ['http://192.0.2.1:8080/a?q=1', '192.0.2.1'],
    ['192.0.2.1:8080', '192.0.2.1'],
    ['2001:db8::1', '2001:db8::1'],
    ['[2001:db8::1]:8080', '2001:db8::1'],
    ['https://[2001:db8::1]:8080/a', '2001:db8::1'],
    ['localhost:3000/test', 'localhost'],
    ['192.168', '192.168']
  ]) assert.equal(lookupHost(input), host, input)
})

test('无主机、非网络网址和无效端口不生成查询', () => {
  for (const input of ['', 'https://', '/zh/', 'file:///tmp/a', 'mailto:a@example.org',
    'not a host', 'https://example.org:99999/']) assert.equal(lookupHost(input), '', input)
})
