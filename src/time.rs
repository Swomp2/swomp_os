//! PIT и кооперативные таймеры. IRQ изменяет только атомарный счётчик.

use core::{
  future::Future,
  pin::Pin,
  sync::atomic::{AtomicU64, Ordering},
  task::{Context, Poll, Waker},
};
use spin::Mutex;

pub const PIT_HZ: u64 = 1_193_182;
pub const PIT_DIVISOR: u16 = 11_932;
pub const MAX_TIMERS: usize = 32;
const HALF_RANGE: u64 = 1 << 63;
static CLOCK: Clock = Clock::new();

/// Вызывается при инициализации ядра, до разрешения IRQ таймера.
pub fn init() {
  use x86_64::instructions::port::Port;
  // Канал 0, младший/старший байт, режим 2, двоичный счётчик (~100 Гц).
  unsafe {
    Port::<u8>::new(0x43).write(0x34);
    let mut channel = Port::<u8>::new(0x40);
    channel.write(PIT_DIVISOR as u8);
    channel.write((PIT_DIVISOR >> 8) as u8);
  }
}

/// Единственная операция из IRQ: без wake, drop, выделений и блокировок.
pub fn on_tick() {
  CLOCK.ticks.fetch_add(1, Ordering::Relaxed);
}

pub fn ticks() -> u64 {
  CLOCK.now()
}

/// До переполнения счётчика тиков; при переполнении миллисекунд насыщается.
pub fn uptime_ms() -> u64 {
  let ms = u128::from(ticks()) * u128::from(PIT_DIVISOR) * 1000 / u128::from(PIT_HZ);
  ms.min(u128::from(u64::MAX)) as u64
}

/// Вызывать в каждом обороте kernel loop, никогда не из IRQ.
pub fn service() {
  CLOCK.service();
}

pub fn registrations() -> usize {
  CLOCK
    .slots
    .iter()
    .filter(|slot| slot.lock().is_some())
    .count()
}

/// Проверяется с выключенными IRQ перед hlt, чтобы не проспать новый тик.
pub(crate) fn needs_service() -> bool {
  CLOCK.now() != CLOCK.serviced.load(Ordering::Relaxed)
}

/// Задержка отсчитывается от первого poll; ноль не занимает слот.
/// Максимум MAX_TIMERS регистраций; ошибка возвращается через Future.
pub async fn sleep(ms: u64) -> Result<(), &'static str> {
  Sleep::new(&CLOCK, ms).await
}

pub fn after_ms(ms: u64) -> Result<u64, &'static str> {
  deadline(ticks(), delay_ticks(ms)?)
}

fn delay_ticks(ms: u64) -> Result<u64, &'static str> {
  // Начало poll может попасть в конец текущего периода PIT. Дополнительный
  // тик гарантирует, что ненулевая задержка не закончится раньше запроса.
  duration_ticks(ms)?
    .checked_add(u64::from(ms != 0))
    .ok_or("delay overflow")
}

struct Entry {
  token: u64,
  deadline: u64,
  waker: Waker,
}

struct Clock {
  ticks: AtomicU64,
  serviced: AtomicU64,
  next_token: AtomicU64,
  // Эти mutex доступны исключительно kernel loop и задачам, но не IRQ.
  slots: [Mutex<Option<Entry>>; MAX_TIMERS],
}

impl Clock {
  const fn new() -> Self {
    Self {
      ticks: AtomicU64::new(0),
      serviced: AtomicU64::new(0),
      next_token: AtomicU64::new(0),
      slots: [const { Mutex::new(None) }; MAX_TIMERS],
    }
  }

  fn now(&self) -> u64 {
    self.ticks.load(Ordering::Relaxed)
  }

  fn service(&self) {
    let now = self.now();
    self.serviced.store(now, Ordering::Relaxed);
    for slot in &self.slots {
      let expired = {
        let mut slot = slot.lock();
        if slot
          .as_ref()
          .is_some_and(|entry| reached(now, entry.deadline))
        {
          slot.take()
        } else {
          None
        }
      };
      // Пользовательские wake и drop waker не выполняются под mutex.
      if let Some(entry) = expired {
        entry.waker.wake();
      }
    }
  }

