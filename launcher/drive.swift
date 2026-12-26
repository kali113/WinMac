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
var visionFailed = false
/// Every line of text in the window as drawn, in screen points. Empty where text recognition does not run.
func read() -> [(text: String, box: CGRect)] {
    if visionFailed { return [] }
    let file = "\(out)/ocr.png"
    _ = run("/usr/sbin/screencapture", ["-x", "-R", "\(frame.minX),\(frame.minY),\(frame.width),\(frame.height)", file])
    guard let image = NSImage(contentsOfFile: file)?.cgImage(forProposedRect: nil, context: nil, hints: nil) else { say("no picture to read"); return [] }
    let area = CGDisplayBounds(CGMainDisplayID()).intersection(frame)
    for level in [VNRequestTextRecognitionLevel.accurate, .fast] {
        let request = VNRecognizeTextRequest(); request.recognitionLevel = level; request.usesLanguageCorrection = false
        request.recognitionLanguages = ["en-US"]
        request.usesCPUOnly = true
        do { try VNImageRequestHandler(cgImage: image).perform([request]) } catch { say("text recognition: \(error)"); continue }
        let lines = (request.results ?? []).compactMap { o -> (text: String, box: CGRect)? in
            guard let t = o.topCandidates(1).first?.string else { return nil }
            let b = o.boundingBox
            return (t, CGRect(x: area.minX + b.minX * area.width, y: area.minY + (1 - b.maxY) * area.height, width: b.width * area.width, height: b.height * area.height))
        }
        if !lines.isEmpty { return lines }
        say("text recognition (\(level.rawValue)) read nothing")
    }
    visionFailed = true; return []
}
/// What the app tells accessibility: where it thinks its controls are.
func tree(_ e: AXUIElement, _ depth: Int = 0, _ visit: (AXUIElement, String, String, CGRect) -> Void) {
    if depth > 40 { return }
    var r = CGRect.null
    if let p = attr(e, kAXPositionAttribute), let s = attr(e, kAXSizeAttribute) {
        var o = CGPoint.zero, z = CGSize.zero
        AXValueGetValue(p as! AXValue, .cgPoint, &o); AXValueGetValue(s as! AXValue, .cgSize, &z); r = CGRect(origin: o, size: z)
    }
    let role = (attr(e, kAXSubroleAttribute) as? String).flatMap { $0 == "AXSearchField" ? $0 : nil } ?? attr(e, kAXRoleAttribute) as? String ?? "?"
    let words = [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].compactMap { attr(e, $0) as? String }.joined(separator: " / ")
    visit(e, role, words, r)
    for c in attr(e, kAXChildrenAttribute) as? [AXUIElement] ?? [] { tree(c, depth + 1, visit) }
}
func known(_ role: String?, _ text: String, where ok: (CGRect) -> Bool) -> CGRect? {
    var hit: CGRect?
    guard let w = axWindow() else { return nil }
    tree(w) { _, r, t, b in
        if hit == nil, !b.isNull, b.width > 1, role == nil || r == role, text.isEmpty || t.localizedCaseInsensitiveContains(text), ok(b) { hit = b }
    }
    return hit
}
func find(_ text: String, where ok: (CGRect) -> Bool = { _ in true }) -> CGRect? {
    let lines = read()
    if let hit = lines.first(where: { $0.text.localizedCaseInsensitiveContains(text) && ok($0.box) }) { return hit.box }
    if !lines.isEmpty { say("not drawn: \(text). Seen: " + lines.map(\.text).prefix(60).joined(separator: " | ")) }
    return nil
}
func either(_ role: String?, _ text: String, where ok: (CGRect) -> Bool = { _ in true }) -> CGRect? { find(text, where: ok) ?? known(role, text, where: ok) }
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
    guard let r = either(nil, title, where: { $0.maxX < frame.minX + 235 && $0.height < 40 }) else { say("no \(title) in the sidebar"); return false }
    click(mid(r)); rest(1.2); return true
}
func search(_ text: String) {
    guard let f = known("AXSearchField", "", where: { _ in true }) ?? find("Find a setting") ?? find("Name, or what") else { say("no search field"); return }
    click(mid(f)); key(0, .maskCommand); type(text); rest(0.8)
}
/// The panel on the right starts at about three quarters of the window.
let panel: (CGRect) -> Bool = { $0.minX > frame.minX + frame.width * 0.68 }
func inWindow(_ y: CGFloat) -> Int { Int(y - frame.minY) }

region("0-start")
// Settings
if sidebar("Settings") { region("1-settings") }
if name == "polish" { search("memory"); region("2-settings-search"); key(0, .maskCommand); key(51); rest(0.4) }
// All switches
if sidebar("All switches") {
    search("HDR paper white")
    region("3-all-switches")
    if let w = axWindow() { tree(w) { _, r, t, b in if !b.isNull, panel(b), b.height < 60, !t.isEmpty || r == "AXCheckBox" || r == "AXTextField" { say("  \(r) y \(inWindow(b.minY))..\(inWindow(b.maxY)) x \(Int(b.minX - frame.minX))..\(Int(b.maxX - frame.minX)): \(t.prefix(60))") } } }
    let drawn = find("Use my own value", where: panel)
    let told = known("AXCheckBox", "", where: panel)
    say("box, drawn: \(drawn.map { "y \(inWindow($0.midY))" } ?? "unknown"), by accessibility: \(told.map { "y \(inWindow($0.midY))" } ?? "unknown")")
    // Down the panel in small steps: at which heights does the box react?
    let x = drawn.map { $0.minX + 30 } ?? told.map { $0.minX + 40 } ?? frame.maxX - 200
    if let y = (drawn ?? told)?.midY {
        click(CGPoint(x: x, y: y))
        say("RESULT one click at y \(inWindow(y)): \(isOn() ? "the box is on" : "nothing happens")")
        region("4-after-the-click")
        if isOn() {
            let field = known("AXTextField", "", where: panel)
            say("field by accessibility: \(field.map { "y \(inWindow($0.midY))" } ?? "none")")
            if let field {
                click(mid(field)); key(0, .maskCommand); type("250"); rest(0.4)
                say("RESULT typed 250 in the field: saved \(value())"); region("5-typed")
                click(CGPoint(x: x, y: y)); say("off again: \(!isOn())")
            }
        }
    }
    var was = isOn(), heights: [Int] = []
    for y in stride(from: frame.minY + 56, to: frame.minY + 420, by: 6) {
        click(CGPoint(x: x, y: y)); let now = isOn()
        if now != was { heights.append(inWindow(y)); was = now }
    }
    say("RESULT the box reacts to clicks at these heights in the window: \(heights)")
    region("6-after-the-sweep")
}
if let b = either("AXButton", "Reset all", where: { $0.minY < frame.minY + 60 }) { click(mid(b)); rest(1.2); region("7-reset-all"); key(53) } else { say("no Reset all") }
try? FileManager.default.removeItem(atPath: "\(out)/ocr.png")
say("done")
// Reviewed branches of 01:28.
