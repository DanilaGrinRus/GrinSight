import Foundation

// Places on a drawing: the one part of the network center that counts in
// fractions. No money comes here.

extension ChainWatch {
    public struct Place: Sendable, Equatable {
        public let name: String
        public let nodes: UInt64
        /// Parts of the width and the height of the drawing.
        public let x: Double
        public let y: Double
    }

    /// The outline of the land the countries are put on.
    public struct Land: Sendable, Equatable {
        public struct Point: Sendable, Equatable {
            public let x: Double
            public let y: Double
        }

        public let width: Double
        public let height: Double
        /// Closed figures, in the numbers of `width` and `height`.
        public let figures: [[Point]]

        init(width: Double, height: Double, path: String) {
            self.width = width
            self.height = height
            figures = Self.figures(path)
        }

        /// The outline is written with four commands only: `M` to a place, `l`
        /// by so much, `v` down by so much, `z` closes the figure.
        static func figures(_ path: String) -> [[Point]] {
            var figures: [[Point]] = []
            var figure: [Point] = []
            var command: Character = " "
            var numbers: [Double] = []
            var text = ""
            func take() {
                guard let number = Double(text.hasPrefix("-.") ? "-0" + text.dropFirst() : text.hasPrefix(".") ? "0" + text : text) else { return text = "" }
                text = ""
                numbers.append(number)
                let last = figure.last ?? Point(x: 0, y: 0)
                switch (command, numbers.count) {
                case ("M", 2): figure = [Point(x: numbers[0], y: numbers[1])]
                case ("l", 2): figure.append(Point(x: last.x + numbers[0], y: last.y + numbers[1]))
                case ("v", 1): figure.append(Point(x: last.x, y: last.y + numbers[0]))
                default: return
                }
                numbers = []
            }
            for sign in path {
                switch sign {
                case "0"..."9", ".": text.append(sign)
                case "-":
                    take()
                    text = "-"
                case "M", "l", "v", "z":
                    take()
                    command = sign
                    numbers = []
                    if sign == "z", figure.count > 2 { figures.append(figure) }
                default: take()
                }
            }
            return figures
        }
    }

    public static let land: Land? = {
        guard let read = try? Rules.call("center.land"), let path = read["path"].filled, let width = read["width"].real, let height = read["height"].real,
              width > 0, height > 0 else { return nil }
        return Land(width: width, height: height, path: path)
    }()
}
