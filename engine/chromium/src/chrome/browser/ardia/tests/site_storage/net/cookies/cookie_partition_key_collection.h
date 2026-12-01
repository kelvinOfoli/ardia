#pragma once
#include <vector>
#include "base/containers/flat_set.h"
#include "net/base/schemeful_site.h"
#include "net/cookies/cookie_partition_key.h"
namespace net {
class CookiePartitionKeyCollection {
 public:
  CookiePartitionKeyCollection() = default;
  explicit CookiePartitionKeyCollection(base::flat_set<CookiePartitionKey>) {}
  static CookiePartitionKeyCollection MatchesSite(const SchemefulSite&) { return {}; }
  std::vector<CookiePartitionKey> PartitionKeys() const { return {}; }
};
}
