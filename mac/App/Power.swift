import AppKit
import Observation

/// Shutting down the Mac. macOS does it as if chosen in the Apple menu, so programs with unsaved
/// work can still ask, and it lets EyeDM only after the user has allowed it.
enum Power {
    /// For trying it out.
    private static let dry = CommandLine.arguments.contains("--no-power")
    private static let target = "com.apple.loginwindow"

    /// Asks the user the first time, and waits for the answer.
    static func allowed() async -> Bool {
        if dry { return true }
        return await Task.detached {
            guard let d = NSAppleEventDescriptor(bundleIdentifier: target).aeDesc else { return false }
            return AEDeterminePermissionToAutomateTarget(d, kCoreEventClass, AEEventID(kAEShutDown), true) == noErr
        }.value
    }

    static func shutDown() throws {
        if dry { return NSLog("--no-power: would shut down now") }
        let e = NSAppleEventDescriptor(
            eventClass: kCoreEventClass, eventID: AEEventID(kAEShutDown),
            targetDescriptor: NSAppleEventDescriptor(bundleIdentifier: target),
            returnID: AEReturnID(kAutoGenerateReturnID), transactionID: AETransactionID(kAnyTransactionID))
        _ = try e.sendEvent(options: .noReply, timeout: 10)
    }
}

/// Time to change one's mind.
@MainActor @Observable
final class Countdown {
    private(set) var left = 60
    @ObservationIgnored private var timer: Timer?

    /// `tick` is called every second.
    func start(_ tick: @escaping @MainActor () -> Void) {
        let t = Timer(timeInterval: 1, repeats: true) { _ in
            MainActor.assumeIsolated {
                self.left -= 1
                tick()
            }
        }
        RunLoop.main.add(t, forMode: .common)
        timer = t
    }

    func stop() {
        timer?.invalidate()
        timer = nil
    }
}
