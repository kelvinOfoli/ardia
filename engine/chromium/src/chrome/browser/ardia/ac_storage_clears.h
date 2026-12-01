// Copyright 2026 Ardia. Apache-2.0.

#ifndef CHROME_BROWSER_ARDIA_AC_STORAGE_CLEARS_H_
#define CHROME_BROWSER_ARDIA_AC_STORAGE_CLEARS_H_

#include <cstdint>
#include <map>
#include <string>

#include "chrome/browser/ardia/ac_engine.h"
#include "net/base/registry_controlled_domains/registry_controlled_domain.h"
#include "url/gurl.h"

namespace ardia {

inline std::string RegistrableDomainOf(const GURL& site) {
  std::string domain = net::registry_controlled_domains::GetDomainAndRegistry(
      site, net::registry_controlled_domains::INCLUDE_PRIVATE_REGISTRIES);
  return domain.empty() ? std::string(site.host()) : domain;
}

class StorageClears : public ProfileState {
 public:
  using ProfileState::ProfileState;

  struct Mark {
    uint64_t every_site = 0;
    uint64_t this_site = 0;
    bool operator==(const Mark&) const = default;
  };

  Mark MarkFor(const std::string& domain) const {
    auto site = sites_.find(domain);
    return {every_site_, site == sites_.end() ? 0 : site->second};
  }

  void ClearedEverySite() { ++every_site_; }

  void ClearedSite(const std::string& domain) { ++sites_[domain]; }

 private:
  uint64_t every_site_ = 0;
  std::map<std::string, uint64_t> sites_;
};

}

#endif
