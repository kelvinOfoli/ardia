#pragma once
#include "site_storage_tasks.h"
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
    test::Post(std::move(task));
  }
};
}
