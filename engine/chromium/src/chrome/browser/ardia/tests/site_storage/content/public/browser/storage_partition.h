#pragma once
#include "components/services/storage/public/mojom/local_storage_control.mojom.h"
namespace content {
class StoragePartition {
 public:
  storage::mojom::LocalStorageControl* GetLocalStorageControl() { return &local_storage; }
  storage::mojom::LocalStorageControl local_storage;
};
}
