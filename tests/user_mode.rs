#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(swomp_os::test_runner)]
#![reexport_test_harness_main = "test_main"]

use bootloader::{BootInfo, entry_point};
use swomp_os::{allocator, memory, process, time};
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

fn until_exit(id: u64) -> process::ExitRecord {
  let deadline = time::after_ms(5000).unwrap();
  loop {
    if let Some(record) = process::exit_record(id) {
      return record;
    }
    assert!(!time::reached(time::ticks(), deadline), "process timeout");
    time::service();
    if !process::run_one() {
      x86_64::instructions::hlt();
    }
  }
}

#[test_case]
fn real_cpl_syscalls_and_bad_pointers() {
  let before = memory::frame_stats().unwrap().live;
  for name in ["hello", "badptr", "regcheck"] {
    let id = process::spawn(name).unwrap();
    let record = until_exit(id);
    assert_eq!(record.code, 0, "{}: {:?}", name, record);
    assert_eq!(record.info.cpl, 3);
    assert_eq!(record.vector, 0);
    assert!(record.info.syscalls > 0);
    assert_eq!(memory::frame_stats().unwrap().live, before);
  }
}

#[test_case]
fn hardware_supervisor_and_nx_protection() {
  let before = memory::frame_stats().unwrap().live;
  for (name, error) in [("fault", 5), ("physfault", 5), ("nx", 21)] {
    let id = process::spawn(name).unwrap();
    let record = until_exit(id);
    assert_eq!(record.info.cpl, 3);
    assert_eq!(record.vector, 14);
    assert_eq!(record.error, error);
    assert_eq!(memory::frame_stats().unwrap().live, before);
  }
  // После пользовательских fault ядро и новый процесс остаются работоспособны.
  let id = process::spawn("hello").unwrap();
  assert_eq!(until_exit(id).code, 0);
  let id = process::spawn("badstack").unwrap();
  let record = until_exit(id);
  assert_eq!(record.info.cpl, 3);
  assert_eq!(record.vector, 13);
  assert_eq!(record.code, 141);
}

#[test_case]
fn timer_preemption_and_fault_while_others_run() {
  let before = memory::frame_stats().unwrap().live;
  let first = process::spawn("spin").unwrap();
  let second = process::spawn("spin").unwrap();
  for _ in 0..6 {
    assert!(process::run_one());
  }
  let initial = process::snapshot();
  assert_eq!(initial.len(), 2);
  assert_ne!(initial[0].cr3, initial[1].cr3);
  for info in &initial {
    assert_eq!(info.cpl, 3);
    assert_eq!(info.syscalls, 0);
    assert!(info.quanta >= 3);
    assert!(info.progress > 0);
  }
  // FPU одного процесса не должна портиться после запуска другого.
  let checked = process::spawn("regcheck").unwrap();
  let fault = process::spawn("fault").unwrap();
  assert_eq!(until_exit(fault).vector, 14);
  let record = until_exit(checked);
  assert_eq!(record.code, 0);
  assert!(record.info.quanta > 0);
  let later = process::snapshot();
  for old in initial {
    let new = later.iter().find(|p| p.id == old.id).unwrap();
    assert!(new.progress > old.progress);
    assert_eq!(new.syscalls, 0);
  }
  process::kill(first).unwrap();
  process::kill(second).unwrap();
  assert_eq!(memory::frame_stats().unwrap().live, before);
}

#[test_case]
fn bounded_processes_and_repeated_spawn_exit_kill() {
  let before = memory::frame_stats().unwrap().live;
  let mut ids = [0; process::MAX_PROCESSES];
  for id in &mut ids {
    *id = process::spawn("spin").unwrap();
  }
  assert!(process::spawn("hello").is_err());
  for id in ids {
    process::kill(id).unwrap();
  }
  for _ in 0..32 {
    let hello = process::spawn("hello").unwrap();
    assert_eq!(until_exit(hello).code, 0);
    let spin = process::spawn("spin").unwrap();
    assert!(process::run_one());
    process::kill(spin).unwrap();
    assert!(process::kill(spin).is_err());
    assert_eq!(memory::frame_stats().unwrap().live, before);
  }
}
