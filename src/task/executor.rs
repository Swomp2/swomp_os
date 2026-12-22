//! Одноядерный исполнитель: ограниченный обход вместо очереди из IRQ.

use super::{Task, TaskId};
use alloc::{collections::BTreeMap, rc::Rc, sync::Arc, task::Wake, vec::Vec};
use core::{
  cell::RefCell,
  sync::atomic::{AtomicU8, Ordering},
  task::{Context, Poll, Waker},
};

pub const MAX_TASKS: usize = 32;
const IDLE: u8 = 0;
const READY: u8 = 1;
const COMPLETED: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
  Ready,
  Waiting,
  Running,
  Cancelling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskInfo {
  pub id: TaskId,
  pub name: &'static str,
  pub state: TaskState,
  pub protected: bool,
}

struct Entry {
  task: Option<Task>,
  name: &'static str,
  protected: bool,
  cancelled: bool,
  wake: Arc<TaskWaker>,
}

/// Только контекст ядра, не IRQ: Rc/RefCell намеренно не являются Send/Sync.
#[derive(Clone)]
pub struct ExecutorHandle {
  tasks: Rc<RefCell<BTreeMap<TaskId, Entry>>>,
}

impl ExecutorHandle {
  pub fn spawn(&self, task: Task) -> Result<TaskId, &'static str> {
    let id = task.id();
    // При ошибке future уничтожается уже после освобождения borrow.
    let error = {
      let tasks = self.tasks.borrow();
      if tasks.len() >= MAX_TASKS {
        Some("task limit")
      } else if tasks.contains_key(&id) {
        Some("duplicate task id")
      } else {
        None
      }
    };
    if let Some(error) = error {
      return Err(error);
    }
    let entry = Entry {
      name: task.name,
      protected: task.protected,
      task: Some(task),
      cancelled: false,
      wake: Arc::new(TaskWaker {
        status: AtomicU8::new(READY),
      }),
    };
    self.tasks.borrow_mut().insert(id, entry);
    Ok(id)
  }

  /// Запрос отмены применяется между poll, в том числе для текущей задачи.
  pub fn cancel(&self, id: TaskId) -> Result<(), &'static str> {
    let mut tasks = self.tasks.borrow_mut();
    let entry = tasks.get_mut(&id).ok_or("task not found")?;
    if entry.protected {
      return Err("protected task");
    }
    entry.cancelled = true;
    Ok(())
  }

  pub fn snapshot(&self) -> Vec<TaskInfo> {
    self
      .tasks
      .borrow()
      .iter()
      .map(|(&id, entry)| TaskInfo {
        id,
        name: entry.name,
        protected: entry.protected,
        state: if entry.cancelled {
          TaskState::Cancelling
        } else if entry.task.is_none() {
          TaskState::Running
        } else if entry.wake.status.load(Ordering::Acquire) == READY {
          TaskState::Ready
        } else {
          TaskState::Waiting
        },
      })
      .collect()
  }
}

pub struct Executor {
  handle: ExecutorHandle,
}

impl Executor {
  pub fn new() -> Self {
    Self {
      handle: ExecutorHandle {
        tasks: Rc::new(RefCell::new(BTreeMap::new())),
      },
    }
  }

  pub fn handle(&self) -> ExecutorHandle {
    self.handle.clone()
  }

