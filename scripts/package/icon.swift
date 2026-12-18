import AppKit
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers

// 用同一幅矢量图生成 Finder、Dock、Spotlight 所需的各档图标，以及菜单栏模板图。
// 图形全部由代码绘制，保证任何尺寸下都从同一份几何数据渲染，不依赖外部素材。

let arguments = CommandLine.arguments
guard arguments.count >= 2 else {
  fatalError("用法：icon.swift <iconset 目录> [菜单栏图标目录]")
}
let iconsetFolder = URL(fileURLWithPath: arguments[1], isDirectory: true)
let menubarFolder = arguments.count > 2 ? URL(fileURLWithPath: arguments[2], isDirectory: true) : nil
let space = CGColorSpace(name: CGColorSpace.sRGB)!

func color(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
  CGColor(srgbRed: CGFloat((hex >> 16) & 0xFF) / 255,
          green: CGFloat((hex >> 8) & 0xFF) / 255,
          blue: CGFloat(hex & 0xFF) / 255,
          alpha: alpha)
}

// 品牌色与界面 theme.swift 中的 accent 渐变保持一致。
let bgTop = color(0x0A1A33)
let bgMiddle = color(0x0C3A58)
let bgDeep = color(0x0C5B5C)
let mintLight = color(0x8BF5D2)
let mintDeep = color(0x3FD2A5)
let skyDeep = color(0x3D93F2)
let skyLight = color(0x79C8FF)

let tile = CGRect(x: 100, y: 100, width: 824, height: 824)
let tileRadius: CGFloat = 185

// 像素坐标按 1024 设计稿缩放；翻转 y 轴后可直接使用设计稿坐标。
func makeContext(pixels: Int) -> CGContext {
  let context = CGContext(data: nil, width: pixels, height: pixels, bitsPerComponent: 8,
                          bytesPerRow: pixels * 4, space: space,
                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
  let scale = CGFloat(pixels) / 1024
  context.scaleBy(x: scale, y: scale)
  context.translateBy(x: 0, y: 1024)
  context.scaleBy(x: 1, y: -1)
  return context
}

func write(_ image: CGImage, to url: URL, dpi: Int = 72) throws {
  let destination = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil)!
  let properties: [CFString: Any] = [
    kCGImagePropertyDPIWidth: dpi,
    kCGImagePropertyDPIHeight: dpi,
  ]
  CGImageDestinationAddImage(destination, image, properties as CFDictionary)
  guard CGImageDestinationFinalize(destination) else { throw CocoaError(.fileWriteUnknown) }
}

func polyline(_ points: [CGPoint]) -> CGPath {
  let path = CGMutablePath()
  path.addLines(between: points)
  return path
}

func stroke(_ context: CGContext, _ path: CGPath, width: CGFloat, color: CGColor) {
  context.saveGState()
  context.beginPath()
  context.addPath(path)
  context.setLineWidth(width)
  context.setLineCap(.round)
  context.setLineJoin(.round)
  context.setStrokeColor(color)
  context.strokePath()
  context.restoreGState()
}

