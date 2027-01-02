import GrinSightKit
import SwiftUI

// What the network center draws. No amount of money comes here: only counts of
// nodes, seconds between blocks and places on the outline of the land.

/// The bear in the hood. It is drawn in yellow alone; on a light ground the
/// same lines are in the ink of the text.
struct CenterBear: View {
    @Environment(\.palette) private var palette

    var body: some View {
        Platform.hood.renderingMode(palette.isLight ? .template : .original).resizable().scaledToFit().frame(height: 112).foregroundStyle(Paint.text).accessibilityHidden(true)
    }
}

/// How a service did over the chosen period, as one thin line.
struct QualityStrip: View {
    let cells: [Center.Quality.Cell]
    var height: CGFloat = 8

    var body: some View {
        HStack(spacing: 0) { ForEach(Array(cells.enumerated()), id: \.offset) { _, cell in cell.ink } }
            .frame(height: height).clipShape(RoundedRectangle(cornerRadius: height / 4 + 2)).accessibilityHidden(true)
    }
}

/// The same as a row of fifteen small cells, each in the worst state of its
/// part, so that a short break is seen too.
struct QualityComb: View {
    let cells: [Center.Quality.Cell]

    private var parts: [Center.Quality.Cell] {
        let size = max(1, cells.count / 15)
        return stride(from: 0, to: cells.count, by: size).map { start in
            let part = cells[start..<min(start + size, cells.count)]
            return [.down, .checking, .up, .off].first { part.contains($0) } ?? .unseen
        }
    }

    var body: some View {
        HStack(spacing: 2) {
            ForEach(Array(parts.enumerated()), id: \.offset) { _, cell in
                if cell == .unseen { HexShape().stroke(Paint.line).frame(width: 13, height: 15) } else { cell.ink.frame(width: 13, height: 15).clipShape(HexShape()) }
            }
        }
        .accessibilityHidden(true)
    }
}

/// A small cell with a sign; its edge tells the state.
struct HiveMark: View {
    let symbol: String
    let state: Center.State
    var across: CGFloat = 42
    @Environment(\.palette) private var palette

    var body: some View {
        Image(systemName: symbol).font(.system(size: across * 0.4)).foregroundStyle(state == .off ? Paint.muted : Paint.accent)
            .frame(width: across, height: across * 1.1547)
            .background { HexShape().fill(palette.card.opacity(palette.isLight ? 1 : 0.72)).overlay(HexShape().stroke(state.ink, lineWidth: 1.25)) }
            .accessibilityHidden(true)
    }
}

/// A number in a cell of the comb and what it is about.
struct HiveFact: View {
    let value: String?
    let about: String
    var main = false
    var alert = false
    let act: @MainActor () -> Void
    @Environment(\.palette) private var palette
    @State private var hovered = false

    static let across: CGFloat = 128

    var body: some View {
        Button(action: act) {
            VStack(spacing: 3) {
                Text(value ?? "—").font(.title3.bold()).foregroundStyle(alert ? Paint.warn : Paint.text).lineLimit(1).minimumScaleFactor(0.6)
                Text(about).font(.callout).foregroundStyle(Paint.muted).multilineTextAlignment(.center).lineLimit(2).minimumScaleFactor(0.8)
            }
            .padding(.horizontal, 10)
            .frame(width: Self.across, height: Self.across * 1.1547)
            .background {
                let edge = alert ? palette.warn : main ? palette.fill : palette.hiveEdge
                HexShape().fill(palette.card.opacity(palette.isLight ? 1 : 0.72)).overlay(HexShape().stroke(edge, lineWidth: 1.25))
                    .shadow(color: edge.opacity(hovered ? 0.55 : 0.3), radius: 6)
            }
            .contentShape(HexShape())
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
        .accessibilityLabel(about + ": " + (value ?? L("No data")))
    }
}

extension Center.Quality.Cell {
    @MainActor @ViewBuilder var ink: some View {
        switch self {
        case .up: Rectangle().fill(Paint.ok)
        case .down: Rectangle().fill(Paint.warn)
        case .checking: Rectangle().fill(Paint.accent.opacity(0.55))
        case .off: Rectangle().fill(Paint.muted.opacity(0.45))
        case .unseen: Rectangle().fill(Paint.line)
        }
    }
}

/// How much of the most it is.
struct PartBar: View {
    let part: UInt64
    let of: UInt64

    var body: some View {
        GeometryReader { place in
            Capsule().fill(Paint.accent.opacity(0.75)).frame(width: max(6, place.size.width * CGFloat(part) / CGFloat(max(of, 1))), height: 10).frame(maxHeight: .infinity)
        }
        .frame(height: 20)
    }
}

/// The last intervals between blocks, each as a part of the longest.
struct PaceBars: View {
    let pace: ChainWatch.Pace

    var body: some View {
        GeometryReader { place in
            let step = place.size.width / CGFloat(max(pace.spans.count, 1))
            ForEach(Array(pace.spans.enumerated()), id: \.offset) { index, span in
                let tall = max(1, (place.size.height - 2) * CGFloat(span) / CGFloat(max(pace.longest, 1)))
                Rectangle().fill(Paint.accent.opacity(0.75)).frame(width: max(1, step - 1), height: tall)
                    .position(x: step * (CGFloat(index) + 0.5), y: place.size.height - tall / 2)
            }
        }
        .frame(height: 84)
    }
}

/// The outline of the land with the countries of the nodes on it.
struct NodesMap: View {
    let places: [ChainWatch.Place]
    let land: ChainWatch.Land

    var body: some View {
        GeometryReader { box in
            LandShape(land: land).fill(Paint.muted.opacity(0.45))
            ForEach(Array(places.enumerated()), id: \.offset) { _, place in
                let size = 11 + min(9, CGFloat(place.nodes) * 1.5)
                Circle().fill(Paint.accent).frame(width: size * 0.55, height: size * 0.55).padding(size * 0.225).background(Paint.accent.opacity(0.28), in: Circle())
                    .position(x: box.size.width * place.x, y: box.size.height * place.y)
            }
        }
        .aspectRatio(land.width / land.height, contentMode: .fit)
        .clipped()
    }

    private struct LandShape: Shape {
        let land: ChainWatch.Land

        func path(in box: CGRect) -> Path {
            var path = Path()
            for figure in land.figures {
                path.addLines(figure.map { CGPoint(x: box.minX + box.width * $0.x / land.width, y: box.minY + box.height * $0.y / land.height) })
                path.closeSubpath()
            }
            return path
        }
    }
}
