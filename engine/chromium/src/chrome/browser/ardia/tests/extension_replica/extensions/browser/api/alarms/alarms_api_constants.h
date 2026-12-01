#pragma once
#include "base/time/time.h"
namespace extensions::alarms_api_constants {
inline base::TimeDelta GetMinimumDelay(bool, int) { return base::Minutes(0.5); }
}
