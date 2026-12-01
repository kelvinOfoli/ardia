// Copyright 2026 Ardia. Apache-2.0.

#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "base/functional/bind.h"
#include "base/memory/scoped_refptr.h"
#include "base/time/time.h"
#include "base/values.h"
#include "chrome/browser/ardia/ac_engine.h"
#include "chrome/browser/ardia/ac_extension_mirror_internal.h"
#include "chrome/browser/profiles/profile.h"
#include "extensions/browser/api/storage/storage_api.h"
#include "extensions/browser/api/storage/storage_area_namespace.h"
#include "extensions/browser/api/storage/storage_frontend.h"
#include "extensions/browser/api/storage/storage_utils.h"
#include "extensions/browser/extension_system.h"
#include "extensions/browser/quota_service.h"
#include "extensions/common/api/storage.h"
#include "extensions/common/extension.h"
#include "extensions/common/mojom/api_permission_id.mojom-shared.h"

extern void (*g_ardia_extension_storage_changed)(
    content::BrowserContext* context,
    const std::string& extension_id,
    const char* area,
    const base::Value& changes);

namespace ardia {
namespace {

using extensions::StorageAreaNamespace;
using extensions::StorageFrontend;

constexpr size_t kMaxReplyBytes = 25 * 1024 * 1024;

class StorageWatched : public mirror::Watched {
 public:
  using mirror::Watched::Watched;
};

void StorageChanged(content::BrowserContext* context,
                    const std::string& extension_id,
                    const char* area,
                    const base::Value& changes) {
  if (!mirror::IsWatched<StorageWatched>(context, extension_id)) {
    return;
  }
  Profile* profile = mirror::PrimaryProfile(context);
  const StorageAreaNamespace storage_area =
      extensions::StorageAreaFromString(area);
  const bool content_may_read =
      storage_area == StorageAreaNamespace::kInvalid ||
      extensions::storage_utils::GetAccessLevelForArea(
          extension_id, *profile, storage_area) !=
          extensions::api::storage::AccessLevel::kTrustedContexts;
  Emit("extensions.storageChanged", profile,
       base::DictValue()
           .Set("id", extension_id)
           .Set("area", area)
           .Set("contentMayRead", content_may_read)
           .Set("changes", changes.Clone()));
}

void InstallHook() {
  if (!g_ardia_extension_storage_changed) {
    g_ardia_extension_storage_changed = &StorageChanged;
  }
}

struct Area {
  scoped_refptr<const extensions::Extension> extension;
  StorageAreaNamespace area = StorageAreaNamespace::kInvalid;
  StorageFrontend* frontend = nullptr;
};

std::optional<Area> AreaFor(Call& call, Reply& reply, bool writes) {
  scoped_refptr<const extensions::Extension> extension = mirror::ExtensionFor(
      call, reply, extensions::mojom::APIPermissionID::kStorage, "storage");
  if (!extension) {
    return std::nullopt;
  }
  const StorageAreaNamespace area =
      extensions::StorageAreaFromString(call.String("area"));
  if (area == StorageAreaNamespace::kInvalid) {
    reply.Error("unknown storage area");
    return std::nullopt;
  }
  if (writes && area == StorageAreaNamespace::kManaged) {
    reply.Error("This is a read-only store.");
    return std::nullopt;
  }
  Profile* profile = mirror::PrimaryProfile(call);
  if (call.Bool("content") &&
      extensions::storage_utils::GetAccessLevelForArea(
          extension->id(), *profile, area) ==
          extensions::api::storage::AccessLevel::kTrustedContexts) {
    reply.Error("Access to storage is not allowed from this context.");
    return std::nullopt;
  }
  StorageFrontend* frontend = StorageFrontend::Get(profile);
  if (!frontend) {
    reply.Error("storage isn't available");
    return std::nullopt;
  }
  if (area != StorageAreaNamespace::kSession &&
      !frontend->IsStorageEnabled(
          extensions::StorageAreaToSettingsNamespace(area))) {
    reply.Error("this storage area isn't available");
    return std::nullopt;
  }
  InstallHook();
  return Area{std::move(extension), area, frontend};
}

std::optional<std::vector<std::string>> StringList(const base::ListValue& list) {
  std::vector<std::string> keys;
  keys.reserve(list.size());
  for (const base::Value& value : list) {
    if (const std::string* key = value.GetIfString()) {
      keys.push_back(*key);
    }
  }
  return keys;
}

struct Keys {
  bool valid = true;
  std::optional<std::vector<std::string>> keys;
  std::optional<base::DictValue> defaults;
};

Keys KeysOf(const base::Value* input, bool allow_defaults) {
  Keys out;
  if (!input || input->is_none()) {
    return out;
  }
  if (input->is_string()) {
    out.keys = std::vector<std::string>(1, input->GetString());
  } else if (input->is_list()) {
    out.keys = StringList(input->GetList());
  } else if (allow_defaults && input->is_dict()) {
    std::vector<std::string> keys;
    for (const auto [key, value] : input->GetDict()) {
      keys.push_back(key);
    }
    out.keys = std::move(keys);
    out.defaults = input->GetDict().Clone();
  } else {
    out.valid = false;
  }
  return out;
}

template <typename Function>
bool WithinWriteQuota(Call& call, const Area& area, Reply& reply) {
  if (area.area != StorageAreaNamespace::kSync) {
    return true;
  }
  extensions::ExtensionSystem* system =
      extensions::ExtensionSystem::Get(mirror::PrimaryProfile(call));
  extensions::QuotaService* quota = system ? system->quota_service() : nullptr;
  if (!quota) {
    return true;
  }
  base::ListValue args;
  args.Append(extensions::StorageAreaToString(area.area));
  scoped_refptr<Function> function = base::MakeRefCounted<Function>();
  function->SetName(Function::static_function_name());
  function->SetArgs(args.Clone());
  const std::string violation = quota->Assess(
      area.extension->id(), function.get(), args, base::TimeTicks::Now());
  if (violation.empty()) {
    return true;
  }
  reply.Error(violation);
  return false;
}

void Finished(Reply reply, StorageFrontend::ResultStatus status) {
  if (!status.success) {
    reply.Error(status.error.value_or("storage failed"));
    return;
  }
  reply.Ok();
}

}
}

