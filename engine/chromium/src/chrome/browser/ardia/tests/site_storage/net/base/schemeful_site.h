#pragma once
#include "url/gurl.h"
namespace net {
struct SchemefulSite {
  explicit SchemefulSite(const GURL&) {}
};
}
