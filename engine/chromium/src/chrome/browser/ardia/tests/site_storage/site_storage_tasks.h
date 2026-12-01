#pragma once
#include <deque>
#include <functional>
#include <memory>
#include <utility>
namespace test {
inline std::deque<std::function<void()>>& Queue() {
  static std::deque<std::function<void()>> queue;
  return queue;
}
template <typename Task>
void Post(Task task) {
  auto held = std::make_shared<Task>(std::move(task));
  Queue().push_back([held] { std::move(*held)(); });
}
inline bool RunOne() {
  if (Queue().empty()) return false;
  std::function<void()> task = std::move(Queue().front());
  Queue().pop_front();
  task();
  return true;
}
inline int RunAll() {
  int ran = 0;
  while (RunOne()) ++ran;
  return ran;
}
}
