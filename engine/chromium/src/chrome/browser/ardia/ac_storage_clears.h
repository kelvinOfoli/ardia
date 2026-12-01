// Copyright 2026 Ardia. Apache-2.0.

#ifndef CHROME_BROWSER_ARDIA_AC_STORAGE_CLEARS_H_
#define CHROME_BROWSER_ARDIA_AC_STORAGE_CLEARS_H_

#include <cstdint>
#include <map>
#include <string>
#include <string_view>

#include "chrome/browser/ardia/ac_engine.h"
#include "net/base/registry_controlled_domains/registry_controlled_domain.h"
#include "url/gurl.h"
#include "url/origin.h"

namespace ardia {

inline GURL SiteOf(std::string_view spec) {
  GURL url(spec);
  if (!url.is_valid() || !url.SchemeIsHTTPOrHTTPS() || url.host().empty()) {
    return GURL();
  }
  return url::Origin::Create(url).GetURL();
}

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

  bool Clearing(const std::string& domain) const {
    auto site = clearing_sites_.find(domain);
    return clearing_every_site_ > 0 ||
           (site != clearing_sites_.end() && site->second > 0);
  }

  bool StillAsMarked(const std::string& domain, const Mark& mark) const {
    return MarkFor(domain) == mark && !Clearing(domain);
  }

  void BeganEverySite() {
    ++every_site_;
    ++clearing_every_site_;
  }

  void EndedEverySite() {
    ++every_site_;
    if (clearing_every_site_ > 0) {
      --clearing_every_site_;
    }
  }

  void BeganSite(const std::string& domain) {
    ++sites_[domain];
    ++clearing_sites_[domain];
  }

  void EndedSite(const std::string& domain) {
    ++sites_[domain];
    auto site = clearing_sites_.find(domain);
    if (site != clearing_sites_.end() && --site->second <= 0) {
      clearing_sites_.erase(site);
    }
  }

 private:
  uint64_t every_site_ = 0;
  int clearing_every_site_ = 0;
  std::map<std::string, uint64_t> sites_;
  std::map<std::string, int> clearing_sites_;
};

}

#endif
