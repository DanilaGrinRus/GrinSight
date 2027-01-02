import SwiftUI

/// The signs of the cells, drawn from the sides of a cell. The same lines as in
/// the other window (`ui/app/ui/hive.slint`), on a square of 24.
enum HiveSign: String {
    case send = "M 12 14.6 V 2.6 M 7 7.6 L 12 2.6 L 17 7.6 M 3.6 11.4 V 15.7 Q 3.6 16.7 4.5 17.2 L 11.1 20.9 Q 12 21.4 12.9 20.9 L 19.5 17.2 Q 20.4 16.7 20.4 15.7 V 11.4"
    case receive = "M 12 2.6 V 14.6 M 7 9.6 L 12 14.6 L 17 9.6 M 3.6 11.4 V 15.7 Q 3.6 16.7 4.5 17.2 L 11.1 20.9 Q 12 21.4 12.9 20.9 L 19.5 17.2 Q 20.4 16.7 20.4 15.7 V 11.4"
    case request = "M 4.4 4.3 Q 4.4 2.6 6.1 2.6 L 17.9 2.6 Q 19.6 2.6 19.6 4.3 L 19.6 15.3 Q 19.6 17 18.13 17.85 L 13.47 20.55 Q 12 21.4 10.53 20.55 L 5.87 17.85 Q 4.4 17 4.4 15.3 Z M 8.6 7.6 H 15.4 M 8.6 12 H 15.4"
    case people = "M 7.95 3.35 Q 8.9 2.8 9.85 3.35 L 11.76 4.45 Q 12.71 5 12.71 6.1 L 12.71 8.3 Q 12.71 9.4 11.76 9.95 L 9.85 11.05 Q 8.9 11.6 7.95 11.05 L 6.04 9.95 Q 5.09 9.4 5.09 8.3 L 5.09 6.1 Q 5.09 5 6.04 4.45 Z M 2.6 20.8 L 2.6 18.4 Q 2.6 16.9 3.96 16.27 L 7.54 14.63 Q 8.9 14 10.26 14.63 L 13.84 16.27 Q 15.2 16.9 15.2 18.4 L 15.2 20.8 M 15.4 3.2 L 17.94 4.65 Q 18.9 5.2 18.9 6.3 L 18.9 8.1 Q 18.9 9.2 17.94 9.75 L 15.4 11.2 M 18 14.9 L 20.06 15.93 Q 21.4 16.6 21.4 18.1 L 21.4 20.8"
    case history = "M 10.53 3.15 Q 12 2.3 13.47 3.15 L 18.93 6.3 Q 20.4 7.15 20.4 8.85 L 20.4 15.15 Q 20.4 16.85 18.93 17.7 L 13.47 20.85 Q 12 21.7 10.53 20.85 L 5.07 17.7 Q 3.6 16.85 3.6 15.15 L 3.6 8.85 Q 3.6 7.15 5.07 6.3 Z M 12 7 V 12.4 L 15.6 14.5"
    case retry = "M 20 12 Q 20 4 12 4 Q 6.5 4 4.6 9 M 4 4 V 9 H 9 M 4 12 Q 4 20 12 20 Q 17.5 20 19.4 15 M 20 20 V 15 H 15"
    case pulse = "M 2 12 H 7 L 10 4 L 14 20 L 17 12 H 22"
    case caution = "M 12 3 L 22 21 H 2 Z M 12 9 V 14 M 12 17 V 17.2"
    case nodes = "M 3 4 H 21 V 10 H 3 Z M 3 14 H 21 V 20 H 3 Z M 6 7 H 7 M 6 17 H 7"
    case chain = "M 8.5 2.5 L 14 5.7 V 12 L 8.5 15.2 L 3 12 V 5.7 Z M 15.5 8.8 L 21 12 V 18.3 L 15.5 21.5 L 10 18.3 V 12 Z"
    case shield = "M 12 3 L 19 6 V 12 Q 19 18 12 21 Q 5 18 5 12 V 6 Z M 9 12 L 11 14 L 15 10"
    case create = "M 12 5 V 19 M 5 12 H 19"
    case done = "M 4.5 12.5 L 9.8 17.8 L 19.5 7"
    case back = "M 19.5 12 H 4.8 M 11 5.6 L 4.6 12 L 11 18.4"
    case words = "M 4 5 H 20 V 19 H 4 Z M 7.5 9 H 10.5 M 13.5 9 H 16.5 M 7.5 12 H 10.5 M 13.5 12 H 16.5 M 7.5 15 H 10.5 M 13.5 15 H 16.5"
    case paste = "M 8.5 4.2 H 6.1 Q 4.4 4.2 4.4 5.9 V 15.3 Q 4.4 17 5.87 17.85 L 10.53 20.55 Q 12 21.4 13.47 20.55 L 18.13 17.85 Q 19.6 17 19.6 15.3 V 5.9 Q 19.6 4.2 17.9 4.2 H 15.5 M 8.6 2.6 H 15.4 V 6 H 8.6 Z M 12 9 V 14.6 M 9.4 12.2 L 12 14.8 L 14.6 12.2"
}

