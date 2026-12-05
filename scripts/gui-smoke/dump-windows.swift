// usage: swift dump-windows.swift <pid>   (diagnostic: windows the pid owns, plus anything named Juno)
import CoreGraphics
import Foundation
let pid = Int(CommandLine.arguments.dropFirst().first ?? "") ?? -1
let list = (CGWindowListCopyWindowInfo([.optionAll], 0) as? [[String: Any]]) ?? []
print("total windows: \(list.count), looking for pid \(pid)")
for w in list {
    let owner = (w["kCGWindowOwnerPID"] as? NSNumber)?.intValue ?? -1
    let name = (w["kCGWindowOwnerName"] as? String) ?? "?"
    guard owner == pid || name.lowercased().contains("juno") else { continue }
    print("pid=\(owner) owner=\(name) id=\(w["kCGWindowNumber"] ?? "?") layer=\(w["kCGWindowLayer"] ?? "?") onscreen=\(w["kCGWindowIsOnscreen"] ?? "no") bounds=\(w["kCGWindowBounds"] ?? "?")")
}
