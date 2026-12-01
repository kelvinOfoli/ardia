#pragma once
#include <map>
#include <memory>
#include <string>
#include <vector>
#include "mojo/public/cpp/bindings/remote.h"
#include "third_party/blink/public/common/storage_key/storage_key.h"
#include "third_party/blink/public/mojom/dom_storage/storage_area.mojom.h"
namespace storage::mojom {
class LocalStorageControl {
 public:
  void BindStorageArea(const blink::StorageKey& key, mojo::PendingReceiver<blink::mojom::StorageArea> receiver) {
    auto& area = areas[key.origin];
    if (!area) area = std::make_shared<blink::mojom::StorageArea>();
    *receiver.slot = area;
  }
  void WipeEverything() {
    for (auto& [origin, area] : areas) area->items.clear();
  }
  void WipeDomain(const std::string& domain) {
    for (auto& [origin, area] : areas) {
      const std::string host = origin.substr(origin.find("://") + 3);
      if (host == domain || (host.size() > domain.size() && host.ends_with("." + domain))) area->items.clear();
    }
  }
  void WipeOrigin(const std::string& origin) {
    if (areas.count(origin)) areas[origin]->items.clear();
  }
  std::map<std::string, std::shared_ptr<blink::mojom::StorageArea>> areas;
};
}
