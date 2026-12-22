//! Пользовательские процессы. Все операции с ресурсами выполняются вне IRQ.
pub mod address_space;
pub(crate) mod arch;
mod images;

use crate::{println, time};
use address_space::{AddressSpace, USER_BASE, USER_STACK_TOP};
use alloc::vec::Vec;
use arch::{Context, FxState};
use spin::Mutex;

pub const MAX_PROCESSES: usize = 8;
pub const PROGRAMS: &[&str] = &[
  "hello",
  "fault",
  "spin",
  "badptr",
  "physfault",
  "nx",
  "regcheck",
  "badstack",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
  Ready,
  Running,
  Sleeping,
  Exited,
}

#[derive(Debug, Clone, Copy)]
pub struct ProcessInfo {
  pub id: u64,
  pub name: &'static str,
  pub state: State,
  pub progress: u64,
  pub quanta: u64,
  pub syscalls: u64,
  pub cpl: u64,
  pub cr3: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct ExitRecord {
  pub info: ProcessInfo,
  pub code: i64,
  pub vector: u64,
  pub error: u64,
  pub address: u64,
}

struct Process {
  id: u64,
  name: &'static str,
  state: State,
  deadline: u64,
  space: AddressSpace,
  context: Context,
  fx: FxState,
  quanta: u64,
  syscalls: u64,
  observed_cpl: u64,
}

impl Process {
  fn info(&self) -> ProcessInfo {
    ProcessInfo {
      id: self.id,
      name: self.name,
      state: self.state,
      progress: self.space.progress(),
      quanta: self.quanta,
      syscalls: self.syscalls,
      cpl: self.observed_cpl,
      cr3: self.space.cr3(),
    }
  }
}

struct Scheduler {
  processes: [Option<Process>; MAX_PROCESSES],
  exited: [Option<ExitRecord>; MAX_PROCESSES],
  exit_slot: usize,
  cursor: usize,
  next_id: u64,
}

static SCHEDULER: Mutex<Scheduler> = Mutex::new(Scheduler {
  processes: [const { None }; MAX_PROCESSES],
  exited: [None; MAX_PROCESSES],
  exit_slot: 0,
  cursor: 0,
  next_id: 1,
});

pub fn spawn(name: &str) -> Result<u64, &'static str> {
  let name = PROGRAMS
    .iter()
    .copied()
    .find(|&n| n == name)
    .ok_or("unknown program")?;
  let code = images::image(name)?;
  let mut scheduler = SCHEDULER.lock();
  let slot = scheduler
    .processes
    .iter()
    .position(Option::is_none)
    .ok_or("process limit")?;
  let id = scheduler.next_id;
  let next_id = id.checked_add(1).ok_or("process ids exhausted")?;
  let space = AddressSpace::new(code)?;
  let (cs, ss) = crate::gdt::user_selectors();
  let physical_offset = crate::memory::MEMORY
    .lock()
    .as_ref()
    .unwrap()
    .mapper
    .phys_offset()
    .as_u64();
  let context = Context {
    cs: u64::from(cs),
    ss: u64::from(ss),
    ds: u64::from(ss),
    es: u64::from(ss),
    rip: USER_BASE,
    rsp: USER_STACK_TOP,
    rflags: 0x202,
    rdi: physical_offset,
    rsi: id,
    ..Context::default()
  };
  scheduler.processes[slot] = Some(Process {
    id,
    name,
    state: State::Ready,
    deadline: 0,
    space,
    context,
    fx: FxState::new(),
    quanta: 0,
    syscalls: 0,
    observed_cpl: 0,
  });
  scheduler.next_id = next_id;
  Ok(id)
}

pub fn snapshot() -> Vec<ProcessInfo> {
  SCHEDULER
    .lock()
    .processes
    .iter()
    .flatten()
    .map(Process::info)
    .collect()
}

pub fn exit_record(id: u64) -> Option<ExitRecord> {
  SCHEDULER
    .lock()
    .exited
    .iter()
    .flatten()
    .find(|record| record.info.id == id)
    .copied()
}

pub fn recent_exits() -> Vec<ExitRecord> {
  SCHEDULER.lock().exited.iter().flatten().copied().collect()
}

pub fn kill(id: u64) -> Result<(), &'static str> {
  let process = {
    let mut scheduler = SCHEDULER.lock();
    let slot = scheduler
      .processes
      .iter()
      .position(|p| p.as_ref().is_some_and(|p| p.id == id))
      .ok_or("process not found")?;
    scheduler.processes[slot].take().unwrap()
  };
  finish(process, -9, 0);
  Ok(())
}

