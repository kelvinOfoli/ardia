#pragma once
#include <compare>
#include <limits>
namespace base {
class Time {
 public:
  static Time Now() { return FromMillisecondsSinceUnixEpoch(2'000'000'000'000.0); }
  static Time Max() { return FromMillisecondsSinceUnixEpoch(std::numeric_limits<double>::infinity()); }
  static Time FromMillisecondsSinceUnixEpoch(double ms) {
    Time time;
    time.ms_ = ms;
    return time;
  }
  bool is_null() const { return ms_ == 0; }
  auto operator<=>(const Time&) const = default;

 private:
  double ms_ = 0;
};
}