  pub fn spawn(&mut self, task: Task) -> Result<TaskId, &'static str> {
    self.handle.spawn(task)
  }

  pub fn run(&mut self) -> ! {
    loop {
      crate::time::service();
      self.run_ready_tasks();
      // Каждый пользовательский квант завершается возвратом сюда. Поэтому
      // даже бесконечные циклы CPL3 не вытесняют shell и обслуживание таймеров.
      if !crate::process::run_one() {
        self.sleep_if_idle();
      }
    }
  }

  /// Не более MAX_TASKS poll за оборот; самопробуждение ждёт следующего обхода.
  pub fn run_ready_tasks(&mut self) {
    let ids: Vec<_> = self.handle.tasks.borrow().keys().copied().collect();
    for id in ids {
      let cancelled = self
        .handle
        .tasks
        .borrow()
        .get(&id)
        .is_some_and(|e| e.cancelled);
      if cancelled {
        self.remove(id);
        continue;
      }
      let selected = {
        let mut tasks = self.handle.tasks.borrow_mut();
        tasks.get_mut(&id).and_then(|entry| {
          if entry
            .wake
            .status
            .compare_exchange(READY, IDLE, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
          {
            Some((
              entry.task.take().expect("задача уже исполняется"),
              entry.wake.clone(),
            ))
          } else {
            None
          }
        })
      };
      let Some((mut task, wake)) = selected else {
        continue;
      };
      let waker = Waker::from(wake);
      // Ни borrow, ни mutex не живут во время poll или уничтожения future.
      let done = task.poll(&mut Context::from_waker(&waker)) == Poll::Ready(());
      let cancelled = self
        .handle
        .tasks
        .borrow()
        .get(&id)
        .is_some_and(|e| e.cancelled);
      if done || cancelled {
        self.remove(id);
        drop(task);
      } else {
        self.handle.tasks.borrow_mut().get_mut(&id).unwrap().task = Some(task);
      }
    }
  }

  fn remove(&self, id: TaskId) {
    let removed = {
      let mut tasks = self.handle.tasks.borrow_mut();
      if let Some(entry) = tasks.get(&id) {
        entry.wake.status.store(COMPLETED, Ordering::Release);
      }
      tasks.remove(&id)
    };
    drop(removed);
  }

  pub fn sleep_if_idle(&self) {
    use x86_64::instructions::interrupts;
    interrupts::disable();
    let work = self
      .handle
      .tasks
      .borrow()
      .values()
      .any(|entry| entry.cancelled || entry.wake.status.load(Ordering::Acquire) == READY);
    if !work && !crate::time::needs_service() {
      interrupts::enable_and_hlt();
    } else {
      interrupts::enable();
    }
  }
}

impl Default for Executor {
  fn default() -> Self {
    Self::new()
  }
}

impl Drop for Executor {
  fn drop(&mut self) {
    // Деструкторы могут обращаться к handle, поэтому извлекаем всю карту.
    let entries = {
      let mut tasks = self.handle.tasks.borrow_mut();
      for entry in tasks.values() {
        entry.wake.status.store(COMPLETED, Ordering::Release);
      }
      core::mem::take(&mut *tasks)
    };
    drop(entries);
  }
}

struct TaskWaker {
  status: AtomicU8,
}

impl TaskWaker {
  fn wake_task(&self) {
    // Один CAS без очереди, выделений и ожидания; COMPLETED необратим.
    let _ = self
      .status
      .compare_exchange(IDLE, READY, Ordering::AcqRel, Ordering::Acquire);
  }
}

