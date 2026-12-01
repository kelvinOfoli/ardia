// Copyright 2026 Ardia. Apache-2.0.

#include <cstdint>
#include <memory>
#include <string>
#include <utility>

#include "base/containers/flat_set.h"
#include "base/functional/bind.h"
#include "base/memory/weak_ptr.h"
#include "base/scoped_observation.h"
#include "base/task/sequenced_task_runner.h"
#include "chrome/browser/ardia/ac_engine.h"
#include "chrome/browser/ardia/ac_storage_clears.h"
#include "chrome/browser/browsing_data/chrome_browsing_data_remover_constants.h"
#include "content/public/browser/browsing_data_filter_builder.h"
#include "content/public/browser/browsing_data_remover.h"
#include "content/public/browser/storage_partition.h"
#include "net/cookies/cookie_partition_key.h"
#include "net/cookies/cookie_partition_key_collection.h"
#include "net/base/schemeful_site.h"
#include "services/network/public/mojom/cookie_manager.mojom.h"
#include "url/gurl.h"

namespace ardia {
namespace {

net::CookiePartitionKeyCollection PartitionsOf(const std::string& domain) {
  base::flat_set<net::CookiePartitionKey> keys;
  for (const char* scheme : {"https://", "http://"}) {
    const net::SchemefulSite top_level(GURL(scheme + domain));
    for (const net::CookiePartitionKey& key :
         net::CookiePartitionKeyCollection::MatchesSite(top_level)
             .PartitionKeys()) {
      keys.insert(key);
    }
  }
  return net::CookiePartitionKeyCollection(std::move(keys));
}

std::unique_ptr<content::BrowsingDataFilterBuilder> SiteFilter(
    const std::string& domain) {
  auto filter = content::BrowsingDataFilterBuilder::Create(
      content::BrowsingDataFilterBuilder::Mode::kDelete);
  filter->AddRegisterableDomain(domain);
  filter->SetCookiePartitionKeyCollection(PartitionsOf(domain));
  return filter;
}

network::mojom::CookieDeletionFilterPtr CookiesPartitionedUnder(
    const std::string& domain) {
  auto filter = network::mojom::CookieDeletionFilter::New();
  filter->cookie_partition_key_collection = PartitionsOf(domain);
  filter->partitioned_state_only = true;
  return filter;
}

constexpr uint64_t kSiteDataTypes =
    chrome_browsing_data_remover::DATA_TYPE_SITE_DATA &
    ~chrome_browsing_data_remover::DATA_TYPE_EXTERNAL_PROTOCOL_DATA;

class SiteDataCleared : public content::BrowsingDataRemover::Observer {
 public:
  SiteDataCleared(content::BrowsingDataRemover* remover,
                  Reply reply,
                  uint32_t cookies,
                  base::WeakPtr<Profile> profile,
                  std::string domain)
      : reply_(std::move(reply)),
        cookies_(cookies),
        profile_(std::move(profile)),
        domain_(std::move(domain)) {
    observation_.Observe(remover);
  }

  void OnBrowsingDataRemoverDone(uint64_t failed_data_types) override {
    observation_.Reset();
    if (profile_) {
      StateFor<StorageClears>(profile_.get()).EndedSite(domain_);
    }
    base::SequencedTaskRunner::GetCurrentDefault()->PostTask(
        FROM_HERE, base::BindOnce(
                       [](Reply reply, uint32_t cookies, bool storage) {
                         reply.Send(base::DictValue()
                                        .Set("cookies", static_cast<int>(cookies))
                                        .Set("storage", storage));
                       },
                       std::move(reply_), cookies_, failed_data_types == 0));
    delete this;
  }

 private:
  Reply reply_;
  const uint32_t cookies_;
  base::WeakPtr<Profile> profile_;
  const std::string domain_;
  base::ScopedObservation<content::BrowsingDataRemover,
                          content::BrowsingDataRemover::Observer>
      observation_{this};
};

}
}

AC_PROFILE_CALL(ac_site_data_clear, ardia::OffTheRecord::kAllow) {
  const GURL site = ardia::SiteOf(call.String("origin"));
  if (!site.is_valid()) {
    return call.TakeReply().Send(
        base::DictValue().Set("cookies", false).Set("storage", false));
  }
  const std::string domain = ardia::RegistrableDomainOf(site);
  ardia::StateFor<ardia::StorageClears>(call.profile()).BeganSite(domain);
  network::mojom::CookieManager* cookies =
      call.profile()->GetDefaultStoragePartition()
          ->GetCookieManagerForBrowserProcess();
  cookies->DeleteCookies(
      ardia::SiteFilter(domain)->BuildCookieDeletionFilter(),
      base::BindOnce(
          [](ardia::Reply reply, base::WeakPtr<Profile> profile,
             std::string domain, uint32_t own) {
            if (!profile) {
              return reply.Send(base::DictValue()
                                    .Set("cookies", static_cast<int>(own))
                                    .Set("storage", false));
            }
            profile->GetDefaultStoragePartition()
                ->GetCookieManagerForBrowserProcess()
                ->DeleteCookies(
                    ardia::CookiesPartitionedUnder(domain),
                    base::BindOnce(
                        [](ardia::Reply reply, base::WeakPtr<Profile> profile,
                           std::string domain, uint32_t own,
                           uint32_t embedded) {
                          const uint32_t deleted = own + embedded;
                          if (!profile) {
                            return reply.Send(
                                base::DictValue()
                                    .Set("cookies", static_cast<int>(deleted))
                                    .Set("storage", false));
                          }
                          content::BrowsingDataRemover* remover =
                              profile->GetBrowsingDataRemover();
                          remover->RemoveWithFilterAndReply(
                              base::Time(), base::Time::Max(),
                              ardia::kSiteDataTypes,
                              content::BrowsingDataRemover::
                                      ORIGIN_TYPE_UNPROTECTED_WEB |
                                  content::BrowsingDataRemover::
                                      ORIGIN_TYPE_PROTECTED_WEB,
                              ardia::SiteFilter(domain),
                              new ardia::SiteDataCleared(
                                  remover, std::move(reply), deleted, profile,
                                  domain));
                        },
                        std::move(reply), profile, domain, own));
          },
          call.TakeReply(), call.profile()->GetWeakPtr(), domain));
}
