import AVFoundation
import AppKit

/// The logo opens its eye while the engine starts. A window of its own, as the main one has a
/// toolbar and a size that the user chose.
@MainActor
final class Splash {
    private let window: NSWindow
    private var ended: (() -> Void)?

    /// Nil when there is nothing to play. `ended` is called once, unless it is closed before.
    init?(ended: @escaping () -> Void) {
        guard let film = Bundle.main.url(forResource: "opening", withExtension: "mov") else { return nil }
        let frame = NSRect(x: 0, y: 0, width: 416, height: 416 * Eye.ratio)
        window = NSWindow(contentRect: frame, styleMask: .borderless, backing: .buffered, defer: false)
        self.ended = ended
        let player = AVPlayer(url: film)
        player.isMuted = true
        player.preventsDisplaySleepDuringVideoPlayback = false
        window.isReleasedWhenClosed = false
        window.isOpaque = false
        window.backgroundColor = .clear
        window.hasShadow = false
        window.contentView = Screen(frame: frame, player: player) { [weak self] in self?.end() }
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate()
        player.play()
        Task { [weak self] in
            let end = NotificationCenter.default.notifications(
                named: AVPlayerItem.didPlayToEndTimeNotification, object: player.currentItem)
            for await _ in end.map({ _ in () }) { break }
            self?.end()
        }
        Task { [weak self] in
            // The film takes 2 s. Whatever goes wrong with it, the list must come.
            try? await Task.sleep(for: .seconds(5))
            self?.end()
        }
    }

    private func end() {
        let e = ended
        ended = nil
        e?()
    }

    func close() {
        ended = nil
        window.orderOut(nil)
        window.contentView = nil
    }

    func fade(into next: NSWindow) {
        ended = nil
        next.alphaValue = 0
        next.makeKeyAndOrderFront(nil)
        NSAnimationContext.runAnimationGroup { c in
            c.duration = 0.45
            window.animator().alphaValue = 0
            next.animator().alphaValue = 1
        } completionHandler: {
            MainActor.assumeIsolated { self.close() }
        }
    }

    private final class Screen: NSView {
        private let skip: () -> Void

        init(frame: NSRect, player: AVPlayer, skip: @escaping () -> Void) {
            self.skip = skip
            super.init(frame: frame)
            layer = AVPlayerLayer.clear(player)
            wantsLayer = true
            setAccessibilityElement(true)
            setAccessibilityRole(.image)
            setAccessibilityLabel("EyeDM is starting")
        }

        @available(*, unavailable)
        required init?(coder _: NSCoder) { fatalError() }

        override func acceptsFirstMouse(for _: NSEvent?) -> Bool { true }
        override func mouseDown(with _: NSEvent) { skip() }
    }
}
