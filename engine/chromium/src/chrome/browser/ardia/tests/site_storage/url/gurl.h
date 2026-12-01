#pragma once
#include <string>
#include <string_view>
#include "base/strings/string_util.h"
class GURL {
 public:
  GURL() = default;
  explicit GURL(std::string spec) : spec_(std::move(spec)) {
    std::string_view rest = spec_;
    const size_t colon = rest.find("://");
    if (colon == std::string_view::npos) return;
    scheme_ = base::ToLowerASCII(rest.substr(0, colon));
    rest.remove_prefix(colon + 3);
    const size_t end = rest.find_first_of(":/?#");
    std::string_view host = rest.substr(0, end);
    if (host.empty() || host.find_first_of(" %<>\\^`{|}") != std::string_view::npos) return;
    host_ = base::ToLowerASCII(host);
    valid_ = scheme_ == "http" || scheme_ == "https";
  }
  bool is_valid() const { return valid_; }
  bool SchemeIsHTTPOrHTTPS() const { return valid_; }
  const std::string& scheme() const { return scheme_; }
  const std::string& host() const { return host_; }
  const std::string& spec() const { return spec_; }

 private:
  std::string spec_;
  std::string scheme_;
  std::string host_;
  bool valid_ = false;
};
