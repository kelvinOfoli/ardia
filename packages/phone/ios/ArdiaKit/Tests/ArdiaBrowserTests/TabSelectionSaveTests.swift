import ArdiaSync
import Foundation
import SwiftData
import Testing
@testable import ArdiaBrowser

@MainActor
final class WaitingSaves {
  var queued: [@MainActor () -> Void] = []
  var delays: [Duration] = []
  func run() {
    let due = queued
    queued = []
    due.forEach { $0() }
  }

  func runFirst() {
    guard !queued.isEmpty else { return }
    queued.removeFirst()()
  }
}

@MainActor
@Suite struct TabSelectionSaveTests {
  struct Store {
    let container: ModelContainer
    let store: TabStore
    let saves: WaitingSaves
    let defaults: UserDefaults
    let suite: String
    let changes: Changes
    let writes: Writes
  }

  @MainActor
  final class Writes {
    var failing = false
  }

  struct WriteFailed: Error {}

  @MainActor
  final class Changes {
    var count = 0
    var failures = 0
  }

  func makeStore() throws -> Store {
    let container = try BrowserStore.makeContainer(.inMemory)
    let suite = "ardia.tests.\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: suite)!
    let saves = WaitingSaves()
    let writes = Writes()
    let store = TabStore(context: container.mainContext, defaults: defaults, saveLater: { delay, save in
      saves.delays.append(delay)
      saves.queued.append(save)
    }, writeContext: { context in
      if writes.failing { throw WriteFailed() }
      try context.save()
    })
    let changes = Changes()
    store.onLocalChange = { changes.count += 1 }
    store.onWritesFailing = { changes.failures += 1 }
    return Store(container: container, store: store, saves: saves, defaults: defaults, suite: suite, changes: changes, writes: writes)
  }

  @Test func selectingATabSavesAfterTheSwitchOnceForSeveralSelections() throws {
    let made = try makeStore()
    defer { made.defaults.removePersistentDomain(forName: made.suite) }
    let first = made.store.open(.url(URL(string: "https://example.com/a")!))
    let second = made.store.open(.url(URL(string: "https://example.com/b")!))
    made.saves.run()
    let before = made.changes.count
    made.store.select(first.id)
    made.store.select(second.id)
    made.store.select(first.id)
    #expect(made.changes.count == before)
    #expect(made.store.hasWaitingSave)
    #expect(made.saves.queued.count == 1)
    made.saves.run()
    #expect(made.changes.count == before + 1)
    #expect(!made.store.hasWaitingSave)
    #expect(made.store.selectedTabID == first.id)
  }

  @Test func aSaveThatComesFirstTakesTheWaitingSelectionWithIt() throws {
    let made = try makeStore()
    defer { made.defaults.removePersistentDomain(forName: made.suite) }
    let first = made.store.open(.url(URL(string: "https://example.com/a")!))
    _ = made.store.open(.url(URL(string: "https://example.com/b")!))
    made.saves.run()
    made.store.select(first.id)
    let before = made.changes.count
    made.store.saveInteractionState(Data([1, 2, 3]), for: first.id)
    #expect(made.changes.count == before + 1)
    #expect(!made.store.hasWaitingSave)
    made.saves.run()
    #expect(made.changes.count == before + 1)
  }

  @Test func leavingTheAppSavesAWaitingSelectionAtOnce() throws {
    let made = try makeStore()
    defer { made.defaults.removePersistentDomain(forName: made.suite) }
    let first = made.store.open(.url(URL(string: "https://example.com/a")!))
    _ = made.store.open(.url(URL(string: "https://example.com/b")!))
    made.saves.run()
    made.store.select(first.id)
    let before = made.changes.count
    made.store.saveWaitingChanges()
    #expect(made.changes.count == before + 1)
    #expect(!made.store.hasWaitingSave)
    made.store.saveWaitingChanges()
    #expect(made.changes.count == before + 1)
  }

  @Test func anOlderWaitingSaveDoesNotSaveANewerSelectionEarly() throws {
    let made = try makeStore()
    defer { made.defaults.removePersistentDomain(forName: made.suite) }
    let first = made.store.open(.url(URL(string: "https://example.com/a")!))
    let second = made.store.open(.url(URL(string: "https://example.com/b")!))
    made.saves.run()
    made.store.select(first.id)
    made.store.saveInteractionState(Data([1]), for: first.id)
    made.store.select(second.id)
    let before = made.changes.count
    #expect(made.saves.queued.count == 2)
    made.saves.runFirst()
    #expect(made.store.hasWaitingSave)
    #expect(made.changes.count == before)
    made.saves.runFirst()
    #expect(!made.store.hasWaitingSave)
    #expect(made.changes.count == before + 1)
  }

