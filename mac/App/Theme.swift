import AppKit

/// Light, dark, or as the rest of the Mac.
enum Theme: String, CaseIterable {
    case system, light, dark

    static let key = "theme"

    @MainActor
    static func apply() {
        // Dark, as the logo is, until something else is chosen.
        let t = UserDefaults.standard.string(forKey: key).flatMap(Theme.init) ?? .dark
        NSApp.appearance = switch t {
        case .system: nil
        case .light: NSAppearance(named: .aqua)
        case .dark: NSAppearance(named: .darkAqua)
        }
    }
}
