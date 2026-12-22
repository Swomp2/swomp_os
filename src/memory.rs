use bootloader::bootinfo::{MemoryMap, MemoryRegionType};
use x86_64::{
  PhysAddr, VirtAddr,
  structures::paging::{
    FrameAllocator, OffsetPageTable, PageTable, PhysFrame, Size4KiB, Translate,
  },
};

/// Единственный владелец mapper и аллокатора после начальной настройки кучи.
pub struct MemoryManager {
  pub(crate) mapper: OffsetPageTable<'static>,
  pub(crate) frames: BootInfoFrameAllocator<'static>,
}

pub(crate) static MEMORY: spin::Mutex<Option<MemoryManager>> = spin::Mutex::new(None);

/// Передаёт менеджеру исходные таблицы ядра и уже использованный аллокатор.
///
/// # Безопасность
/// Mapper должен владеть текущим корнем CR3 загрузчика с физическим окном,
/// всеми кодом/стеками/данными ядра. Frames — единственный аллокатор той же
/// карты BootInfo, продолженный после init_heap, а не созданный заново.
/// После установки общие отображения ядра не удаляются и не перемещаются.
pub unsafe fn install(
  mut mapper: OffsetPageTable<'static>,
  mut frames: BootInfoFrameAllocator<'static>,
) {
  let mut memory = MEMORY.lock();
  assert!(memory.is_none(), "повторная установка менеджера памяти");
  let root_address = VirtAddr::from_ptr(mapper.level_4_table()).as_u64();
  assert_eq!(
    root_address.checked_sub(mapper.phys_offset().as_u64()),
    Some(
      x86_64::registers::control::Cr3::read()
        .0
        .start_address()
        .as_u64()
    ),
    "mapper должен представлять исходный CR3 ядра"
  );
  frames.offset = Some(mapper.phys_offset());
  // Запрет CPL3 в корне защищает все отображения ядра и физическое окно.
  for entry in mapper.level_4_table_mut().iter_mut() {
    if !entry.is_unused() {
      entry.set_flags(entry.flags() & !x86_64::structures::paging::PageTableFlags::USER_ACCESSIBLE);
    }
  }
  x86_64::instructions::tlb::flush_all();
  *memory = Some(MemoryManager { mapper, frames });
}

pub fn translate(address: u64) -> Result<Option<PhysAddr>, &'static str> {
  let address = VirtAddr::try_new(address).map_err(|_| "non-canonical address")?;
  let memory = MEMORY.lock();
  let memory = memory.as_ref().ok_or("memory manager not initialized")?;
  Ok(memory.mapper.translate_addr(address))
}

#[derive(Debug, Clone, Copy)]
pub struct FrameStats {
  pub usable: usize,
  pub allocations: usize,
  pub releases: usize,
  pub live: usize,
}

pub fn frame_stats() -> Option<FrameStats> {
  MEMORY.lock().as_ref().map(|memory| FrameStats {
    usable: memory.frames.usable_frames().count(),
    allocations: memory.frames.allocations,
    releases: memory.frames.releases,
    live: memory.frames.allocations - memory.frames.releases,
  })
}

/// Создаёт доступ к активным таблицам страниц через отображение физической памяти.
///
/// # Безопасность
///
/// `physical_memory_offset` должен соответствовать отображению загрузчика.
/// Вызывать только один раз: другие изменяемые ссылки на эти таблицы запрещены.
pub unsafe fn init(physical_memory_offset: VirtAddr) -> OffsetPageTable<'static> {
  // Вызывающий гарантирует корректность отображения и исключительный доступ.
  unsafe {
    let level_4_table = active_level_4_table(physical_memory_offset);
    OffsetPageTable::new(level_4_table, physical_memory_offset)
  }
}

