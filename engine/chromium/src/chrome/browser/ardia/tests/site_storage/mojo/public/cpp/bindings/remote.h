#pragma once
#include <memory>
namespace mojo {
template <typename T>
struct PendingReceiver {
  std::shared_ptr<T>* slot;
};
struct NullRemoteType {};
inline NullRemoteType NullRemote() { return {}; }
template <typename T>
class Remote {
 public:
  Remote() = default;
  Remote(Remote&&) noexcept = default;
  Remote& operator=(Remote&&) noexcept = default;
  PendingReceiver<T> BindNewPipeAndPassReceiver() { return {&impl_}; }
  T* get() const { return impl_.get(); }
  T* operator->() const { return impl_.get(); }

 private:
  std::shared_ptr<T> impl_;
};
}
