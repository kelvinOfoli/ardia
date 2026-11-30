import Foundation

struct WebKitWarmUpGate: Equatable {
  enum Phase: Equatable {
    case idle
    case queued
    case declined
    case started
    case ended
  }

  private(set) var phase: Phase = .idle

  mutating func queue() -> Bool {
    guard phase == .idle else { return false }
    phase = .queued
    return true
  }

  mutating func run(inBackground: Bool) -> Bool {
    guard phase == .queued else { return false }
    phase = inBackground ? .declined : .started
    return phase == .started
  }

  mutating func leftForeground() -> Bool {
    switch phase {
    case .queued:
      phase = .declined
      return false
    case .started:
      phase = .ended
      return true
    case .idle, .declined, .ended:
      return false
    }
  }

  mutating func lifetimeEnded() -> Bool {
    guard phase == .started else { return false }
    phase = .ended
    return true
  }
}
