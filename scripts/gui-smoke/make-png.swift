// usage: swift make-png.swift <out.png> <width> <height> <colors> <dominant>
// Writes a synthetic PNG for the negative control: `colors` visibly different
// colors (8 apart per channel, so check-png's 5-bit buckets all differ), with
// the first color covering `dominant` of the area and the rest sharing the remainder.
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let a = CommandLine.arguments
guard a.count == 6, let w = Int(a[2]), let h = Int(a[3]), let n = Int(a[4]), n >= 1,
      let dom = Double(a[5]) else { print("usage: make-png.swift out w h colors dominant"); exit(2) }
let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                    space: CGColorSpaceCreateDeviceRGB(),
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
func color(_ i: Int) -> CGColor {
    CGColor(red: CGFloat(8 * (i % 30)) / 255, green: CGFloat(8 * ((i / 30) % 30)) / 255,
            blue: CGFloat(40 + 8 * (i % 7)) / 255, alpha: 1)
}
ctx.setFillColor(color(0)); ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
if n > 1 {
    // Square cells in a wrapping grid from the top-left, together covering 1 - dominant.
    let side = (Double(w * h) * (1 - dom) / Double(n - 1)).squareRoot().rounded()
    let cols = max(1, Int(Double(w) / max(side, 1)))
    for i in 1..<n {
        ctx.setFillColor(color(i))
        ctx.fill(CGRect(x: CGFloat((i - 1) % cols) * CGFloat(side), y: CGFloat((i - 1) / cols) * CGFloat(side),
                        width: CGFloat(side), height: CGFloat(side)))
    }
}
let d = CGImageDestinationCreateWithURL(URL(fileURLWithPath: a[1]) as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(d, ctx.makeImage()!, nil)
guard CGImageDestinationFinalize(d) else { print("FAIL: could not write png"); exit(2) }
