#pragma once
#include <cstdint>
#include <memory>
#include <string>
#include <utility>
#include <vector>
#include "net/cookies/cookie_partition_key_collection.h"
#include "site_storage_tasks.h"
namespace network::mojom {
struct CookieDeletionFilter {
  static std::unique_ptr<CookieDeletionFilter> New() { return std::make_unique<CookieDeletionFilter>(); }
  std::string domain;
  net::CookiePartitionKeyCollection cookie_partition_key_collection;
  bool partitioned_state_only = false;
};
using CookieDeletionFilterPtr = std::unique_ptr<CookieDeletionFilter>;
class CookieManager {
 public:
  template <typename Callback>
  void DeleteCookies(CookieDeletionFilterPtr filter, Callback callback) {
    test::Post([this, partitioned = filter->partitioned_state_only, callback = std::move(callback)]() mutable {
      const uint32_t deleted = partitioned ? 0 : static_cast<uint32_t>(cookies.size());
      if (!partitioned) cookies.clear();
      std::move(callback)(deleted);
    });
  }
  std::vector<std::string> cookies;
};
}
