#pragma once
#include <string>
#include <string_view>
#include "url/gurl.h"
namespace net::registry_controlled_domains {
enum PrivateRegistryFilter { EXCLUDE_PRIVATE_REGISTRIES, INCLUDE_PRIVATE_REGISTRIES };
inline std::string GetDomainAndRegistry(const GURL& url, PrivateRegistryFilter) {
  const std::string& host = url.host();
  if (host.empty() || host.find_first_not_of("0123456789.") == std::string::npos) return std::string();
  for (std::string_view suffix : {"co.uk", "github.io", "com", "net", "org", "uk", "io", "de"}) {
    const std::string dotted = "." + std::string(suffix);
    if (host == suffix) return std::string();
    if (host.ends_with(dotted)) {
      const std::string_view rest = std::string_view(host).substr(0, host.size() - dotted.size());
      const size_t dot = rest.rfind('.');
      return std::string(dot == std::string_view::npos ? rest : rest.substr(dot + 1)) + dotted;
    }
  }
  return std::string();
}
}
