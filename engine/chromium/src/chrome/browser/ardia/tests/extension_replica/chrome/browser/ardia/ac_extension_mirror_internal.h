#pragma once
#include <set>
#include <string>
#include <string_view>
#include "base/memory/scoped_refptr.h"
#include "chrome/browser/ardia/ac_engine.h"
#include "extensions/common/extension.h"
#include "extensions/common/extension_id.h"
#include "extensions/common/mojom/api_permission_id.mojom-shared.h"
namespace ardia::mirror {
inline Profile* PrimaryProfile(const Call& call) { return call.profile(); }
inline Profile* PrimaryProfile(content::BrowserContext* context) { return static_cast<Profile*>(context); }
inline bool ForPrivateSession(const Call&) { return false; }
inline scoped_refptr<const extensions::Extension> EnabledExtension(Profile*, const std::string& id) {
  return scoped_refptr<const extensions::Extension>(new extensions::Extension(id));
}
inline scoped_refptr<const extensions::Extension> CallerExtension(Call& call, Reply&) {
  return EnabledExtension(call.profile(), call.String("id"));
}
inline scoped_refptr<const extensions::Extension> ExtensionFor(Call& call, Reply& reply,
                                                               extensions::mojom::APIPermissionID,
                                                               std::string_view) {
  return CallerExtension(call, reply);
}
class Watched : public ProfileState {
 public:
  explicit Watched(Profile* profile) : ProfileState(profile) {}
  void Set(const extensions::ExtensionId& id, bool on) {
    if (on) ids_.insert(id); else ids_.erase(id);
  }
  bool Has(const extensions::ExtensionId& id) const { return ids_.count(id) > 0; }

 private:
  std::set<extensions::ExtensionId> ids_;
};
template <typename T>
bool IsWatched(content::BrowserContext* context, const extensions::ExtensionId& id) {
  const T* watched = ExistingStateFor<T>(PrimaryProfile(context));
  return watched && watched->Has(id);
}
}
