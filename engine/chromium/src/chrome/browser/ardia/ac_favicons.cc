// Copyright 2026 Ardia. Apache-2.0.

#include <array>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "base/barrier_closure.h"
#include "base/base64.h"
#include "base/files/file_path.h"
#include "base/functional/function_ref.h"
#include "base/location.h"
#include "base/memory/raw_ptr.h"
#include "base/memory/ref_counted_memory.h"
#include "base/no_destructor.h"
#include "base/task/cancelable_task_tracker.h"
#include "base/task/sequenced_task_runner.h"
#include "base/time/time.h"
#include "chrome/browser/ardia/ac_favicon_touch_throttle.h"
#include "chrome/browser/favicon/favicon_service_factory.h"
#include "chrome/browser/ardia/ac_engine.h"
#include "chrome/browser/history/history_service_factory.h"
#include "chrome/browser/profiles/profile.h"
#include "components/dom_distiller/core/url_constants.h"
#include "components/dom_distiller/core/url_utils.h"
#include "components/favicon/core/favicon_service.h"
#include "components/favicon_base/favicon_types.h"
#include "components/favicon_base/favicon_util.h"
#include "components/history/core/browser/history_backend.h"
#include "components/history/core/browser/history_db_task.h"
#include "components/history/core/browser/history_service.h"
#include "components/keyed_service/core/service_access_type.h"
#include "components/webapps/isolated_web_apps/scheme.h"
#include "content/public/common/url_constants.h"
#include "extensions/common/constants.h"
#include "ui/gfx/image/image.h"
#include "url/gurl.h"

namespace favicon {
bool ArdiaRunWithoutRecovery(base::FunctionRef<void()> run);
}

namespace ardia {

namespace {

const base::ListValue& EmptyList() {
  static base::NoDestructor<base::ListValue> empty;
  return *empty;
}

constexpr int kDefaultSize = 32;
constexpr size_t kMaxPerCall = 500;
constexpr base::TimeDelta kTouchAgainAfter = base::Days(1);
constexpr size_t kMaxTouchedEntries = 2048;

enum class Use { kMarkUsed, kReadOnly };

base::CancelableTaskTracker& Tracker() {
  static base::NoDestructor<base::CancelableTaskTracker> tracker;
  return *tracker;
}

favicon::FaviconService* FaviconsFor(Profile* profile) {
  return profile && !profile->IsOffTheRecord()
             ? FaviconServiceFactory::GetForProfile(
                   profile, ServiceAccessType::EXPLICIT_ACCESS)
             : nullptr;
}

history::HistoryService* LoadedHistoryFor(Profile* profile) {
  if (!profile || profile->IsOffTheRecord() || profile->ShutdownStarted()) {
    return nullptr;
  }
  history::HistoryService* history =
      HistoryServiceFactory::GetForProfileIfExists(
          profile, ServiceAccessType::EXPLICIT_ACCESS);
  return history && history->BackendLoaded() ? history : nullptr;
}

using BackendRead =
    base::OnceCallback<std::vector<favicon_base::FaviconRawBitmapResult>(
        history::HistoryBackend*)>;

class ReadWithoutRecovery : public history::HistoryDBTask {
 public:
  ReadWithoutRecovery(BackendRead read,
                      int size,
                      favicon_base::FaviconRawBitmapCallback done)
      : read_(std::move(read)),
        size_(size),
        done_(std::move(done)),
        reply_runner_(base::SequencedTaskRunner::GetCurrentDefault()) {}

  ReadWithoutRecovery(const ReadWithoutRecovery&) = delete;
  ReadWithoutRecovery& operator=(const ReadWithoutRecovery&) = delete;

  ~ReadWithoutRecovery() override {
    if (done_) {
      reply_runner_->PostTask(
          FROM_HERE, base::BindOnce(std::move(done_),
                                    favicon_base::FaviconRawBitmapResult()));
    }
  }

  bool RunOnDBThread(history::HistoryBackend* backend,
                     history::HistoryDatabase* db) override {
    failed_ = favicon::ArdiaRunWithoutRecovery(
        [&] { found_ = std::move(read_).Run(backend); });
    return true;
  }

  void DoneRunOnMainThread() override {
    std::move(done_).Run(
        failed_ || found_.empty()
            ? favicon_base::FaviconRawBitmapResult()
            : favicon_base::ResizeFaviconBitmapResult(size_, found_));
  }

