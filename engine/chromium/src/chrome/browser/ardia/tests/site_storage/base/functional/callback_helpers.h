#pragma once
namespace base {
inline auto DoNothing() {
  return [](auto&&...) {};
}
}
