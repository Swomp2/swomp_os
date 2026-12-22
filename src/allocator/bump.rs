//! Линейный аллокатор: память возвращается только после последнего освобождения.

use super::{Locked, align_up};
use core::{
  alloc::{GlobalAlloc, Layout},
  ptr,
};

pub struct BumpAllocator {
  heap_start: usize,
  heap_end: usize,
  next: usize,
  allocations: usize,
  initialized: bool,
}

impl BumpAllocator {
  pub const fn new() -> Self {
    Self {
      heap_start: 0,
      heap_end: 0,
      next: 0,
      allocations: 0,
      initialized: false,
    }
  }

  /// # Безопасность
  /// Диапазон должен быть доступен для записи, не занят и принадлежать только
  /// этому аллокатору до освобождения всех блоков. Инициализация однократная.
  pub unsafe fn init(&mut self, heap_start: usize, heap_size: usize) {
    assert!(!self.initialized);
    assert_ne!(heap_start, 0);
    self.heap_end = heap_start
      .checked_add(heap_size)
      .expect("Переполнение границ кучи");
    self.heap_start = heap_start;
    self.next = heap_start;
    self.initialized = true;
  }
}

impl Default for BumpAllocator {
  fn default() -> Self {
    Self::new()
  }
}

unsafe impl GlobalAlloc for Locked<BumpAllocator> {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    if layout.size() == 0 {
      return ptr::null_mut();
    }
    let mut bump = self.lock();
    if !bump.initialized {
      return ptr::null_mut();
    }
    let Some(start) = align_up(bump.next, layout.align()) else {
      return ptr::null_mut();
    };
    let Some(end) = start.checked_add(layout.size()) else {
      return ptr::null_mut();
    };
    if end > bump.heap_end || bump.allocations == usize::MAX {
      return ptr::null_mut();
    }
    bump.next = end;
    bump.allocations += 1;
    start as *mut u8
  }

  unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
    if ptr.is_null() || layout.size() == 0 {
      return;
    }
    let mut bump = self.lock();
    // Корректность указателя и отсутствие двойного освобождения — контракт вызывающего.
    bump.allocations -= 1;
    if bump.allocations == 0 {
      bump.next = bump.heap_start;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test_case]
  fn bump_alignment_exhaustion_and_reset() {
    #[repr(align(64))]
    struct Buffer([u8; 256]);
    let mut buffer = Buffer([0; 256]);
    let allocator = Locked::new(BumpAllocator::new());
    let start = buffer.0.as_mut_ptr() as usize;
    unsafe {
      allocator.lock().init(start, buffer.0.len());
      let small = Layout::from_size_align(1, 1).unwrap();
      let aligned = Layout::from_size_align(64, 64).unwrap();
      let a = allocator.alloc(small);
      let b = allocator.alloc(aligned);
      assert_eq!(a as usize, start);
      assert_eq!(b as usize % 64, 0);
      assert_ne!(a, b);
      assert!(
        allocator
          .alloc(Layout::from_size_align(256, 1).unwrap())
          .is_null()
      );
      allocator.dealloc(a, small);
      assert_eq!(allocator.lock().allocations, 1);
      allocator.dealloc(b, aligned);
      let c = allocator.alloc(small);
      assert_eq!(a, c);
      allocator.dealloc(c, small);
      assert!(
        allocator
          .alloc(Layout::from_size_align(0, 8).unwrap())
          .is_null()
      );
    }
  }
}