// 沿笔画裁出形状后填充渐变，避免每个 V 出现明显的纯色断层。
func strokeGradient(_ context: CGContext, _ path: CGPath, width: CGFloat,
                    colors: [CGColor], from: CGPoint, to: CGPoint) {
  context.saveGState()
  context.beginPath()
  context.addPath(path)
  context.setLineWidth(width)
  context.setLineCap(.round)
  context.setLineJoin(.round)
  context.replacePathWithStrokedPath()
  context.clip()
  let gradient = CGGradient(colorsSpace: space, colors: colors as CFArray, locations: nil)!
  context.drawLinearGradient(gradient, start: from, end: to,
                             options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
  context.restoreGState()
}

// 小尺寸下按点数加粗笔画，抵消缩放后视觉变细；参数为 1024 设计稿单位。
func appIconStroke(points: Int) -> CGFloat {
  switch points {
  case ..<24: return 128
  case ..<48: return 112
  case ..<96: return 98
  case ..<192: return 90
  default: return 84
  }
}

func drawAppIcon(points: Int, pixels: Int) throws -> CGImage {
  let context = makeContext(pixels: pixels)
  let strokeWidth = appIconStroke(points: points)

  // 图标底板的投影烘焙在图内，与 macOS 应用图标的常见表现一致。
  context.saveGState()
  context.setShadow(offset: CGSize(width: 0, height: 18), blur: 26, color: color(0x020A12, 0.55))
  context.beginPath()
  context.addPath(CGPath(roundedRect: tile, cornerWidth: tileRadius, cornerHeight: tileRadius, transform: nil))
  context.setFillColor(bgTop)
  context.fillPath()
  context.restoreGState()

  context.saveGState()
  context.beginPath()
  context.addPath(CGPath(roundedRect: tile, cornerWidth: tileRadius, cornerHeight: tileRadius, transform: nil))
  context.clip()

  let background = CGGradient(colorsSpace: space,
                              colors: [bgTop, bgMiddle, bgDeep] as CFArray,
                              locations: [0, 0.52, 1])!
  context.drawLinearGradient(background, start: CGPoint(x: 100, y: 100),
                             end: CGPoint(x: 924, y: 924),
                             options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])

  let glow = CGGradient(colorsSpace: space,
                        colors: [color(0x8FF5D6, 0.26), color(0x8FF5D6, 0)] as CFArray,
                        locations: [0, 1])!
  context.drawRadialGradient(glow, startCenter: CGPoint(x: 328, y: 246), startRadius: 0,
                             endCenter: CGPoint(x: 328, y: 246), endRadius: 780, options: [])

  let sheen = CGGradient(colorsSpace: space,
                         colors: [color(0xFFFFFF, 0.06), color(0xFFFFFF, 0)] as CFArray,
                         locations: [0, 1])!
  context.drawLinearGradient(sheen, start: CGPoint(x: 100, y: 100), end: CGPoint(x: 100, y: 500),
                             options: [])
  let vignette = CGGradient(colorsSpace: space,
                            colors: [color(0x000000, 0), color(0x000000, 0.16)] as CFArray,
                            locations: [0, 1])!
  context.drawLinearGradient(vignette, start: CGPoint(x: 512, y: 640), end: CGPoint(x: 512, y: 924),
                             options: [])
  context.restoreGState()

  context.beginPath()
  context.addPath(CGPath(roundedRect: tile.insetBy(dx: 2.5, dy: 2.5),
                         cornerWidth: tileRadius - 2.5, cornerHeight: tileRadius - 2.5, transform: nil))
  context.setStrokeColor(color(0xC9FBEE, 0.16))
  context.setLineWidth(2.5)
  context.strokePath()

  // W 由两条路径各构成一个 V：薄荷色从左上到中峰，天蓝色从中峰起笔。
  // 两条路径共用峰顶锚点，天蓝被薄荷压在下面，织口只保留颜色交叠和投影。
  let mintPath = polyline([CGPoint(x: 244, y: 326), CGPoint(x: 368, y: 704), CGPoint(x: 512, y: 436)])
  let skyPath = polyline([CGPoint(x: 512, y: 436), CGPoint(x: 656, y: 704), CGPoint(x: 780, y: 326)])

  // 小尺寸下不叠外发光和交叠投影，避免 16/32px 的笔画边缘被模糊掉。
  if points >= 64 {
    context.saveGState()
    context.setShadow(offset: .zero, blur: 26, color: color(0x57E3B8, 0.30))
    stroke(context, mintPath, width: strokeWidth, color: mintLight)
    context.setShadow(offset: .zero, blur: 24, color: color(0x4DADFC, 0.24))
    stroke(context, skyPath, width: strokeWidth, color: skyLight)
    context.restoreGState()
  }

  strokeGradient(context, skyPath, width: strokeWidth, colors: [skyDeep, skyLight],
                 from: CGPoint(x: 512, y: 704), to: CGPoint(x: 780, y: 326))

  if points >= 64 {
    context.saveGState()
    context.setShadow(offset: CGSize(width: 8, height: 10), blur: 12, color: color(0x03151F, 0.42))
    stroke(context, mintPath, width: strokeWidth, color: color(0x000000, 0.5))
    context.restoreGState()
  }
  strokeGradient(context, mintPath, width: strokeWidth, colors: [mintLight, mintDeep],
                 from: CGPoint(x: 244, y: 326), to: CGPoint(x: 512, y: 704))

  return context.makeImage()!
}

