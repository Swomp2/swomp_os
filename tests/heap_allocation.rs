#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(swomp_os::test_runner)]
#![reexport_test_harness_main = "test_main"]

extern crate alloc;

use alloc::{boxed::Box, rc::Rc, vec, vec::Vec};
use bootloader::{BootInfo, entry_point};
use core::panic::PanicInfo;
use swomp_os::{
  allocator::{self, HEAP_SIZE},
  memory::{self, BootInfoFrameAllocator},
};
use x86_64::VirtAddr;

entry_point!(main);

fn main(boot_info: &'static BootInfo) -> ! {
  swomp_os::init();
  let physical_memory_offset = VirtAddr::new(boot_info.physical_memory_offset);
  let mut mapper = unsafe { memory::init(physical_memory_offset) };
  let mut frame_allocator = unsafe { BootInfoFrameAllocator::init(&boot_info.memory_map) };
  allocator::init_heap(&mut mapper, &mut frame_allocator)
    .expect("Не удалось инициализировать кучу");
  test_main();
  swomp_os::hlt_loop()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
  swomp_os::test_panic_handler(info)
}

#[test_case]
fn simple_allocation() {
  let first = Box::new(41);
  let second = Box::new(13);
  assert_eq!(*first, 41);
  assert_eq!(*second, 13);
  assert_ne!(&*first as *const i32, &*second as *const i32);
}

#[test_case]
fn large_vec() {
  let n = 1000u64;
  let mut values = Vec::new();
  for i in 0..n {
    values.push(i);
  }
  assert_eq!(values.iter().sum::<u64>(), (n - 1) * n / 2);
}

#[test_case]
fn many_boxes() {
  for i in 0..HEAP_SIZE {
    let value = Box::new(i);
    assert_eq!(*value, i);
  }
}

#[test_case]
fn many_boxes_long_lived() {
  let long_lived = Box::new(1);
  for i in 0..HEAP_SIZE {
    let value = Box::new(i);
    assert_eq!(*value, i);
  }
  assert_eq!(*long_lived, 1);
}

#[test_case]
fn reference_counting() {
  let values = Rc::new(vec![1, 2, 3]);
  let cloned = Rc::clone(&values);
  assert_eq!(Rc::strong_count(&values), 2);
  drop(values);
  assert_eq!(Rc::strong_count(&cloned), 1);
  assert_eq!(&**cloned, &[1, 2, 3]);
}

#[test_case]
fn highly_aligned_allocation() {
  #[repr(align(4096))]
  struct Aligned([u8; 4096]);
  let value = Box::new(Aligned([0x5a; 4096]));
  assert_eq!((&*value as *const Aligned) as usize % 4096, 0);
  assert!(value.0.iter().all(|byte| *byte == 0x5a));
}
