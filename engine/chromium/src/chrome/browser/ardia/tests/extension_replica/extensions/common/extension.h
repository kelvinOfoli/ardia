#pragma once
#include <string>
#include "base/memory/scoped_refptr.h"
namespace extensions {
namespace mojom {
enum class ManifestLocation { kInternal };
}
class Extension : public base::RefCounted<Extension> {
 public:
  explicit Extension(std::string id) : id_(std::move(id)) {}
  const std::string& id() const { return id_; }
  mojom::ManifestLocation location() const { return mojom::ManifestLocation::kInternal; }
  int manifest_version() const { return 3; }

 private:
  std::string id_;
};
}
