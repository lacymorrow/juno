// usage: swift find-window.swift <pid> [<pid>...]
// Prints the CGWindowID of the app's largest layer-0 window wider than 300pt,
// or nothing (exit 1) when there is none. Largest-by-area makes the pick
// deterministic; the prototype's `head -1` depended on list order.
// Numbers are read through NSNumber: CoreGraphics hands back CFNumbers whose
// Swift bridge type (Int, Int32, Double) is not something to cast against.
import CoreGraphics
import Foundation

// The app re-execs itself, so the window belongs to a sibling pid, not the launched one.
let pids = Set(CommandLine.arguments.dropFirst().compactMap { Int($0) })
guard !pids.isEmpty else { exit(2) }
func num(_ v: Any?) -> Double? { (v as? NSNumber)?.doubleValue }
let list = (CGWindowListCopyWindowInfo([.optionAll], 0) as? [[String: Any]]) ?? []
var best: (id: Int, area: Double)? = nil
for w in list {
    guard let owner = num(w["kCGWindowOwnerPID"]), pids.contains(Int(owner)),
          let layer = num(w["kCGWindowLayer"]), layer == 0,
          let b = w["kCGWindowBounds"] as? [String: Any],
          let width = num(b["Width"]), let height = num(b["Height"]), width > 300,
          let id = num(w["kCGWindowNumber"]) else { continue }
    if best == nil || width * height > best!.area { best = (Int(id), width * height) }
}
if let best { print(best.id) } else { exit(1) }