/// Возвращает изменяемую ссылку на активную таблицу 4-го уровня.
///
/// # Безопасность
///
/// Вся физическая память должна быть отображена по `physical_memory_offset`.
/// Функцию следует вызывать только один раз: пока используется возвращённая
/// ссылка, нельзя создавать другие ссылки на эту таблицу.
unsafe fn active_level_4_table(physical_memory_offset: VirtAddr) -> &'static mut PageTable {
  use x86_64::registers::control::Cr3;

  let (level_4_table_frame, _) = Cr3::read();

  let phys = level_4_table_frame.start_address();
  let virt = physical_memory_offset + phys.as_u64();
  let page_table_ptr: *mut PageTable = virt.as_mut_ptr();

  unsafe { &mut *page_table_ptr }
}

/// Учебный аллокатор, который никогда не выделяет физические фреймы.
pub struct EmptyFrameAllocator;

// Не возвращает ни одного фрейма и потому не может выдать занятый фрейм.
unsafe impl FrameAllocator<Size4KiB> for EmptyFrameAllocator {
  fn allocate_frame(&mut self) -> Option<PhysFrame> {
    None
  }
}

/// Последовательно выделяет только свободные фреймы из карты памяти загрузчика.
/// После install поддерживает возврат через интрузивный свободный список.
pub struct BootInfoFrameAllocator<'a> {
  memory_map: &'a MemoryMap,
  next: usize,
  free_head: Option<PhysFrame>,
  offset: Option<VirtAddr>,
  allocations: usize,
  releases: usize,
}

impl<'a> BootInfoFrameAllocator<'a> {
  /// # Безопасность
  ///
  /// Карта должна быть корректной, без пересечений регионов; все фреймы `Usable`
  /// должны быть свободны и принадлежать исключительно этому аллокатору.
  /// Нельзя повторно создавать аллокатор для той же карты после выделений.
  pub unsafe fn init(memory_map: &'a MemoryMap) -> Self {
    Self {
      memory_map,
      next: 0,
      free_head: None,
      offset: None,
      allocations: 0,
      releases: 0,
    }
  }

  fn usable_frames(&self) -> impl Iterator<Item = PhysFrame> + '_ {
    self
      .memory_map
      .iter()
      .filter(|region| region.region_type == MemoryRegionType::Usable)
      .flat_map(|region| (region.range.start_addr()..region.range.end_addr()).step_by(4096))
      .map(|addr| PhysFrame::containing_address(PhysAddr::new(addr)))
  }

  /// # Безопасность
  /// Только фрейм этого аллокатора, ровно один раз; без активных отображений
  /// с доступом CPU и без живых ссылок. Первые 8 байт переходят свободному списку.
  pub(crate) unsafe fn release(&mut self, frame: PhysFrame) {
    let address =
      self.offset.expect("physical window not installed") + frame.start_address().as_u64();
    let next = self.free_head.map_or(0, |f| f.start_address().as_u64());
    // Карта Usable не включает FrameZero, поэтому 0 — конец списка.
    unsafe { address.as_mut_ptr::<u64>().write(next) };
    self.free_head = Some(frame);
    self.releases += 1;
  }
}

// init передаёт исключительное владение свободными фреймами; next исключает повторы.
unsafe impl FrameAllocator<Size4KiB> for BootInfoFrameAllocator<'_> {
  fn allocate_frame(&mut self) -> Option<PhysFrame> {
    let frame = if let Some(frame) = self.free_head {
      let address = self.offset.unwrap() + frame.start_address().as_u64();
      let next = unsafe { address.as_ptr::<u64>().read() };
      self.free_head = if next == 0 {
        None
      } else {
        Some(PhysFrame::containing_address(PhysAddr::new(next)))
      };
      frame
    } else {
      let frame = self.usable_frames().nth(self.next)?;
      self.next += 1;
      frame
    };
    self.allocations += 1;
    Some(frame)
  }
}

/// Переводит виртуальный адрес в физический; возвращает `None`, если он не отображён.
/// Поддерживает страницы размером 4 КиБ, 2 МиБ и 1 ГиБ.
/// Учебная реализация: рабочее ядро использует `OffsetPageTable` и трейт `Translate`.
///
/// # Безопасность
///
/// Вся физическая память должна быть отображена по `physical_memory_offset`.
/// Таблицы страниц должны оставаться корректными и не изменяться во время обхода.
/// Не вызывать при существующем изменяемом доступе к таблицам через mapper.
pub unsafe fn translate_addr(addr: VirtAddr, physical_memory_offset: VirtAddr) -> Option<PhysAddr> {
  use x86_64::registers::control::Cr3;

  let (level_4_table_frame, _) = Cr3::read();

  // Условия доступа к таблицам гарантирует вызывающий.
  unsafe { translate_addr_inner(addr, physical_memory_offset, level_4_table_frame) }
}

