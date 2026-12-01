#pragma once
#include <cstdint>
#include <cstddef>
#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <vector>
#include "base/functional/callback.h"
#include "mojo/public/cpp/bindings/remote.h"
#include "site_storage_tasks.h"
namespace blink::mojom {
struct KeyValue {
  std::vector<uint8_t> key;
  std::vector<uint8_t> value;
};
using KeyValuePtr = std::unique_ptr<KeyValue>;
class StorageArea {
 public:
  using Bytes = std::vector<uint8_t>;
  template <typename Callback>
  void GetAll(mojo::NullRemoteType, Callback callback) {
    test::Post([this, callback = std::move(callback)]() mutable {
      std::vector<KeyValuePtr> data;
      for (const auto& [key, value] : items) data.push_back(std::make_unique<KeyValue>(KeyValue{key, value}));
      std::move(callback)(std::move(data));
    });
  }
  template <typename Callback>
  void Put(Bytes key, Bytes value, std::optional<Bytes>, std::nullptr_t, Callback callback) {
    test::Post([this, key = std::move(key), value = std::move(value), callback = std::move(callback)]() mutable {
      ++puts;
      const bool ok = !refuse_puts;
      if (ok) items[key] = value;
      if (after_put) after_put();
      std::move(callback)(ok);
    });
  }
  template <typename Callback>
  void Delete(Bytes key, std::optional<Bytes>, std::nullptr_t, Callback callback) {
    test::Post([this, key = std::move(key), callback = std::move(callback)]() mutable {
      items.erase(key);
      std::move(callback)();
    });
  }
  std::map<Bytes, Bytes> items;
  int puts = 0;
  bool refuse_puts = false;
  std::function<void()> after_put;
};
}
