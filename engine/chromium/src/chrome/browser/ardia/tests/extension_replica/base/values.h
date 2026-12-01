#pragma once
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <variant>
#include <vector>
namespace base {
class DictValue;
class ListValue;
class Value {
 public:
  Value() = default;
  explicit Value(bool value) : data_(value) {}
  explicit Value(int value) : data_(value) {}
  explicit Value(double value) : data_(value) {}
  explicit Value(const char* value) : data_(std::string(value)) {}
  explicit Value(std::string value) : data_(std::move(value)) {}
  explicit Value(DictValue value);
  explicit Value(ListValue value);
  Value(Value&&) noexcept = default;
  Value& operator=(Value&&) noexcept = default;
  Value Clone() const;
  bool is_none() const { return std::holds_alternative<std::monostate>(data_); }
  bool is_string() const { return std::holds_alternative<std::string>(data_); }
  bool is_list() const { return GetIfList() != nullptr; }
  bool is_dict() const { return GetIfDict() != nullptr; }
  const std::string& GetString() const { return std::get<std::string>(data_); }
  const std::string* GetIfString() const { return std::get_if<std::string>(&data_); }
  const bool* AsBool() const { return std::get_if<bool>(&data_); }
  const int* AsInt() const { return std::get_if<int>(&data_); }
  const double* AsDouble() const { return std::get_if<double>(&data_); }
  const std::string* AsString() const { return GetIfString(); }
  const DictValue* GetIfDict() const {
    auto* dict = std::get_if<std::shared_ptr<DictValue>>(&data_);
    return dict ? dict->get() : nullptr;
  }
  const ListValue* GetIfList() const {
    auto* list = std::get_if<std::shared_ptr<ListValue>>(&data_);
    return list ? list->get() : nullptr;
  }
  const DictValue& GetDict() const { return *GetIfDict(); }
  const ListValue& GetList() const { return *GetIfList(); }

 private:
  std::variant<std::monostate, bool, int, double, std::string, std::shared_ptr<DictValue>, std::shared_ptr<ListValue>>
      data_;
};
class DictValue {
 public:
  DictValue() = default;
  DictValue(DictValue&&) noexcept = default;
  DictValue& operator=(DictValue&&) noexcept = default;
  DictValue Clone() const {
    DictValue copy;
    for (const auto& entry : entries_) copy.entries_.emplace(entry.first, entry.second.Clone());
    return copy;
  }
  template <typename T>
  DictValue&& Set(std::string_view key, T value) && {
    entries_.insert_or_assign(std::string(key), Value(std::move(value)));
    return std::move(*this);
  }
  template <typename T>
  DictValue& Set(std::string_view key, T value) & {
    entries_.insert_or_assign(std::string(key), Value(std::move(value)));
    return *this;
  }
  DictValue& Set(std::string_view key, Value value) & {
    entries_.insert_or_assign(std::string(key), std::move(value));
    return *this;
  }
  DictValue&& Set(std::string_view key, Value value) && {
    entries_.insert_or_assign(std::string(key), std::move(value));
    return std::move(*this);
  }
  void Merge(DictValue other) {
    for (auto& [key, value] : other.entries_) entries_.insert_or_assign(key, std::move(value));
  }
  size_t EstimateMemoryUsage() const { return entries_.size() * 64; }
  size_t size() const { return entries_.size(); }
  const Value* Find(std::string_view key) const {
    auto found = entries_.find(key);
    return found == entries_.end() ? nullptr : &found->second;
  }
  const std::string* FindString(std::string_view key) const {
    const Value* value = Find(key);
    return value ? value->AsString() : nullptr;
  }
  std::optional<bool> FindBool(std::string_view key) const {
    const Value* value = Find(key);
    return value && value->AsBool() ? std::optional<bool>(*value->AsBool()) : std::nullopt;
  }
  std::optional<int> FindInt(std::string_view key) const {
    const Value* value = Find(key);
    return value && value->AsInt() ? std::optional<int>(*value->AsInt()) : std::nullopt;
  }
  std::optional<double> FindDouble(std::string_view key) const {
    const Value* value = Find(key);
    if (!value) return std::nullopt;
    if (value->AsDouble()) return *value->AsDouble();
    if (value->AsInt()) return *value->AsInt();
    return std::nullopt;
  }
  const DictValue* FindDict(std::string_view key) const {
    const Value* value = Find(key);
    return value ? value->GetIfDict() : nullptr;
  }
  const ListValue* FindList(std::string_view key) const {
    const Value* value = Find(key);
    return value ? value->GetIfList() : nullptr;
  }
  struct Iterator {
    std::map<std::string, Value, std::less<>>::const_iterator at;
    std::pair<const std::string&, const Value&> operator*() const { return {at->first, at->second}; }
    Iterator& operator++() {
      ++at;
      return *this;
    }
    bool operator!=(const Iterator& other) const { return at != other.at; }
  };
  Iterator begin() const { return {entries_.begin()}; }
  Iterator end() const { return {entries_.end()}; }

 private:
  std::map<std::string, Value, std::less<>> entries_;
};
class ListValue {
 public:
  ListValue() = default;
  ListValue(ListValue&&) noexcept = default;
  ListValue& operator=(ListValue&&) noexcept = default;
  ListValue Clone() const {
    ListValue copy;
    for (const Value& value : items_) copy.items_.push_back(value.Clone());
    return copy;
  }
  template <typename T>
  ListValue& Append(T value) & {
    Push(std::move(value));
    return *this;
  }
  template <typename T>
  ListValue&& Append(T value) && {
    Push(std::move(value));
    return std::move(*this);
  }
  size_t size() const { return items_.size(); }
  const Value& operator[](size_t index) const { return items_[index]; }
  auto begin() const { return items_.begin(); }
  auto end() const { return items_.end(); }

 private:
  void Push(Value value) { items_.push_back(std::move(value)); }
  template <typename T>
  void Push(T value) { items_.push_back(Value(std::move(value))); }
  std::vector<Value> items_;
};
inline Value::Value(DictValue value) : data_(std::make_shared<DictValue>(std::move(value))) {}
inline Value::Value(ListValue value) : data_(std::make_shared<ListValue>(std::move(value))) {}
inline Value Value::Clone() const {
  if (auto* dict = GetIfDict()) return Value(dict->Clone());
  if (auto* list = GetIfList()) return Value(list->Clone());
  Value copy;
  std::visit([&](const auto& held) {
    using Held = std::decay_t<decltype(held)>;
    if constexpr (!std::is_same_v<Held, std::shared_ptr<DictValue>> && !std::is_same_v<Held, std::shared_ptr<ListValue>>)
      copy.data_ = held;
  }, data_);
  return copy;
}
}
