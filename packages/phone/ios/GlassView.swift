import ArdiaDesign
import ExpoModulesCore
import SwiftUI
import UIKit

final class GlassView: ExpoView {
  enum Shape: String {
    case capsule
    case circle
    case rounded
  }

  enum Surface: String {
    case glass
    case classic
  }

  var shape: Shape = .capsule
  var cornerRadius: CGFloat = 0
  var tint: UIColor?
  var clarity = GlassClarity.standard
  var interactive = true
  var dark: Bool?
  var reduceTransparency = false
  var surface: Surface = .glass
  var tinted = false
  var barShadow = false
  var classicChrome = ClassicChrome()
  var shown = true
  var shownDuration: TimeInterval = 0.2
  var fadesWithReduceMotion = false
  var carriesContent = false
  var shownTravel: CGFloat = 0
  let onShownEnd = EventDispatcher()
  private var pendingEntrance = false
  var privately = false
  var overlay = false
  var tellsTone = true
  var colors = LookColors()
  var source: String?

  private let glass = LiquidGlassSurface()
  private let classicView = UIView()
  private let pressLayer = CALayer()
  private lazy var press = GlassPress { [weak self] down in self?.pressed(down) }
  private var applied: (tint: UIColor?, interactive: Bool, classic: Bool, tinted: Bool, shown: Bool, colors: LookColors, source: String?, dark: Bool?)?

