#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(swomp_os::test_runner)]
#![reexport_test_harness_main = "test_main"]

use bootloader::{BootInfo, entry_point};
use core::panic::PanicInfo;
use swomp_os::println;

entry_point!(test_kernel_main);

fn test_kernel_main(_boot_info: &'static BootInfo) -> ! {
  test_main();

  swomp_os::hlt_loop();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
  swomp_os::test_panic_handler(info)
}

// В этом файле интеграционных тестов
// Эта функция тестируется для того, чтобы понять работает ли она
// в окружении, где _start не вызывает никаких процедур.
#[test_case]
fn test_println() {
  println!("test_println output");
}
