#pragma once
#include <string>
#include "base/values.h"
namespace extensions {
class ExtensionFunction {
 public:
  void AddRef() const { ++count_; }
  void Release() const {
    if (--count_ == 0) delete this;
  }
  virtual ~ExtensionFunction() = default;
  void SetName(const char* name) { name_ = name; }
  const char* name() const { return name_; }
  void SetArgs(base::ListValue args) { args_ = std::move(args); }
  const base::ListValue& args() const { return args_; }

 private:
  mutable int count_ = 0;
  const char* name_ = nullptr;
  base::ListValue args_;
};
#define STORAGE_FUNCTION(Class, function_name)                                  \
  class Class : public ExtensionFunction {                                      \
   public:                                                                      \
    static constexpr const char* static_function_name() { return function_name; } \
  };
STORAGE_FUNCTION(StorageStorageAreaSetFunction, "storage.set")
STORAGE_FUNCTION(StorageStorageAreaRemoveFunction, "storage.remove")
STORAGE_FUNCTION(StorageStorageAreaClearFunction, "storage.clear")
}
