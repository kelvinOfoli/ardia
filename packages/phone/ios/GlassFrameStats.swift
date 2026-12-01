import ArdiaDesign
import QuartzCore

struct GlassFrameStats {
  var frames = 0
  var late = 0
  var dropped = 0
  var failed = 0
  var rejected = 0
  var kept = 0
  var uncovered = 0
  var moving = 0
  var lensFrames = 0
  var clearFrames = 0
  var clearReasons: [String: Int] = [:]
  var unshifted: [String: Int] = [:]
  var toneFlips = 0
  var heldFrames = 0
  var slowedPasses = 0
  var offMainMs: [Double] = []
  var mainMs: [Double] = []
  var worstInterval = 0.0
  var captures = 0
  var pieces = 0
  var captureMs: [Double] = []
  var snapshotMs: [Double] = []
  var tickMs: [Double] = []
  var since: CFTimeInterval = 0

  mutating func note(interval: CFTimeInterval, target: CFTimeInterval) {
    frames += 1
    if interval > target * 1.5 { late += 1 }
    worstInterval = max(worstInterval, interval)
  }

  mutating func noteCapture(ms: Double?, pieces: Int) {
    captures += 1
    self.pieces += pieces
    if let ms { captureMs.append(ms) }
  }

  mutating func noteTick(ms: Double) {
    tickMs.append(ms)
  }

  mutating func report(now: CFTimeInterval, surfaces: Int) -> String? {
    if since == 0 { since = now }
    guard now - since >= 1, frames > 0 else { return nil }
    func fixed(_ value: Double) -> String { String(format: "%.2f", value) }
    let line = "PAGELAB glass frames method=\(GlassLaunch.capture.rawValue) surfaces=\(surfaces) frames=\(frames) late=\(late) dropped=\(dropped) worst_frame_ms=\(fixed(worstInterval * 1000)) captures=\(captures) failed=\(failed) rejected=\(rejected) kept=\(kept) uncovered=\(uncovered) moving_snapshots=\(moving)  lens_frames=\(lensFrames) clear_frames=\(clearFrames) tone_flips=\(toneFlips) held_frames=\(heldFrames) slowed_passes=\(slowedPasses) unshifted=\(unshifted.map { "\($0.key):\($0.value)" }.joined(separator: ",")) clear_why=\(clearReasons.sorted { $0.value > $1.value }.prefix(3).map { "\($0.key):\($0.value)" }.joined(separator: ",")) off_main_ms_p50=\(fixed(LiquidGlassRules.median(offMainMs))) off_main_ms_max=\(fixed(offMainMs.max() ?? 0)) main_ms_p50=\(fixed(LiquidGlassRules.median(mainMs))) main_ms_max=\(fixed(mainMs.max() ?? 0)) snapshots=\(snapshotMs.count) snapshot_ms_p50=\(fixed(LiquidGlassRules.median(snapshotMs))) pieces_avg=\(fixed(captures > 0 ? Double(pieces) / Double(captures) : 0)) capture_ms_p50=\(fixed(LiquidGlassRules.median(captureMs))) capture_ms_max=\(fixed(captureMs.max() ?? 0)) tick_ms_p50=\(fixed(LiquidGlassRules.median(tickMs))) tick_ms_max=\(fixed(tickMs.max() ?? 0))"
    self = GlassFrameStats()
    since = now
    return line
  }
}
