import Metal
import QuartzCore
import UIKit

@MainActor
final class GlassTarget {
  let layer = CAMetalLayer()
  var drawn: [Float]?
  private var drawnGeneration = -1
  private var drawnSize: CGSize = .zero
  private var epoch = 0
  private(set) var pending = 0
  private(set) var needsRetry = false
  private(set) var hasDrawn = false
  private(set) var drawnLive = false
  var onDrawn: (() -> Void)?

  init(adds: Bool) {
    layer.pixelFormat = .bgra8Unorm
    layer.framebufferOnly = true
    layer.isOpaque = false
    layer.allowsNextDrawableTimeout = true
    layer.maximumDrawableCount = 3
    layer.colorspace = CGColorSpace(name: CGColorSpace.sRGB)
    layer.isHidden = true
    if adds { layer.compositingFilter = "plusL" }
  }

  func lay(out frame: CGRect, scale: CGFloat) {
    layer.frame = frame
    layer.contentsScale = scale
    layer.drawableSize = CGSize(width: (frame.width * scale).rounded(), height: (frame.height * scale).rounded())
    layer.device = GlassMetal.shared.device
  }

  func forget() {
    guard drawn != nil || drawnLive || needsRetry || pending > 0 else { return }
    drawn = nil
    drawnLive = false
    needsRetry = false
    epoch += 1
  }

  func plan(_ uniforms: [Float], generation: Int, size: CGSize, texture: MTLTexture?, live: Bool = false) -> GlassDrawJob? {
    if !needsRetry, uniforms == drawn, generation == drawnGeneration, size == drawnSize { return nil }
    guard pending == 0, let source = texture ?? GlassBlank.texture else {
      needsRetry = true
      return nil
    }
    pending += 1
    needsRetry = false
    let epoch = self.epoch
    return GlassDrawJob(layer: layer, uniforms: uniforms, texture: source) { [weak self] drew in
      guard let self else { return }
      self.pending = max(self.pending - 1, 0)
      if drew {
        self.hasDrawn = true
        if epoch == self.epoch {
          self.drawn = uniforms
          self.drawnGeneration = generation
          self.drawnSize = size
          self.drawnLive = live
        }
      } else if epoch == self.epoch {
        self.needsRetry = true
      }
      self.onDrawn?()
    }
  }
}
