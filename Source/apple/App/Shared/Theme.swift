import GrinSightKit
import SwiftUI

/// The four themes, with the colours of the Slint window. The owner chooses
/// one; nothing changes it by the time of day or by the system.
enum Tint: String, CaseIterable, Identifiable {
    case aurora, forest, day, honey
    var id: String { rawValue }

    /// By the words both windows save, those of earlier versions too.
    init(saved settings: [String: String]) {
        self = Tint(rawValue: Rules.theme(settings)) ?? .aurora
    }

    @MainActor var title: String {
        switch self {
        case .aurora: return L("Aurora")
        case .forest: return L("Forest")
        case .day: return L("Day")
        case .honey: return L("B/W and Honey")
        }
    }
}

struct Palette: Sendable {
    let isLight: Bool
    let bg, card, line, strong, text, muted, accent, low, high, disabled: Color
    /// The main button: its fill and its words.
    let fill, onFill: Color
    let ok, warn, failure: Color
    /// The cells: their edges and the panes of the page.
    let hiveEdge, hiveSecond, hivePane: Color
    /// The middle of the page behind the cards.
    let backdrop: [Gradient.Stop]
    let swatch: [Gradient.Stop]

    private static func hex(_ value: UInt32) -> Color {
        Color(.sRGB, red: Double(value >> 16 & 0xFF) / 255, green: Double(value >> 8 & 0xFF) / 255, blue: Double(value & 0xFF) / 255)
    }

    private static func stops(_ colors: [(UInt32, CGFloat)]) -> [Gradient.Stop] { colors.map { Gradient.Stop(color: hex($0.0), location: $0.1) } }

    private init(bg: UInt32, card: UInt32, line: UInt32, strong: UInt32, text: UInt32, muted: UInt32, accent: UInt32, ink: UInt32, low: UInt32, high: UInt32, disabled: UInt32,
                 light: Bool = false, button: UInt32? = nil, hive: (UInt32, UInt32, UInt32), backdrop: [(UInt32, CGFloat)]? = nil, swatch: [(UInt32, CGFloat)]? = nil) {
        isLight = light
        self.bg = Self.hex(bg)
        self.card = Self.hex(card)
        self.line = Self.hex(line)
        self.strong = Self.hex(strong)
        self.text = Self.hex(text)
        self.muted = Self.hex(muted)
        self.accent = Self.hex(accent)
        self.low = Self.hex(low)
        self.high = Self.hex(high)
        self.disabled = Self.hex(disabled)
        fill = Self.hex(light ? 0xF99D1B : button ?? accent)
        onFill = Self.hex(light ? 0x0B2F40 : ink)
        // the colours of a state are the same in every dark theme
        ok = Self.hex(light ? 0x0A6E44 : 0x3DDC97)
        warn = Self.hex(light ? 0xA84400 : 0xFF8A3D)
        failure = Self.hex(light ? 0xB3262F : 0xFF9A9E)
        hiveEdge = Self.hex(hive.0)
        hiveSecond = Self.hex(hive.1)
        hivePane = Self.hex(hive.2)
        self.backdrop = Self.stops(backdrop ?? [(low, 0), (bg, 0.4), (bg, 0.65), (high, 1)])
        self.swatch = Self.stops(swatch ?? [(low, 0), (card, 0.35), (accent, 1)])
    }

    static let aurora = Palette(bg: 0x0E1723, card: 0x192536, line: 0x3A4B61, strong: 0x748BA6, text: 0xF4F7FF, muted: 0xBECDE0, accent: 0xFFC61A, ink: 0x1A1300,
                                low: 0x10433F, high: 0x473368, disabled: 0x6C798B, hive: (0x8D7A45, 0x3FA57C, 0xB9D3EA),
                                backdrop: [(0x10433F, 0), (0x11353A, 0.18), (0x101E2E, 0.43), (0x151A2C, 0.61), (0x2D2549, 0.83), (0x473368, 1)],
                                swatch: [(0x26CFAA, 0), (0x4C9CBB, 0.42), (0x9772F1, 0.78), (0xC4A3FF, 1)])
    static let forest = Palette(bg: 0x0A1F15, card: 0x113021, line: 0x28543B, strong: 0x57996F, text: 0xF3F7EE, muted: 0xA8C6B1, accent: 0xA9D68C, ink: 0x0B2110,
                                low: 0x0F3D2B, high: 0x194525, disabled: 0x678A74, button: 0x7CC576, hive: (0x57996F, 0xA9D68C, 0xBFE3C8))
    static let day = Palette(bg: 0xF5ECC2, card: 0xFFFAF0, line: 0xDCCF9F, strong: 0x8A7F5A, text: 0x0B2F40, muted: 0x4D6069, accent: 0x064F6E, ink: 0xFFFAF0,
                             low: 0xEFE3AD, high: 0xFBDCA8, disabled: 0x717C7E, light: true, hive: (0xB9A468, 0x4D8F80, 0xA08A4C))
    static let honey = Palette(bg: 0x0E0F10, card: 0x1B1C1E, line: 0x303236, strong: 0x4D5055, text: 0xF5F6F7, muted: 0xADB0B5, accent: 0xFFBF32, ink: 0x211500,
                               low: 0x1D180E, high: 0x2A2212, disabled: 0x4D4E51, hive: (0x86703A, 0x7D8187, 0xE2D3AE))

    static func of(_ tint: Tint) -> Palette {
        switch tint {
        case .aurora: return aurora
        case .forest: return forest
        case .day: return day
        case .honey: return honey
        }
    }
}

private struct PaletteKey: EnvironmentKey {
    static let defaultValue = Palette.aurora
}

extension EnvironmentValues {
    var palette: Palette {
        get { self[PaletteKey.self] }
        set { self[PaletteKey.self] = newValue }
    }
}

