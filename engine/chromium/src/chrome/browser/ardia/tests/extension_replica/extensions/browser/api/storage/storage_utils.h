#pragma once
#include <string>
#include "chrome/browser/profiles/profile.h"
#include "extensions/browser/api/storage/storage_area_namespace.h"
#include "extensions/common/api/storage.h"
namespace extensions::storage_utils {
inline api::storage::AccessLevel GetAccessLevelForArea(const std::string&, Profile&, StorageAreaNamespace) {
  return api::storage::AccessLevel::kTrustedAndUntrustedContexts;
}
inline void SetAccessLevelForArea(const std::string&, Profile&, StorageAreaNamespace, api::storage::AccessLevel) {}
}
