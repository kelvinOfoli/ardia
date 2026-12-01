#pragma once
#include <optional>
#include <string>
#include <utility>
#include <vector>
#include "base/memory/scoped_refptr.h"
#include "base/values.h"
#include "chrome/browser/profiles/profile.h"
#include "extensions/browser/api/storage/storage_area_namespace.h"
#include "extensions/common/extension.h"
namespace extensions {
class StorageFrontend {
 public:
  struct ResultStatus {
    bool success = true;
    std::optional<std::string> error;
  };
  struct GetResult {
    ResultStatus status;
    std::optional<base::DictValue> data;
  };
  struct GetKeysResult {
    ResultStatus status;
    std::optional<base::ListValue> data;
  };
  static StorageFrontend* Get(Profile*) { return instance; }
  bool IsStorageEnabled(settings_namespace::Namespace) const { return true; }
  template <typename Callback>
  void GetValues(scoped_refptr<const Extension>, StorageAreaNamespace, std::optional<std::vector<std::string>>,
                 Callback callback) {
    std::move(callback)(GetResult{{}, base::DictValue()});
  }
  template <typename Callback>
  void GetKeys(scoped_refptr<const Extension>, StorageAreaNamespace, Callback callback) {
    std::move(callback)(GetKeysResult{{}, base::ListValue()});
  }
  template <typename Callback>
  void Set(scoped_refptr<const Extension>, StorageAreaNamespace area, base::DictValue, Callback callback) {
    writes.push_back(std::string("set ") + StorageAreaToString(area));
    std::move(callback)(ResultStatus{});
  }
  template <typename Callback>
  void Remove(scoped_refptr<const Extension>, StorageAreaNamespace area, const std::vector<std::string>&,
              Callback callback) {
    writes.push_back(std::string("remove ") + StorageAreaToString(area));
    std::move(callback)(ResultStatus{});
  }
  template <typename Callback>
  void Clear(scoped_refptr<const Extension>, StorageAreaNamespace area, Callback callback) {
    writes.push_back(std::string("clear ") + StorageAreaToString(area));
    std::move(callback)(ResultStatus{});
  }
  template <typename Callback>
  void GetBytesInUse(scoped_refptr<const Extension>, StorageAreaNamespace, std::optional<std::vector<std::string>>,
                     Callback callback) {
    std::move(callback)(size_t{0});
  }
  std::vector<std::string> writes;
  static inline StorageFrontend* instance = nullptr;
};
}