  fn remove(&self, registration: (usize, u64)) {
    let (index, token) = registration;
    let removed = {
      let mut slot = self.slots[index].lock();
      if slot.as_ref().is_some_and(|entry| entry.token == token) {
        slot.take()
      } else {
        None
      }
    };
    drop(removed);
  }
}

fn duration_ticks(ms: u64) -> Result<u64, &'static str> {
  let numerator = u128::from(ms)
    .checked_mul(u128::from(PIT_HZ))
    .ok_or("переполнение задержки")?;
  let denominator = u128::from(PIT_DIVISOR) * 1000;
  let ticks = numerator
    .checked_add(denominator - 1)
    .ok_or("переполнение задержки")?
    / denominator;
  let ticks = u64::try_from(ticks).map_err(|_| "переполнение задержки")?;
  if ticks >= HALF_RANGE {
    return Err("задержка превышает половину диапазона тиков");
  }
  Ok(ticks)
}

fn deadline(now: u64, delay: u64) -> Result<u64, &'static str> {
  if delay >= HALF_RANGE {
    return Err("задержка превышает половину диапазона тиков");
  }
  Ok(now.wrapping_add(delay))
}

// Сравнение корректно при расстоянии менее половины диапазона u64.
// Ядро должно обслуживать таймеры хотя бы раз за HALF_RANGE тиков.
pub fn reached(now: u64, deadline: u64) -> bool {
  now.wrapping_sub(deadline) < HALF_RANGE
}

struct Sleep<'a> {
  clock: &'a Clock,
  ms: u64,
  deadline: Option<u64>,
  registration: Option<(usize, u64)>,
  result: Option<Result<(), &'static str>>,
}

impl<'a> Sleep<'a> {
  fn new(clock: &'a Clock, ms: u64) -> Self {
    Self {
      clock,
      ms,
      deadline: None,
      registration: None,
      result: None,
    }
  }

  fn poll_inner(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), &'static str>> {
    if self.ms == 0 {
      return Poll::Ready(Ok(()));
    }
    let now = self.clock.now();
    let target = match self.deadline {
      Some(target) => target,
      None => {
        let delay = match delay_ticks(self.ms) {
          Ok(delay) => delay,
          Err(e) => return Poll::Ready(Err(e)),
        };
        let target = match deadline(now, delay) {
          Ok(target) => target,
          Err(e) => return Poll::Ready(Err(e)),
        };
        self.deadline = Some(target);
        target
      }
    };
    if reached(now, target) {
      if let Some(registration) = self.registration.take() {
        self.clock.remove(registration);
      }
      return Poll::Ready(Ok(()));
    }
    // Клонирование и уничтожение waker тоже вне mutex.
    let new_waker = cx.waker().clone();
    if let Some((index, token)) = self.registration {
      let old = {
        let mut slot = self.clock.slots[index].lock();
        match slot.as_mut() {
          Some(entry) if entry.token == token => {
            Some(core::mem::replace(&mut entry.waker, new_waker))
          }
          _ => None,
        }
      };
      drop(old);
      return Poll::Pending;
    }
    let token =
      match self
        .clock
        .next_token
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
      {
        Ok(token) => token,
        Err(_) => return Poll::Ready(Err("исчерпаны идентификаторы таймеров")),
      };
    let mut entry = Some(Entry {
      token,
      deadline: target,
      waker: new_waker,
    });
    for (index, slot) in self.clock.slots.iter().enumerate() {
      let inserted = {
        let mut slot = slot.lock();
        if slot.is_none() {
          *slot = entry.take();
          true
        } else {
          false
        }
      };
      if inserted {
        self.registration = Some((index, token));
        return Poll::Pending;
      }
    }
    Poll::Ready(Err("достигнут предел таймеров"))
  }
}

impl Future for Sleep<'_> {
  type Output = Result<(), &'static str>;

  fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
    let this = self.get_mut();
    if let Some(result) = this.result {
      return Poll::Ready(result);
    }
    let poll = this.poll_inner(cx);
    if let Poll::Ready(result) = poll {
      this.result = Some(result);
    }
    poll
  }
}

