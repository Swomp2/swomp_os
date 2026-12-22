#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(swomp_os::test_runner)]
#![reexport_test_harness_main = "test_main"]

use bootloader::{BootInfo, entry_point};
use swomp_os::{
  allocator, memory,
  process::address_space::{AddressSpace, USER_BASE, USER_DATA},
};
use x86_64::VirtAddr;

entry_point!(main);
fn main(info: &'static BootInfo) -> ! {
  swomp_os::init();
  let mut mapper = unsafe { memory::init(VirtAddr::new(info.physical_memory_offset)) };
  let mut frames = unsafe { memory::BootInfoFrameAllocator::init(&info.memory_map) };
  allocator::init_heap(&mut mapper, &mut frames).unwrap();
  // Те же активные таблицы и frames, использованные для кучи этого ядра.
  unsafe { memory::install(mapper, frames) };
  test_main();
  swomp_os::hlt_loop()
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
  swomp_os::test_panic_handler(info)
}

#[test_case]
fn private_pages_validation_and_recycling() {
  let before = memory::frame_stats().unwrap();
  for _ in 0..64 {
    let first = AddressSpace::new(&[0x90, 0xcc]).unwrap();
    let second = AddressSpace::new(&[0xeb, 0xfe]).unwrap();
    assert_ne!(first.cr3(), second.cr3());
    assert_ne!(
      first.translate_user(USER_DATA),
      second.translate_user(USER_DATA)
    );
    let mut bytes = [0; 2];
    first.copy_from_user(USER_BASE, &mut bytes).unwrap();
    assert_eq!(bytes, [0x90, 0xcc]);
    second.copy_from_user(USER_BASE, &mut bytes).unwrap();
    assert_eq!(bytes, [0xeb, 0xfe]);
    first.copy_from_user(USER_DATA - 1, &mut bytes).unwrap();
    assert!(first.copy_from_user(USER_DATA + 4095, &mut bytes).is_err());
    assert!(first.copy_from_user(0xb8000, &mut bytes).is_err());
    assert!(first.copy_from_user(u64::MAX, &mut bytes).is_err());
    assert!(first.copy_from_user(0x8000_0000_0000, &mut bytes).is_err());
    assert_eq!(memory::frame_stats().unwrap().live, before.live + 16);
    drop(first);
    drop(second);
    assert_eq!(memory::frame_stats().unwrap().live, before.live);
  }
  let after = memory::frame_stats().unwrap();
  assert_eq!(after.releases - before.releases, 64 * 16);
  assert_eq!(after.allocations - before.allocations, 64 * 16);
}
