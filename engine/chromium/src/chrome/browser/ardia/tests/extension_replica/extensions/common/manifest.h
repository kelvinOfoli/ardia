#pragma once
#include "extensions/common/extension.h"
namespace extensions {
struct Manifest {
  static bool IsUnpackedLocation(mojom::ManifestLocation) { return false; }
};
}
