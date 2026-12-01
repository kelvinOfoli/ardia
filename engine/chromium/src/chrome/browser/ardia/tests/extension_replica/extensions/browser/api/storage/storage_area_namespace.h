#pragma once
#include <string>
namespace extensions {
enum class StorageAreaNamespace { kLocal, kSync, kManaged, kSession, kInvalid };
namespace settings_namespace {
enum Namespace { LOCAL, SYNC, MANAGED, INVALID };
}
inline const char* StorageAreaToString(StorageAreaNamespace area) {
  switch (area) {
    case StorageAreaNamespace::kLocal: return "local";
    case StorageAreaNamespace::kSync: return "sync";
    case StorageAreaNamespace::kManaged: return "managed";
    case StorageAreaNamespace::kSession: return "session";
    case StorageAreaNamespace::kInvalid: return "invalid";
  }
  return "invalid";
}
inline StorageAreaNamespace StorageAreaFromString(const std::string& text) {
  for (StorageAreaNamespace area : {StorageAreaNamespace::kLocal, StorageAreaNamespace::kSync,
                                    StorageAreaNamespace::kManaged, StorageAreaNamespace::kSession}) {
    if (text == StorageAreaToString(area)) return area;
  }
  return StorageAreaNamespace::kInvalid;
}
inline settings_namespace::Namespace StorageAreaToSettingsNamespace(StorageAreaNamespace area) {
  return area == StorageAreaNamespace::kSync ? settings_namespace::SYNC : settings_namespace::LOCAL;
}
}
