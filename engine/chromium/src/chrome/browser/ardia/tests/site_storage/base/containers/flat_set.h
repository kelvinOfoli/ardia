#pragma once
#include <set>
namespace base {
template <typename T>
class flat_set : public std::set<T> {};
}