/// Lines of a sign: M, L, H, V, Q and Z, all in whole coordinates.
struct SignShape: Shape {
    let sign: HiveSign

    func path(in box: CGRect) -> Path {
        var path = Path()
        var command: Substring = ""
        var numbers: [CGFloat] = []
        var at = CGPoint.zero
        func place(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: box.minX + x / 24 * box.width, y: box.minY + y / 24 * box.height) }
        for word in sign.rawValue.split(separator: " ") {
            guard let number = Double(word) else {
                command = word
                numbers = []
                if word == "Z" { path.closeSubpath() }
                continue
            }
            numbers.append(CGFloat(number))
            switch (command, numbers.count) {
            case ("H", 1): at.x = numbers[0]
            case ("V", 1): at.y = numbers[0]
            case ("M", 2), ("L", 2): at = CGPoint(x: numbers[0], y: numbers[1])
            case ("Q", 4):
                at = CGPoint(x: numbers[2], y: numbers[3])
                path.addQuadCurve(to: place(at.x, at.y), control: place(numbers[0], numbers[1]))
                numbers = []
                continue
            default: continue
            }
            if command == "M" { path.move(to: place(at.x, at.y)) } else { path.addLine(to: place(at.x, at.y)) }
            numbers = []
        }
        return path
    }
}

/// A cell that stands on its point, the corners rounded.
struct HexShape: Shape {
    func path(in box: CGRect) -> Path {
        guard box.width > 0, box.height > 0 else { return Path() }
        let corners = [CGPoint(x: box.midX, y: box.minY), CGPoint(x: box.maxX, y: box.minY + box.height / 4), CGPoint(x: box.maxX, y: box.maxY - box.height / 4),
                       CGPoint(x: box.midX, y: box.maxY), CGPoint(x: box.minX, y: box.maxY - box.height / 4), CGPoint(x: box.minX, y: box.minY + box.height / 4)]
        var path = Path()
        path.move(to: CGPoint(x: box.maxX, y: box.midY))
        for step in 0..<6 { path.addArc(tangent1End: corners[(step + 2) % 6], tangent2End: corners[(step + 3) % 6], radius: box.width * 0.13) }
        path.closeSubpath()
        return path
    }
}

/// What is done most, as a cell with a sign and a word. One of them is filled.
struct HiveCell: View {
    /// The width of a cell; it is as much higher as a cell is.
    static let across: CGFloat = 112
    static let tall = across * 1.1547
    static let gap: CGFloat = 7

    let text: String
    let sign: HiveSign
    var main = false
    /// The other colour of the edge.
    var second = false
    var count = 0
    let act: @MainActor () -> Void
    @Environment(\.palette) private var palette
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        Button(action: act) {
            VStack(spacing: 7) {
                SignShape(sign: sign).stroke(style: StrokeStyle(lineWidth: 3.4, lineCap: .round, lineJoin: .round)).frame(width: 44, height: 44).accessibilityHidden(true)
                    .foregroundStyle(!isEnabled ? palette.disabled : main ? palette.onFill : palette.accent)
                Text(text).font(.callout.weight(.semibold)).multilineTextAlignment(.center).lineLimit(2).minimumScaleFactor(0.75)
                    .padding(.horizontal, 10)
            }
        }
        .buttonStyle(HiveStyle(main: main, second: second))
        .overlay(alignment: .topTrailing) {
            if count > 0 {
                Text(verbatim: count > 99 ? "99+" : String(count)).font(.caption.bold()).foregroundStyle(.white)
                    .padding(.horizontal, 6).padding(.vertical, 2).background(Color(red: 0.82, green: 0.2, blue: 0.24), in: Capsule())
                    .offset(x: -14, y: 16).accessibilityHidden(true)
            }
        }
        .accessibilityLabel(count > 0 ? text + " · " + String(count) : text)
    }
}

/// What a whole page is for, as its main cell, and the way back beside it.
struct FormCells: View {
    let text: String
    let busyText: String
    let sign: HiveSign
    let busy: Bool
    let go: @MainActor () async -> Void
    let back: @MainActor () -> Void
    @State private var working = false

