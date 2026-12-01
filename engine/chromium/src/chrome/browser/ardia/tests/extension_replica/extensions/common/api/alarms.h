#pragma once
#include <optional>
#include <string>
#include "base/values.h"
namespace extensions::api::alarms {
struct Alarm {
  std::string name;
  double scheduled_time = 0;
  std::optional<double> period_in_minutes;
  bool persist_across_sessions = true;
  base::DictValue ToValue() const { return base::DictValue().Set("name", name); }
};
struct AlarmCreateInfo {
  std::optional<std::string> name;
  std::optional<double> when;
  std::optional<double> delay_in_minutes;
  std::optional<double> period_in_minutes;
  std::optional<bool> persist_across_sessions;
  static std::optional<AlarmCreateInfo> FromValue(const base::DictValue& value) {
    AlarmCreateInfo info;
    if (const std::string* name = value.FindString("name")) info.name = *name;
    info.when = value.FindDouble("when");
    info.delay_in_minutes = value.FindDouble("delayInMinutes");
    info.period_in_minutes = value.FindDouble("periodInMinutes");
    info.persist_across_sessions = value.FindBool("persistAcrossSessions");
    return info;
  }
};
}