enum MenuBarState: String {
  case normal = "menu-bar-icon"
  case alert = "menu-bar-icon-alert"
  case update = "menu-bar-icon-update"
}

func drawMenuBarIcon(points: Int, pixels: Int, state: MenuBarState) throws -> CGImage {
  let context = CGContext(data: nil, width: pixels, height: pixels, bitsPerComponent: 8,
                          bytesPerRow: pixels * 4, space: space,
                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
  let scale = CGFloat(pixels) / 18
  context.scaleBy(x: scale, y: scale)
  context.translateBy(x: 0, y: 18)
  context.scaleBy(x: 1, y: -1)
  context.setStrokeColor(color(0x000000))
  context.setFillColor(color(0x000000))

  // 菜单栏只保留 W 的骨架，交叠细节在 18pt 下会糊成一团。
  let path = polyline([CGPoint(x: 2.7, y: 4.0), CGPoint(x: 6.15, y: 14.0),
                       CGPoint(x: 9.0, y: 8.4), CGPoint(x: 11.85, y: 14.0),
                       CGPoint(x: 15.3, y: 4.0)])
  stroke(context, path, width: 2.15, color: color(0x000000))

  if state != .normal {
    // 先清出一圈空隙，再画实心徽标，最后把符号挖空，保证在任意菜单栏底色上都成立。
    let badge = CGPoint(x: 14.4, y: 14.3)
    context.setBlendMode(.clear)
    context.fillEllipse(in: CGRect(x: badge.x - 4.4, y: badge.y - 4.4, width: 8.8, height: 8.8))
    context.setBlendMode(.normal)
    context.fillEllipse(in: CGRect(x: badge.x - 3.2, y: badge.y - 3.2, width: 6.4, height: 6.4))
    context.setBlendMode(.clear)
    if state == .alert {
      let bar = CGMutablePath()
      bar.move(to: CGPoint(x: badge.x, y: badge.y - 1.7))
      bar.addLine(to: CGPoint(x: badge.x, y: badge.y + 0.5))
      stroke(context, bar, width: 1.15, color: color(0x000000))
      context.fillEllipse(in: CGRect(x: badge.x - 0.65, y: badge.y + 1.15, width: 1.3, height: 1.3))
    } else {
      let arrow = CGMutablePath()
      arrow.move(to: CGPoint(x: badge.x, y: badge.y - 1.8))
      arrow.addLine(to: CGPoint(x: badge.x, y: badge.y + 1.2))
      arrow.move(to: CGPoint(x: badge.x - 1.1, y: badge.y + 0.1))
      arrow.addLine(to: CGPoint(x: badge.x, y: badge.y + 1.2))
      arrow.addLine(to: CGPoint(x: badge.x + 1.1, y: badge.y + 0.1))
      stroke(context, arrow, width: 1.15, color: color(0x000000))
    }
    context.setBlendMode(.normal)
  }

  return context.makeImage()!
}

let variants: [(points: Int, scale: Int)] = [
  (16, 1), (16, 2), (32, 1), (32, 2), (128, 1), (128, 2),
  (256, 1), (256, 2), (512, 1), (512, 2),
]
for variant in variants {
  let name = "icon_\(variant.points)x\(variant.points)" + (variant.scale == 2 ? "@2x" : "") + ".png"
  let image = try drawAppIcon(points: variant.points, pixels: variant.points * variant.scale)
  try write(image, to: iconsetFolder.appendingPathComponent(name))
}

if let menubarFolder {
  for state in [MenuBarState.normal, .alert, .update] {
    for scale in 1...2 {
      let suffix = scale == 2 ? "-retina" : ""
      let image = try drawMenuBarIcon(points: 18, pixels: 18 * scale, state: state)
      try write(image, to: menubarFolder.appendingPathComponent(state.rawValue + suffix + ".png"),
                dpi: 72 * scale)
    }
  }
}
