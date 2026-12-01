#pragma once
#include <string>
namespace extensions::api::storage {
enum class AccessLevel { kNone, kTrustedContexts, kTrustedAndUntrustedContexts };
inline AccessLevel ParseAccessLevel(const std::string& text) {
  if (text == "TRUSTED_CONTEXTS") return AccessLevel::kTrustedContexts;
  if (text == "TRUSTED_AND_UNTRUSTED_CONTEXTS") return AccessLevel::kTrustedAndUntrustedContexts;
  return AccessLevel::kNone;
}
}
