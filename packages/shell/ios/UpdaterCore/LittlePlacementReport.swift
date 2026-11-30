import Foundation

struct LittlePlacementReport: Equatable {
  struct Screen: Equatable {
    var id: String?
    var scale: Double
  }

  enum Level: String {
    case info
    case warning
  }

  let pointer: Screen?
  let placed: Screen?
  let screenCount: Int
  let matches: Bool

  var level: Level { matches ? .info : .warning }

  var line: String {
    [
      "[littleArdia] window placed (\(level.rawValue))",
      "pointerScreen=\(Self.id(pointer))",
      "pointerScale=\(Self.scale(pointer))",
      "placedScreen=\(Self.id(placed))",
      "placedScale=\(Self.scale(placed))",
      "screens=\(screenCount)",
      "match=\(matches)",
    ].joined(separator: " ")
  }

  private static func id(_ screen: Screen?) -> String {
    guard let screen else { return "none" }
    return screen.id ?? "unknown"
  }

  private static func scale(_ screen: Screen?) -> String {
    guard let screen else { return "none" }
    return String(format: "%g", screen.scale)
  }
}