AC_PROFILE_CALL(ac_extension_storage_get, ardia::OffTheRecord::kAllow) {
  ardia::Reply reply = call.TakeReply();
  std::optional<ardia::Area> area = ardia::AreaFor(call, reply, false);
  if (!area) {
    return;
  }
  ardia::Keys keys = ardia::KeysOf(call.args().Find("keys"), true);
  if (!keys.valid) {
    reply.Error("keys must be null, a string, a list or an object");
    return;
  }
  area->frontend->GetValues(
      area->extension, area->area, std::move(keys.keys),
      base::BindOnce(
          [](ardia::Reply reply, std::optional<base::DictValue> defaults,
             extensions::StorageFrontend::GetResult result) {
            if (!result.status.success || !result.data) {
              reply.Error(result.status.error.value_or("storage failed"));
              return;
            }
            base::DictValue values =
                defaults ? std::move(*defaults) : base::DictValue();
            values.Merge(std::move(*result.data));
            if (values.EstimateMemoryUsage() > ardia::kMaxReplyBytes) {
              reply.Error(
                  "The data is too large for a single get(). Use getKeys() "
                  "and read it in smaller batches.");
              return;
            }
            reply.Send(base::DictValue().Set("values", std::move(values)));
          },
          std::move(reply), std::move(keys.defaults)));
}

AC_PROFILE_CALL(ac_extension_storage_get_keys, ardia::OffTheRecord::kAllow) {
  ardia::Reply reply = call.TakeReply();
  std::optional<ardia::Area> area = ardia::AreaFor(call, reply, false);
  if (!area) {
    return;
  }
  area->frontend->GetKeys(
      area->extension, area->area,
      base::BindOnce(
          [](ardia::Reply reply,
             extensions::StorageFrontend::GetKeysResult result) {
            if (!result.status.success || !result.data) {
              reply.Error(result.status.error.value_or("storage failed"));
              return;
            }
            reply.Send(
                base::DictValue().Set("keys", std::move(*result.data)));
          },
          std::move(reply)));
}

