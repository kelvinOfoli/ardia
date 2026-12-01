#pragma once
#include <utility>
template <typename T>
class scoped_refptr {
 public:
  scoped_refptr() = default;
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