 private:
  BackendRead read_;
  const int size_;
  favicon_base::FaviconRawBitmapCallback done_;
  scoped_refptr<base::SequencedTaskRunner> reply_runner_;
  std::vector<favicon_base::FaviconRawBitmapResult> found_;
  bool failed_ = false;
};

bool DrawnWithoutTheDatabase(const GURL& page) {
  return page.SchemeIs(content::kChromeUIScheme) ||
         page.SchemeIs(extensions::kExtensionScheme) ||
         page.SchemeIs(webapps::kIsolatedAppScheme);
}

GURL StoredPageFor(const GURL& page) {
  return page.SchemeIs(dom_distiller::kDomDistillerScheme)
             ? dom_distiller::url_utils::GetOriginalUrlFromDistillerUrl(page)
             : page;
}

class Source {
 public:
  static std::optional<Source> For(Profile* profile, Use use) {
    if (use == Use::kMarkUsed) {
      favicon::FaviconService* favicons = FaviconsFor(profile);
      return favicons ? std::optional<Source>(Source(favicons, nullptr))
                      : std::nullopt;
    }
    history::HistoryService* history = LoadedHistoryFor(profile);
    favicon::FaviconService* favicons = history ? FaviconsFor(profile) : nullptr;
    return favicons ? std::optional<Source>(Source(favicons, history))
                    : std::nullopt;
  }

  void PageIcon(const GURL& page,
                const favicon_base::IconTypeSet& types,
                int size,
                bool fallback_to_host,
                favicon_base::FaviconRawBitmapCallback done) const {
    if (!history_ || DrawnWithoutTheDatabase(page)) {
      favicons_->GetRawFaviconForPageURL(page, types, size, fallback_to_host,
                                         std::move(done), &Tracker());
      return;
    }
    Read(base::BindOnce(
             [](GURL page, favicon_base::IconTypeSet types, int size,
                history::HistoryBackend* backend) {
               return backend->GetFaviconsForURL(page, types, {size}, false);
             },
             StoredPageFor(page), types, size),
         size, std::move(done));
  }

  void Icon(const GURL& icon,
            int size,
            favicon_base::FaviconRawBitmapCallback done) const {
    if (!history_) {
      favicons_->GetRawFavicon(icon, favicon_base::IconType::kFavicon, size,
                               std::move(done), &Tracker());
      return;
    }
    Read(base::BindOnce(
             [](GURL icon, int size, history::HistoryBackend* backend) {
               return backend->GetFavicon(
                   icon, favicon_base::IconType::kFavicon, {size});
             },
             icon, size),
         size, std::move(done));
  }

 private:
  Source(favicon::FaviconService* favicons, history::HistoryService* history)
      : favicons_(favicons), history_(history) {}

  void Read(BackendRead read,
            int size,
            favicon_base::FaviconRawBitmapCallback done) const {
    history_->ScheduleDBTask(FROM_HERE,
                             std::make_unique<ReadWithoutRecovery>(
                                 std::move(read), size, std::move(done)),
                             &Tracker());
  }

  raw_ptr<favicon::FaviconService> favicons_;
  raw_ptr<history::HistoryService> history_;
};

std::vector<std::string> Strings(const base::ListValue* list) {
  std::vector<std::string> out;
  for (const base::Value& value : list ? *list : EmptyList()) {
    if (value.is_string() && out.size() < kMaxPerCall) {
      out.push_back(value.GetString());
    }
  }
  return out;
}

struct Results {
  Results(Reply reply, base::WeakPtr<Profile> profile)
      : reply(std::move(reply)), profile(std::move(profile)) {}
  Reply reply;
  base::WeakPtr<Profile> profile;
  base::DictValue pages;
  base::DictValue icons;
  std::vector<GURL> used;
};

void MarkUsed(const Results& r) {
  static base::NoDestructor<FaviconTouchThrottle<
      std::pair<base::FilePath, GURL>, base::TimeTicks, base::TimeDelta>>
      touched(kTouchAgainAfter, kMaxTouchedEntries);
  favicon::FaviconService* service = FaviconsFor(r.profile.get());
  if (!service) {
    return;
  }
  const base::TimeTicks now = base::TimeTicks::Now();
  for (const GURL& icon : r.used) {
    if (touched->ShouldTouch({r.profile->GetPath(), icon}, now)) {
      service->TouchOnDemandFavicon(icon);
    }
  }
}

std::string Png(const favicon_base::FaviconRawBitmapResult& result) {
  return base::Base64Encode(*result.bitmap_data);
}

void Found(Results& r,
           const std::string& page,
           const favicon_base::FaviconRawBitmapResult& result) {
  if (result.is_valid()) {
    r.used.push_back(result.icon_url);
    r.pages.Set(page, base::DictValue()
                          .Set("png", Png(result))
                          .Set("icon", result.icon_url.spec()));
  }
}

struct SiteLookup {
  std::array<favicon_base::FaviconRawBitmapResult, 3> found;

