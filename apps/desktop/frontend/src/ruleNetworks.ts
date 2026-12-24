// 企业站点和域名都随导入文件切换，只有清单外的本地网段允许额外保留。
export function previewNetworks<T extends { ip_cidr: string[] }>(
  source: T | undefined, baseline: T | undefined, keepLocal: boolean
) {
  const nets = new Set(source?.ip_cidr)
  const extraNetworks = [...new Set(baseline?.ip_cidr.map(s => s.trim()).filter(s => s && !nets.has(s)))]
  const incoming = source && keepLocal && extraNetworks.length
    ? { ...source, ip_cidr: [...source.ip_cidr, ...extraNetworks] } : source
  return { incoming, extraNetworks }
}
