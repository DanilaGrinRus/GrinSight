import GrinSightKit
import SwiftUI

// What the network center draws. No amount of money comes here: only counts of
// nodes, seconds between blocks and places on the outline of the land.

/// The bear in the hood, and a line from it to each of the three branches.
struct CenterScene: View {
    let states: [Center.State]
    @Environment(\.palette) private var palette

    var body: some View {
        ZStack(alignment: .top) {
            ForEach(Array(states.enumerated()), id: \.offset) { index, state in Branch(index: index, of: states.count).stroke(state.ink, lineWidth: 1.8) }
            // it is drawn in yellow alone; on a light ground the same lines are in the ink of the text
            Platform.hood.renderingMode(palette.isLight ? .template : .original).resizable().scaledToFit().frame(height: 116).padding(.top, 4).foregroundStyle(Paint.text)
        }
        .frame(height: 158)
        .frame(maxWidth: .infinity)
        .accessibilityHidden(true)
    }

    private struct Branch: Shape {
        let index: Int
        let of: Int

        func path(in box: CGRect) -> Path {
            let side = CGFloat(index) - CGFloat(of - 1) / 2
            let end = box.minX + box.width * (CGFloat(index) * 2 + 1) / CGFloat(of * 2)
            var path = Path()
            path.move(to: CGPoint(x: box.midX + side * 24, y: box.minY + 124))
            path.addCurve(to: CGPoint(x: end, y: box.maxY), control1: CGPoint(x: box.midX + side * 30, y: box.minY + 144), control2: CGPoint(x: end, y: box.minY + 130))
            return path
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
