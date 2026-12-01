#pragma once
#include "components/services/storage/public/mojom/local_storage_control.mojom.h"
#include "services/network/public/mojom/cookie_manager.mojom.h"
namespace content {
class StoragePartition {
 public:
  storage::mojom::LocalStorageControl* GetLocalStorageControl() { return &local_storage; }
  network::mojom::CookieManager* GetCookieManagerForBrowserProcess() { return &cookie_manager; }
  storage::mojom::LocalStorageControl local_storage;
  network::mojom::CookieManager cookie_manager;
};
}
