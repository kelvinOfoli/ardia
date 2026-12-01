#pragma once
#include <cstddef>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include "base/memory/weak_ptr.h"
#include "base/values.h"
#include "content/public/browser/storage_partition.h"
namespace base {
class SupportsUserData {
 public:
  class Data {
   public:
    virtual ~Data() = default;
  };
};
}
class Profile {
 public:
  base::SupportsUserData::Data* GetUserData(const void* key) {
    auto found = user_data.find(key);
    return found == user_data.end() ? nullptr : found->second.get();
  }
  void SetUserData(const void* key, std::unique_ptr<base::SupportsUserData::Data> data) {
    user_data[key] = std::move(data);
  }
  std::map<const void*, std::unique_ptr<base::SupportsUserData::Data>> user_data;
  content::StoragePartition* GetDefaultStoragePartition() { return &partition; }
  base::WeakPtr<Profile> GetWeakPtr() { return weak_factory.GetWeakPtr(); }
  content::StoragePartition partition;
  base::WeakPtrFactory<Profile> weak_factory{this};
};
namespace ardia {
class ProfileState : public base::SupportsUserData::Data {
 public:
  explicit ProfileState(Profile* profile) : profile_(profile) {}
  Profile* profile() const { return profile_; }

 private:
  Profile* profile_;
};
template <typename T>
const void* StateKey() {
  static const int kKey = 0;
  return &kKey;
}
template <typename T>
T* ExistingStateFor(Profile* profile) {
  return static_cast<T*>(profile->GetUserData(StateKey<T>()));
}
template <typename T>
T& StateFor(Profile* profile) {
  T* state = ExistingStateFor<T>(profile);
  if (!state) {
    auto owned = std::make_unique<T>(profile);
    state = owned.get();
    profile->SetUserData(StateKey<T>(), std::move(owned));
  }
  return *state;
}
struct Sensitive {
  size_t max_bytes;
};
struct Outcome {
  int replies = 0;
  bool ok = false;
  std::string error;
  base::DictValue result;
};
class Reply {
 public:
  explicit Reply(Outcome* outcome) : outcome_(outcome) {}
  Reply(Reply&& other) : outcome_(std::exchange(other.outcome_, nullptr)) {}
  Reply& operator=(Reply&& other) {
    outcome_ = std::exchange(other.outcome_, nullptr);
    return *this;
  }
  ~Reply() {
    if (outcome_) Error("no reply");
  }
  void Send(base::DictValue result) {
    if (!outcome_) return;
    ++outcome_->replies;
    outcome_->ok = true;
    outcome_->result = std::move(result);
    outcome_ = nullptr;
  }
  void Error(std::string_view message) {
    if (!outcome_) return;
    ++outcome_->replies;
    outcome_->ok = false;
    outcome_->error = std::string(message);
    outcome_ = nullptr;
  }

 private:
  Outcome* outcome_;
};
class Call {
 public:
  Call(Profile* profile, base::DictValue args, Outcome* outcome)
      : profile_(profile), args_(std::move(args)), reply_(outcome) {}
  Profile* profile() const { return profile_; }
  const base::DictValue& args() const { return args_; }
  bool Bool(std::string_view key, bool fallback = false) const { return args_.FindBool(key).value_or(fallback); }
  Reply TakeReply() { return std::move(reply_); }

 private:
  Profile* profile_;
  base::DictValue args_;
  Reply reply_;
};
}
#define AC_PROFILE_CALL(name, ...)                       \
  extern const ardia::Sensitive name##_sensitive;        \
  const ardia::Sensitive name##_sensitive = __VA_ARGS__; \
  void name(ardia::Call& call)
