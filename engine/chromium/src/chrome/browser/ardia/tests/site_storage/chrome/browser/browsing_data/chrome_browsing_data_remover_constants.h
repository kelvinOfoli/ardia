#pragma once
#include <cstdint>
#include "content/public/browser/browsing_data_remover.h"
namespace chrome_browsing_data_remover {
constexpr uint64_t DATA_TYPE_HISTORY = uint64_t{1} << 40;
constexpr uint64_t DATA_TYPE_FORM_DATA = uint64_t{1} << 41;
constexpr uint64_t DATA_TYPE_CONTENT_SETTINGS = uint64_t{1} << 42;
constexpr uint64_t DATA_TYPE_EXTERNAL_PROTOCOL_DATA = uint64_t{1} << 43;
constexpr uint64_t DATA_TYPE_SITE_DATA = content::BrowsingDataRemover::DATA_TYPE_COOKIES |
                                         content::BrowsingDataRemover::DATA_TYPE_DOM_STORAGE |
                                         DATA_TYPE_EXTERNAL_PROTOCOL_DATA;
}
