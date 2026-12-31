// The part of scripts/drive.sh that may hold an Accessibility grant.
//
// Any program of this user can start this helper, so it trusts no caller. It
// takes a fixed set of commands and never a script, and acts only on a process
// that passes `authorize`: this checkout's debug binary, started by drive.sh
// with the design's offline mail and its own folder. drive.sh compiles it
// together with `let checkout = "<path>"` and signs it with the hardened
// runtime, so no other program can load code into it.

import AppKit
import ApplicationServices
import Security

func fail(_ why: String) -> Never {
    print("ERROR \(why)")
    exit(1)
}

// MARK: the process

func path(of pid: pid_t) -> String? {
    var buf = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
    return proc_pidpath(pid, &buf, UInt32(buf.count)) > 0 ? String(cString: buf) : nil
}

/// The environment `pid` was started with.
func environment(of pid: pid_t) -> [String] {
    var mib = [CTL_KERN, KERN_PROCARGS2, pid]
    var size = 0
    guard sysctl(&mib, 3, nil, &size, nil, 0) == 0, size > 4 else { return [] }
    var buf = [UInt8](repeating: 0, count: size)
    guard sysctl(&mib, 3, &buf, &size, nil, 0) == 0, size > 4 else { return [] }
    let argc = buf.withUnsafeBytes { Int($0.load(as: Int32.self)) }
    // argc, the executable's path, padding, argv, then the environment.
    var i = 4
    while i < size && buf[i] != 0 { i += 1 }
    while i < size && buf[i] == 0 { i += 1 }
    let strings = buf[i..<size].split(separator: 0, omittingEmptySubsequences: false).map { String(decoding: $0, as: UTF8.self) }
    return strings.dropFirst(argc).prefix { !$0.isEmpty }.map { $0 }
}