impl Drop for Sleep<'_> {
  fn drop(&mut self) {
    // Отмена задачи удаляет регистрацию здесь, не в обработчике PIT.
    if let Some(registration) = self.registration.take() {
      self.clock.remove(registration);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use alloc::{sync::Arc, task::Wake, vec::Vec};
  use core::sync::atomic::AtomicUsize;

  #[derive(Default)]
  struct Counter(AtomicUsize);
  impl Wake for Counter {
    fn wake(self: Arc<Self>) {
      self.0.fetch_add(1, Ordering::Relaxed);
    }
  }

  fn poll(timer: &mut Sleep<'_>, waker: &Waker) -> Poll<Result<(), &'static str>> {
    Pin::new(timer).poll(&mut Context::from_waker(waker))
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn several_timers_and_rounding() {
    let clock = Clock::new();
    let counter = Arc::new(Counter::default());
    let waker = Waker::from(counter.clone());
    let mut first = Sleep::new(&clock, 1);
    let mut second = Sleep::new(&clock, 11);
    assert_eq!(duration_ticks(1), Ok(1));
    assert_eq!(duration_ticks(10), Ok(1));
    assert_eq!(duration_ticks(11), Ok(2));
    assert!(poll(&mut first, &waker).is_pending());
    assert!(poll(&mut second, &waker).is_pending());
    clock.ticks.store(2, Ordering::Relaxed);
    assert_eq!(counter.0.load(Ordering::Relaxed), 0);
    clock.service();
    assert_eq!(counter.0.load(Ordering::Relaxed), 1);
    assert_eq!(poll(&mut first, &waker), Poll::Ready(Ok(())));
    assert!(poll(&mut second, &waker).is_pending());
    clock.ticks.store(3, Ordering::Relaxed);
    clock.service();
    assert_eq!(counter.0.load(Ordering::Relaxed), 2);
    assert_eq!(poll(&mut second, &waker), Poll::Ready(Ok(())));
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn cancel_zero_capacity_and_stale_registration() {
    let clock = Clock::new();
    let counter = Arc::new(Counter::default());
    let waker = Waker::from(counter.clone());
    let mut timers: Vec<_> = (0..MAX_TIMERS).map(|_| Sleep::new(&clock, 1)).collect();
    for timer in &mut timers {
      assert!(poll(timer, &waker).is_pending());
    }
    assert_eq!(
      poll(&mut Sleep::new(&clock, 0), &waker),
      Poll::Ready(Ok(()))
    );
    assert!(matches!(
      poll(&mut Sleep::new(&clock, 1), &waker),
      Poll::Ready(Err(_))
    ));
    timers.pop();
    let mut replacement = Sleep::new(&clock, 1);
    assert!(poll(&mut replacement, &waker).is_pending());
    clock.ticks.store(2, Ordering::Relaxed);
    clock.service();
    assert_eq!(counter.0.load(Ordering::Relaxed), MAX_TIMERS);
    let mut reused = Sleep::new(&clock, 100);
    assert!(poll(&mut reused, &waker).is_pending());
    drop(timers);
    drop(replacement);
    assert_eq!(clock.slots.iter().filter(|s| s.lock().is_some()).count(), 1);
    drop(reused);
    assert!(clock.slots.iter().all(|s| s.lock().is_none()));
  }

  #[cfg_attr(target_os = "none", test_case)]
  #[cfg_attr(not(target_os = "none"), test)]
  fn wrapping_deadlines_and_overflow() {
    let clock = Clock::new();
    let waker = Waker::from(Arc::new(Counter::default()));
    clock.ticks.store(u64::MAX, Ordering::Relaxed);
    let mut timer = Sleep::new(&clock, 11);
    assert!(poll(&mut timer, &waker).is_pending());
    clock.ticks.store(0, Ordering::Relaxed);
    clock.service();
    assert!(poll(&mut timer, &waker).is_pending());
    clock.ticks.store(2, Ordering::Relaxed);
    clock.service();
    assert_eq!(poll(&mut timer, &waker), Poll::Ready(Ok(())));
    assert!(deadline(0, HALF_RANGE).is_err());
    assert!(duration_ticks(u64::MAX).unwrap() < HALF_RANGE);
    assert_eq!(deadline(u64::MAX, 1), Ok(0));
    clock.next_token.store(u64::MAX, Ordering::Relaxed);
    assert!(matches!(
      poll(&mut Sleep::new(&clock, 1), &waker),
      Poll::Ready(Err(_))
    ));
  }
}
