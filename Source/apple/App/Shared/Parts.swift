import CoreImage.CIFilterBuiltins
import GrinSightKit
import SwiftUI

/// A refusal under the field or the button it is about.
struct ErrorLine: View {
    let text: String
    /// There is none before a wallet is open.
    @Environment(Session.self) private var session: Session?

    var body: some View {
        if !text.isEmpty {
            Label(text, systemImage: "exclamationmark.triangle")
                .foregroundStyle(Paint.failure)
                .font(.callout)
                .fixedSize(horizontal: false, vertical: true)
                .onAppear { session?.note(error: text) }
                .onChange(of: text) { session?.note(error: text) }
        }
    }
}

struct Hint: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text).font(.callout).foregroundStyle(Paint.muted).fixedSize(horizontal: false, vertical: true)
    }
}

/// A button that shows it is at work and cannot be pressed twice.
struct WorkButton: View {
    let title: String
    var prominent = true
    let action: @MainActor () async -> Void
    @State private var working = false

    init(_ title: String, prominent: Bool = true, action: @escaping @MainActor () async -> Void) {
        self.title = title
        self.prominent = prominent
        self.action = action
    }

    var body: some View {
        let button = Button {
            guard !working else { return }
            working = true
            Task {
                await action()
                working = false
            }
        } label: {
            HStack(spacing: 6) {
                if working { ProgressView().controlSize(.small) }
                Text(title)
            }
        }
        .disabled(working)
        if prominent { button.buttonStyle(.main) } else { button.buttonStyle(.bordered) }
    }
}

/// The frame of a window over the page: a title, the contents, a way out.
struct Panel<Content: View>: View {
    let title: String
    /// One question: on a Mac the window is as tall as what it says.
    var short = false
    @ViewBuilder let content: Content
    @Environment(\.dismiss) private var dismiss
    @Environment(\.palette) private var palette

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(title).font(.title2.bold()).accessibilityAddTraits(.isHeader)
                Spacer()
                Button(L("Close")) { dismiss() }.keyboardShortcut(.cancelAction)
            }
            .padding(20)
            Divider()
            if fits { filling } else { ScrollView { filling } }
        }
        .frame(minWidth: 440, idealWidth: 520, minHeight: fits ? nil : 360, idealHeight: fits ? nil : 560)
        .fixedSize(horizontal: false, vertical: fits)
        .foregroundStyle(palette.text)
        .background(Backdrop())
    }

    private var fits: Bool {
        #if os(macOS)
        short
        #else
        false
        #endif
    }

    private var filling: some View {
        VStack(alignment: .leading, spacing: 14) { content }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(20)
    }
}

/// A name and its value, read as one by VoiceOver.
struct Line: View {
    let name: String
    let value: String
    var strong = false

    init(_ name: String, _ value: String, strong: Bool = false) {
        self.name = name
        self.value = value
        self.strong = strong
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            Text(name).foregroundStyle(Paint.muted)
            Spacer(minLength: 16)
            Text(value).fontWeight(strong ? .semibold : .regular).multilineTextAlignment(.trailing).textSelection(.enabled)
        }
        .accessibilityElement(children: .combine)
    }
}

/// A long value that is passed on: a press anywhere on it copies it whole.
struct CopyLine: View {
    let name: String
    let value: String
    @State private var copies = 0
    @State private var copied = false

    init(_ name: String, _ value: String) {
        self.name = name
        self.value = value
    }

    var body: some View {
        Button {
            Platform.copy(value)
            copies += 1
        } label: {
            VStack(alignment: .leading, spacing: 2) {
                HStack {
                    Text(name).foregroundStyle(Paint.muted)
                    Spacer(minLength: 16)
                    Label(copied ? L("Copied") : L("Copy"), systemImage: copied ? "checkmark" : "doc.on.doc")
                        .font(.caption).foregroundStyle(copied ? Paint.ok : Paint.accent)
                }
                Text(value).font(.system(.callout, design: .monospaced)).multilineTextAlignment(.leading).fixedSize(horizontal: false, vertical: true)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(name + " " + value)
        .accessibilityValue(copied ? L("Copied") : "")
        .accessibilityHint(L("Copy"))
        .accessibilityAddTraits(.isButton)
        .accessibilityAction { copies += 1; Platform.copy(value) }
        .task(id: copies) {
            guard copies > 0 else { return }
            copied = true
            try? await Task.sleep(for: .seconds(2))
            if !Task.isCancelled { copied = false }
        }
    }
}

/// What opens below its name. The whole row opens it: the system's own one
/// answers on a Mac only to a press on the small arrow.
struct RowDisclosure: DisclosureGroupStyle {
    func makeBody(configuration: Configuration) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { configuration.isExpanded.toggle() } label: {
                HStack(spacing: 8) {
                    Image(systemName: configuration.isExpanded ? "chevron.down" : "chevron.right")
                        .font(.caption.bold()).foregroundStyle(Paint.muted).frame(width: 12).accessibilityHidden(true)
                    configuration.label
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 4)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(configuration.isExpanded ? L("expanded") : L("collapsed"))
            if configuration.isExpanded { configuration.content.frame(maxWidth: .infinity, alignment: .leading) }
        }
    }
}

/// An address in groups of four, to be compared by eye, and copied whole.
struct AddressView: View {
    let address: Rules.Address

