@testable import PhoneLaunchLook
import XCTest

final class WebKitWarmUpGateTests: XCTestCase {
  func testAForegroundLaunchQueuesOnceAndStartsWhenTheQueuedTurnRuns() {
    var gate = WebKitWarmUpGate()
    XCTAssertTrue(gate.queue())
    XCTAssertFalse(gate.queue())
    XCTAssertTrue(gate.run(inBackground: false))
    XCTAssertEqual(gate.phase, .started)
    XCTAssertFalse(gate.run(inBackground: false))
  }

  func testTheAppInTheBackgroundWhenTheQueuedTurnRunsDeclinesTheWarmUp() {
    var gate = WebKitWarmUpGate()
    XCTAssertTrue(gate.queue())
    XCTAssertFalse(gate.run(inBackground: true))
    XCTAssertEqual(gate.phase, .declined)
  }

  func testLeavingTheForegroundBeforeTheQueuedTurnRunsDeclinesItEvenIfTheAppIsBackByThen() {
    var gate = WebKitWarmUpGate()
    XCTAssertTrue(gate.queue())
    XCTAssertFalse(gate.leftForeground())
    XCTAssertFalse(gate.run(inBackground: false))
    XCTAssertEqual(gate.phase, .declined)
  }

  func testLeavingTheForegroundAfterTheStartEndsTheWarmUpOnce() {
    var gate = WebKitWarmUpGate()
    XCTAssertTrue(gate.queue())
    XCTAssertTrue(gate.run(inBackground: false))
    XCTAssertTrue(gate.leftForeground())
    XCTAssertEqual(gate.phase, .ended)
    XCTAssertFalse(gate.leftForeground())
  }

  func testATimerEndAfterTheStartIsFinal() {
    var gate = WebKitWarmUpGate()
    XCTAssertTrue(gate.queue())
    XCTAssertTrue(gate.run(inBackground: false))
    XCTAssertTrue(gate.lifetimeEnded())
    XCTAssertFalse(gate.leftForeground())
    XCTAssertFalse(gate.queue())
  }
}
