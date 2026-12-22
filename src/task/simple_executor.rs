//! Учебный исполнитель: активно опрашивает даже непробуждённые задачи.

use super::Task;
use alloc::collections::VecDeque;
use core::task::{Context, Poll, Waker};

#[derive(Default)]
pub struct SimpleExecutor {
  task_queue: VecDeque<Task>,
}

impl SimpleExecutor {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn spawn(&mut self, task: Task) {
    self.task_queue.push_back(task);
  }

  pub fn run(&mut self) {
    // Современный core предоставляет безопасную замену учебному RawWaker.
    let mut context = Context::from_waker(Waker::noop());
    while let Some(mut task) = self.task_queue.pop_front() {
      match task.poll(&mut context) {
        Poll::Ready(()) => {}
        Poll::Pending => self.task_queue.push_back(task),
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use alloc::rc::Rc;
  use core::{cell::Cell, future::poll_fn};

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn pending_task_is_polled_again_and_removed() {
    let polls = Rc::new(Cell::new(0));
    let count = polls.clone();
    let mut executor = SimpleExecutor::new();
    executor.spawn(Task::new(poll_fn(move |_| {
      count.set(count.get() + 1);
      if count.get() == 3 {
        Poll::Ready(())
      } else {
        Poll::Pending
      }
    })));
    executor.run();
    assert_eq!(polls.get(), 3);
    assert!(executor.task_queue.is_empty());
  }
}
