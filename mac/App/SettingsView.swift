import SwiftUI

struct SettingsView: View {
    let model: Model

    var body: some View {
        if let o = model.options {
            OptionsForm(model: model, options: o).id(o.dir)
        }
    }
}

private struct OptionsForm: View {
    let model: Model
    @State var options: Core.Options

    var body: some View {
        Form {
            Section("Downloads") {
                FolderField(dir: $options.dir)
                Picker("Connections for each file", selection: $options.connections) {
                    ForEach([1, 2, 4, 8, 16, 24, 32], id: \.self) { Text("\($0)") }
                }
                Stepper("Of several, \(options.atOnce) at once", value: $options.atOnce, in: 1...16)
                Toggle("Limit the speed", isOn: $options.limit.isLimited)
                if options.limit != nil {
                    LabeledContent("KB per second") {
                        TextField("KB per second", value: $options.limit.kilobytes, format: .number)
                            .labelsHidden()
                    }
                }
            }
            Section("Videos") {
                Text("Videos need yt-dlp, and most qualities also ffmpeg. They are looked for in EyeDM’s tools folder, in Homebrew’s, and in PATH.")
                    .foregroundStyle(.secondary)
                HStack {
                    Button("Open Tools Folder") { Self.openTools() }
                    Button("Update yt-dlp") { model.updateTool() }.disabled(model.updatingTool)
                }
                if model.updatingTool { ProgressView().controlSize(.small) }
                if let n = model.toolNote { Text(n) }
            }
            if let l = model.link {
                Section("Browser") { Text("The browser add-on cannot reach EyeDM: \(l)").foregroundStyle(.red) }
            }
        }
        .formStyle(.grouped)
        .scrollContentBackground(.hidden)
        .frame(width: 480)
        .fixedSize(horizontal: false, vertical: true)
        .branded()
        .onChange(of: options) { save() }
    }

    private func save() {
        Core.run("options", [
            "connections": options.connections, "limit": options.limit, "dir": options.dir,
            "at_once": options.atOnce,
        ])
    }

    private static func openTools() {
        let dir = URL.applicationSupportDirectory.appending(path: "Tidepull/tools")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        NSWorkspace.shared.open(dir)
    }
}

extension Int? {
    fileprivate var isLimited: Bool {
        get { self != nil }
        set { self = newValue ? self ?? 1024 * 1024 : nil }
    }
    fileprivate var kilobytes: Int {
        get { (self ?? 0) / 1024 }
        set { self = Swift.min(Swift.max(newValue, 1), 1 << 30) * 1024 }
    }
}