  const favicon_base::FaviconRawBitmapResult& Best() const {
    for (const auto& result : found) {
      if (result.is_valid()) {
        return result;
      }
    }
    return found.back();
  }
};

favicon_base::FaviconRawBitmapCallback Into(std::shared_ptr<SiteLookup> lookup,
                                            size_t i,
                                            base::RepeatingClosure all) {
  return base::BindOnce(
      [](std::shared_ptr<SiteLookup> lookup, size_t i,
         base::RepeatingClosure all,
         const favicon_base::FaviconRawBitmapResult& result) {
        lookup->found[i] = result;
        all.Run();
      },
      std::move(lookup), i, std::move(all));
}

void LookUpSite(const Source& source,
                const GURL& url,
                int size,
                std::shared_ptr<Results> r,
                std::string page,
                base::RepeatingClosure done) {
  const GURL home = url.GetWithEmptyPath();
  auto lookup = std::make_shared<SiteLookup>();
  base::RepeatingClosure all = base::BarrierClosure(
      lookup->found.size(),
      base::BindOnce(
          [](std::shared_ptr<Results> r, std::string page,
             std::shared_ptr<SiteLookup> lookup, base::RepeatingClosure done) {
            Found(*r, page, lookup->Best());
            done.Run();
          },
          r, std::move(page), lookup, std::move(done)));
  const favicon_base::IconTypeSet types = {favicon_base::IconType::kFavicon};
  source.PageIcon(home, types, size, false, Into(lookup, 0, all));
  source.Icon(home.Resolve("/favicon.ico"), size, Into(lookup, 1, all));
  source.PageIcon(url, types, size, true, Into(lookup, 2, all));
}

void LookUp(Call& call, Profile* profile, Use use) {
  std::optional<Source> source = Source::For(profile, use);
  if (!source) {
    return call.TakeReply().Error(use == Use::kReadOnly ? "favicons not loaded"
                                                        : "no favicons");
  }
  const int size = static_cast<int>(call.Double("size", kDefaultSize));
  std::vector<std::string> pages = Strings(call.args().FindList("pages"));
  std::vector<std::string> icons = Strings(call.args().FindList("icons"));
  auto results =
      std::make_shared<Results>(call.TakeReply(), profile->GetWeakPtr());
  base::RepeatingClosure done = base::BarrierClosure(
      pages.size() + icons.size(),
      base::BindOnce(
          [](std::shared_ptr<Results> r, Use use) {
            if (use == Use::kMarkUsed) {
              MarkUsed(*r);
            }
            r->reply.Send(base::DictValue()
                              .Set("pages", std::move(r->pages))
                              .Set("icons", std::move(r->icons)));
          },
          results, use));
  const favicon_base::IconTypeSet types = {favicon_base::IconType::kFavicon};
  for (const std::string& page : pages) {
    const GURL url(page);
    const bool site = url.SchemeIsHTTPOrHTTPS();
    source->PageIcon(
        url, types, size, !site,
        base::BindOnce(
            [](base::WeakPtr<Profile> profile, Use use, bool site, GURL url,
               int size, std::shared_ptr<Results> r, std::string page,
               base::RepeatingClosure done,
               const favicon_base::FaviconRawBitmapResult& result) {
              std::optional<Source> source =
                  site && !result.is_valid() ? Source::For(profile.get(), use)
                                             : std::nullopt;
              if (source) {
                LookUpSite(*source, url, size, std::move(r), std::move(page),
                           std::move(done));
                return;
              }
              Found(*r, page, result);
              done.Run();
            },
            profile->GetWeakPtr(), use, site, url, size, results, page, done));
  }
  for (const std::string& icon : icons) {
    source->Icon(
        GURL(icon), size,
        base::BindOnce(
            [](std::shared_ptr<Results> r, std::string icon,
               base::RepeatingClosure done,
               const favicon_base::FaviconRawBitmapResult& result) {
              if (result.is_valid()) {
                r->used.push_back(result.icon_url);
                r->icons.Set(icon, base::DictValue().Set("png", Png(result)));
              }
              done.Run();
            },
            results, icon, done));
  }
}

}

}

using ardia::Call;
using ardia::Reply;

AC_PROFILE_CALL(ac_favicons_get) {
  ardia::LookUp(call, call.profile(), ardia::Use::kMarkUsed);
}

AC_PROFILE_CALL(ac_favicons_peek, ardia::OffTheRecord::kAllow) {
  ardia::LookUp(call, call.profile()->GetOriginalProfile(),
                ardia::Use::kReadOnly);
}

AC_PROFILE_CALL(ac_favicons_set) {
  favicon::FaviconService* service = ardia::FaviconsFor(call.profile());
  if (!service) {
    return call.TakeReply().Error("no favicons");
  }
  GURL page(call.String("page"));
  GURL icon(call.String("icon"));
  std::optional<std::vector<uint8_t>> png = base::Base64Decode(call.String("png"));
  if (!page.is_valid() || !icon.is_valid() || !png || png->empty()) {
    return call.TakeReply().Error("bad arguments");
  }
  gfx::Image image = gfx::Image::CreateFrom1xPNGBytes(*png);
  if (image.IsEmpty()) {
    return call.TakeReply().Error("not a PNG");
  }
  service->SetOnDemandFavicons(
      page, icon, favicon_base::IconType::kFavicon, image,
      base::BindOnce(
          [](Reply reply, bool stored) {
            reply.Send(base::DictValue().Set("stored", stored));
          },
          call.TakeReply()));
}
