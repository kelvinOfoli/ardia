#pragma once
#include <cstdint>
#include <memory>
#include <set>
#include <string>
#include "base/time/time.h"
#include "content/public/browser/browsing_data_filter_builder.h"
#include "content/public/browser/storage_partition.h"
#include "site_storage_tasks.h"
namespace content {
class BrowsingDataRemover {
 public:
  static constexpr uint64_t DATA_TYPE_LOCAL_STORAGE = 1 << 3;
  static constexpr uint64_t DATA_TYPE_INDEXED_DB = 1 << 2;
  static constexpr uint64_t DATA_TYPE_DOM_STORAGE = DATA_TYPE_LOCAL_STORAGE | DATA_TYPE_INDEXED_DB;
  static constexpr uint64_t DATA_TYPE_COOKIES = 1 << 7;
  static constexpr uint64_t DATA_TYPE_CACHE = 1 << 8;
  static constexpr uint64_t DATA_TYPE_DOWNLOADS = 1 << 9;
  static constexpr uint64_t ORIGIN_TYPE_UNPROTECTED_WEB = 1;
  static constexpr uint64_t ORIGIN_TYPE_PROTECTED_WEB = 2;
  class Observer {
   public:
    virtual ~Observer() = default;
    virtual void OnBrowsingDataRemoverDone(uint64_t failed_data_types) = 0;
  };
  explicit BrowsingDataRemover(StoragePartition* partition) : partition_(partition) {}
  void AddObserver(Observer* observer) { observers_.insert(observer); }
  void RemoveObserver(Observer* observer) { observers_.erase(observer); }
  void RemoveAndReply(base::Time, base::Time, uint64_t mask, uint64_t, Observer* observer) {
    ++removals;
    test::Post([this, mask, observer] {
      if (mask & DATA_TYPE_LOCAL_STORAGE) partition_->local_storage.WipeEverything();
      if (mask & DATA_TYPE_COOKIES) partition_->cookie_manager.cookies.clear();
      observer->OnBrowsingDataRemoverDone(0);
    });
  }
  void RemoveWithFilterAndReply(base::Time, base::Time, uint64_t mask, uint64_t,
                                std::unique_ptr<BrowsingDataFilterBuilder> filter, Observer* observer) {
    ++removals;
    std::string domain = filter->domain;
    test::Post([this, mask, domain, observer] {
      if (mask & DATA_TYPE_LOCAL_STORAGE) partition_->local_storage.WipeDomain(domain);
      observer->OnBrowsingDataRemoverDone(0);
    });
  }
  int removals = 0;

 private:
  StoragePartition* partition_;
  std::set<Observer*> observers_;
};
}
