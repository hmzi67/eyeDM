import SwiftUI

/// One address, or a text with many.
struct AddView: View {
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var nothing = false
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Add Download").font(.headline)
            Text("Paste one address, or a text with several.").foregroundStyle(.secondary)
            TextEditor(text: $text)
                .font(.body.monospaced())
                .padding(6)
                .frame(width: 440, height: 90)
                .well()
                .focused($focused)
                .accessibilityLabel("Addresses")
                .onChange(of: text) { nothing = false }
            if nothing { Text("There is no http or https address in it.").foregroundStyle(.red) }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Continue") {
                    if Core.run("offer", ["text": text]) { dismiss() } else { nothing = true }
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(SweepButton())
                .disabled(text.allSatisfy(\.isWhitespace))
            }
        }
        .padding(20)
        .branded()
        .onAppear { focused = true }
    }
}
