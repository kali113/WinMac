// Finds controls where they are DRAWN (text recognition on a screenshot), clicks there with real mouse events, and
// reads from the app's saved settings whether the click arrived.
import AppKit
import ApplicationServices
import Vision

setvbuf(stdout, nil, _IOLBF, 0)
let name = CommandLine.arguments[1], out = CommandLine.arguments[2]
let bundle = "com.sahib453.winmac.launcher"
func say(_ s: String) { print(s) }
func rest(_ t: Double) { Thread.sleep(forTimeInterval: t) }
func run(_ path: String, _ args: [String]) -> Data {
    let p = Process(), pipe = Pipe()
    p.executableURL = URL(fileURLWithPath: path); p.arguments = args; p.standardOutput = pipe
    guard (try? p.run()) != nil else { return Data() }
    let d = pipe.fileHandleForReading.readDataToEndOfFile(); p.waitUntilExit(); return d
}
guard let app = NSRunningApplication.runningApplications(withBundleIdentifier: bundle).first else { say("RESULT app-not-running"); exit(1) }
// The machine starts at 1024 x 768. The app's normal window needs more.
let modes = (CGDisplayCopyAllDisplayModes(CGMainDisplayID(), [kCGDisplayShowDuplicateLowResolutionModes: true] as CFDictionary) as? [CGDisplayMode]) ?? []
say("modes: " + Set(modes.map { "\($0.width)x\($0.height)@\($0.pixelWidth / max($0.width, 1))x" }).sorted().joined(separator: " "))
if let best = modes.filter({ $0.width >= 1300 && $0.height >= 860 && $0.isUsableForDesktopGUI() })
    .max(by: { ($0.pixelWidth / $0.width, -$0.width) < ($1.pixelWidth / $1.width, -$1.width) }) {
    say("mode \(best.width)x\(best.height), pixels \(best.pixelWidth): \(CGDisplaySetDisplayMode(CGMainDisplayID(), best, nil) == .success)"); rest(3)
}
say("accessibility trusted: \(AXIsProcessTrusted()), screen capture: \(CGPreflightScreenCaptureAccess())")
say("screen: \(CGDisplayBounds(CGMainDisplayID()))")
app.activate(options: [.activateAllWindows]); rest(1)
let ax = AXUIElementCreateApplication(app.processIdentifier)
func attr(_ e: AXUIElement, _ k: String) -> CFTypeRef? { var v: CFTypeRef?; return AXUIElementCopyAttributeValue(e, k as CFString, &v) == .success ? v : nil }
func axWindow() -> AXUIElement? { (attr(ax, kAXWindowsAttribute) as? [AXUIElement])?.first }
if let w = axWindow() {
    var p = CGPoint(x: 10, y: 30), s = CGSize(width: 1280, height: 820)
    AXUIElementSetAttributeValue(w, kAXPositionAttribute as CFString, AXValueCreate(.cgPoint, &p)!)
    AXUIElementSetAttributeValue(w, kAXSizeAttribute as CFString, AXValueCreate(.cgSize, &s)!)
    rest(1)
} else { say("no window through accessibility") }

