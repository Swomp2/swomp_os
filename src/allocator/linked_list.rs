//! Учебный аллокатор со списком свободных областей.
//!
//! В отличие от минимального примера статьи сохраняет префиксы выравнивания
//! и сливает соседние области; метаданные находятся в самой свободной памяти.

use super::{Locked, align_up};
use core::{
  alloc::{GlobalAlloc, Layout},
  mem, ptr,
};

struct ListNode {
  size: usize,
  next: *mut ListNode,
}

pub struct LinkedListAllocator {
  head: *mut ListNode,
  initialized: bool,
}

// Указатели обозначают исключительно принадлежащую аллокатору память.
// Перенос владельца допустим; совместный доступ защищает Locked.
unsafe impl Send for LinkedListAllocator {}

impl LinkedListAllocator {
  pub const fn new() -> Self {
    Self {
      head: ptr::null_mut(),
      initialized: false,
    }
  }

  /// # Безопасность
  /// Диапазон должен быть доступен для записи и исключительно принадлежать
  /// этому аллокатору до освобождения всех блоков. Инициализация однократная.
  pub unsafe fn init(&mut self, heap_start: usize, heap_size: usize) {
    assert!(!self.initialized);
    assert_ne!(heap_start, 0);
    let end = heap_start
      .checked_add(heap_size)
      .expect("Переполнение границ кучи");
    let start =
      align_up(heap_start, mem::align_of::<ListNode>()).expect("Переполнение выравнивания кучи");
    let end = end & !(mem::align_of::<ListNode>() - 1);
    assert!(
      end
        .checked_sub(start)
        .is_some_and(|size| size >= mem::size_of::<ListNode>())
    );
    unsafe { self.add_free_region(start, end - start) };
    self.initialized = true;
  }

  /// Вызывающий гарантирует, что область не пересекается с живыми блоками
  /// или другими свободными областями и пригодна для хранения ListNode.
  unsafe fn add_free_region(&mut self, addr: usize, size: usize) {
    unsafe {
      let mut link = &mut self.head as *mut *mut ListNode;
      while !(*link).is_null() && (*link as usize) < addr {
        link = &mut (**link).next;
      }
      let node = addr as *mut ListNode;
      node.write(ListNode { size, next: *link });
      *link = node;

      // Список упорядочен: слияние соседей сохраняет порядок и все байты.
      let mut current = self.head;
      while !current.is_null() {
        let next = (*current).next;
        if !next.is_null() && current as usize + (*current).size == next as usize {
          (*current).size += (*next).size;
          (*current).next = (*next).next;
        } else {
          current = next;
        }
      }
    }
  }

  fn size_align(layout: Layout) -> Option<(usize, usize)> {
    let align = layout.align().max(mem::align_of::<ListNode>());
    let size = align_up(layout.size().max(mem::size_of::<ListNode>()), align)?;
    // Layout дополнительно ограничивает максимально адресуемый объект.
    Layout::from_size_align(size, align).ok()?;
    Some((size, align))
  }

  fn allocate(&mut self, layout: Layout) -> *mut u8 {
    if !self.initialized || layout.size() == 0 {
      return ptr::null_mut();
    }
    let Some((size, align)) = Self::size_align(layout) else {
      return ptr::null_mut();
    };
    unsafe {
      let mut link = &mut self.head as *mut *mut ListNode;
      while !(*link).is_null() {
        let region = *link;
        let region_start = region as usize;
        // Границы всех свободных областей проверены при инициализации.
        let region_end = region_start + (*region).size;
        let Some(mut start) = align_up(region_start, align) else {
          return ptr::null_mut();
        };
        if start != region_start && start - region_start < mem::size_of::<ListNode>() {
          let Some(after_node) = region_start.checked_add(mem::size_of::<ListNode>()) else {
            return ptr::null_mut();
          };
          let Some(aligned) = align_up(after_node, align) else {
            return ptr::null_mut();
          };
          start = aligned;
        }
        if let Some(end) = start.checked_add(size) {
          if end <= region_end {
            let prefix = start - region_start;
            let suffix = region_end - end;
            if suffix == 0 || suffix >= mem::size_of::<ListNode>() {
              *link = (*region).next;
              // После удаления узла повторно создаём только свободные части.
              if prefix != 0 {
                self.add_free_region(region_start, prefix);
              }
              if suffix != 0 {
                self.add_free_region(end, suffix);
              }
              return start as *mut u8;
            }
          }
        }
        link = &mut (*region).next;
      }
    }
    ptr::null_mut()
  }
}

impl Default for LinkedListAllocator {
  fn default() -> Self {
    Self::new()
  }
}

unsafe impl GlobalAlloc for Locked<LinkedListAllocator> {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    self.lock().allocate(layout)
  }

  unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
    if ptr.is_null() || layout.size() == 0 {
      return;
    }
    // Такой же Layout уже был успешно нормализован при выделении.
    if let Some((size, _)) = LinkedListAllocator::size_align(layout) {
      unsafe { self.lock().add_free_region(ptr as usize, size) };
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[repr(align(256))]
  struct Buffer([u8; 1024]);

  #[test_case]
  fn linked_list_preserves_prefix_and_merges_neighbors() {
    let mut buffer = Buffer([0; 1024]);
    let allocator = Locked::new(LinkedListAllocator::new());
    let start = buffer.0.as_mut_ptr() as usize;
    let small = Layout::from_size_align(16, 8).unwrap();
    let aligned = Layout::from_size_align(32, 256).unwrap();
    unsafe {
      allocator.lock().init(start, 1024);
      let a = allocator.alloc(small);
      let b = allocator.alloc(aligned);
      let c = allocator.alloc(small);
      assert_eq!(a as usize, start);
      assert_eq!(b as usize, start + 256);
      // Префикс перед выровненным блоком не потерян.
      assert_eq!(c as usize, start + 16);
      allocator.dealloc(a, small);
      allocator.dealloc(b, aligned);
      allocator.dealloc(c, small);
      let whole = Layout::from_size_align(1024, 8).unwrap();
      let all = allocator.alloc(whole);
      assert_eq!(all as usize, start);
      assert!(allocator.alloc(small).is_null());
      allocator.dealloc(all, whole);
    }
  }

  #[test_case]
  fn linked_list_small_prefix_and_zero_size() {
    let mut buffer = Buffer([0; 1024]);
    let allocator = Locked::new(LinkedListAllocator::new());
    let start = buffer.0.as_mut_ptr() as usize + 8;
    unsafe {
      allocator.lock().init(start, 1008);
      let layout = Layout::from_size_align(1, 16).unwrap();
      let allocation = allocator.alloc(layout);
      // Первый 8-байтный префикс не вмещает узел; оставляем 24 байта.
      assert_eq!(allocation as usize, start + 24);
      allocator.dealloc(allocation, layout);
      let whole = Layout::from_size_align(1008, 8).unwrap();
      let all = allocator.alloc(whole);
      assert_eq!(all as usize, start);
      allocator.dealloc(all, whole);
      assert!(
        allocator
          .alloc(Layout::from_size_align(0, 8).unwrap())
          .is_null()
      );
      assert_eq!(
        LinkedListAllocator::size_align(Layout::from_size_align(1, 8).unwrap()),
        Some((16, 8))
      );
    }
  }
}
