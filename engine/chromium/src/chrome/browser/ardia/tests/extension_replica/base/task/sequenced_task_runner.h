#pragma once
#include <utility>
#define FROM_HERE 0
namespace base {
class SequencedTaskRunner {
 public:
  static SequencedTaskRunner* GetCurrentDefault() {
    static SequencedTaskRunner runner;
    return &runner;
  }
  template <typename Task>
  void PostTask(int, Task task) {
    std::move(task)();
  }
};
}