func window() -> (id: CGWindowID, frame: CGRect)? {
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    let mine = list.compactMap { i -> (CGWindowID, CGRect)? in
        guard i[kCGWindowOwnerPID as String] as? pid_t == app.processIdentifier, i[kCGWindowLayer as String] as? Int == 0,
              let id = i[kCGWindowNumber as String] as? CGWindowID, let b = i[kCGWindowBounds as String],
              let r = CGRect(dictionaryRepresentation: b as! CFDictionary) else { return nil }
        return (id, r)
    }
    return mine.max { $0.1.width * $0.1.height < $1.1.width * $1.1.height }
}
guard let w0 = window() else {
    _ = run("/usr/sbin/screencapture", ["-x", "\(out)/\(name)-screen.png"]); say("RESULT no-window"); exit(1)
}
say("window \(w0.frame)")
let frame = w0.frame
func shot(_ label: String) {
    _ = run("/usr/sbin/screencapture", ["-x", "-o", "-l", "\(w0.id)", "\(out)/\(name)-\(label).png"])
}
func region(_ label: String) {
    _ = run("/usr/sbin/screencapture", ["-x", "-R", "\(frame.minX),\(frame.minY),\(frame.width),\(frame.height)", "\(out)/\(name)-\(label).png"])
}
/// Every line of text in the window as drawn, in screen points.
func read() -> [(text: String, box: CGRect)] {
    let file = "\(out)/ocr.png"
    _ = run("/usr/sbin/screencapture", ["-x", "-R", "\(frame.minX),\(frame.minY),\(frame.width),\(frame.height)", file])
    guard let image = NSImage(contentsOfFile: file)?.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return [] }
    let request = VNRecognizeTextRequest(); request.recognitionLevel = .accurate; request.usesLanguageCorrection = false
    try? VNImageRequestHandler(cgImage: image).perform([request])
    let area = CGDisplayBounds(CGMainDisplayID()).intersection(frame)
    return (request.results ?? []).compactMap { o in
        guard let t = o.topCandidates(1).first?.string else { return nil }
        let b = o.boundingBox
        return (t, CGRect(x: area.minX + b.minX * area.width, y: area.minY + (1 - b.maxY) * area.height, width: b.width * area.width, height: b.height * area.height))
    }
}
func find(_ text: String, where ok: (CGRect) -> Bool = { _ in true }) -> CGRect? {
    let lines = read()
    if let hit = lines.first(where: { $0.text.localizedCaseInsensitiveContains(text) && ok($0.box) }) { return hit.box }
    say("not drawn: \(text). Seen: " + lines.map(\.text).prefix(60).joined(separator: " | ")); return nil
}
func click(_ p: CGPoint) {
    let src = CGEventSource(stateID: .hidSystemState)
    CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap); rest(0.08)
    CGEvent(mouseEventSource: src, mouseType: .leftMouseDown, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap); rest(0.05)
    CGEvent(mouseEventSource: src, mouseType: .leftMouseUp, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap); rest(0.3)
}
func mid(_ r: CGRect) -> CGPoint { CGPoint(x: r.midX, y: r.midY) }
func key(_ code: CGKeyCode, _ flags: CGEventFlags = []) {
    for down in [true, false] { let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down); e?.flags = flags; e?.post(tap: .cghidEventTap); rest(0.04) }
}
func type(_ s: String) {
    for u in s.utf16 { for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: down); var c = u
        e?.keyboardSetUnicodeString(stringLength: 1, unicodeString: &c); e?.post(tap: .cghidEventTap); rest(0.02)
    } }
    rest(0.4)
}
/// The app's saved settings as text, to see what arrived.
func saved() -> String {
    let plist = try? PropertyListSerialization.propertyList(from: run("/usr/bin/defaults", ["export", bundle, "-"]), format: nil) as? [String: Any]
    return (plist ?? [:]).values.compactMap { ($0 as? Data).flatMap { String(data: $0, encoding: .utf8) } }.joined(separator: "\n")
}
let sw = "WINMAC_HDR_PAPER_WHITE"
func isOn() -> Bool { rest(0.25); return saved().contains(sw) }
func value() -> String {
    guard let r = saved().range(of: "\"\(sw)\"\\s*:\\s*\"[^\"]*\"", options: .regularExpression) else { return "none" }
    return String(saved()[r])
}
func sidebar(_ title: String) -> Bool {
    guard let r = find(title, where: { $0.maxX < frame.minX + 235 }) else { return false }
    click(mid(r)); rest(1); return true
}
/// The panel on the right starts at about three quarters of the window.
let panel: (CGRect) -> Bool = { $0.minX > frame.minX + frame.width * 0.68 }

region("0-start")
// Settings
if sidebar("Settings") { shot("1-settings") }
if name == "polish", let field = find("Find a setting") {
    click(mid(field)); type("memory"); rest(0.6); shot("2-settings-search"); key(0, .maskCommand); key(51); rest(0.4)
}
// All switches
if sidebar("All switches") {
    if let field = find("Name, or what") { click(mid(field)); type("HDR paper white"); rest(0.8) }
    shot("3-all-switches")
    if let label = find("Use my own value", where: panel) {
        say("drawn at \(label)")
        let x = label.minX - 9, y = label.midY
        var offset: CGFloat?
        click(CGPoint(x: x, y: y))
        if isOn() { offset = 0 } else {
            click(mid(label))
            if isOn() { offset = 0; say("only the words react, not the box") }
        }
        say("RESULT click-where-drawn \(offset == 0 ? "WORKS" : "DOES NOTHING")")
        if offset == nil {
            region("3b-after-click")
            for step in stride(from: 4, through: 120, by: 4) {
                for dy in [CGFloat(-step), CGFloat(step)] where offset == nil { click(CGPoint(x: x, y: y + dy)); if isOn() { offset = dy } }
                if offset != nil { break }
            }
            say("RESULT reacts-at-offset \(offset.map { "\($0) points" } ?? "nowhere within 120 points")")
        }
        if let dy = offset {
            region("4-value-on"); say("saved after the click: \(value())")
            let again = find("Use my own value", where: panel) ?? label
            func typed(_ d: CGFloat, _ text: String) -> Bool {
                click(CGPoint(x: again.minX + 40, y: again.maxY + 21 + d)); key(0, .maskCommand); type(text); rest(0.3)
                return value().contains("\"\(text)\"")
            }
            let ok = typed(0, "250")
            say("RESULT typing-where-drawn \(ok ? "WORKS" : "DOES NOTHING"), saved: \(value())")
            if !ok && dy != 0 { say("RESULT typing-at-the-offset \(typed(dy, "250") ? "WORKS" : "DOES NOTHING"), saved: \(value())") }
            region("5-typed")
        }
    }
}
if let b = find("Reset all", where: { $0.minY < frame.minY + 60 }) { click(mid(b)); rest(1.2); region("6-reset-all"); key(53) }
try? FileManager.default.removeItem(atPath: "\(out)/ocr.png")
say("done")
