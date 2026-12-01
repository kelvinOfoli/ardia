#pragma once
#include <string>
#include "url/gurl.h"
namespace url {
class Origin {
 public:
  static Origin Create(const GURL& url) {
    Origin origin;
    origin.serialized_ = url.scheme() + "://" + url.host();
    return origin;
  }
  std::string Serialize() const { return serialized_; }
  GURL GetURL() const { return GURL(serialized_ + "/"); }

 private:
  std::string serialized_;
};
}
