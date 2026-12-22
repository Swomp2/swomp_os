//! Быстрые списки блоков и библиотечный связный аллокатор для остальных запросов.
//!
//! Как в учебнике, блоки остаются в своих классах после освобождения:
//! это ускоряет повторные выделения, но может фрагментировать кучу.

use super::Locked;
use core::{
  alloc::{GlobalAlloc, Layout},
  ptr::{self, NonNull},
};

const BLOCK_SIZES: &[usize] = &[8, 16, 32, 64, 128, 256, 512, 1024, 2048];

struct ListNode {
  next: Option<&'static mut ListNode>,
}

pub struct FixedSizeBlockAllocator {
  list_heads: [Option<&'static mut ListNode>; BLOCK_SIZES.len()],
  fallback_allocator: linked_list_allocator::Heap,
  initialized: bool,
  requested: usize,
  class_reserved: usize,
  class_cached: usize,
}

/// requested — живые байты Layout; reserved/cached — полные блоки классов.
#[derive(Debug, Clone, Copy)]
pub struct HeapStats {
  pub total: usize,
  pub requested: usize,
  pub fallback_free: usize,
  pub class_reserved: usize,
  pub class_cached: usize,
}

impl FixedSizeBlockAllocator {
  pub const fn new() -> Self {
    Self {
      list_heads: [const { None }; BLOCK_SIZES.len()],
      fallback_allocator: linked_list_allocator::Heap::empty(),
      initialized: false,
      requested: 0,
      class_reserved: 0,
      class_cached: 0,
    }
  }

  /// # Безопасность
  /// Диапазон должен быть отображён, доступен для записи и исключительно
  /// принадлежать аллокатору; библиотека требует время жизни памяти `'static`.
  /// Вызывать однократно.
  pub unsafe fn init(&mut self, heap_start: usize, heap_size: usize) {
    assert!(!self.initialized);
    assert_ne!(heap_start, 0);
    assert!(heap_size >= 2 * core::mem::size_of::<usize>());
    assert!(heap_start.checked_add(heap_size).is_some());
    unsafe {
      self
        .fallback_allocator
        .init(heap_start as *mut u8, heap_size)
    };
    self.initialized = true;
  }

  fn fallback_alloc(&mut self, layout: Layout) -> *mut u8 {
    self
      .fallback_allocator
      .allocate_first_fit(layout)
      .map_or(ptr::null_mut(), NonNull::as_ptr)
  }

  pub fn stats(&self) -> HeapStats {
    HeapStats {
      total: self.fallback_allocator.size(),
      requested: self.requested,
      fallback_free: self.fallback_allocator.free(),
      class_reserved: self.class_reserved,
      class_cached: self.class_cached,
    }
  }
}

impl Default for FixedSizeBlockAllocator {
  fn default() -> Self {
    Self::new()
  }
}

fn list_index(layout: Layout) -> Option<usize> {
  let required = layout.size().max(layout.align());
  BLOCK_SIZES.iter().position(|&size| size >= required)
}

unsafe impl GlobalAlloc for Locked<FixedSizeBlockAllocator> {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    if layout.size() == 0 {
      return ptr::null_mut();
    }
    let mut allocator = self.lock();
    if !allocator.initialized {
      return ptr::null_mut();
    }
    let ptr = match list_index(layout) {
      Some(index) => match allocator.list_heads[index].take() {
        Some(node) => {
          allocator.list_heads[index] = node.next.take();
          allocator.class_cached -= BLOCK_SIZES[index];
          node as *mut ListNode as *mut u8
        }
        None => {
          let size = BLOCK_SIZES[index];
          let ptr = allocator.fallback_alloc(Layout::from_size_align(size, size).unwrap());
          if !ptr.is_null() {
            allocator.class_reserved += size;
          }
          ptr
        }
      },
      None => allocator.fallback_alloc(layout),
    };
    if !ptr.is_null() {
      allocator.requested += layout.size();
    }
    ptr
  }

  unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
    if ptr.is_null() || layout.size() == 0 {
      return;
    }
    let mut allocator = self.lock();
    allocator.requested -= layout.size();
    match list_index(layout) {
      Some(index) => {
        allocator.class_cached += BLOCK_SIZES[index];
        let node = ListNode {
          next: allocator.list_heads[index].take(),
        };
        let node_ptr = ptr.cast::<ListNode>();
        // Каждый класс вмещает указатель и обеспечивает его выравнивание.
        unsafe {
          node_ptr.write(node);
          allocator.list_heads[index] = Some(&mut *node_ptr);
        }
      }
      None => unsafe {
        allocator
          .fallback_allocator
          .deallocate(NonNull::new_unchecked(ptr), layout);
      },
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test_case]
  fn classes_respect_size_and_alignment() {
    assert_eq!(
      list_index(Layout::from_size_align(1, 2048).unwrap()),
      Some(8)
    );
    assert_eq!(list_index(Layout::from_size_align(2049, 1).unwrap()), None);
    assert_eq!(list_index(Layout::from_size_align(1, 4096).unwrap()), None);
  }

  #[test_case]
  fn fixed_blocks_reuse_and_fallback() {
    #[repr(align(4096))]
    struct Buffer([u8; 16384]);
    static BUFFER: Locked<Buffer> = Locked::new(Buffer([0; 16384]));
    let mut buffer = BUFFER.lock();
    let allocator = Locked::new(FixedSizeBlockAllocator::new());
    unsafe {
      allocator
        .lock()
        .init(buffer.0.as_mut_ptr() as usize, buffer.0.len());
      for &size in BLOCK_SIZES {
        let layout = Layout::from_size_align(size, size).unwrap();
        let a = allocator.alloc(layout);
        let b = allocator.alloc(layout);
        assert!(!a.is_null());
        assert!(!b.is_null());
        assert_ne!(a, b);
        assert_eq!(a as usize % size, 0);
        allocator.dealloc(a, layout);
        let reused = allocator.alloc(layout);
        assert_eq!(a, reused);
        allocator.dealloc(reused, layout);
        allocator.dealloc(b, layout);
      }
      let layout = Layout::from_size_align(4096, 4096).unwrap();
      let large = allocator.alloc(layout);
      assert!(!large.is_null());
      assert_eq!(large as usize % 4096, 0);
      allocator.dealloc(large, layout);
      assert!(
        allocator
          .alloc(Layout::from_size_align(32768, 8).unwrap())
          .is_null()
      );
      let stats = allocator.lock().stats();
      assert_eq!(stats.requested, 0);
      assert_eq!(stats.class_reserved, stats.class_cached);
      // У fallback есть дополнительное округление маленьких блоков.
      assert!(stats.total >= stats.fallback_free + stats.class_reserved);
      assert!(
        allocator
          .alloc(Layout::from_size_align(0, 8).unwrap())
          .is_null()
      );
    }
  }
}
