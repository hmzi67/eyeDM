import SwiftUI

/// Browsers let no program add an add-on, so this shows how. The app has prepared all the rest.
struct ConnectView: View {
    @Environment(\.dismiss) private var dismiss
    @State private var copied: String?

    private struct Browser: Identifiable {
        let name, id, page: String
        @MainActor var app: URL? { NSWorkspace.shared.urlForApplication(withBundleIdentifier: id) }
    }

    private let browsers = [
        Browser(name: "Chrome", id: "com.google.Chrome", page: "chrome://extensions"),
        Browser(name: "Edge", id: "com.microsoft.edgemac", page: "edge://extensions"),
        Browser(name: "Brave", id: "com.brave.Browser", page: "brave://extensions"),
    ].filter { $0.app != nil }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Connect Your Browser").font(.headline)
            Text("EyeDM is ready. Your browser asks you to add the EyeDM add-on yourself, once in each browser.")
                .fixedSize(horizontal: false, vertical: true)
            if browsers.isEmpty {
                Text("The add-on works in Chrome, Edge and Brave. None of them was found on this Mac. You can still paste addresses into EyeDM.")
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                step(1, "Open the browser and paste the copied address into its address bar.") {
                    ForEach(browsers) { b in
                        Button(copied == b.id ? "Copied \(b.page)" : "Copy and Open \(b.name)") { open(b) }
                    }
                }
                step(2, "Turn on **Developer mode** on that page.") {}
                step(3, "Drag the folder **extension** from the Finder onto that page.") {
                    Button("Show the Folder") { NSWorkspace.shared.activateFileViewerSelecting([Core.addOn]) }
                }
                step(4, "Reload the pages that were already open.") {}
            }
            HStack {
                Text("You find this again in the EyeDM menu.").font(.callout).foregroundStyle(.secondary)
                Spacer()
                Button("Done") { dismiss() }
                    .keyboardShortcut(.defaultAction)
                    .buttonStyle(SweepButton())
            }
        }
        .padding(20)
        .frame(width: 480)
        .branded()
    }

    private func step(_ n: Int, _ text: LocalizedStringKey, @ViewBuilder _ buttons: () -> some View) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text("\(n)").fontWeight(.semibold).foregroundStyle(Brand.mark)
            VStack(alignment: .leading) {
                Text(text).fixedSize(horizontal: false, vertical: true)
                HStack { buttons() }
            }
        }
    }

    private func open(_ b: Browser) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(b.page, forType: .string)
        copied = b.id
        // Browsers do not open their own pages for other programs.
        if let app = b.app { NSWorkspace.shared.openApplication(at: app, configuration: .init()) }
    }
}