// Корневой фрейм передаётся отдельно, чтобы тестировать обход без изменения CR3.
// Требования к отображению и стабильности таблиц те же, что у translate_addr.
unsafe fn translate_addr_inner(
  addr: VirtAddr,
  physical_memory_offset: VirtAddr,
  mut frame: PhysFrame,
) -> Option<PhysAddr> {
  use x86_64::structures::paging::page_table::FrameError;

  let table_indexes = [
    addr.p4_index(),
    addr.p3_index(),
    addr.p2_index(),
    addr.p1_index(),
  ];

  for (depth, &index) in table_indexes.iter().enumerate() {
    let virt = physical_memory_offset + frame.start_address().as_u64();
    let table_ptr: *const PageTable = virt.as_ptr();
    // Фрейм таблицы доступен через отображение физической памяти.
    let table = unsafe { &*table_ptr };

    let entry = &table[index];
    frame = match entry.frame() {
      Ok(frame) => frame,
      Err(FrameError::FrameNotPresent) => return None,
      Err(FrameError::HugeFrame) => {
        // Записи L3 и L2 могут указывать сразу на большой фрейм, а не на таблицу.
        let page_size: u64 = match depth {
          1 => 1 << 30,
          2 => 1 << 21,
          3 => 1 << 12, // В L1 тот же бит означает PAT, а не большую страницу.
          _ => panic!("HUGE_PAGE is invalid at level 4"),
        };
        let offset = addr.as_u64() & (page_size - 1);
        // У больших страниц бит PAT входит в младшие биты, возвращаемые addr().
        return Some(entry.addr().align_down(page_size) + offset);
      }
    };
  }

  Some(frame.start_address() + u64::from(addr.page_offset()))
}

#[cfg(test)]
mod tests {
  use super::*;
  use bootloader::bootinfo::{FrameRange, MemoryRegion};
  use x86_64::structures::paging::PageTableFlags;

  #[test_case]
  fn test_frame_allocator_skips_reserved_and_exhausts() {
    let mut memory_map = MemoryMap::new();
    memory_map.add_region(MemoryRegion {
      range: FrameRange::new(0, 0x1000),
      region_type: MemoryRegionType::FrameZero,
    });
    memory_map.add_region(MemoryRegion {
      range: FrameRange::new(0x1000, 0x3000),
      region_type: MemoryRegionType::Usable,
    });
    memory_map.add_region(MemoryRegion {
      range: FrameRange::new(0x3000, 0x5000),
      region_type: MemoryRegionType::Reserved,
    });
    memory_map.add_region(MemoryRegion {
      range: FrameRange::new(0x5000, 0x6000),
      region_type: MemoryRegionType::Usable,
    });

    // Проверяем только выдаваемые номера; тест не обращается к фиктивным фреймам.
    let mut allocator = unsafe { BootInfoFrameAllocator::init(&memory_map) };
    for expected in [0x1000, 0x2000, 0x5000] {
      assert_eq!(
        allocator.allocate_frame().unwrap().start_address(),
        PhysAddr::new(expected),
      );
    }
    assert_eq!(allocator.allocate_frame(), None);
    assert_eq!(allocator.allocate_frame(), None);
  }

  #[test_case]
  fn test_empty_frame_allocators() {
    let memory_map = MemoryMap::new();
    // Пустая карта не содержит фреймов, на которые можно создать наложения.
    let mut allocator = unsafe { BootInfoFrameAllocator::init(&memory_map) };
    assert_eq!(allocator.allocate_frame(), None);
    assert_eq!(EmptyFrameAllocator.allocate_frame(), None);
  }

