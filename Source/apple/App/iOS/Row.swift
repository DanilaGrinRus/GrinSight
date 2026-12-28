import SwiftUI

/// A row of buttons and short texts. What does not fit goes on in the next
/// line; what is wider than the screen gets a line of its own. On a Mac the
/// same name is an `HStack`.
struct Row<Content: View>: View {
    private let flow: Flow
    private let content: Content

    init(alignment: VerticalAlignment = .center, spacing: Int = 8, @ViewBuilder content: () -> Content) {
        flow = Flow(spacing: spacing)
        self.content = content()
    }

    var body: some View { flow { content } }
}

/// The empty place of a row: it takes what is left, or ends the line.
struct Gap: View {
    var body: some View { Color.clear.frame(width: 0, height: 0).accessibilityHidden(true).layoutValue(key: IsGap.self, value: true) }
}

private struct IsGap: LayoutValueKey {
    static let defaultValue = false
}

private struct Flow: Layout {
    let spacing: Int

    private struct Strip {
        var items: [(index: Int, size: CGSize)] = []
        var size = CGSize.zero

        mutating func add(_ index: Int, _ item: CGSize, after gap: CGSize) {
            size.width += item.width + (items.isEmpty ? 0 : gap.width)
            size.height = max(size.height, item.height)
            items.append((index, item))
        }
    }

    private var gap: CGSize { CGSize(width: spacing, height: spacing) }

    private func lines(in room: CGSize, _ subviews: Subviews) -> [Strip] {
        let wanted = subviews.map { $0.sizeThatFits(.unspecified) }
        var one = Strip()
        for (index, size) in wanted.enumerated() { one.add(index, size, after: gap) }
        // half a point: the room may be the very width asked for, rounded
        if one.size.width <= room.width + 0.5 { return [one] }

        var strips: [Strip] = []
        var line = Strip()
        for (index, size) in wanted.enumerated() {
            let isGap = subviews[index][IsGap.self]
            let fitted = size.width <= room.width ? size : subviews[index].sizeThatFits(ProposedViewSize(width: room.width, height: nil))
            if !line.items.isEmpty, isGap || line.size.width + gap.width + fitted.width > room.width {
                strips.append(line)
                line = Strip()
            }
            if !isGap { line.add(index, fitted, after: gap) }
        }
        if !line.items.isEmpty { strips.append(line) }
        return strips
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        // without a width asked for: everything in one line
        let room = proposal.replacingUnspecifiedDimensions(by: CGSize(width: 100_000, height: 0))
        var size = CGSize.zero
        for (index, line) in self.lines(in: room, subviews).enumerated() {
            size.width = max(size.width, line.size.width)
            size.height += line.size.height + (index == 0 ? 0 : gap.height)
        }
        // a row with a gap reaches from edge to edge
        if proposal.width != nil, room.width.isFinite, subviews.contains(where: { $0[IsGap.self] }) { size.width = max(size.width, room.width) }
        return size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var top = bounds.minY
        for line in self.lines(in: bounds.size, subviews) {
            var left = bounds.minX
            // the first gap takes all of it
            var spare = max(0, bounds.width - line.size.width)
            for item in line.items {
                let place = CGPoint(x: left, y: top + (line.size.height - item.size.height) / 2)
                subviews[item.index].place(at: place, anchor: .topLeading, proposal: ProposedViewSize(item.size))
                left += item.size.width + gap.width
                if subviews[item.index][IsGap.self] {
                    left += spare
                    spare = 0
                }
            }
            top += line.size.height + gap.height
        }
    }
}
