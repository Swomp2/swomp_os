#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(swomp_os::test_runner)]
#![reexport_test_harness_main = "test_main"]

use bootloader::{BootInfo, entry_point};
use core::panic::PanicInfo;
use spin::Mutex;
use swomp_os::memory::{self, BootInfoFrameAllocator, EmptyFrameAllocator};
use x86_64::{
  PhysAddr, VirtAddr,
  structures::paging::{
    FrameAllocator, Mapper, Page, PageTableFlags, Size4KiB, Translate, mapper::MapToError,
  },
};

static BOOT_INFO: Mutex<Option<&'static BootInfo>> = Mutex::new(None);

entry_point!(test_kernel_main);

fn test_kernel_main(boot_info: &'static BootInfo) -> ! {
  swomp_os::init();
  *BOOT_INFO.lock() = Some(boot_info);
  test_main();
  swomp_os::hlt_loop();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
  swomp_os::test_panic_handler(info)
}

#[test_case]
fn map_translate_write_and_unmap() {
  let boot_info = BOOT_INFO.lock().expect("missing boot information");
  let offset = VirtAddr::new(boot_info.physical_memory_offset);
  // В тестовом ядре эти структуры создаются только здесь, ровно один раз.
  let mut mapper = unsafe { memory::init(offset) };
  let mut allocator = unsafe { BootInfoFrameAllocator::init(&boot_info.memory_map) };

  assert_eq!(
    mapper.translate_addr(VirtAddr::new(0xb8000)),
    Some(PhysAddr::new(0xb8000))
  );
  assert_eq!(mapper.translate_addr(offset), Some(PhysAddr::new(0)));
  assert_eq!(mapper.translate_addr(VirtAddr::zero()), None);

  let page: Page<Size4KiB> = Page::containing_address(VirtAddr::new(0x0000_5555_0000_0000));
  assert_eq!(mapper.translate_addr(page.start_address()), None);
  let frame = allocator.allocate_frame().expect("no free frame");
  let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;

  // Страница свободна, фрейм выделен только этому тесту; живых ссылок на него нет.
  unsafe {
    mapper
      .map_to(page, frame, flags, &mut allocator)
      .expect("map_to failed")
      .flush()
  };
  assert_eq!(
    mapper.translate_page(page).expect("translation failed"),
    frame
  );
  assert_eq!(
    mapper.translate_addr(page.start_address() + 128u64),
    Some(frame.start_address() + 128u64),
  );

  let page_ptr: *mut u64 = (page.start_address() + 128u64).as_mut_ptr();
  let physical_alias: *const u64 = (offset + frame.start_address().as_u64() + 128u64).as_ptr();
  // Только сырые указатели: не создаём две Rust-ссылки на одну физическую память.
  unsafe {
    page_ptr.write_volatile(0x1234_5678_9abc_def0);
    assert_eq!(physical_alias.read_volatile(), 0x1234_5678_9abc_def0);
  }

  let (unmapped_frame, flush) = mapper.unmap(page).expect("unmap failed");
  flush.flush();
  assert_eq!(unmapped_frame, frame);
  assert_eq!(mapper.translate_addr(page.start_address()), None);

  // Для другого диапазона нужны новые таблицы: пустой аллокатор обязан отказать.
  let other_page: Page<Size4KiB> = Page::containing_address(VirtAddr::new(0x0000_6666_0000_0000));
  let other_frame = allocator.allocate_frame().expect("no free frame");
  let result = unsafe { mapper.map_to(other_page, other_frame, flags, &mut EmptyFrameAllocator) };
  assert!(matches!(result, Err(MapToError::FrameAllocationFailed)));
  assert_eq!(mapper.translate_addr(other_page.start_address()), None);
}
