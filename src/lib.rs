#![no_std]
#![cfg_attr(test, no_main)]
#![feature(custom_test_frameworks)]
#![feature(abi_x86_interrupt)]
#![test_runner(crate::test_runner)]
#![reexport_test_harness_main = "test_main"]

extern crate alloc;

#[cfg(test)]
use bootloader::{BootInfo, entry_point};

use core::panic::PanicInfo;

pub mod allocator;
pub mod interrupts;
pub mod memory;
pub mod process;
pub mod ramfs;
pub mod serial;
pub mod shell;
pub mod task;
pub mod time;
pub mod vga_buffer;

#[cfg(test)]
entry_point!(test_kernel_main);

#[cfg(test)]
mod tests;

pub mod gdt;

pub fn init() {
  gdt::init();
  process::arch::init_cpu();
  interrupts::init_idt();
  unsafe {
    let mut pics = interrupts::PICS.lock();
    pics.initialize();
    // Реализованы только PIT и PS/2; остальные IRQ явно маскированы.
    pics.write_masks(0xfc, 0xff);
  }
  time::init();
  x86_64::instructions::interrupts::enable();
}

pub fn hlt_loop() -> ! {
  loop {
    x86_64::instructions::hlt();
  }
}

pub trait Testable {
  fn run(&self) -> ();
}

impl<T> Testable for T
where
  T: Fn(),
{
  fn run(&self) {
    serial_print!("{}...\t", core::any::type_name::<T>());
    self();
    serial_println!("[ok]");
  }
}

pub fn test_runner(tests: &[&dyn Testable]) {
  serial_println!("Running {} tests", tests.len());
  for test in tests {
    test.run();
  }
  exit_qemu(QemuExitCode::Success);
}

pub fn test_panic_handler(info: &PanicInfo) -> ! {
  serial_println!("[failed]\n");
  serial_println!("Error: {}\n", info);
  exit_qemu(QemuExitCode::Failed);
  hlt_loop();
}

/// Точка входа для `cargo test`
#[cfg(test)]
fn test_kernel_main(boot_info: &'static BootInfo) -> ! {
  init();

  let physical_memory_offset = x86_64::VirtAddr::new(boot_info.physical_memory_offset);
  // Единственный mapper и аллокатор свободных фреймов в этом тестовом ядре.
  let mut mapper = unsafe { memory::init(physical_memory_offset) };
  let mut frame_allocator = unsafe { memory::BootInfoFrameAllocator::init(&boot_info.memory_map) };
  allocator::init_heap(&mut mapper, &mut frame_allocator).expect("heap initialization failed");

  test_main();
  hlt_loop();
}

#[cfg(test)]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
  test_panic_handler(info)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum QemuExitCode {
  Success = 0x10,
  Failed = 0x11,
}

pub fn exit_qemu(exit_code: QemuExitCode) {
  use x86_64::instructions::port::Port;

  unsafe {
    let mut port = Port::new(0xf4);
    port.write(exit_code as u32);
  }
}
