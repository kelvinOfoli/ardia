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
  bool is_none() const { return std::holds_alternative<std::monostate>(data_); }
  bool is_string() const { return std::holds_alternative<std::string>(data_); }
  bool is_list() const { return GetIfList() != nullptr; }
  const std::string& GetString() const { return std::get<std::string>(data_); }
  const bool* AsBool() const { return std::get_if<bool>(&data_); }
  const int* AsInt() const { return std::get_if<int>(&data_); }
  const double* AsDouble() const { return std::get_if<double>(&data_); }
  const std::string* AsString() const { return std::get_if<std::string>(&data_); }
  const std::string* GetIfString() const { return AsString(); }
  const DictValue* GetIfDict() const {
    auto* dict = std::get_if<std::shared_ptr<DictValue>>(&data_);
    return dict ? dict->get() : nullptr;
  }
  const ListValue* GetIfList() const {
    auto* list = std::get_if<std::shared_ptr<ListValue>>(&data_);
    return list ? list->get() : nullptr;
  }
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

 private:
  std::map<std::string, Value, std::less<>> entries_;
};
class ListValue {
 public:
  ListValue() = default;
  ListValue(ListValue&&) noexcept = default;
  ListValue& operator=(ListValue&&) noexcept = default;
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
}
