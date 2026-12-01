#pragma once
#include <cstdio>
#include <string>
namespace base {
template <typename... Args>
std::string StringPrintf(const char* format, Args... args) {
  char buffer[512];
  std::snprintf(buffer, sizeof buffer, format, args...);
  return buffer;
}
}
