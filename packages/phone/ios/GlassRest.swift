import ArdiaDesign
import QuartzCore
import UIKit
import WebKit

@MainActor
final class GlassRest {
  private(set) var isResting = false
  private(set) var surfaces: Set<ObjectIdentifier> = []
  private(set) var privately = false
  private(set) var consentWindow: Int?
  private var counter = GlassDoze()
  private var timer: Timer?
  private var watches: [NSKeyValueObservation] = []
  private var started: CFTimeInterval = 0
  private var ticks = 0
  private var scene: Int?

  func frame(scene: Int, mark: Int, busy: Bool, now: CFTimeInterval) -> (quiet: Bool, sceneMoved: Bool) {
    let moved = self.scene.map { $0 != scene } ?? false
    self.scene = scene
    return (counter.frame(signature: scene &+ mark, busy: busy, now: now), moved)
  }

  func start(_ live: [LiquidGlassSurface], pages: [WKWebView], tick: @escaping @MainActor () -> Void, wake: @escaping @MainActor (String) -> Void) {
    guard !isResting else { return }
    isResting = true
    surfaces = Set(live.map(ObjectIdentifier.init))
    started = CACurrentMediaTime()
    ticks = 0
    privately = live.contains(where: \.privately)
    let consent = UsageConsent.state()
    consentWindow = consent.sharing ? consent.generation : nil
    let made = Timer(timeInterval: GlassDoze.tick, repeats: true) { [weak self] _ in
      MainActor.assumeIsolated {
        guard let self, self.isResting else { return }
        self.ticks += 1
        tick()
      }
    }
    made.tolerance = GlassDoze.tick / 5
    RunLoop.main.add(made, forMode: .common)
    timer = made
    let moved: (String) -> Void = { why in MainActor.assumeIsolated { wake(why) } }
    for web in pages {
      let scroll = web.scrollView
      watches += [
        scroll.observe(\.contentOffset, options: [.old, .new]) { _, change in if change.oldValue != change.newValue { moved("scrolled") } },
        scroll.observe(\.contentSize, options: [.old, .new]) { _, change in if change.oldValue != change.newValue { moved("laid out") } },
        scroll.observe(\.zoomScale, options: [.old, .new]) { _, change in if change.oldValue != change.newValue { moved("zoomed") } },
        web.observe(\.url, options: [.old, .new]) { _, change in if change.oldValue != change.newValue { moved("navigated") } },
        web.observe(\.isLoading, options: [.old, .new]) { _, change in if change.oldValue != change.newValue { moved("loading") } },
      ]
    }
    if PhoneTestBuild.isOn { NSLog("PAGELAB glass doze on: %d surfaces still for %d frames", live.count, GlassDoze.quietFrames) }
  }

  @discardableResult
  func stop(_ why: String?) -> Bool {
    guard isResting else { return false }
    isResting = false
    timer?.invalidate()
    timer = nil
    let retired = watches
    retired.forEach { $0.invalidate() }
    watches = []
    DispatchQueue.main.async { withExtendedLifetime(retired) {} }
    surfaces = []
    if let why {
      counter.wake()
      if PhoneTestBuild.isOn { NSLog("PAGELAB glass doze off (%@) after %.0f ms, %d ticks", why, (CACurrentMediaTime() - started) * 1000, ticks) }
    }
    return true
  }
}