fn finish(mut process: Process, code: i64, vector: u64) {
  process.state = State::Exited;
  let record = ExitRecord {
    info: process.info(),
    code,
    vector,
    error: process.context.error,
    address: if vector == 14 {
      arch::fault_address()
    } else {
      0
    },
  };
  {
    let mut scheduler = SCHEDULER.lock();
    let slot = scheduler.exit_slot;
    scheduler.exited[slot] = Some(record);
    scheduler.exit_slot = (slot + 1) % MAX_PROCESSES;
  }
  if vector != 0 {
    println!(
      "process {} fault={} addr={:#x} error={:#x} cpl={}",
      process.id, vector, record.address, record.error, record.info.cpl
    );
  }
  println!(
    "process {} exited code={} cpl={}",
    process.id, code, record.info.cpl
  );
  // Здесь уже исходные CR3 и стек ядра. Drop возвращает только приватные фреймы.
  drop(process);
}

/// Один квант/системный вызов. После возврата обязательно обслуживается executor.
/// При отсутствии ready-процессов возвращает false для атомарного hlt ядра.
pub fn run_one() -> bool {
  let selected = {
    let mut scheduler = SCHEDULER.lock();
    let now = time::ticks();
    for process in scheduler.processes.iter_mut().flatten() {
      if process.state == State::Sleeping && time::reached(now, process.deadline) {
        process.state = State::Ready;
      }
    }
    let slot = (0..MAX_PROCESSES)
      .map(|i| (scheduler.cursor + i) % MAX_PROCESSES)
      .find(|&i| {
        scheduler.processes[i]
          .as_ref()
          .is_some_and(|p| p.state == State::Ready)
      });
    slot.map(|slot| {
      scheduler.cursor = (slot + 1) % MAX_PROCESSES;
      (slot, scheduler.processes[slot].take().unwrap())
    })
  };
  let Some((slot, mut process)) = selected else {
    return false;
  };
  // Неканонический RSP, установленный пользователем, нельзя подавать IRETQ:
  // fault тогда случился бы в CPL0 в шлюзе. Завершаем только виновный процесс.
  if x86_64::VirtAddr::try_new(process.context.rsp).is_err() {
    finish(process, 141, 13);
    return true;
  }
  process.state = State::Running;
  x86_64::instructions::interrupts::without_interrupts(|| {
    // Никаких guard/refcell borrow через переход CPL3; процесс вынут из массива.
    unsafe { arch::enter(&mut process.context, &mut process.fx, process.space.cr3()) };
  });
  process.observed_cpl = process.context.cs & 3;
  assert_eq!(
    process.observed_cpl, 3,
    "шлюз вернул не пользовательский контекст"
  );
  process.state = State::Ready;
  match process.context.vector {
    32 => process.quanta += 1,
    33 => {} // IRQ клавиатуры уступает ядру, но не считается квантом PIT.
    128 => {
      process.syscalls += 1;
      if let Some(code) = syscall(&mut process) {
        finish(process, code, 0);
        return true;
      }
    }
    vector => {
      finish(process, (128 + vector) as i64, vector);
      return true;
    }
  }
  SCHEDULER.lock().processes[slot] = Some(process);
  true
}

fn syscall(process: &mut Process) -> Option<i64> {
  let context = &mut process.context;
  let result: i64 = match context.rax {
    1 => {
      if context.rsi > 256 {
        -22
      } else {
        let mut buffer = [0; 256];
        let bytes = &mut buffer[..context.rsi as usize];
        if process.space.copy_from_user(context.rdi, bytes).is_err() {
          -14
        } else {
          // write — байтовый вывод. Непечатные байты VGA заменяет символом,
          // serial получает UTF-8 представление ASCII/control без dereference user ptr.
          for &byte in bytes.iter() {
            crate::print!("{}", char::from(byte));
          }
          context.rsi as i64
        }
      }
    }
    2 => return Some(context.rdi as i64),
    3 => 0,
    4 => match time::after_ms(context.rdi) {
      Ok(deadline) => {
        if context.rdi != 0 {
          process.state = State::Sleeping;
          process.deadline = deadline;
        }
        0
      }
      Err(_) => -22,
    },
    _ => -38,
  };
  context.rax = result as u64;
  None
}
