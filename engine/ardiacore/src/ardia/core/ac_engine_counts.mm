#include "ardia/core/ac_engine_counts.h"

#include <array>
#include <cstring>
#include <iterator>
#include <utility>

#include "base/functional/bind.h"
#include "base/location.h"
#include "base/time/time.h"
#include "base/values.h"
#include "chrome/browser/ardia/ac_engine.h"
#include "content/public/browser/browser_task_traits.h"
#include "content/public/browser/browser_thread.h"

extern void (*g_ardia_kept_frame_counted)(const char* what);

namespace ardiacore {

namespace {

constexpr base::TimeDelta kSendAfter = base::Seconds(5);

constexpr const char* kKeys[] = {
    "keptFramesHeld",
    "keptFramesReleasedAtLimit",
    "keptFramesReleasedUnderPressure",
    "memorySaverKeptPageRechecks",
};

static_assert(std::size(kKeys) ==
              static_cast<size_t>(EngineCount::kMemorySaverKeptPageRecheck) +
                  1);

std::array<int, std::size(kKeys)> g_unsent{};
bool g_send_posted = false;

void SendCounts() {
  g_send_posted = false;
  base::DictValue counts;
  for (size_t i = 0; i < std::size(kKeys); ++i) {
    if (g_unsent[i] > 0) {
      counts.Set(kKeys[i], std::exchange(g_unsent[i], 0));
    }
  }
  if (!counts.empty()) {
    ardia::Emit("engine.counts", nullptr,
                base::DictValue().Set("counts", std::move(counts)));
  }
}

void KeptFrameCounted(const char* what) {
  if (!what) {
    return;
  }
  if (std::strcmp(what, "held") == 0) {
    CountForApp(EngineCount::kKeptFrameHeld);
  } else if (std::strcmp(what, "releasedAtLimit") == 0) {
    CountForApp(EngineCount::kKeptFrameReleasedAtLimit);
  } else if (std::strcmp(what, "releasedUnderPressure") == 0) {
    CountForApp(EngineCount::kKeptFrameReleasedUnderPressure);
  }
}

}

void CountForApp(EngineCount count) {
  DCHECK_CURRENTLY_ON(content::BrowserThread::UI);
  ++g_unsent[static_cast<size_t>(count)];
  if (g_send_posted) {
    return;
  }
  g_send_posted = true;
  content::GetUIThreadTaskRunner({})->PostDelayedTask(
      FROM_HERE, base::BindOnce(&SendCounts), kSendAfter);
}

void InstallEngineCounts() {
  g_ardia_kept_frame_counted = &KeptFrameCounted;
}

}