AC_PROFILE_CALL(ac_extension_storage_set, ardia::OffTheRecord::kAllow) {
  ardia::Reply reply = call.TakeReply();
  std::optional<ardia::Area> area = ardia::AreaFor(call, reply, true);
  if (!area) {
    return;
  }
  const base::DictValue* values = call.args().FindDict("values");
  if (!values) {
    reply.Error("values must be an object");
    return;
  }
  if (!ardia::WithinWriteQuota<extensions::StorageStorageAreaSetFunction>(
          call, *area, reply)) {
    return;
  }
  area->frontend->Set(area->extension, area->area, values->Clone(),
                      base::BindOnce(&ardia::Finished, std::move(reply)));
}

AC_PROFILE_CALL(ac_extension_storage_remove, ardia::OffTheRecord::kAllow) {
  ardia::Reply reply = call.TakeReply();
  std::optional<ardia::Area> area = ardia::AreaFor(call, reply, true);
  if (!area) {
    return;
  }
  ardia::Keys keys = ardia::KeysOf(call.args().Find("keys"), false);
  if (!keys.valid || !keys.keys) {
    reply.Error("keys must be a string or a list");
    return;
  }
  if (!ardia::WithinWriteQuota<extensions::StorageStorageAreaRemoveFunction>(
          call, *area, reply)) {
    return;
  }
  area->frontend->Remove(area->extension, area->area, *keys.keys,
                         base::BindOnce(&ardia::Finished, std::move(reply)));
}

AC_PROFILE_CALL(ac_extension_storage_clear, ardia::OffTheRecord::kAllow) {
  ardia::Reply reply = call.TakeReply();
  std::optional<ardia::Area> area = ardia::AreaFor(call, reply, true);
  if (!area) {
    return;
  }
  if (!ardia::WithinWriteQuota<extensions::StorageStorageAreaClearFunction>(
          call, *area, reply)) {
    return;
  }
  area->frontend->Clear(area->extension, area->area,
                        base::BindOnce(&ardia::Finished, std::move(reply)));
}

AC_PROFILE_CALL(ac_extension_storage_get_bytes_in_use,
                ardia::OffTheRecord::kAllow) {
  ardia::Reply reply = call.TakeReply();
  std::optional<ardia::Area> area = ardia::AreaFor(call, reply, false);
  if (!area) {
    return;
  }
  ardia::Keys keys = ardia::KeysOf(call.args().Find("keys"), false);
  if (!keys.valid) {
    reply.Error("keys must be null, a string or a list");
    return;
  }
  area->frontend->GetBytesInUse(
      area->extension, area->area, std::move(keys.keys),
      base::BindOnce(
          [](ardia::Reply reply, size_t bytes) {
            reply.Send(
                base::DictValue().Set("bytes", static_cast<double>(bytes)));
          },
          std::move(reply)));
}

AC_PROFILE_CALL(ac_extension_storage_set_access_level,
                ardia::OffTheRecord::kAllow) {
  ardia::Reply reply = call.TakeReply();
  if (call.Bool("content")) {
    reply.Error("Context cannot set the storage access level");
    return;
  }
  std::optional<ardia::Area> area = ardia::AreaFor(call, reply, false);
  if (!area) {
    return;
  }
  const extensions::api::storage::AccessLevel level =
      extensions::api::storage::ParseAccessLevel(call.String("accessLevel"));
  if (level == extensions::api::storage::AccessLevel::kNone) {
    reply.Error("unknown access level");
    return;
  }
  extensions::storage_utils::SetAccessLevelForArea(
      area->extension->id(), *ardia::mirror::PrimaryProfile(call), area->area,
      level);
  reply.Ok();
}

AC_PROFILE_CALL(ac_extension_storage_watch, ardia::OffTheRecord::kAllow) {
  ardia::Reply reply = call.TakeReply();
  Profile* profile = ardia::mirror::PrimaryProfile(call);
  const std::string id = call.String("id");
  if (id.empty()) {
    reply.Error("id is missing");
    return;
  }
  ardia::InstallHook();
  ardia::StateFor<ardia::StorageWatched>(profile).Set(id, call.Bool("on", true));
  reply.Ok();
}
