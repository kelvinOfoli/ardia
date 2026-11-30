import XCTest
@testable import ArdiaUpdaterCore

final class LittlePlacementReportTests: XCTestCase {
  let external = LittlePlacementReport.Screen(id: "5C1A0B2E-0000-4000-8000-000000000001", scale: 1)
  let retina = LittlePlacementReport.Screen(id: "5C1A0B2E-0000-4000-8000-000000000002", scale: 2)

  func testTheSameScreenIsInfo() {
    let report = LittlePlacementReport(pointer: external, placed: external, screenCount: 2, matches: true)
    XCTAssertEqual(report.level, .info)
    XCTAssertEqual(
      report.line,
      "[littleArdia] window placed (info) pointerScreen=5C1A0B2E-0000-4000-8000-000000000001 pointerScale=1 placedScreen=5C1A0B2E-0000-4000-8000-000000000001 placedScale=1 screens=2 match=true"
    )
  }

  func testAWindowOnTheRetinaScreenForAPointerOnTheExternalOneIsAWarning() {
    let report = LittlePlacementReport(pointer: external, placed: retina, screenCount: 2, matches: false)
    XCTAssertEqual(report.level, .warning)
    XCTAssertEqual(
      report.line,
      "[littleArdia] window placed (warning) pointerScreen=5C1A0B2E-0000-4000-8000-000000000001 pointerScale=1 placedScreen=5C1A0B2E-0000-4000-8000-000000000002 placedScale=2 screens=2 match=false"
    )
  }

  func testEveryFieldIsInTheLine() {
    let line = LittlePlacementReport(pointer: external, placed: retina, screenCount: 3, matches: false).line
    for field in ["pointerScreen=", "pointerScale=", "placedScreen=", "placedScale=", "screens=3", "match=false"] {
      XCTAssertTrue(line.contains(field), field)
    }
  }

  func testAScreenWithoutAnIdOrAPointerOutsideEveryScreenIsNamed() {
    let anonymous = LittlePlacementReport.Screen(id: nil, scale: 2)
    let report = LittlePlacementReport(pointer: nil, placed: anonymous, screenCount: 1, matches: false)
    XCTAssertEqual(report.level, .warning)
    XCTAssertEqual(
      report.line,
      "[littleArdia] window placed (warning) pointerScreen=none pointerScale=none placedScreen=unknown placedScale=2 screens=1 match=false"
    )
  }

  func testAFractionalScaleKeepsItsFraction() {
    let scaled = LittlePlacementReport.Screen(id: "A", scale: 1.5)
    XCTAssertTrue(LittlePlacementReport(pointer: scaled, placed: scaled, screenCount: 1, matches: true).line.contains("pointerScale=1.5 "))
  }

  func testTheLineCarriesNothingAboutThePage() {
    let line = LittlePlacementReport(pointer: external, placed: retina, screenCount: 2, matches: false).line
    for word in ["url", "http", "title", "://"] {
      XCTAssertFalse(line.lowercased().contains(word), word)
    }
  }
}