    var body: some View {
        HStack(spacing: HiveCell.gap) {
            HiveCell(text: working || busy ? busyText : text, sign: sign, main: true) {
                guard !working else { return }
                working = true
                Task {
                    await go()
                    working = false
                }
            }
            .disabled(working || busy)
            HiveCell(text: L("Back"), sign: .back) { back() }.disabled(busy)
        }
        .padding(.vertical, 6)
    }
}

/// A step in a small cell: its number, or a tick when it is done.
struct HiveStep: View {
    let number: Int
    let done: Bool
    let next: Bool
    @Environment(\.palette) private var palette

    var body: some View {
        let edge = done ? palette.ok : next ? palette.fill : palette.hiveEdge
        Group {
            if done {
                SignShape(sign: .done).stroke(palette.ok, style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round)).frame(width: 15, height: 15)
            } else {
                Text(verbatim: String(number)).font(.callout.weight(.semibold)).foregroundStyle(palette.text)
            }
        }
        .frame(width: 34, height: 34 * 1.1547)
        .background {
            HexShape().fill(palette.card.opacity(palette.isLight ? 1 : 0.72)).overlay(HexShape().stroke(edge, lineWidth: 1.25))
                .shadow(color: edge.opacity(0.3), radius: 4)
        }
        .accessibilityHidden(true)
    }
}

private struct HiveStyle: ButtonStyle {
    let main: Bool
    let second: Bool

    func makeBody(configuration: Configuration) -> some View { HiveFace(configuration: configuration, main: main, second: second) }
}

private struct HiveFace: View {
    let configuration: ButtonStyleConfiguration
    let main: Bool
    let second: Bool
    @Environment(\.palette) private var palette
    @Environment(\.isEnabled) private var isEnabled
    @State private var hovered = false

    var body: some View {
        let filled = main && isEnabled
        let edge = !isEnabled ? palette.line : filled ? palette.fill : second ? palette.hiveSecond : palette.hiveEdge
        configuration.label
            .foregroundStyle(!isEnabled ? palette.disabled : filled ? palette.onFill : palette.text)
            .frame(width: HiveCell.across, height: HiveCell.tall)
            .background {
                HexShape().fill(filled ? palette.fill : palette.card.opacity(palette.isLight ? 1 : 0.72))
                    .overlay(HexShape().fill(LinearGradient(colors: [.white.opacity(filled ? 0.24 : 0.07), .black.opacity(palette.isLight ? 0.05 : 0.16)], startPoint: .top, endPoint: .bottom)))
                    .overlay(HexShape().stroke(edge, lineWidth: 1.25))
                    .brightness(hovered && isEnabled ? 0.06 : 0)
                    .shadow(color: edge.opacity(!isEnabled ? 0 : filled ? 0.55 : hovered ? 0.55 : 0.3), radius: filled ? 10 : 6)
            }
            .contentShape(HexShape())
            .offset(y: configuration.isPressed ? 2 : 0)
            .onHover { hovered = $0 }
    }
}

/// Two rows of three, the lower one between the cells of the upper.
struct HiveRows<Upper: View, Lower: View>: View {
    var across = HiveCell.across
    @ViewBuilder let upper: Upper
    @ViewBuilder let lower: Lower

    var body: some View {
        VStack(alignment: .leading, spacing: HiveCell.gap - across * 1.1547 / 4) {
            HStack(spacing: HiveCell.gap) { upper }
            HStack(spacing: HiveCell.gap) { lower }.padding(.leading, (across + HiveCell.gap) / 2)
        }
        .padding(.vertical, 6)
    }
}

/// Large panes behind the page, hardly seen.
struct HivePanes: View {
    @Environment(\.palette) private var palette

    var body: some View {
        GeometryReader { place in
            let across = min(max(place.size.width, place.size.height) * 0.3, 420)
            ForEach(Array([(1.02, 0.5, 1.0), (0.84, 0.94, 1.0), (0.62, -0.02, 0.62), (0.02, 0.8, 0.5)].enumerated()), id: \.offset) { _, pane in
                HexShape().fill(LinearGradient(colors: [palette.hivePane.opacity(palette.isLight ? 0.10 : 0.07), .clear], startPoint: .top, endPoint: .bottom))
                    .overlay(HexShape().stroke(palette.hivePane.opacity(palette.isLight ? 0.28 : 0.13), lineWidth: 1.25))
                    .frame(width: across * pane.2, height: across * pane.2 * 1.1547)
                    .position(x: place.size.width * pane.0, y: place.size.height * pane.1)
            }
        }
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}
