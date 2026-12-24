import SwiftUI

/// The logo's colours, on a dark or a light background.
enum Brand {
    private static func pair(light: NSColor, dark: NSColor) -> NSColor {
        NSColor(name: nil) { $0.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? dark : light }
    }
    static let top = pair(
        light: NSColor(srgbRed: 0.86, green: 0.93, blue: 0.99, alpha: 1),
        dark: NSColor(srgbRed: 0.047, green: 0.118, blue: 0.239, alpha: 1))
    private static let bottom = pair(light: NSColor(srgbRed: 0.97, green: 0.985, blue: 1, alpha: 1), dark: night)
    /// Always dark: also for words on the bright button.
    static let night = NSColor(srgbRed: 0.012, green: 0.031, blue: 0.082, alpha: 1)
    /// Behind white words, as on buttons.
    static let blue = Color(red: 0.11, green: 0.43, blue: 0.87)
    /// For words and marks on the background.
    static let mark = Color(nsColor: pair(
        light: NSColor(srgbRed: 0.02, green: 0.38, blue: 0.66, alpha: 1),
        dark: NSColor(srgbRed: 0.44, green: 0.85, blue: 1, alpha: 1)))
    static let field = Color(nsColor: pair(light: .white.withAlphaComponent(0.7), dark: .black.withAlphaComponent(0.3)))
    static let sky = Color(red: 0.44, green: 0.85, blue: 1)
    static let teal = Color(red: 0.13, green: 0.84, blue: 0.78)
    static let stops = Gradient(colors: [teal, sky, Color(red: 0.36, green: 0.58, blue: 1)]).stops
    static let sweep = LinearGradient(stops: stops, startPoint: .leading, endPoint: .trailing)
    static let background = LinearGradient(
        colors: [Color(nsColor: top), Color(nsColor: bottom)], startPoint: .top, endPoint: .bottom)
}

extension View {
    /// For the outermost view of each window.
    func branded() -> some View {
        tint(Brand.blue).background { Brand.background.ignoresSafeArea() }
    }
}

extension NSWindow {
    /// The title bar goes on where the content's background begins.
    func brand() {
        titlebarAppearsTransparent = true
        backgroundColor = Brand.top
    }
}

struct Wordmark: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        HStack(spacing: 0) {
            Text(verbatim: "Eye").foregroundStyle(.primary)
            Text(verbatim: "DM")
                // The bright colours cannot be read on a light background.
                .foregroundStyle(scheme == .dark ? AnyShapeStyle(Brand.sweep) : AnyShapeStyle(Brand.blue))
        }
        .font(.system(size: 30, weight: .bold, design: .rounded))
        .accessibilityElement()
        .accessibilityLabel("EyeDM")
    }
}

/// The one that goes on. The system's own turns grey in a window that is not in front, which the
/// panel over the browser never is.
struct SweepButton: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .fontWeight(.semibold)
            .foregroundStyle(Color(nsColor: Brand.night))
            .padding(.horizontal, 12)
            .padding(.vertical, 4)
            .background(Brand.sweep, in: .rect(cornerRadius: 7))
            .contentShape(.focusEffect, .rect(cornerRadius: 7))
            .brightness(configuration.isPressed ? -0.15 : 0)
            .opacity(enabled ? 1 : 0.4)
    }
}

extension View {
    /// For lists and text boxes in a window, instead of the system's grey.
    func well() -> some View {
        scrollContentBackground(.hidden)
            .background(Brand.field, in: .rect(cornerRadius: 8))
            .overlay { RoundedRectangle(cornerRadius: 8).strokeBorder(.primary.opacity(0.16)) }
    }
}

/// One bar, or while pieces of the file are received at the same time, each of them in its place.
struct SweepBar: ProgressViewStyle {
    var chunks: [[Double]] = []

    func makeBody(configuration: Configuration) -> some View {
        if chunks.isEmpty {
            Bar(part: configuration.fractionCompleted ?? 0)
        } else {
            Chunks(chunks: chunks)
        }
    }

    private struct Chunks: View {
        let chunks: [[Double]]

        var body: some View {
            Canvas { c, size in
                let colours = GraphicsContext.Shading.linearGradient(
                    Gradient(stops: Brand.stops), startPoint: .zero, endPoint: CGPoint(x: size.width, y: 0))
                func box(_ a: Double, _ b: Double) -> Path {
                    let r = CGRect(x: a * size.width, y: 0, width: max((b - a) * size.width, 0), height: size.height)
                    return Path(r)
                }
                c.clip(to: Path(roundedRect: CGRect(origin: .zero, size: size), cornerRadius: 3))
                // A point is left free between two pieces.
                let gap = 1 / size.width
                for p in chunks where p.count == 4 {
                    let end = max(p[1] - gap, p[0])
                    let reached = min(p[2], end)
                    c.fill(box(p[0], end), with: .color(.primary.opacity(p[3] > 0 ? 0.2 : 0.12)))
                    c.fill(box(p[0], reached), with: colours)
                    if p[3] > 0 { c.fill(box(max(reached - 2 * gap, p[0]), reached), with: .color(.primary)) }
                }
            }
            .frame(height: 9)
        }
    }

    private struct Bar: View {
        let part: Double
        @Environment(\.accessibilityReduceMotion) private var still

        var body: some View {
            Capsule().fill(.primary.opacity(0.14))
                .overlay {
                    // Uncovered, not stretched: the colours stay where they are.
                    Brand.sweep.mask(alignment: .leading) {
                        GeometryReader { g in Capsule().frame(width: g.size.width * min(max(part, 0), 1)) }
                    }
                }
                .frame(height: 5)
                .animation(still ? nil : .easeOut(duration: 0.25), value: part)
        }
    }
}
