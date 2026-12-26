import AppKit
import SwiftUI
import UniformTypeIdentifiers

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate, NSMenuItemValidation {
    private let model = Model.shared
    private var main: NSWindow?
    private var settings: NSWindow?
    private var panel: NSPanel?
    private var splash: Splash?

    func applicationDidFinishLaunching(_: Notification) {
        Theme.apply()
        NSApp.mainMenu = Menus.make(self)
        model.asksChanged = { [weak self] in self?.showAsks() }
        model.openMain = { [weak self] in self?.showMain() }
        let args = CommandLine.arguments
        let dir = args.firstIndex(of: "--data-dir").flatMap { args.indices.contains($0 + 1) ? args[$0 + 1] : nil }
        if dir == nil, misplaced { return }
        // From the browser: only the question it leads to is shown.
        if !args.contains("--minimized") {
            if !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
                splash = Splash { [weak self] in self?.showMain() }
            }
            if splash == nil { showMain() }
        }
        Task {
            // It may have to wait for the disk and the keychain.
            let state = await Task.detached { Core.start(dataDir: dir) }.value
            if state?.elsewhere == true { return NSApp.terminate(nil) }
            guard let state, state.error == nil else {
                return fail(state?.error ?? "It could not be started.")
            }
            started = true
            model.begin(state)
            model.open(waiting)
            waiting = []
            // Once, and never in front of a question from the browser.
            if dir == nil, !args.contains("--minimized"), !UserDefaults.standard.bool(forKey: "connectShown") {
                UserDefaults.standard.set(true, forKey: "connectShown")
                model.sheet = .connect
            }
        }
    }

    /// Opened in the disk image, or from a place that macOS makes up for a download that was not
    /// moved yet. The browsers would be told of a place that is gone soon.
    private var misplaced: Bool {
        let path = Bundle.main.bundlePath
        guard path.hasPrefix("/Volumes/EyeDM") || path.contains("/AppTranslocation/") else { return false }
        fail("Drag EyeDM to the Applications folder first, and open it there.", "Almost there")
        return true
    }

    private var started = false
    /// Handed over before the engine ran.
    private var waiting: [URL] = []

    func application(_: NSApplication, open urls: [URL]) {
        if started { model.open(urls) } else { waiting += urls }
    }

    private func fail(_ text: String, _ title: String = "EyeDM cannot start") {
        splash?.close()
        splash = nil
        let a = NSAlert()
        (a.messageText, a.informativeText, a.alertStyle) = (title, text, .critical)
        NSApp.activate()
        a.runModal()
        NSApp.terminate(nil)
    }

    // MARK: Windows

    @objc func showMain() {
        if main == nil {
            let w = NSWindow(
                contentRect: NSRect(x: 0, y: 0, width: 720, height: 460),
                styleMask: [.titled, .closable, .miniaturizable, .resizable],
                backing: .buffered, defer: false)
            w.title = "EyeDM"
            // The logo in the toolbar says it.
            w.titleVisibility = .hidden
            w.brand()
            w.isReleasedWhenClosed = false
            w.contentViewController = NSHostingController(rootView: MainView(model: model))
            w.setContentSize(NSSize(width: 720, height: 460))
            w.center()
            w.setFrameAutosaveName("Main")
            w.delegate = self
            main = w
        }
        if let splash, let main {
            self.splash = nil
            splash.fade(into: main)
        } else {
            main?.makeKeyAndOrderFront(nil)
        }
        NSApp.activate()
    }

    @objc func showSettings() {
        if settings == nil {
            let w = NSWindow(contentViewController: NSHostingController(rootView: SettingsView(model: model)))
            w.title = "Settings"
            w.styleMask = [.titled, .closable]
            w.brand()
            w.isReleasedWhenClosed = false
            w.center()
            settings = w
        }
        settings?.makeKeyAndOrderFront(nil)
    }

    @objc func addDownload() { add(.files) }
    @objc func addList() { add(.list) }
    @objc func addPage() { add(.page) }

    private func add(_ what: Model.Adding) {
        showMain()
        if model.loaded { (model.adding, model.sheet) = (what, .add) }
    }

    @objc func openTorrent() {
        guard model.loaded else { return }
        let p = NSOpenPanel()
        p.allowsMultipleSelection = true
        p.allowedContentTypes = [UTType(filenameExtension: "torrent")].compactMap(\.self)
        if p.runModal() == .OK { model.open(p.urls) }
    }

    @objc func connectBrowser() {
        showMain()
        model.sheet = .connect
    }

    @objc func showSchedule() {
        showMain()
        if model.loaded { model.sheet = .schedule }
    }

    @objc func toggleShutDown() { model.shutDownWhenDone(!model.shutsDown) }

    func validateMenuItem(_ i: NSMenuItem) -> Bool {
        guard i.action == #selector(toggleShutDown) else { return true }
        i.state = model.shutsDown ? .on : .off
        return model.loaded
    }

    @objc func clearFinished() { Core.run("clearFinished") }

    /// Comes up in front of the browser without taking the keyboard from it: macOS lets a program
    /// in the background show a panel, but not come to the front.
    private func showAsks() {
        guard !model.asks.isEmpty else { panel?.orderOut(nil); return }
        if panel == nil {
            let host = NSHostingController(rootView: AskView(model: model))
            host.sizingOptions = .preferredContentSize
            let p = NSPanel(contentViewController: host)
            p.title = "EyeDM"
            p.styleMask = [.titled, .closable, .nonactivatingPanel]
            p.brand()
            p.isFloatingPanel = true
            p.hidesOnDeactivate = false
            p.isReleasedWhenClosed = false
            p.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]
            p.delegate = self
            p.center()
            panel = p
        }
        guard let panel, !panel.isVisible else { return }
        panel.orderFrontRegardless()
        if NSApp.isActive { panel.makeKey() }
    }

    func windowShouldClose(_ w: NSWindow) -> Bool {
        guard w === panel, let a = model.asks.first else { return true }
        // The next one, if any, takes its place.
        model.dismiss(a)
        return false
    }

    func windowDidChangeOcclusionState(_ n: Notification) {
        if let main, n.object as? NSWindow === main { model.visible = main.occlusionState.contains(.visible) }
    }

    func applicationShouldHandleReopen(_: NSApplication, hasVisibleWindows _: Bool) -> Bool {
        showMain()
        return false
    }

    // MARK: The end

    func applicationShouldTerminate(_: NSApplication) -> NSApplication.TerminateReply {
        guard started else { return .terminateNow }
        let (lost, recordings) = (model.rows.filter(\.lossy), model.rows.filter(\.recording))
        if !lost.isEmpty || !recordings.isEmpty {
            func names(_ rows: [Row]) -> String { rows.prefix(8).map(\.name).joined(separator: "\n") }
            let a = NSAlert()
            a.messageText = !lost.isEmpty ? "Quit and lose what was received?"
                : recordings.count == 1 ? "Quit and end the recording?" : "Quit and end the recordings?"
            a.informativeText = [
                lost.isEmpty ? nil : "The server cannot continue later:\n" + names(lost),
                recordings.isEmpty ? nil : "What was recorded is kept. EyeDM finishes the file when it opens the next time, but does not go on recording:\n" + names(recordings),
            ].compactMap(\.self).joined(separator: "\n\n")
            a.addButton(withTitle: "Quit")
            a.addButton(withTitle: "Cancel")
            NSApp.activate()
            if a.runModal() != .alertFirstButtonReturn { return .terminateCancel }
        }
        started = false
        for w in NSApp.windows { w.orderOut(nil) }
        Task {
            await Task.detached { tp_shutdown() }.value
            NSApp.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }
}
