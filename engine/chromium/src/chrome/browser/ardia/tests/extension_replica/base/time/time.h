#pragma once
#include <compare>
namespace base {
class TimeDelta {
 public:
  constexpr TimeDelta() = default;
  constexpr explicit TimeDelta(double minutes) : minutes_(minutes) {}
  double InMinutesF() const { return minutes_; }

 private:
  double minutes_ = 0;
};
inline TimeDelta Minutes(double minutes) { return TimeDelta(minutes); }
class Time {
 public:
  static Time Now() { return Time(); }
  auto operator<=>(const Time&) const = default;
};
class TimeTicks {
 public:
  static TimeTicks Now() { return TimeTicks(); }
};
}
