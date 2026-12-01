#pragma once
#include <string>
#include "url/origin.h"
namespace blink {
struct StorageKey {
  static StorageKey CreateFirstParty(const url::Origin& origin) { return StorageKey{origin.Serialize()}; }
  std::string origin;
};
}
