import UIKit
import WebKit

@MainActor
enum WebKitWarmUp {
  static let lifetime: Duration = .seconds(10)
  static let emptyDocument = "<!doctype html><meta name=viewport content=\"width=device-width\"><title></title>"

  private static var gate = WebKitWarmUpGate()
  private static var view: WKWebView?
  private static var release: Task<Void, Never>?
  private static var observers: [NSObjectProtocol] = []

  static func queue() {
    guard gate.queue() else { return }
    observers = [UIApplication.didReceiveMemoryWarningNotification, UIApplication.didEnterBackgroundNotification].map { name in
      NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in
        MainActor.assumeIsolated { leftForeground() }
      }
    }
    DispatchQueue.main.async { MainActor.assumeIsolated { run() } }
  }

  private static func run() {
    let inBackground = UIApplication.shared.applicationState == .background
    guard gate.run(inBackground: inBackground) else {
      if PhoneTestBuild.isOn { NSLog("PAGELAB webkit warm-up declined: %@", inBackground ? "the app is in the background" : "the app left the foreground before it ran") }
      stopObserving()
      return
    }
    let began = CACurrentMediaTime()
    let configuration = WKWebViewConfiguration()
    configuration.websiteDataStore = .default()
    let view = WKWebView(frame: .zero, configuration: configuration)
    view.loadHTMLString(emptyDocument, baseURL: nil)
    self.view = view
    if PhoneTestBuild.isOn { NSLog("PAGELAB webkit warm-up made its web view in %.0f ms", (CACurrentMediaTime() - began) * 1000) }
    release = Task { @MainActor in
      try? await Task.sleep(for: lifetime)
      guard !Task.isCancelled, gate.lifetimeEnded() else { return }
      end()
    }
  }

  private static func leftForeground() {
    if gate.leftForeground() { end() } else { stopObserving() }
  }

  private static func stopObserving() {
    for observer in observers { NotificationCenter.default.removeObserver(observer) }
    observers = []
  }

  private static func end() {
    release?.cancel()
    release = nil
    stopObserving()
    view?.stopLoading()
    view = nil
  }
}
