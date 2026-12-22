#![no_std]
#![no_main]
#![feature(abi_x86_interrupt)]

use bootloader::{BootInfo, entry_point};
use core::panic::PanicInfo;
use lazy_static::lazy_static;
use swomp_os::{QemuExitCode, exit_qemu, serial_print, serial_println};
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame};

lazy_static! {
  static ref TEST_IDT: InterruptDescriptorTable = {
    let mut idt = InterruptDescriptorTable::new();
    // TSS загружен до этой IDT; IST-стек используется только обработчиком double fault.
    unsafe {
      idt.double_fault.set_handler_fn(test_double_fault_handler)
        .set_stack_index(swomp_os::gdt::DOUBLE_FAULT_IST_INDEX);
    }
    idt
  };
}

entry_point!(test_kernel_main);

fn test_kernel_main(_boot_info: &'static BootInfo) -> ! {
  serial_print!("stack_overflow::stack_overflow...\t");

  swomp_os::gdt::init();
  TEST_IDT.load();

  stack_overflow();
  panic!("Execution continued after stack overflow");
}

#[allow(unconditional_recursion)]
#[inline(never)]
fn stack_overflow() {
  stack_overflow();
  volatile::Volatile::new(0).read();
}

extern "x86-interrupt" fn test_double_fault_handler(
  _stack_frame: InterruptStackFrame,
  _error_code: u64,
) -> ! {
  serial_println!("[ok]");
  exit_qemu(QemuExitCode::Success);
  swomp_os::hlt_loop();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
  swomp_os::test_panic_handler(info)
}