    var body: some View {
        HStack(alignment: .top) {
            Text(address.groups.joined(separator: " "))
                .font(.system(.callout, design: .monospaced))
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityLabel(address.full)
            Spacer(minLength: 8)
            CopyButton(text: address.full)
        }
    }
}

struct CopyButton: View {
    let text: String
    @State private var done = false

    var body: some View {
        Button {
            Platform.copy(text)
            done = true
            Task {
                try? await Task.sleep(for: .seconds(2))
                done = false
            }
        } label: {
            Label(done ? L("Copied") : L("Copy"), systemImage: done ? "checkmark" : "doc.on.doc")
        }
    }
}

/// A QR code drawn by the system. A text too long for one shows nothing.
struct QRCode: View {
    let text: String

    private static func picture(_ text: String) -> CGImage? {
        guard !text.isEmpty, text.utf8.count <= 2300 else { return nil }
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "L"
        guard let image = filter.outputImage else { return nil }
        return CIContext().createCGImage(image, from: image.extent)
    }

    var body: some View {
        if let picture = Self.picture(text) {
            Image(decorative: picture, scale: 1)
                .interpolation(.none)
                .resizable()
                .scaledToFit()
                .padding(10)
                .background(.white, in: RoundedRectangle(cornerRadius: 10))
                .accessibilityElement()
                .accessibilityLabel(L("QR code"))
        }
    }
}

/// A password field. The text is taken out as bytes and the field is emptied
/// at once; what the system keeps of a typed text cannot be wiped (ADR-073).
struct PasswordField: View {
    let title: String
    @Binding var text: String
    var onSubmit: () -> Void = {}

    init(_ title: String, text: Binding<String>, onSubmit: @escaping () -> Void = {}) {
        self.title = title
        _text = text
        self.onSubmit = onSubmit
    }

    var body: some View {
        SecureField(title, text: $text)
            .textFieldStyle(.themed)
            .autocorrectionDisabled()
            .onSubmit(onSubmit)
    }
}

/// Takes a secret out of a field: bytes to wipe later, and an empty field now.
@MainActor
func taken(_ field: Binding<String>) -> SecretBytes {
    let secret = SecretBytes(field.wrappedValue)
    field.wrappedValue = ""
    return secret
}

/// The rules for a new password (`password_problem` of the Slint window).
@MainActor
func problem(password: SecretBytes, again: SecretBytes, allowShort: Bool) -> String? {
    if !password.matches(again) { return L("The passwords differ") }
    if password.isEmpty { return L("Enter a password") }
    if password.count > 1024 { return L("The password is too long") }
    if !allowShort && password.characters < 12 { return L("Use at least twelve characters for the new password.") }
    return nil
}

/// The words of a wallet, in numbered columns. They cannot be selected or
/// copied, and the window that shows them is closed to screen recording.
struct WordsGrid: View {
    let words: [String]

    var body: some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 130), alignment: .leading)], alignment: .leading, spacing: 8) {
            ForEach(Array(words.enumerated()), id: \.offset) { index, word in
                HStack(spacing: 6) {
                    Text(verbatim: "\(index + 1).").foregroundStyle(Paint.muted).monospacedDigit()
                    Text(word).fontWeight(.medium)
                }
                .accessibilityElement(children: .combine)
            }
        }
        .privateScreen()
    }
}

extension View {
    /// A menu that looks like the buttons beside it. The system's own one draws
    /// its name in the colour of a light window, unseen on a dark ground.
    func menuButton() -> some View { menuStyle(.button).buttonStyle(.bordered).fixedSize() }
}
