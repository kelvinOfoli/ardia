#pragma once
#include <compare>
namespace net {
struct CookiePartitionKey {
  auto operator<=>(const CookiePartitionKey&) const = default;
};
}
