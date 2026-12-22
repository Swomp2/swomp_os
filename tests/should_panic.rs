#![no_std]
#![no_main]

use bootloader::{BootInfo, entry_point};
use core::panic::PanicInfo;
use swomp_os::{QemuExitCode, exit_qemu, serial_print, serial_println};

entry_point!(test_kernel_main);

fn test_kernel_main(_boot_info: &'static BootInfo) -> ! {
  should_fail();
  serial_println!("[test did not panic]");
  exit_qemu(QemuExitCode::Failed);

  swomp_os::hlt_loop();
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
  serial_println!("[ok]");
  exit_qemu(QemuExitCode::Success);
  swomp_os::hlt_loop();
}

fn should_fail() {
  serial_print!("should_panic::should_fail...\t");
  assert_eq!(0, 1);
}
