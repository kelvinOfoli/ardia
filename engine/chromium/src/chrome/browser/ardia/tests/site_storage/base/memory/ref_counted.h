#pragma once
#include <utility>
#include "base/memory/scoped_refptr.h"
namespace base {
template <typename T>
class RefCounted {
 public:
  void AddRef() const { ++count_; }
  void Release() const {
    if (--count_ == 0) delete static_cast<const T*>(this);
  }

 protected:
  RefCounted() = default;
  ~RefCounted() = default;

 private:
  mutable int count_ = 0;
};
template <typename T, typename... Args>
scoped_refptr<T> MakeRefCounted(Args&&... args) {
  return scoped_refptr<T>(new T(std::forward<Args>(args)...));
}
}
