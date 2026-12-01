#pragma once
#include <utility>
template <typename T>
class scoped_refptr {
 public:
  scoped_refptr() = default;
  scoped_refptr(std::nullptr_t) {}
  explicit scoped_refptr(T* pointer) : pointer_(pointer) {
    if (pointer_) pointer_->AddRef();
  }
  scoped_refptr(const scoped_refptr& other) : scoped_refptr(other.pointer_) {}
  scoped_refptr(scoped_refptr&& other) noexcept : pointer_(std::exchange(other.pointer_, nullptr)) {}
  scoped_refptr& operator=(scoped_refptr other) {
    std::swap(pointer_, other.pointer_);
    return *this;
  }
  ~scoped_refptr() {
    if (pointer_) pointer_->Release();
  }
  T* get() const { return pointer_; }
  T* operator->() const { return pointer_; }
  explicit operator bool() const { return pointer_ != nullptr; }

 private:
  T* pointer_ = nullptr;
};
namespace base {
template <typename T, typename... Args>
scoped_refptr<T> MakeRefCounted(Args&&... args) {
  return scoped_refptr<T>(new T(std::forward<Args>(args)...));
}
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
}