  required init(appContext: AppContext? = nil) {
    super.init(appContext: appContext)
    backgroundColor = .clear
    classicView.isUserInteractionEnabled = false
    classicView.isAccessibilityElement = false
    classicView.layer.cornerCurve = .continuous
    pressLayer.backgroundColor = UIColor.white.cgColor
    pressLayer.opacity = 0
    pressLayer.cornerCurve = .circular
    glass.layer.addSublayer(pressLayer)
    super.insertSubview(classicView, at: 0)
    super.insertSubview(glass, at: 1)
    addGestureRecognizer(press)
    registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: GlassView, _: UITraitCollection) in
      view.applyClassicEdgeAndShadow()
    }
  }

  override func insertSubview(_ view: UIView, at index: Int) {
    if view === glass || view === classicView || glass.superview !== self {
      super.insertSubview(view, at: index)
    } else {
      super.insertSubview(view, at: index + 2)
    }
  }

  override func didAddSubview(_ subview: UIView) {
    super.didAddSubview(subview)
    guard carriesContent, subview !== glass, subview !== classicView else { return }
    let hidden = !pendingEntrance && !(applied?.shown ?? shown)
    subview.alpha = pendingEntrance || hidden ? 0 : 1
    subview.isHidden = hidden
  }

  override func didMoveToWindow() {
    super.didMoveToWindow()
    if window != nil { enter() }
  }

  private var travel: CGFloat { UIAccessibility.isReduceMotionEnabled ? 0 : shownTravel }

  private var contentViews: [UIView] { subviews.filter { $0 !== glass && $0 !== classicView } }

  private func showContent(_ visible: Bool) {
    guard carriesContent else { return }
    for view in contentViews { view.alpha = visible ? 1 : 0 }
    transform = visible ? .identity : CGAffineTransform(translationX: 0, y: travel)
  }

  private func unhideContentForFade() {
    guard carriesContent else { return }
    for view in contentViews where view.isHidden {
      view.alpha = 0
      view.isHidden = false
    }
  }

  private func hideContentIfStillHidden() {
    guard carriesContent, !(applied?.shown ?? shown) else { return }
    for view in contentViews { view.isHidden = true }
  }

  private var fadesShown: Bool { shownDuration > 0 && (fadesWithReduceMotion || !UIAccessibility.isReduceMotionEnabled) }

  private func ended(_ shown: Bool, finished: Bool) {
    if !shown { hideContentIfStillHidden() }
    if PhoneTestBuild.isOn { traceShown(finished ? "turned" : "interrupted") }
    if carriesContent, finished { onShownEnd(["shown": shown]) }
  }

  private func enter() {
    guard pendingEntrance, window != nil else { return }
    pendingEntrance = false
    let target = shown
    if PhoneTestBuild.isOn { traceShown("entering") }
    let surface = { [self] in
      classicView.alpha = target ? 1 : 0
      glass.alpha = target ? 1 : 0
      showContent(target)
    }
    if target { unhideContentForFade() }
    if fadesShown {
      UIView.animate(withDuration: shownDuration, delay: 0, options: [target ? .curveEaseOut : .curveEaseIn, .beginFromCurrentState], animations: surface) { [weak self] finished in
        MainActor.assumeIsolated { self?.ended(target, finished: finished) }
      }
    } else {
      surface()
      ended(target, finished: true)
    }
    applyShape()
    fadeShadow(from: 0, animated: fadesShown)
    GlassFrames.shared.schedule()
  }

  override func layoutSubviews() {
    super.layoutSubviews()
    classicView.frame = bounds
    glass.frame = bounds
    sendSubviewToBack(glass)
    sendSubviewToBack(classicView)
    applyShape()
  }

  var isSolid: Bool { reduceTransparency || surface == .classic }

  func render() {
    overrideUserInterfaceStyle = dark.map { $0 ? .dark : .light } ?? .unspecified
    let classic = isSolid
    glass.batch {
      glass.label = accessibilityIdentifier ?? "-"
      glass.privately = privately || colors.isIncognito
      glass.overlay = overlay
      glass.tellsTone = tellsTone
      glass.source = source
      glass.dark = dark
      glass.tint = tint
      glass.clarity = clarity
      glass.solidFill = classicChrome.fill
      glass.classic = classic
    }
    press.isEnabled = interactive && !classic
    if let applied, applied.tint == tint, applied.interactive == interactive, applied.classic == classic, applied.tinted == tinted, applied.shown == shown, applied.colors == colors, applied.source == source, applied.dark == dark {
      applyShape()
      return
    }
    let mounting = applied == nil
    let turning = applied.map { $0.shown != shown } ?? false
    applied = (tint, interactive, classic, tinted, shown, colors, source, dark)
    let target = shown
    let surface = { [self] in
      classicView.backgroundColor = tinted ? UIColor(colors.look.surface) : classicChrome.fill ?? UIColor.systemBackground
      classicView.isHidden = !classic
      glass.isHidden = classic
      classicView.alpha = target ? 1 : 0
      glass.alpha = target ? 1 : 0
      showContent(target)
    }
    if mounting, carriesContent, target {
      UIView.performWithoutAnimation {
        surface()
        classicView.alpha = 0
        glass.alpha = 0
        showContent(false)
      }
      pendingEntrance = true
      applyShape()
      layer.shadowOpacity = 0
      enter()
      return
    }
    if turning { pendingEntrance = false }
    if turning, PhoneTestBuild.isOn { traceShown("turning") }
    let shadowWas = layer.presentation()?.shadowOpacity ?? layer.shadowOpacity
    let fades = turning && window != nil && fadesShown
    if target, turning { unhideContentForFade() }
    if fades {
      UIView.animate(withDuration: shownDuration, delay: 0, options: [target ? .curveEaseOut : .curveEaseIn, .beginFromCurrentState], animations: surface) { [weak self] finished in
        MainActor.assumeIsolated { self?.ended(target, finished: finished) }
      }
    } else {
      surface()
      if turning { ended(target, finished: true) } else if !target { hideContentIfStillHidden() }
    }
    applyShape()
    fadeShadow(from: shadowWas, animated: fades)
    if turning { GlassFrames.shared.schedule() }
  }

  private func fadeShadow(from: Float, animated: Bool) {
    guard case let .fade(start, end) = LiquidGlassRules.shadowFade(from: Double(from), to: Double(layer.shadowOpacity), animated: animated) else {
      layer.removeAnimation(forKey: "shownShadow")
      return
    }
    let fade = CABasicAnimation(keyPath: "shadowOpacity")
    fade.fromValue = Float(start)
    fade.toValue = Float(end)
    fade.duration = shownDuration
    fade.timingFunction = CAMediaTimingFunction(name: shown ? .easeOut : .easeIn)
    layer.add(fade, forKey: "shownShadow")
  }

  private func pressed(_ down: Bool) {
    let target: Float = down ? Float(LiquidGlassRules.pressedLight) : 0
    let from = pressLayer.presentation()?.opacity ?? pressLayer.opacity
    let fade = CABasicAnimation(keyPath: "opacity")
    fade.fromValue = from
    fade.toValue = target
    fade.duration = down ? 0.06 : 0.18
    fade.timingFunction = CAMediaTimingFunction(name: .easeOut)
    pressLayer.opacity = target
    pressLayer.add(fade, forKey: "press")
  }

  private func traceShown(_ moment: String) {
    var shownAlpha = alpha
    var hiddenBy = isHidden ? "self" : "none"
    var ancestor = superview
    while let view = ancestor {
      shownAlpha *= view.alpha
      if view.isHidden, hiddenBy == "none" { hiddenBy = view.accessibilityIdentifier ?? String(describing: type(of: view)) }
      ancestor = view.superview
    }
    NSLog("PAGELAB glass ours %@ %@ shown=%@ ms=%ld window=%@ alpha=%.2f shownAlpha=%.2f hiddenBy=%@ surface=%@ at=%.3f", accessibilityIdentifier ?? "-", moment, shown ? "yes" : "no", Int(shownDuration * 1000), window == nil ? "no" : "yes", alpha, shownAlpha, hiddenBy, isSolid ? "classic" : "glass", CACurrentMediaTime())
  }

  private func applyShape() {
    glass.capsule = shape != .rounded
    glass.cornerRadius = cornerRadius
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    pressLayer.frame = bounds
    pressLayer.cornerRadius = classicRadius
    CATransaction.commit()
    classicView.clipsToBounds = true
    classicView.layer.cornerRadius = classicRadius
    applyClassicEdgeAndShadow()
  }

  private var classicRadius: CGFloat {
    shape == .rounded ? min(cornerRadius, min(bounds.width, bounds.height) / 2) : min(bounds.width, bounds.height) / 2
  }

  private func applyClassicEdgeAndShadow() {
    let classic = isSolid
    classicView.layer.borderWidth = classic ? CGFloat(classicChrome.edgeWidth) : 0
    classicView.layer.borderColor = classic ? classicChrome.edge?.resolvedColor(with: traitCollection).cgColor : nil
    let shadows = classic && barShadow && classicChrome.shadow != nil
    layer.shadowOpacity = shadows && shown ? 1 : 0
    guard shadows else {
      layer.shadowPath = nil
      return
    }
    layer.shadowColor = classicChrome.shadow?.resolvedColor(with: traitCollection).cgColor
    layer.shadowRadius = CGFloat(classicChrome.shadowRadius)
    layer.shadowOffset = CGSize(width: 0, height: classicChrome.shadowY)
    layer.shadowPath = UIBezierPath(roundedRect: bounds, cornerRadius: classicRadius).cgPath
  }
}
