#include <cstdio>
#include <string>
#include <utility>

#include "chrome/browser/ardia/ac_engine.h"
#include "extensions/browser/api/alarms/alarm_manager.h"
#include "extensions/browser/api/storage/storage_frontend.h"
#include "extensions/browser/extension_system.h"

void ac_extension_alarms_create(ardia::Call& call);
void ac_extension_storage_set(ardia::Call& call);
void ac_extension_storage_remove(ardia::Call& call);
void ac_extension_storage_clear(ardia::Call& call);

void (*g_ardia_extension_alarm_fired)(content::BrowserContext*, const std::string&, const base::Value&) = nullptr;
void (*g_ardia_extension_storage_changed)(content::BrowserContext*, const std::string&, const char*,
                                          const base::Value&) = nullptr;

namespace {

int failures = 0;

void Expect(bool ok, const std::string& scenario, const std::string& what) {
  if (!ok) {
    ++failures;
    std::printf("FAIL %s: %s\n", scenario.c_str(), what.c_str());
  }
}

struct Browser {
  Browser() {
    extensions::AlarmManager::instance = &alarms;
    extensions::StorageFrontend::instance = &storage;
    extensions::ExtensionSystem::instance = &system;
  }
  ~Browser() {
    extensions::AlarmManager::instance = nullptr;
    extensions::StorageFrontend::instance = nullptr;
    extensions::ExtensionSystem::instance = nullptr;
  }
  Profile profile;
  extensions::AlarmManager alarms;
  extensions::StorageFrontend storage;
  extensions::ExtensionSystem system;
};

ardia::Outcome CreateAlarm(Browser& browser, double period, std::optional<bool> persist) {
  base::DictValue info = base::DictValue().Set("name", std::string("tick")).Set("periodInMinutes", period);
  if (persist) info.Set("persistAcrossSessions", *persist);
  ardia::Outcome outcome;
  ardia::Call call(&browser.profile, base::DictValue().Set("id", std::string("ext")).Set("info", std::move(info)),
                   &outcome);
  ac_extension_alarms_create(call);
  return outcome;
}

bool Persists(Browser& browser) {
  auto found = browser.alarms.alarms.find("ext/tick");
  return found != browser.alarms.alarms.end() && found->second.js_alarm->persist_across_sessions;
}

void SamePeriodSamePersistenceIsKept() {
  const std::string scenario = "re-creating an alarm with the same period and persistence";
  Browser browser;
  CreateAlarm(browser, 1, std::nullopt);
  ardia::Outcome again = CreateAlarm(browser, 1, true);
  Expect(again.ok && again.result.FindBool("kept") == true, scenario, "the running alarm is kept");
  Expect(browser.alarms.added == 1, scenario, "nothing re-added");
}

void ChangedPersistenceReplacesTheAlarm() {
  const std::string scenario = "re-creating an alarm with the same period but different persistence";
  Browser browser;
  CreateAlarm(browser, 1, true);
  ardia::Outcome session_only = CreateAlarm(browser, 1, false);
  Expect(session_only.ok && !session_only.result.FindBool("kept"), scenario, "not kept");
  Expect(!Persists(browser), scenario, "the alarm no longer persists");
  ardia::Outcome back = CreateAlarm(browser, 1, std::nullopt);
  Expect(back.ok && !back.result.FindBool("kept"), scenario, "an unset persistence means true, so it changes back");
  Expect(Persists(browser), scenario, "the alarm persists again");
  Expect(browser.alarms.added == 3, scenario, "three alarms added, " + std::to_string(browser.alarms.added));
}

ardia::Outcome StorageWrite(Browser& browser, void (*call_fn)(ardia::Call&), const char* area) {
  base::DictValue args = base::DictValue().Set("id", std::string("ext")).Set("area", std::string(area));
  args.Set("values", base::DictValue().Set("k", std::string("v")));
  args.Set("keys", std::string("k"));
  ardia::Outcome outcome;
  ardia::Call call(&browser.profile, std::move(args), &outcome);
  call_fn(call);
  return outcome;
}

void SyncWritesCountInChromesQuota() {
  const std::string scenario = "storage.sync writes from the WebKit copy";
  Browser browser;
  StorageWrite(browser, &ac_extension_storage_set, "sync");
  StorageWrite(browser, &ac_extension_storage_remove, "sync");
  StorageWrite(browser, &ac_extension_storage_clear, "sync");
  const std::vector<std::string>& assessed = browser.system.quota.assessed;
  Expect(assessed.size() == 3, scenario, "three writes assessed, " + std::to_string(assessed.size()));
  Expect(assessed.size() == 3 && assessed[0] == "ext storage.set sync sync" &&
             assessed[1] == "ext storage.remove sync sync" && assessed[2] == "ext storage.clear sync sync",
         scenario, "each under the extension and Chrome's own function name");
  Expect(browser.storage.writes.size() == 3, scenario, "all three reach storage");
}

void LocalWritesAreNotLimited() {
  const std::string scenario = "storage.local writes from the WebKit copy";
  Browser browser;
  StorageWrite(browser, &ac_extension_storage_set, "local");
  StorageWrite(browser, &ac_extension_storage_clear, "session");
  Expect(browser.system.quota.assessed.empty(), scenario, "no quota assessed");
  Expect(browser.storage.writes.size() == 2, scenario, "both reach storage");
}

void AWriteOverTheLimitIsRefused() {
  const std::string scenario = "a storage.sync write over the per-minute limit";
  Browser browser;
  browser.system.quota.limit = 2;
  StorageWrite(browser, &ac_extension_storage_set, "sync");
  StorageWrite(browser, &ac_extension_storage_set, "sync");
  ardia::Outcome over = StorageWrite(browser, &ac_extension_storage_set, "sync");
  Expect(!over.ok && over.error.find("MAX_WRITE_OPERATIONS_PER_MINUTE") != std::string::npos, scenario,
         "refused with Chrome's quota error, got " + over.error);
  Expect(browser.storage.writes.size() == 2, scenario,
         "the refused write never reaches storage, " + std::to_string(browser.storage.writes.size()));
}

}

int main() {
  SamePeriodSamePersistenceIsKept();
  ChangedPersistenceReplacesTheAlarm();
  SyncWritesCountInChromesQuota();
  LocalWritesAreNotLimited();
  AWriteOverTheLimitIsRefused();
  if (failures) {
    std::printf("%d failures\n", failures);
    return 1;
  }
  std::puts("extension replica scenarios passed");
  return 0;
}