/// A colour by what it is for. Which one that is, the chosen theme says.
enum Paint: ShapeStyle {
    case text, muted, accent, card, line, soft, mine, ok, warn, failure

    func resolve(in environment: EnvironmentValues) -> Color {
        let palette = environment.palette
        switch self {
        case .text: return palette.text
        case .muted: return palette.muted
        case .accent: return palette.accent
        case .card: return palette.card
        case .line: return palette.line
        case .soft: return palette.accent.opacity(0.12)
        // what the owner said, in a conversation
        case .mine: return palette.accent.opacity(palette.isLight ? 0.16 : 0.2)
        case .ok: return palette.ok
        case .warn: return palette.warn
        case .failure: return palette.failure
        }
    }
}

/// A cell of the honeycomb, as on the sign of the wallet: a point at each side,
/// the corners a little rounded.
struct CellShape: Shape {
    func path(in box: CGRect) -> Path {
        guard box.width > 0, box.height > 0 else { return Path() }
        let tip = min(14, box.height * 0.2887, box.width / 2)
        let soft = min(4, box.height * 0.1)
        let corners = [CGPoint(x: box.minX + tip, y: box.minY), CGPoint(x: box.maxX - tip, y: box.minY), CGPoint(x: box.maxX, y: box.midY),
                       CGPoint(x: box.maxX - tip, y: box.maxY), CGPoint(x: box.minX + tip, y: box.maxY), CGPoint(x: box.minX, y: box.midY)]
        var path = Path()
        path.move(to: CGPoint(x: box.midX, y: box.minY))
        for (number, corner) in corners.enumerated().dropFirst() {
            path.addArc(tangent1End: corner, tangent2End: corners[(number + 1) % corners.count], radius: soft)
        }
        path.addArc(tangent1End: corners[0], tangent2End: corners[1], radius: soft)
        path.closeSubpath()
        return path
    }
}

/// Whether a thing stands in a card. A button there is not the main one of its page.
private struct InCardKey: EnvironmentKey { static let defaultValue = false }

extension EnvironmentValues {
    var isInCard: Bool {
        get { self[InCardKey.self] }
        set { self[InCardKey.self] = newValue }
    }
}

/// What a page is for is done by one cell of the honeycomb; in a card the same
/// button is rounded like the card, so that a page does not show several cells.
struct MainButtonStyle: ButtonStyle {
    @Environment(\.palette) private var palette
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.controlSize) private var size
    @Environment(\.isInCard) private var isInCard

    func makeBody(configuration: Configuration) -> some View {
        let shape = isInCard ? AnyShape(RoundedRectangle(cornerRadius: 10)) : AnyShape(CellShape())
        configuration.label
            .fontWeight(.semibold)
            .foregroundStyle(isEnabled ? palette.onFill : palette.disabled)
            .padding(.horizontal, (size == .large ? 18 : 12) + (isInCard ? 0 : 5))
            .padding(.vertical, size == .large ? 9 : 5)
            .background(isEnabled ? palette.fill : palette.card, in: shape)
            .opacity(configuration.isPressed ? 0.8 : 1)
            .contentShape(shape)
    }
}

extension ButtonStyle where Self == MainButtonStyle {
    static var main: MainButtonStyle { MainButtonStyle() }
}

/// The page behind the cards, from corner to corner.
struct Backdrop: View {
    @Environment(\.palette) private var palette

    var body: some View {
        LinearGradient(stops: palette.backdrop, startPoint: .bottomLeading, endPoint: .topTrailing).overlay(HivePanes()).clipped().ignoresSafeArea()
    }
}

extension View {
    /// A form of settings: its page is the one of the theme.
    func themedForm() -> some View { formStyle(.grouped).scrollContentBackground(.hidden).background(Backdrop()) }

    /// A thing of its own on the page.
    func carded(radius: CGFloat = 12) -> some View {
        environment(\.isInCard, true)
            .background(Paint.card, in: RoundedRectangle(cornerRadius: radius)).overlay(RoundedRectangle(cornerRadius: radius).strokeBorder(Paint.line))
    }

    /// The whole window in one theme, whatever the system has.
    func themed(_ tint: Tint) -> some View {
        let palette = Palette.of(tint)
        return foregroundStyle(palette.text)
            .tint(palette.accent)
            .buttonBorderShape(.roundedRectangle(radius: 10))
            .disclosureGroupStyle(RowDisclosure())
            .environment(\.palette, palette)
            .preferredColorScheme(palette.isLight ? .light : .dark)
    }
}

/// The four themes as they look.
struct ThemePicker: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        HStack(alignment: .top, spacing: 14) {
            ForEach(Tint.allCases) { tint in
                let chosen = model.tint == tint
                Button { model.save(tint: tint) } label: {
                    VStack(spacing: 6) {
                        RoundedRectangle(cornerRadius: 10)
                            .fill(LinearGradient(stops: Palette.of(tint).swatch, startPoint: .bottomLeading, endPoint: .topTrailing))
                            .frame(width: 84, height: 48)
                            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(chosen ? Paint.accent : Paint.line, lineWidth: chosen ? 3 : 1))
                        Text(tint.title).font(.caption).multilineTextAlignment(.center).frame(width: 90)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(tint.title)
                .accessibilityAddTraits(chosen ? .isSelected : [])
            }
        }
    }
}

/// A field to type in, in the colours of the theme.
struct ThemedField: TextFieldStyle {
    func _body(configuration: TextField<Self._Label>) -> some View {
        configuration.textFieldStyle(.plain)
            .padding(.horizontal, 10).padding(.vertical, 7)
            .background(Paint.card, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Paint.line))
    }
}

extension TextFieldStyle where Self == ThemedField {
    static var themed: ThemedField { ThemedField() }
}
