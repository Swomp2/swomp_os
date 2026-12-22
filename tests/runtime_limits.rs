#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(swomp_os::test_runner)]
#![reexport_test_harness_main = "test_main"]

use bootloader::{BootInfo, entry_point};
use swomp_os::{
  allocator, memory, process, ramfs, shell,
  task::{Task, executor::Executor},
  time,
};
use x86_64::VirtAddr;

entry_point!(main);
fn main(info: &'static BootInfo) -> ! {
  swomp_os::init();
  let mut mapper = unsafe { memory::init(VirtAddr::new(info.physical_memory_offset)) };
  let mut frames = unsafe { memory::BootInfoFrameAllocator::init(&info.memory_map) };
  allocator::init_heap(&mut mapper, &mut frames).unwrap();
  // Исходный CR3 и тот же аллокатор, уже обслуживший кучу этого ядра.
  unsafe { memory::install(mapper, frames) };
  test_main();
  swomp_os::hlt_loop()
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
  swomp_os::test_panic_handler(info)
}

#[test_case]
fn combined_task_file_and_process_limits_fit_original_heap() {
  let before = memory::frame_stats().unwrap().live;
  let mut executor = Executor::new();
  let handle = executor.handle();
  let shell_id = executor
    .spawn(Task::named("shell", true, shell::run(handle.clone())))
    .unwrap();
  for _ in 1..swomp_os::task::executor::MAX_TASKS {
    executor
      .spawn(Task::named("sleeper", false, async {
        time::sleep(3_600_000).await.unwrap();
      }))
      .unwrap();
  }
  assert!(executor.spawn(Task::new(async {})).is_err());
  executor.run_ready_tasks();
  assert_eq!(time::registrations(), 31);

  let mut fs = ramfs::RamFs::new();
  for byte in b'a'..=b'p' {
    let name = [byte];
    fs.write(core::str::from_utf8(&name).unwrap(), &[42; 512])
      .unwrap();
  }
  assert_eq!(fs.used_bytes(), ramfs::MAX_TOTAL_BYTES);
  assert!(fs.write("extra", b"x").is_err());
  let mut ids = [0; process::MAX_PROCESSES];
  for id in &mut ids {
    *id = process::spawn("spin").unwrap();
  }
  assert!(process::spawn("spin").is_err());
  for _ in 0..process::MAX_PROCESSES * 2 {
    time::service();
    executor.run_ready_tasks();
    assert!(process::run_one());
  }
  for info in process::snapshot() {
    assert!(info.progress > 0);
    assert!(info.quanta >= 2);
    assert_eq!(info.syscalls, 0);
  }
  let stats = allocator::stats();
  swomp_os::serial_println!(
    "combined limits: requested={} fallback-free={} class-cached={}",
    stats.requested,
    stats.fallback_free,
    stats.class_cached
  );
  assert_eq!(stats.total, 100 * 1024);
  assert!(
    stats.fallback_free >= 8192,
    "недостаточен запас исходной кучи"
  );
  for id in ids {
    process::kill(id).unwrap();
  }
  for task in handle.snapshot() {
    if task.id != shell_id {
      handle.cancel(task.id).unwrap();
    }
  }
  executor.run_ready_tasks();
  assert_eq!(time::registrations(), 0);
  assert_eq!(handle.snapshot().len(), 1);
  assert_eq!(memory::frame_stats().unwrap().live, before);
  fs.remove("a").unwrap();
  fs.write("extra", b"still alive").unwrap();
  assert_eq!(fs.read("extra"), Ok(&b"still alive"[..]));
}
