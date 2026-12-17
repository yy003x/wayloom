const sprite = new URL('../../../assets/bootstrap-icons.svg', import.meta.url).href

export type IconName =
  | 'speedometer2'
  | 'buildings'
  | 'signpost-split'
  | 'sliders'
  | 'key-fill'
  | 'diagram-3'
  | 'speedometer'
  | 'text-left'
  | 'gear-fill'
  | 'layout-sidebar'
  | 'arrow-clockwise'
  | 'stop-fill'
  | 'play-fill'
  | 'copy'
  | 'check-lg'
  | 'globe2'
  | 'display'
  | 'card-list'
  | 'cpu'
  | 'arrow-left-right'
  | 'heart-pulse'
  | 'shield-shaded'
  | 'download'
  | 'file-text'
  | 'activity'
  | 'folder2-open'
  | 'lightning-charge'
  | 'check-circle-fill'
  | 'x-lg'
  | 'hdd-network'
  | 'info-circle'
  | 'exclamation-triangle'
  | 'circle-half'
export type Tone = 'sky' | 'mint' | 'violet' | 'amber' | 'rose'

export function Icon({ name, size = 16 }: { name: IconName; size?: number }) {
  return (
    <svg
      aria-hidden="true"
      focusable="false"
      className="icon"
      width={size}
      height={size}
      viewBox="0 0 16 16"
    >
      <use href={sprite + '#' + name} />
    </svg>
  )
}
export function IconTile({ name, tone = 'sky' }: { name: IconName; tone?: Tone }) {
  return (
    <span className="icon-tile" data-tone={tone}>
      <Icon name={name} />
    </span>
  )
}
