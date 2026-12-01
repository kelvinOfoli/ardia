#pragma once
#include <map>
#include <memory>
#include <string>
#include <utility>
#include <vector>
#include "base/time/time.h"
#include "content/public/browser/browser_context.h"
#include "extensions/common/api/alarms.h"
namespace extensions {
struct Alarm {
  Alarm(const api::alarms::AlarmCreateInfo& info, base::TimeDelta, base::Time)
      : js_alarm(std::make_unique<api::alarms::Alarm>()) {
    js_alarm->name = info.name.value_or("");
    js_alarm->period_in_minutes = info.period_in_minutes;
    js_alarm->persist_across_sessions = info.persist_across_sessions.value_or(true);
  }
  Alarm(Alarm&&) = default;
  std::unique_ptr<api::alarms::Alarm> js_alarm;
};
class AlarmManager {
 public:
  using AlarmList = std::vector<Alarm>;
  static constexpr int kMaxAlarmsPerExtension = 500;
  static AlarmManager* Get(content::BrowserContext*) { return instance; }
  template <typename Callback>
  void GetAlarm(const std::string& id, const std::string& name, Callback callback) {
    auto found = alarms.find(id + "/" + name);
    std::move(callback)(found == alarms.end() ? nullptr : &found->second);
  }
  template <typename Callback>
  void GetAllAlarms(const std::string&, Callback callback) {
    std::move(callback)(nullptr);
  }
  template <typename Callback>
  void AddAlarm(const std::string& id, Alarm alarm, Callback callback) {
    ++added;
    const std::string key = id + "/" + alarm.js_alarm->name;
    alarms.erase(key);
    alarms.emplace(key, std::move(alarm));
    std::move(callback)();
  }
  template <typename Callback>
  void RemoveAlarm(const std::string&, const std::string&, Callback callback) {
    std::move(callback)(false);
  }
  template <typename Callback>
  void RemoveAllAlarms(const std::string&, Callback callback) {
    std::move(callback)();
  }
  int GetCountForExtension(const std::string&) const { return static_cast<int>(alarms.size()); }
  std::map<std::string, Alarm> alarms;
  int added = 0;
  static inline AlarmManager* instance = nullptr;
};
}