/// Signed ad hoc by the linker, as cargo leaves it: another app's program
/// copied to our path still carries that app's name and grants.
func isOurBuild(_ pid: pid_t) -> Bool {
    var code: SecCode?
    var still: SecStaticCode?
    var info: CFDictionary?
    guard SecCodeCopyGuestWithAttributes(nil, [kSecGuestAttributePid: pid] as CFDictionary, [], &code) == errSecSuccess, let code,
        SecCodeCheckValidity(code, [], nil) == errSecSuccess,
        SecCodeCopyStaticCode(code, [], &still) == errSecSuccess, let still,
        SecCodeCopySigningInformation(still, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
        let d = info as? [String: Any], let flags = d[kSecCodeInfoFlags as String] as? UInt32, let id = d[kSecCodeInfoIdentifier as String] as? String
    else { return false }
    let adhoc: UInt32 = 0x2
    return flags & adhoc != 0 && (id.hasPrefix("fini_app") || id.hasPrefix("fini-app"))
}

func authorize(_ pid: pid_t) {
    guard let p = path(of: pid) else { fail("no process \(pid)") }
    guard p == checkout + "/target/debug/fini-app" else { fail("process \(pid) is not this checkout's debug build") }
    let env = environment(of: pid)
    guard env.contains("FINI_SUPPORT_DIR=" + checkout + "/target/drive/home/support"), env.contains("FINI_STAY=1"), env.contains(where: { $0.hasPrefix("FINI_CAPTURE=") }) else {
        fail("process \(pid) was not started by drive.sh")
    }
    guard isOurBuild(pid) else { fail("process \(pid) is not signed as a debug build") }
}

// MARK: accessibility

func attribute(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}
func element(_ e: AXUIElement, _ name: String) -> AXUIElement? {
    guard let v = attribute(e, name), CFGetTypeID(v) == AXUIElementGetTypeID() else { return nil }
    return (v as! AXUIElement)
}
func children(_ e: AXUIElement) -> [AXUIElement] { attribute(e, kAXChildrenAttribute) as? [AXUIElement] ?? [] }
func title(_ e: AXUIElement) -> String { attribute(e, kAXTitleAttribute) as? String ?? "" }
/// Without the shortcut some titles carry after a tab: "Inbox\tG I".
func name(_ e: AXUIElement) -> String { String(title(e).prefix { $0 != "\t" }) }
func enabled(_ e: AXUIElement) -> Bool { attribute(e, kAXEnabledAttribute) as? Bool ?? false }

/// The app's own menus: the first one is the system's Apple menu.
func menus(_ app: AXUIElement) -> [(String, [AXUIElement])] {
    guard let bar = element(app, kAXMenuBarAttribute) else { fail("no menu bar") }
    return children(bar).dropFirst().map { (title($0), children($0).first.map(children) ?? []) }
}

/// Asks the copy itself: the system-wide focused application did not name it on
/// macOS 26 while the copy was in front.
func isFront(_ app: AXUIElement) -> Bool { attribute(app, kAXFrontmostAttribute) as? Bool ?? false }

func bringToFront(_ app: AXUIElement) {
    AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    for _ in 0..<40 {
        if isFront(app) { return }
        usleep(50_000)
    }
    fail("the copy did not come to the front")
}

// MARK: keys

let named: [String: CGKeyCode] = [
    "enter": 36, "return": 36, "tab": 48, "space": 49, "backspace": 51, "escape": 53, "esc": 53, "left": 123, "right": 124, "down": 125, "up": 126,
]
let typed: [Character: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17,
    "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25, "7": 26, "-": 27, "8": 28, "0": 29, "]": 30, "o": 31, "u": 32, "[": 33,
    "i": 34, "p": 35, "l": 37, "j": 38, "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47, "`": 50,
]
let modifiers: [String: CGEventFlags] = ["cmd": .maskCommand, "shift": .maskShift, "alt": .maskAlternate, "ctrl": .maskControl]

/// "cmd+shift+n" → the key and its modifiers.
func parse(_ combo: String) -> (CGKeyCode, CGEventFlags) {
    var parts = combo.split(separator: "+", omittingEmptySubsequences: false).map(String.init)
    let key = parts.removeLast()
    var flags: CGEventFlags = []
    for m in parts {
        guard let f = modifiers[m], !flags.contains(f) else { fail("unknown or repeated modifier in the key") }
        flags.insert(f)
    }
    guard let code = named[key] ?? (key.count == 1 ? typed[key.first!] : nil) else { fail("unknown key") }
    return (code, flags)
}

// MARK: commands

func checked(_ title: String) -> String {
    guard (1...100).contains(title.count), !title.unicodeScalars.contains(where: { $0.properties.generalCategory == .control }) else { fail("not a menu title") }
    return title
}

let args = Array(CommandLine.arguments.dropFirst())
let counts = ["check": 2, "window-ids": 2, "front": 2, "windows": 2, "menus": 2, "menu": 4, "keys": 3]
guard let command = args.first, counts[command] == args.count else { fail("unknown command or wrong number of arguments") }
guard args[1].allSatisfy({ $0.isASCII && $0.isNumber }), let pid = pid_t(args[1]), pid > 1 else { fail("not a process id") }
let key = command == "keys" ? parse(args[2]) : nil
let item = command == "menu" ? (checked(args[2]), checked(args[3])) : nil
authorize(pid)

// These two need no grant.
if command == "check" {
    print("ok")
    exit(0)
}
if command == "window-ids" {
    for w in CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? [] {
        if w[kCGWindowOwnerPID as String] as? Int == Int(pid), w[kCGWindowLayer as String] as? Int == 0, let n = w[kCGWindowNumber as String] as? Int { print(n) }
    }
    exit(0)
}

// Asks without a prompt: the grant is the user's to give.
guard AXIsProcessTrusted() else { fail("no Accessibility permission for FiniDriver.app") }
let app = AXUIElementCreateApplication(pid)
AXUIElementSetMessagingTimeout(app, 5)

switch command {
case "windows":
    for w in attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? [] {
        var at = CGPoint.zero, size = CGSize.zero
        if let v = attribute(w, kAXPositionAttribute) { AXValueGetValue(v as! AXValue, .cgPoint, &at) }
        if let v = attribute(w, kAXSizeAttribute) { AXValueGetValue(v as! AXValue, .cgSize, &size) }
        print("\(title(w))|\(Int(at.x)),\(Int(at.y))|\(Int(size.width)),\(Int(size.height))")
    }
case "menus":
    for (top, items) in menus(app) {
        for i in items where !title(i).isEmpty { print("\(top)|\(name(i))|\(enabled(i))") }
    }
case "menu":
    let found = menus(app).filter { $0.0 == item!.0 }.flatMap { $0.1 }.filter { name($0) == item!.1 }
    guard found.count == 1 else { fail("\(found.count) menu items with that title") }
    // Services and other submenus reach outside the copy.
    guard children(found[0]).isEmpty else { fail("that is a submenu") }
    bringToFront(app)
    // Most items are off until the copy is in front, and a moment longer.
    for _ in 0..<20 where !enabled(found[0]) { usleep(50_000) }
    guard enabled(found[0]) else { fail("the menu item is disabled") }
    authorize(pid)
    guard isFront(app) else { fail("the copy is no longer in front") }
    guard AXUIElementPerformAction(found[0], kAXPressAction as CFString) == .success else { fail("the click was refused") }
case "keys":
    bringToFront(app)
    for down in [true, false] {
        guard let e = CGEvent(keyboardEventSource: nil, virtualKey: key!.0, keyDown: down) else { fail("no key event") }
        e.flags = key!.1
        // Posted to this process and to no other, whatever is in front.
        authorize(pid)
        if down && !isFront(app) { fail("the copy is no longer in front") }
        e.postToPid(pid)
    }
default:
    bringToFront(app)
}
print("ok")
