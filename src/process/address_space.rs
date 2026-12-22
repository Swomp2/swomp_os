//! Приватная ветвь PML4 для небольших встроенных пользовательских образов.
//!
//! Таблицы ядра только копируются как supervisor-only записи корня. Мы не
//! создаём OffsetPageTable поверх общих нижних таблиц и не освобождаем их.

use crate::memory::MEMORY;
use x86_64::{
  PhysAddr, VirtAddr,
  structures::paging::{FrameAllocator, PageTable, PageTableFlags as Flags, PhysFrame},
};

pub const USER_BASE: u64 = 0x0000_4000_0000_0000;
pub const USER_DATA: u64 = USER_BASE + 0x1000;
pub const USER_STACK_TOP: u64 = USER_BASE + 0x6000;
const USER_L4: usize = 128;
const FRAME_COUNT: usize = 8;

pub struct AddressSpace {
  // root, L3, L2, L1, code, data, stack[0], stack[1].
  frames: [Option<PhysFrame>; FRAME_COUNT],
  offset: VirtAddr,
}

impl AddressSpace {
  pub fn new(code: &[u8]) -> Result<Self, &'static str> {
    if code.is_empty() || code.len() > 4096 {
      return Err("invalid user image size");
    }
    let mut guard = MEMORY.lock();
    let memory = guard.as_mut().ok_or("memory not initialized")?;
    if !memory.mapper.level_4_table()[USER_L4].is_unused() {
      return Err("user virtual range collides with kernel");
    }
    let offset = memory.mapper.phys_offset();
    let mut frames = [None; FRAME_COUNT];
    for i in 0..FRAME_COUNT {
      let Some(frame) = memory.frames.allocate_frame() else {
        // Ещё не опубликованные ресурсы возвращаются тому же аллокатору.
        for frame in frames.into_iter().flatten() {
          unsafe { memory.frames.release(frame) };
        }
        return Err("out of physical frames");
      };
      frames[i] = Some(frame);
      // Фрейм исключительно наш; физическое окно загрузчика покрывает Usable.
      unsafe {
        (offset + frame.start_address().as_u64())
          .as_mut_ptr::<u8>()
          .write_bytes(0, 4096)
      };
    }
    let space = Self { frames, offset };
    unsafe {
      // Ссылки ограничены этой функцией; таблицы не активны и никому не выданы.
      let root = &mut *space.table_ptr(0);
      for (destination, source) in root.iter_mut().zip(memory.mapper.level_4_table().iter()) {
        *destination = source.clone();
        if !destination.is_unused() {
          destination.set_flags(destination.flags() & !Flags::USER_ACCESSIBLE);
        }
      }
      let table_flags = Flags::PRESENT | Flags::WRITABLE | Flags::USER_ACCESSIBLE;
      root[USER_L4].set_frame(space.frame(1), table_flags);
      (&mut *space.table_ptr(1))[0].set_frame(space.frame(2), table_flags);
      (&mut *space.table_ptr(2))[0].set_frame(space.frame(3), table_flags);
      let leaves = &mut *space.table_ptr(3);
      leaves[0].set_frame(space.frame(4), Flags::PRESENT | Flags::USER_ACCESSIBLE);
      for (page, frame) in [(1, 5), (4, 6), (5, 7)] {
        leaves[page].set_frame(space.frame(frame), table_flags | Flags::NO_EXECUTE);
      }
      core::ptr::copy_nonoverlapping(code.as_ptr(), space.physical_ptr(4), code.len());
    }
    Ok(space)
  }

  fn frame(&self, index: usize) -> PhysFrame {
    self.frames[index].unwrap()
  }
  fn physical_ptr(&self, index: usize) -> *mut u8 {
    (self.offset + self.frame(index).start_address().as_u64()).as_mut_ptr()
  }
  fn table_ptr(&self, index: usize) -> *mut PageTable {
    self.physical_ptr(index).cast()
  }
  pub fn cr3(&self) -> u64 {
    self.frame(0).start_address().as_u64()
  }

  /// Проверяет все уровни и все страницы до копирования. Пользовательские
  /// указатели никогда не разыменовываются, чтение идёт через физическое окно.
  pub fn copy_from_user(&self, address: u64, output: &mut [u8]) -> Result<(), &'static str> {
    let length = output.len() as u64;
    let end = address.checked_add(length).ok_or("user range overflow")?;
    if length == 0 {
      return Ok(());
    }
    if VirtAddr::try_new(address).is_err() || VirtAddr::try_new(end - 1).is_err() {
      return Err("non-canonical user pointer");
    }
    let first = address & !4095;
    let last = (end - 1) & !4095;
    for page in (first..=last).step_by(4096) {
      self.translate_user(page)?;
    }
    let mut copied = 0;
    while copied < output.len() {
      let current = address + copied as u64;
      let physical = self.translate_user(current)?;
      let count = (4096 - (current as usize & 4095)).min(output.len() - copied);
      // Одно ядро: процесс остановлен, таблицы/данные не меняются между
      // валидацией и копированием. Rust-ссылки на user memory не создаются.
      unsafe {
        core::ptr::copy_nonoverlapping(
          (self.offset + physical.as_u64()).as_ptr(),
          output[copied..].as_mut_ptr(),
          count,
        )
      };
      copied += count;
    }
    Ok(())
  }

  pub fn translate_user(&self, address: u64) -> Result<PhysAddr, &'static str> {
    let address = VirtAddr::try_new(address).map_err(|_| "non-canonical user pointer")?;
    // Нельзя следовать в общие таблицы ядра, даже если исходный загрузчик
    // оставил USER на нижних уровнях: верхний уровень обязан его запрещать.
    if usize::from(address.p4_index()) != USER_L4 {
      return Err("supervisor address");
    }
    let mut physical = self.frame(0).start_address();
    for index in [
      address.p4_index(),
      address.p3_index(),
      address.p2_index(),
      address.p1_index(),
    ] {
      let table = (self.offset + physical.as_u64()).as_ptr::<PageTable>();
      let entry = unsafe { &(&*table)[index] };
      let required = Flags::PRESENT | Flags::USER_ACCESSIBLE;
      if !entry.flags().contains(required) || entry.flags().contains(Flags::HUGE_PAGE) {
        return Err("unmapped user page");
      }
      physical = entry.addr();
    }
    Ok(physical + u64::from(address.page_offset()))
  }

  pub fn progress(&self) -> u64 {
    // Вызывается только когда процесс не исполняется; volatile нужен для
    // данных, изменяемых машинным кодом, а не Rust-компилятором.
    unsafe { self.physical_ptr(5).cast::<u64>().read_volatile() }
  }
}

impl Drop for AddressSpace {
  fn drop(&mut self) {
    assert_ne!(
      x86_64::registers::control::Cr3::read()
        .0
        .start_address()
        .as_u64(),
      self.cr3(),
      "освобождение активного CR3"
    );
    let mut memory = MEMORY.lock();
    let memory = memory.as_mut().expect("memory owner lost");
    for frame in &mut self.frames {
      if let Some(frame) = frame.take() {
        // Процесс остановлен, ссылки отсутствуют; только наши 8 фреймов.
        unsafe { memory.frames.release(frame) };
      }
    }
  }
}
