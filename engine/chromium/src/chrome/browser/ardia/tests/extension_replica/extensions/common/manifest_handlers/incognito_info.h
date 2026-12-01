#pragma once
#include "extensions/common/extension.h"
namespace extensions {
struct IncognitoInfo {
  static bool IsSplitMode(const Extension*) { return false; }
};
}
