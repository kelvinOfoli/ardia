#pragma once
#include <map>
#include <string>
#include <vector>
#include "base/time/time.h"
#include "base/values.h"
#include "extensions/browser/api/storage/storage_api.h"
namespace extensions {
class QuotaService {
 public:
  std::string Assess(const std::string& extension_id, ExtensionFunction* function, const base::ListValue& args,
                     const base::TimeTicks&) {
    const std::string area = args.size() && args[0].is_string() ? args[0].GetString() : "";
    const std::string function_area =
        function->args().size() && function->args()[0].is_string() ? function->args()[0].GetString() : "";
    assessed.push_back(extension_id + " " + function->name() + " " + area + " " + function_area);
    int& used = counts[extension_id + function->name()];
    return ++used > limit ? "This request exceeds the MAX_WRITE_OPERATIONS_PER_MINUTE quota." : "";
  }
  std::vector<std::string> assessed;
  std::map<std::string, int> counts;
  int limit = 1000;
};
class ExtensionSystem {
 public:
  static ExtensionSystem* Get(Profile*) { return instance; }
  QuotaService* quota_service() { return &quota; }
  QuotaService quota;
  static inline ExtensionSystem* instance = nullptr;
};
}