  @Test func aDirectSaveTakesTheWaitingSelectionAndReportsItOnce() throws {
    let made = try makeStore()
    defer { made.defaults.removePersistentDomain(forName: made.suite) }
    let first = made.store.open(.url(URL(string: "https://example.com/a")!))
    _ = made.store.open(.url(URL(string: "https://example.com/b")!))
    made.saves.run()
    made.store.select(first.id)
    let before = made.changes.count
    made.store.removeVisitsInCurrentSpace(urls: ["https://example.com/gone"])
    #expect(!made.store.hasWaitingSave)
    #expect(made.changes.count == before + 1)
    made.saves.run()
    #expect(made.changes.count == before + 1)
  }

  @Test func aSaveThatFailsKeepsTheWaitingSelectionForItsOwnSave() throws {
    let made = try makeStore()
    defer { made.defaults.removePersistentDomain(forName: made.suite) }
    let first = made.store.open(.url(URL(string: "https://example.com/a")!))
    _ = made.store.open(.url(URL(string: "https://example.com/b")!))
    made.saves.run()
    made.store.select(first.id)
    made.writes.failing = true
    made.store.saveInteractionState(Data([1]), for: first.id)
    #expect(made.store.hasWaitingSave)
    made.writes.failing = false
    made.saves.run()
    #expect(!made.store.hasWaitingSave)
  }

  @Test func aWaitingSaveWhoseWriteFailsTriesAgainLater() throws {
    let made = try makeStore()
    defer { made.defaults.removePersistentDomain(forName: made.suite) }
    let first = made.store.open(.url(URL(string: "https://example.com/a")!))
    _ = made.store.open(.url(URL(string: "https://example.com/b")!))
    made.saves.run()
    made.store.select(first.id)
    made.writes.failing = true
    made.saves.run()
    #expect(made.store.hasWaitingSave)
    #expect(made.saves.queued.count == 1)
    made.writes.failing = false
    made.saves.run()
    #expect(!made.store.hasWaitingSave)
    #expect(made.saves.queued.isEmpty)
  }

  @Test func aStoreWhoseWritesKeepFailingBacksOffThenStopsUntilTheNextChange() throws {
    let made = try makeStore()
    defer { made.defaults.removePersistentDomain(forName: made.suite) }
    let first = made.store.open(.url(URL(string: "https://example.com/a")!))
    let second = made.store.open(.url(URL(string: "https://example.com/b")!))
    made.saves.run()
    made.writes.failing = true
    made.saves.delays = []
    made.store.select(first.id)
    var attempts = 0
    while !made.saves.queued.isEmpty, attempts < 100 {
      made.saves.runFirst()
      attempts += 1
    }
    #expect(attempts == TabStore.failedSaveAttempts)
    #expect(made.saves.delays == [.milliseconds(400), .milliseconds(800), .milliseconds(1600), .milliseconds(3200), .milliseconds(6400)])
    #expect(made.changes.failures == 1)
    #expect(made.store.hasWaitingSave)
    made.store.select(second.id)
    #expect(made.saves.queued.count == 1)
    made.writes.failing = false
    made.saves.run()
    #expect(!made.store.hasWaitingSave)
    made.store.select(first.id)
    #expect(made.saves.delays.last == .milliseconds(400))
  }

  @Test func theFailedSaveDelayDoublesUpToItsCap() {
    #expect(TabStore.waitingSaveDelay(afterFailures: 0) == .milliseconds(400))
    #expect(TabStore.waitingSaveDelay(afterFailures: 3) == .milliseconds(3200))
    #expect(TabStore.waitingSaveDelay(afterFailures: 20) == TabStore.failedSaveDelayCap)
  }

  @Test func receivingTabsThatSaveResetsTheFailedSaveBackoff() throws {
    let made = try makeStore()
    defer { made.defaults.removePersistentDomain(forName: made.suite) }
    let first = made.store.open(.url(URL(string: "https://example.com/a")!))
    let second = made.store.open(.url(URL(string: "https://example.com/b")!))
    let sent = ReceivedTab(key: "send:1", url: "https://there.example/", title: "There", fromDevice: "Mac", sentAt: Date(), profileSyncId: "p")
    #expect(made.store.receive([sent]))
    made.saves.run()
    made.writes.failing = true
    made.store.select(first.id)
    made.saves.runFirst()
    made.saves.runFirst()
    #expect(made.saves.delays.last == .milliseconds(1600))
    made.writes.failing = false
    #expect(made.store.receive([sent]))
    #expect(!made.store.hasWaitingSave)
    made.saves.queued = []
    made.store.select(second.id)
    #expect(made.saves.delays.last == .milliseconds(400))
  }
}
