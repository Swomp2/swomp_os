//! Кооперативные задачи: учебный и пробуждаемый исполнители.

use alloc::boxed::Box;
use core::{
  future::Future,
  pin::Pin,
  sync::atomic::{AtomicU64, Ordering},
  task::{Context, Poll},
};

pub mod executor;
pub mod keyboard;
pub mod simple_executor;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TaskId(u64);

impl TaskId {
  pub const fn from_raw(id: u64) -> Self {
    Self(id)
  }

  pub const fn as_u64(self) -> u64 {
    self.0
  }

  fn new() -> Self {
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    // Не допускаем повторного использования идентификатора при переполнении.
    Self(
      NEXT_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("исчерпаны идентификаторы задач"),
    )
  }
}

pub struct Task {
  id: TaskId,
  name: &'static str,
  protected: bool,
  future: Pin<Box<dyn Future<Output = ()>>>,
}

impl Task {
  pub fn new(future: impl Future<Output = ()> + 'static) -> Self {
    Self::named("anonymous", false, future)
  }

  pub fn named(
    name: &'static str,
    protected: bool,
    future: impl Future<Output = ()> + 'static,
  ) -> Self {
    Self {
      id: TaskId::new(),
      name,
      protected,
      future: Box::pin(future),
    }
  }

  pub fn id(&self) -> TaskId {
    self.id
  }

  fn poll(&mut self, context: &mut Context<'_>) -> Poll<()> {
    self.future.as_mut().poll(context)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn task_ids_are_unique() {
    assert_ne!(Task::new(async {}).id(), Task::new(async {}).id());
  }
}
