import AppKit
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers

// 使用同一幅矢量图生成 Finder、Dock 和 Spotlight 所需的各档图标。
let folder = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
let space = CGColorSpace(name: CGColorSpace.sRGB)!
func color(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat) -> CGColor {
  CGColor(srgbRed: r, green: g, blue: b, alpha: 1)
}

func draw(_ pixels: Int, at url: URL) throws {
  let ctx = CGContext(data: nil, width: pixels, height: pixels, bitsPerComponent: 8,
                      bytesPerRow: pixels * 4, space: space,
                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
  let scale = CGFloat(pixels) / 128
  ctx.scaleBy(x: scale, y: scale)
  let tile = CGRect(x: 8, y: 8, width: 112, height: 112)
  ctx.addPath(CGPath(roundedRect: tile, cornerWidth: 26, cornerHeight: 26, transform: nil))
  ctx.clip()
  let fill = CGGradient(colorsSpace: space,
                        colors: [color(0.07, 0.19, 0.37), color(0.08, 0.40, 0.49)] as CFArray,
                        locations: [0, 1])!
  ctx.drawLinearGradient(fill, start: CGPoint(x: 15, y: 24), end: CGPoint(x: 105, y: 108), options: [])
  ctx.setLineWidth(10)
  ctx.setLineCap(.round)
  ctx.setStrokeColor(color(0.43, 0.92, 0.77))
  ctx.move(to: CGPoint(x: 32, y: 64))
  ctx.addLine(to: CGPoint(x: 48, y: 64))
  ctx.addCurve(to: CGPoint(x: 82, y: 41), control1: CGPoint(x: 63, y: 64), control2: CGPoint(x: 65, y: 41))
  ctx.addLine(to: CGPoint(x: 96, y: 41))
  ctx.strokePath()
  ctx.setStrokeColor(color(0.96, 0.99, 1))
  ctx.move(to: CGPoint(x: 32, y: 64))
  ctx.addLine(to: CGPoint(x: 48, y: 64))
  ctx.addCurve(to: CGPoint(x: 82, y: 87), control1: CGPoint(x: 63, y: 64), control2: CGPoint(x: 65, y: 87))
  ctx.addLine(to: CGPoint(x: 96, y: 87))
  ctx.strokePath()
  let out = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil)!
  CGImageDestinationAddImage(out, ctx.makeImage()!, nil)
  guard CGImageDestinationFinalize(out) else { throw CocoaError(.fileWriteUnknown) }
}

for size in [16, 32, 128, 256, 512] {
  for factor in 1...2 {
    let name = "icon_\(size)x\(size)" + (factor == 2 ? "@2x" : "") + ".png"
    try draw(size * factor, at: folder.appendingPathComponent(name))
  }
}
