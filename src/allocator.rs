//! Куча ядра и общая блокировка учебных аллокаторов.
//!
//! Обработчики прерываний не должны выделять память: прерывание владельца
//! этой блокировки с повторным выделением приведёт к взаимной блокировке.

pub mod bump;
pub mod fixed_size_block;
pub mod linked_list;

use fixed_size_block::FixedSizeBlockAllocator;
use x86_64::{
  VirtAddr,
  structures::paging::{
    FrameAllocator, Mapper, Page, PageTableFlags, Size4KiB, mapper::MapToError,
  },
};

pub const HEAP_START: usize = 0x_4444_4444_0000;
pub const HEAP_SIZE: usize = 100 * 1024;

#[global_allocator]
static ALLOCATOR: Locked<FixedSizeBlockAllocator> = Locked::new(FixedSizeBlockAllocator::new());

pub fn stats() -> fixed_size_block::HeapStats {
  ALLOCATOR.lock().stats()
}

/// Обёртка над Mutex для собственных реализаций GlobalAlloc.
pub struct Locked<A> {
  inner: spin::Mutex<A>,
}

impl<A> Locked<A> {
  pub const fn new(inner: A) -> Self {
    Self {
      inner: spin::Mutex::new(inner),
    }
  }

  pub fn lock(&self) -> spin::MutexGuard<'_, A> {
    self.inner.lock()
  }
}

/// Отображает страницы кучи и только после этого запускает аллокатор.
///
/// Вызывается однократно до первого выделения. При ошибке уже созданные
/// отображения остаются на месте: повторный запуск не поддерживается.
pub fn init_heap(
  mapper: &mut impl Mapper<Size4KiB>,
  frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<(), MapToError<Size4KiB>> {
  let first = Page::containing_address(VirtAddr::new(HEAP_START as u64));
  let last = Page::containing_address(VirtAddr::new((HEAP_START + HEAP_SIZE - 1) as u64));
  for page in Page::range_inclusive(first, last) {
    let frame = frame_allocator
      .allocate_frame()
      .ok_or(MapToError::FrameAllocationFailed)?;
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
    // Новые кадры принадлежат куче и ещё нигде не используются.
    unsafe { mapper.map_to(page, frame, flags, frame_allocator)?.flush() };
  }
  unsafe { ALLOCATOR.lock().init(HEAP_START, HEAP_SIZE) };
  Ok(())
}

/// Округляет адрес вверх, проверяя степень двойки и переполнение.
fn align_up(addr: usize, align: usize) -> Option<usize> {
  if !align.is_power_of_two() {
    return None;
  }
  addr
    .checked_add(align - 1)
    .map(|value| value & !(align - 1))
}

#[cfg(test)]
mod tests {
  #[test_case]
  fn checked_alignment() {
    assert_eq!(super::align_up(17, 16), Some(32));
    assert_eq!(super::align_up(32, 16), Some(32));
    assert_eq!(super::align_up(usize::MAX, 8), None);
    assert_eq!(super::align_up(1, 0), None);
    assert_eq!(super::align_up(1, 3), None);
  }
}
