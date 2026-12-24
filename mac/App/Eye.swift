import AVFoundation
import SwiftUI

/// The logo, without a background. It looks at the mouse pointer while that is in the window,
/// and moves in a loop while `moving` is true. For those who asked the system for less motion
/// it stands still.
struct Eye: View {
    let width: Double
    var moving = true
    @Environment(\.accessibilityReduceMotion) private var still

    var body: some View {
        Drawing(moving: moving && !still, looks: !still)
            .frame(width: width, height: width * Self.ratio)
            .accessibilityHidden(true)
    }

    /// Of the films and pictures in mac/brand.
    static let ratio = 360.0 / 520

    private struct Drawing: NSViewRepresentable {
        let moving: Bool
        let looks: Bool

        func makeNSView(context _: Context) -> Screen { Screen() }
        func updateNSView(_ v: Screen, context _: Context) { (v.looks, v.moving) = (looks, moving) }
        static func dismantleNSView(_ v: Screen, coordinator _: ()) { (v.looks, v.moving) = (false, false) }
    }

    /// The eye is made of pictures that lie on each other, the arrow is a film above them.
    private final class Screen: NSView {
        private let player = AVQueuePlayer()
        private let film: AVPlayerLayer
        private var loop: AVPlayerLooper?
        private var watch: (any NSObjectProtocol)?
        private var tracked: (view: NSView, area: NSTrackingArea)?

        private let ball = CALayer()
        private let white = picture("white")
        private let iris = picture("iris")
        private let pupil = picture("pupil", around: middle)
        private let glass = picture("glass")
        private let opening = picture("mask", around: corners)
        private let lids = picture("lids", around: corners)

        var moving = false { didSet { if moving != oldValue { follow() } } }
        var looks = false { didSet { if looks != oldValue { look(at: nil) } } }
        private var looking = false

        init() {
            film = .clear(player)
            super.init(frame: .zero)
            let root = CALayer()
            layer = root
            wantsLayer = true
            iris.addSublayer(pupil)
            [white, iris, glass].forEach(ball.addSublayer)
            ball.mask = opening
            [ball, lids, film].forEach(root.addSublayer)
            player.isMuted = true
            player.preventsDisplaySleepDuringVideoPlayback = false
            guard let url = Bundle.main.url(forResource: "arrow", withExtension: "mov") else { return }
            loop = AVPlayerLooper(player: player, templateItem: AVPlayerItem(url: url))
        }

        @available(*, unavailable)
        required init?(coder _: NSCoder) { fatalError() }

        override func layout() {
            super.layout()
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            iris.transform = CATransform3DIdentity
            for l in [ball, white, iris, pupil, glass, opening, lids, film] { l.frame = bounds }
            CATransaction.commit()
            follow()
        }