impl Wake for TaskWaker {
  fn wake(self: Arc<Self>) {
    self.wake_task();
  }
  fn wake_by_ref(self: &Arc<Self>) {
    self.wake_task();
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use core::{cell::Cell, future::poll_fn};

  #[test_case]
  fn cancelling_sleep_releases_timer_registration() {
    let mut executor = Executor::new();
    let before = crate::time::registrations();
    for _ in 0..64 {
      let id = executor
        .spawn(Task::new(async {
          crate::time::sleep(3_600_000).await.unwrap();
        }))
        .unwrap();
      executor.run_ready_tasks();
      assert_eq!(crate::time::registrations(), before + 1);
      executor.handle().cancel(id).unwrap();
      executor.run_ready_tasks();
      assert_eq!(crate::time::registrations(), before);
    }
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn pending_waits_for_wake_and_completed_is_removed() {
    let polls = Rc::new(Cell::new(0));
    let saved = Rc::new(RefCell::new(None::<Waker>));
    let (count, slot) = (polls.clone(), saved.clone());
    let mut executor = Executor::new();
    executor
      .spawn(Task::new(poll_fn(move |cx| {
        count.set(count.get() + 1);
        *slot.borrow_mut() = Some(cx.waker().clone());
        if count.get() == 2 {
          Poll::Ready(())
        } else {
          Poll::Pending
        }
      })))
      .unwrap();
    executor.run_ready_tasks();
    executor.run_ready_tasks();
    assert_eq!(polls.get(), 1);
    for _ in 0..MAX_TASKS * 3 {
      saved.borrow().as_ref().unwrap().wake_by_ref();
    }
    executor.run_ready_tasks();
    assert_eq!(polls.get(), 2);
    assert!(executor.handle().snapshot().is_empty());
    saved.borrow().as_ref().unwrap().wake_by_ref();
    executor.run_ready_tasks();
    assert_eq!(polls.get(), 2);
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn wake_during_poll_and_stale_ready_entry() {
    let polls = Rc::new(Cell::new(0));
    let count = polls.clone();
    let mut executor = Executor::new();
    executor
      .spawn(Task::new(poll_fn(move |cx| {
        count.set(count.get() + 1);
        for _ in 0..MAX_TASKS * 2 {
          cx.waker().wake_by_ref();
        }
        if count.get() == 1 {
          Poll::Pending
        } else {
          Poll::Ready(())
        }
      })))
      .unwrap();
    executor.run_ready_tasks();
    assert_eq!(polls.get(), 1);
    executor.run_ready_tasks();
    assert_eq!(polls.get(), 2);
    assert!(executor.handle().snapshot().is_empty());
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn full_queue_and_capacity_reuse() {
    let mut executor = Executor::new();
    for _ in 0..MAX_TASKS {
      executor
        .spawn(Task::new(poll_fn(|cx| {
          for _ in 0..MAX_TASKS * 2 {
            cx.waker().wake_by_ref();
          }
          Poll::Ready(())
        })))
        .unwrap();
    }
    assert!(executor.spawn(Task::new(async {})).is_err());
    executor.run_ready_tasks();
    assert!(executor.handle().snapshot().is_empty());
    executor.spawn(Task::new(async {})).unwrap();
    executor.run_ready_tasks();
    assert!(executor.handle().snapshot().is_empty());
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn handle_is_reentrant_and_cancel_is_cooperative() {
    let mut executor = Executor::new();
    let handle = executor.handle();
    let protected = handle
      .spawn(Task::named("shell", true, core::future::pending()))
      .unwrap();
    assert!(handle.cancel(protected).is_err());
    let inner = handle.clone();
    let id = handle
      .spawn(Task::named(
        "worker",
        false,
        poll_fn(move |_| {
          let running = inner
            .snapshot()
            .into_iter()
            .find(|t| t.name == "worker")
            .unwrap();
          assert_eq!(running.state, TaskState::Running);
          inner.cancel(running.id).unwrap();
          inner.spawn(Task::new(async {})).unwrap();
          Poll::Pending
        }),
      ))
      .unwrap();
    executor.run_ready_tasks();
    assert!(!handle.snapshot().iter().any(|t| t.id == id));
    assert!(handle.cancel(id).is_err());
    executor.run_ready_tasks();
    assert_eq!(handle.snapshot().len(), 1);
    assert_eq!(TaskId::from_raw(protected.as_u64()), protected);
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn cancellation_drops_outside_borrow_and_ignores_stale_wake() {
    struct Probe {
      handle: ExecutorHandle,
      dropped: Rc<Cell<bool>>,
    }
    impl Drop for Probe {
      fn drop(&mut self) {
        // Деструктор вправе обращаться к исполнителю и создавать новую задачу.
        assert!(self.handle.snapshot().is_empty());
        self.handle.spawn(Task::new(async {})).unwrap();
        self.dropped.set(true);
      }
    }
    let mut executor = Executor::new();
    let handle = executor.handle();
    let dropped = Rc::new(Cell::new(false));
    let probe = Probe {
      handle: handle.clone(),
      dropped: dropped.clone(),
    };
    let saved = Rc::new(RefCell::new(None::<Waker>));
    let slot = saved.clone();
    let id = handle
      .spawn(Task::new(poll_fn(move |cx| {
        let _ = &probe;
        *slot.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
      })))
      .unwrap();
    executor.run_ready_tasks();
    handle.cancel(id).unwrap();
    assert!(!dropped.get());
    executor.run_ready_tasks();
    assert!(dropped.get());
    assert_eq!(handle.snapshot().len(), 1);
    let newer_id = handle.snapshot()[0].id;
    assert!(newer_id > id);
    saved.borrow().as_ref().unwrap().wake_by_ref();
    executor.run_ready_tasks();
    assert!(handle.snapshot().is_empty());
  }
}
