// Copyright 2026 Ardia. Apache-2.0.

#include <string>

#include "base/strings/string_util.h"
#include "base/values.h"
#include "chrome/browser/ardia/ac_engine.h"
#include "net/base/registry_controlled_domains/registry_controlled_domain.h"
#include "url/gurl.h"

AC_ARGS_CALL(ac_registrable_domains) {
  constexpr size_t kMaxHosts = 256;
  const base::ListValue* hosts = call.args().FindList("hosts");
  if (!hosts || hosts->size() > kMaxHosts) {
    return call.TakeReply().Error("hosts must be a list of at most 256 names");
  }
  base::ListValue domains;
  for (const base::Value& host : *hosts) {
    const std::string name = host.is_string() ? host.GetString() : std::string();
    const GURL url("https://" + name + "/");
    const std::string domain =
        url.is_valid() && url.host() == base::ToLowerASCII(name)
            ? net::registry_controlled_domains::GetDomainAndRegistry(
                  url, net::registry_controlled_domains::INCLUDE_PRIVATE_REGISTRIES)
            : std::string();
    domains.Append(domain.empty() ? name : domain);
  }
  call.TakeReply().Send(base::DictValue().Set("domains", std::move(domains)));
}