        override func viewWillMove(toWindow new: NSWindow?) {
            super.viewWillMove(toWindow: new)
            // It does not keep its owner alive.
            tracked.map { $0.view.removeTrackingArea($0.area) }
            tracked = nil
        }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            watch.map(NotificationCenter.default.removeObserver)
            watch = window.map {
                NotificationCenter.default.addObserver(
                    forName: NSWindow.didChangeOcclusionStateNotification, object: $0, queue: .main
                ) { [weak self] _ in MainActor.assumeIsolated { self?.follow() } }
            }
            // The whole window with its toolbar, not only the logo.
            if let content = window?.contentView {
                let all = content.superview ?? content
                let area = NSTrackingArea(
                    rect: .zero,
                    options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect],
                    owner: self)
                all.addTrackingArea(area)
                tracked = (all, area)
            }
            follow()
        }

        // MARK: The pointer

        override func mouseMoved(with e: NSEvent) { look(at: e.locationInWindow) }
        override func mouseExited(with _: NSEvent) { look(at: nil) }

        /// `nil`: straight ahead, and in the loop where the arrow goes.
        private func look(at pointer: CGPoint?) {
            let pointer = looks ? pointer : nil
            guard pointer != nil || looking else { return }
            if !looking {
                // On from where it looks now.
                let now = iris.presentation()?.transform ?? iris.transform
                CATransaction.begin()
                CATransaction.setDisableActions(true)
                iris.removeAnimation(forKey: "look")
                iris.transform = now
                CATransaction.commit()
                // Otherwise the next change would start from the old place.
                CATransaction.flush()
            }
            looking = pointer != nil
            var to = CGSize.zero
            if let pointer {
                let c = convert(CGPoint(x: Self.middle.x * bounds.width, y: Self.middle.y * bounds.height), to: nil)
                to = Eye.gaze(CGSize(width: pointer.x - c.x, height: pointer.y - c.y))
            }
            CATransaction.begin()
            CATransaction.setAnimationDuration(looking ? 0.12 : 0.4)
            CATransaction.setAnimationTimingFunction(CAMediaTimingFunction(name: .easeOut))
            iris.transform = shift(to)
            CATransaction.commit()
            if !looking { follow() }
        }

        /// In the logo's own units.
        private func shift(_ d: CGSize) -> CATransform3D {
            let k = bounds.width / Self.logo.width
            return CATransform3DMakeTranslation(d.width * k, d.height * k, 0)
        }

        // MARK: The loop

        /// Nobody pays for what nobody sees.
        private func follow() {
            for l in [opening, lids, pupil, iris] { l.removeAnimation(forKey: "look") }
            if moving, window?.occlusionState.contains(.visible) == true {
                player.play()
                let at = player.currentTime().seconds
                let start = CACurrentMediaTime() - (at.isFinite ? at : 0)
                let blink = turn("transform.scale.y", [1, 1, 0.05, 1, 1], [0, 0.44, 0.485, 0.53, 1], .linear, start)
                opening.add(blink, forKey: "look")
                lids.add(blink, forKey: "look")
                pupil.add(
                    turn("transform.scale", [1, 1, 1.12, 0.93, 1, 1], [0, 0.1, 0.5, 0.72, 0.9, 1], .easeInEaseOut, start),
                    forKey: "look")
                if !looking {
                    let ways: [(Double, Double)] = [(0, 0), (0, 0), (20, -26), (20, -26), (18, 24), (20, -22), (0, 0), (0, 0)]
                    // From the start of a round, so that it does not jump there.
                    let next = at > 0 ? start + Self.round : start
                    iris.add(
                        turn(
                            "transform", ways.map { NSValue(caTransform3D: shift(CGSize(width: $0.0, height: $0.1))) },
                            [0, 0.08, 0.22, 0.4, 0.54, 0.72, 0.88, 1], .easeInEaseOut, next), forKey: "look")
                }
            } else {
                player.pause()
                // It rests as the whole logo, not without its arrow.
                if !moving { player.seek(to: .zero, toleranceBefore: .zero, toleranceAfter: .zero) }
            }
        }

        private func turn(
            _ what: String, _ values: [Any], _ times: [NSNumber], _ how: CAMediaTimingFunctionName, _ start: Double
        ) -> CAAnimation {
            let a = CAKeyframeAnimation(keyPath: what)
            (a.values, a.keyTimes) = (values, times)
            a.timingFunctions = times.dropFirst().map { _ in CAMediaTimingFunction(name: how) }
            (a.duration, a.repeatCount, a.beginTime) = (Self.round, .infinity, start)
            return a
        }

        // MARK: The pictures

        /// Of arrow.mov.
        private static let round = 3.6
        /// The part of the drawing that the pictures show, and in it the middle of the iris and of
        /// the line on which the lids meet.
        private static let logo = CGSize(width: 1254, height: 868)
        private static let middle = CGPoint(x: 623 / logo.width, y: 1 - 469 / logo.height)
        private static let corners = CGPoint(x: 621 / logo.width, y: 1 - 485 / logo.height)

        private static func picture(_ name: String, around: CGPoint = CGPoint(x: 0.5, y: 0.5)) -> CALayer {
            let l = CALayer()
            l.contents = Bundle.main.image(forResource: "eye-\(name)")
            l.minificationFilter = .trilinear
            l.anchorPoint = around
            return l
        }
    }

    /// How far the iris goes for a pointer that is so far away: nearly to the corner of the eye,
    /// but never out of it.
    static func gaze(_ away: CGSize) -> CGSize {
        let d = hypot(away.width, away.height)
        return CGSize(width: 84 * away.width / (d + 80), height: 38 * away.height / (d + 80))
    }
}

extension AVPlayerLayer {
    /// What is transparent in the film stays so.
    static func clear(_ player: AVPlayer) -> AVPlayerLayer {
        let l = AVPlayerLayer(player: player)
        l.pixelBufferAttributes = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
        l.videoGravity = .resizeAspect
        return l
    }
}