  // Четыре соседние таблицы имитируют физические фреймы 0, 0x1000, 0x2000, 0x3000.
  fn test_tables(addr: VirtAddr) -> [PageTable; 4] {
    let mut tables = [const { PageTable::new() }; 4];
    let flags = PageTableFlags::PRESENT;
    tables[0][addr.p4_index()].set_addr(PhysAddr::new(0x1000), flags);
    tables[1][addr.p3_index()].set_addr(PhysAddr::new(0x2000), flags);
    tables[2][addr.p2_index()].set_addr(PhysAddr::new(0x3000), flags);
    tables[3][addr.p1_index()].set_addr(PhysAddr::new(0x9876_5000), flags);
    tables
  }

  #[test_case]
  fn test_translate_4kib_page() {
    let addr = VirtAddr::new(0x1234_5678_9abc);
    let mut tables = test_tables(addr);

    // На L1 бит 7 задаёт PAT: проверяем оба значения этого бита.
    for pat in [PageTableFlags::empty(), PageTableFlags::HUGE_PAGE] {
      tables[3][addr.p1_index()].set_flags(PageTableFlags::PRESENT | pat);
      let offset = VirtAddr::from_ptr(tables.as_ptr());
      let root = PhysFrame::containing_address(PhysAddr::new(0));

      // Все ссылки на следующие таблицы ведут внутрь живого массива.
      let phys = unsafe { translate_addr_inner(addr, offset, root) };
      assert_eq!(phys, Some(PhysAddr::new(0x9876_5abc)));
    }
  }

  #[test_case]
  fn test_translate_unmapped_address() {
    let addr = VirtAddr::new(0x1234_5678_9abc);
    let indexes = [
      addr.p4_index(),
      addr.p3_index(),
      addr.p2_index(),
      addr.p1_index(),
    ];

    for (depth, &index) in indexes.iter().enumerate() {
      let mut tables = test_tables(addr);
      // Проверяем отсутствие PRESENT на каждом уровне, даже при ненулевом адресе.
      tables[depth][index].set_flags(PageTableFlags::empty());
      let offset = VirtAddr::from_ptr(tables.as_ptr());
      let root = PhysFrame::containing_address(PhysAddr::new(0));

      // Все присутствующие ссылки на таблицы ведут внутрь массива.
      let phys = unsafe { translate_addr_inner(addr, offset, root) };
      assert_eq!(phys, None);
    }
  }

  #[test_case]
  fn test_translate_2mib_page() {
    let addr = VirtAddr::new(0x1234_5678_9abc);
    let mut tables = test_tables(addr);

    // У больших страниц PAT расположен в бите 12 и не должен менять адрес фрейма.
    for pat in [0, 1 << 12] {
      tables[2][addr.p2_index()].set_addr(
        PhysAddr::new(0x0200_0000),
        PageTableFlags::PRESENT | PageTableFlags::HUGE_PAGE | PageTableFlags::from_bits_retain(pat),
      );
      let offset = VirtAddr::from_ptr(tables.as_ptr());
      let root = PhysFrame::containing_address(PhysAddr::new(0));

      // Обход должен завершиться на L2, не разыменовывая адрес большого фрейма.
      let phys = unsafe { translate_addr_inner(addr, offset, root) };
      assert_eq!(phys, Some(PhysAddr::new(0x0218_9abc)));
    }
  }

  #[test_case]
  fn test_translate_1gib_page() {
    let addr = VirtAddr::new(0x1234_5678_9abc);
    let mut tables = test_tables(addr);

    for pat in [0, 1 << 12] {
      tables[1][addr.p3_index()].set_addr(
        PhysAddr::new(0x4000_0000),
        PageTableFlags::PRESENT | PageTableFlags::HUGE_PAGE | PageTableFlags::from_bits_retain(pat),
      );
      let offset = VirtAddr::from_ptr(tables.as_ptr());
      let root = PhysFrame::containing_address(PhysAddr::new(0));

      // Обход должен завершиться на L3, не разыменовывая адрес большого фрейма.
      let phys = unsafe { translate_addr_inner(addr, offset, root) };
      assert_eq!(phys, Some(PhysAddr::new(0x5678_9abc)));
    }
  }
}
