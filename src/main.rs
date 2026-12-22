#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(swomp_os::test_runner)]
#![reexport_test_harness_main = "test_main"]

extern crate alloc;

use bootloader::{BootInfo, entry_point};
use core::panic::PanicInfo;
use swomp_os::{
  allocator, memory, println,
  task::{Task, executor::Executor},
};
use x86_64::{VirtAddr, structures::paging::Translate};

// Эта функция вызывается при панике
#[cfg(not(test))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
  println!("{}", info);

  swomp_os::hlt_loop();
}

#[cfg(test)]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
  swomp_os::test_panic_handler(info)
}

// Макрос создаёт _start и проверяет сигнатуру kernel_main.
entry_point!(kernel_main);

fn kernel_main(boot_info: &'static BootInfo) -> ! {
  println!("Hello World{}", "!");
  swomp_os::init();

  let phys_mem_offset = VirtAddr::new(boot_info.physical_memory_offset);
  // BootInfo описывает действующее отображение и фреймы, ещё не занятые ядром.
  // Обе структуры создаются ровно один раз и затем используются совместно.
  let mut mapper = unsafe { memory::init(phys_mem_offset) };
  let mut frame_allocator = unsafe { memory::BootInfoFrameAllocator::init(&boot_info.memory_map) };

  let addresses = [
    0xb8000,                          // VGA-буфер с тождественным отображением.
    0x201008,                         // Пример адреса кода из статьи.
    0x0100_0020_1a10,                 // Пример адреса стека из статьи.
    boot_info.physical_memory_offset, // Начало отображения физической памяти.
  ];

  for &address in &addresses {
    let virt = VirtAddr::new(address);
    let phys = mapper.translate_addr(virt);
    println!("{:?} -> {:?}", virt, phys);
  }

  allocator::init_heap(&mut mapper, &mut frame_allocator).expect("heap initialization failed");
  // Передаём исходный активный mapper и тот же аллокатор после init_heap.
  unsafe { memory::install(mapper, frame_allocator) };

  #[cfg(test)]
  test_main();

  let mut executor = Executor::new();
  executor
    .spawn(Task::named(
      "shell",
      true,
      swomp_os::shell::run(executor.handle()),
    ))
    .expect("shell spawn failed");
  executor.run();
}
