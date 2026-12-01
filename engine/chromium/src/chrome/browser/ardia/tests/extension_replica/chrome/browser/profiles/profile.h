#pragma once
#include <map>
#include <memory>
#include "base/memory/weak_ptr.h"
#include "content/public/browser/browser_context.h"
namespace base {
class SupportsUserData {
 public:
  class Data {
   public:
    virtual ~Data() = default;
  };
};
}
class Profile : public content::BrowserContext {
 public:
  static Profile* FromBrowserContext(content::BrowserContext* context) { return static_cast<Profile*>(context); }
  bool IsOffTheRecord() const { return false; }
  base::WeakPtr<Profile> GetWeakPtr() { return weak_factory.GetWeakPtr(); }
  base::SupportsUserData::Data* GetUserData(const void* key) {
    auto found = user_data.find(key);
    return found == user_data.end() ? nullptr : found->second.get();
  }
  void SetUserData(const void* key, std::unique_ptr<base::SupportsUserData::Data> data) {
    user_data[key] = std::move(data);
  }
  std::map<const void*, std::unique_ptr<base::SupportsUserData::Data>> user_data;
  base::WeakPtrFactory<Profile> weak_factory{this};
};
