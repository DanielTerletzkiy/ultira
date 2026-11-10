// Draws Ultira's app icon (dark rounded square, lime diamond) as a 1024px PNG.
// Usage: swift scripts/icon.swift out.png
import AppKit

let size: CGFloat = 1024
let image = NSImage(size: NSSize(width: size, height: size))
image.lockFocus()
let inset: CGFloat = 100  // macOS icon grid: the shape sits inside a transparent margin
let tile = NSRect(x: inset, y: inset, width: size - 2 * inset, height: size - 2 * inset)
NSColor(red: 0x16 / 255, green: 0x16 / 255, blue: 0x18 / 255, alpha: 1).setFill()
NSBezierPath(roundedRect: tile, xRadius: 185, yRadius: 185).fill()

let lime = NSColor(red: 0xdc / 255, green: 0xfa / 255, blue: 0x00 / 255, alpha: 1)
let c = size / 2, r: CGFloat = 250
let diamond = NSBezierPath()
diamond.move(to: NSPoint(x: c, y: c + r))
diamond.line(to: NSPoint(x: c + r, y: c))
diamond.line(to: NSPoint(x: c, y: c - r))
diamond.line(to: NSPoint(x: c - r, y: c))
diamond.close()
diamond.lineWidth = 64
diamond.lineJoinStyle = .round
lime.setStroke()
diamond.stroke()
image.unlockFocus()

let png = NSBitmapImageRep(data: image.tiffRepresentation!)!.representation(using: .png, properties: [:])!
try! png.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
