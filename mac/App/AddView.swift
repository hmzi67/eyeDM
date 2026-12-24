import SwiftUI

/// One address, or a text with many; or a page with videos or links to choose from.
struct AddView: View {
    @Bindable var model: Model
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var nothing = false
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Add Download").font(.headline)
            Picker("Look for", selection: $model.adding) {
                Text("Downloads").tag(Model.Adding.files)
                Text("Videos of a List").tag(Model.Adding.list)
                Text("Links on a Page").tag(Model.Adding.page)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .onChange(of: model.adding) { nothing = false }
            Text(hint).foregroundStyle(.secondary)
            TextEditor(text: $text)
                .font(.body.monospaced())
                .padding(6)
                .frame(width: 440, height: 90)
                .well()
                .focused($focused)
                .accessibilityLabel("Addresses")
                .onChange(of: text) { nothing = false }
            if nothing { Text(problem).foregroundStyle(.red) }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Continue") {
                    if Core.run("offer", ["text": text, "kind": model.adding.rawValue]) { dismiss() } else { nothing = true }
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(SweepButton())
                .disabled(text.allSatisfy(\.isWhitespace))
            }
        }
        .padding(20)
        .branded()
        .onAppear { focused = true }
        .onDisappear { model.adding = .files }
    }

    private var hint: String {
        switch model.adding {
        case .files: "Paste one address or magnet link, or a text with several."
        case .list: "Paste the address of a playlist or channel, and choose from its videos."
        case .page: "Paste the address of a web page, and choose from what it links to."
        }
    }

    private var problem: String {
        model.adding == .files ? "There is no http, https, ftp or magnet address in it." : "Enter one http or https address."
    }
}
