//! IRQ сохраняет байты; декодирование и печать выполняются только в задаче.

use core::{
  pin::Pin,
  sync::atomic::{AtomicBool, Ordering},
  task::{Context, Poll},
};
use crossbeam_queue::ArrayQueue;
use futures_util::{
  stream::{Stream, StreamExt},
  task::AtomicWaker,
};
use pc_keyboard::{DecodedKey, HandleControl, Keyboard, ScancodeSet1, layouts};
use spin::Once;

const SCANCODE_CAPACITY: usize = 100;
static SCANCODES: Once<ScancodeQueue> = Once::new();
static STREAM_CREATED: AtomicBool = AtomicBool::new(false);

struct ScancodeQueue {
  queue: ArrayQueue<u8>,
  waker: AtomicWaker,
}

impl ScancodeQueue {
  fn new(capacity: usize) -> Self {
    Self {
      queue: ArrayQueue::new(capacity),
      waker: AtomicWaker::new(),
    }
  }

  fn push(&self, scancode: u8) {
    if self.queue.push(scancode).is_ok() {
      // Сначала публикация байта, затем уведомление читателя.
      self.waker.wake();
    }
    // При переполнении теряем новый байт, но не блокируем IRQ и не печатаем.
  }

  fn poll_next(&self, cx: &mut Context<'_>) -> Poll<Option<u8>> {
    if let Some(scancode) = self.pop() {
      return Poll::Ready(Some(scancode));
    }
    self.poll_after_empty(cx)
  }

  fn pop(&self) -> Option<u8> {
    // ArrayQueue не является wait-free: IRQ между обновлением head и stamp
    // может ждать завершения прерванного pop. На одном CPU исключаем это окно.
    x86_64::instructions::interrupts::without_interrupts(|| self.queue.pop())
  }

  fn poll_after_empty(&self, cx: &mut Context<'_>) -> Poll<Option<u8>> {
    self.waker.register(cx.waker());
    // IRQ мог прийти между первой проверкой очереди и регистрацией waker.
    match self.pop() {
      Some(scancode) => {
        self.waker.take();
        Poll::Ready(Some(scancode))
      }
      None => Poll::Pending,
    }
  }
}

/// Вызывается из IRQ: не выделяет память, не ждёт и не захватывает mutex.
pub(crate) fn add_scancode(scancode: u8) {
  // В spin 0.5.2 try() сразу возвращает None, даже если идёт инициализация.
  // call_once допускается исключительно в конструкторе потока, не в IRQ.
  if let Some(queue) = SCANCODES.r#try() {
    queue.push(scancode);
  }
}

pub struct ScancodeStream {
  queue: &'static ScancodeQueue,
}

impl ScancodeStream {
  /// Единственный читатель создаётся после инициализации кучи.
  /// Повторное создание запрещено даже после уничтожения первого потока.
  pub fn new() -> Self {
    assert!(
      STREAM_CREATED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok(),
      "ScancodeStream можно создать только один раз"
    );
    Self {
      queue: SCANCODES.call_once(|| ScancodeQueue::new(SCANCODE_CAPACITY)),
    }
  }
}

impl Default for ScancodeStream {
  fn default() -> Self {
    Self::new()
  }
}

impl Stream for ScancodeStream {
  type Item = u8;

  fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<u8>> {
    self.queue.poll_next(cx)
  }
}

impl Drop for ScancodeStream {
  fn drop(&mut self) {
    // Удаляем регистрацию в контексте задачи, а не в будущем IRQ.
    self.queue.waker.take();
  }
}

pub async fn print_keypresses() {
  let mut scancodes = ScancodeStream::new();
  let mut keyboard = Keyboard::new(
    ScancodeSet1::new(),
    layouts::Us104Key,
    HandleControl::Ignore,
  );

  while let Some(scancode) = scancodes.next().await {
    if let Ok(Some(event)) = keyboard.add_byte(scancode) {
      if let Some(key) = keyboard.process_keyevent(event) {
        match key {
          DecodedKey::Unicode(character) => crate::print!("{}", character),
          DecodedKey::RawKey(key) => crate::print!("{:?}", key),
        }
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use alloc::{sync::Arc, task::Wake};
  use core::sync::atomic::AtomicUsize;
  use core::task::Waker;

  #[derive(Default)]
  struct WakeCount(AtomicUsize);

  impl Wake for WakeCount {
    fn wake(self: Arc<Self>) {
      self.0.fetch_add(1, Ordering::Relaxed);
    }
  }

  #[test_case]
  fn pop_preserves_interrupt_state() {
    use x86_64::instructions::interrupts;

    let queue = ScancodeQueue::new(1);
    assert!(interrupts::are_enabled());
    queue.push(1);
    assert_eq!(queue.pop(), Some(1));
    assert!(interrupts::are_enabled());

    interrupts::without_interrupts(|| {
      queue.push(2);
      assert_eq!(queue.pop(), Some(2));
      assert!(!interrupts::are_enabled());
    });
    assert!(interrupts::are_enabled());
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn pending_wakes_and_preserves_fifo() {
    // Локальная очередь исключает влияние настоящих IRQ и порядка тестов.
    let queue = ScancodeQueue::new(2);
    let count = Arc::new(WakeCount::default());
    let waker = Waker::from(count.clone());
    let mut cx = Context::from_waker(&waker);
    assert_eq!(queue.poll_next(&mut cx), Poll::Pending);
    queue.push(0x1e);
    assert_eq!(count.0.load(Ordering::Relaxed), 1);
    queue.push(0x9e);
    queue.push(0xff);
    assert_eq!(queue.poll_next(&mut cx), Poll::Ready(Some(0x1e)));
    assert_eq!(queue.poll_next(&mut cx), Poll::Ready(Some(0x9e)));
    assert_eq!(queue.poll_next(&mut cx), Poll::Pending);
    queue.push(0x20);
    assert_eq!(count.0.load(Ordering::Relaxed), 2);
    assert_eq!(queue.poll_next(&mut cx), Poll::Ready(Some(0x20)));
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn input_between_empty_check_and_registration_is_not_lost() {
    let queue = ScancodeQueue::new(2);
    let count = Arc::new(WakeCount::default());
    let waker = Waker::from(count.clone());
    let mut cx = Context::from_waker(&waker);
    assert_eq!(queue.queue.pop(), None);
    // Детерминированно моделируем IRQ непосредственно перед register.
    queue.push(0x1e);
    assert_eq!(count.0.load(Ordering::Relaxed), 0);
    assert_eq!(queue.poll_after_empty(&mut cx), Poll::Ready(Some(0x1e)));
    queue.push(0x9e);
    assert_eq!(count.0.load(Ordering::Relaxed), 0);
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn latest_poll_replaces_waker() {
    let queue = ScancodeQueue::new(1);
    let old = Arc::new(WakeCount::default());
    let new = Arc::new(WakeCount::default());
    let old_waker = Waker::from(old.clone());
    let new_waker = Waker::from(new.clone());
    assert_eq!(
      queue.poll_next(&mut Context::from_waker(&old_waker)),
      Poll::Pending
    );
    assert_eq!(
      queue.poll_next(&mut Context::from_waker(&new_waker)),
      Poll::Pending
    );
    queue.push(1);
    assert_eq!(old.0.load(Ordering::Relaxed), 0);
    assert_eq!(new.0.load(Ordering::Relaxed), 1);
  }
}
