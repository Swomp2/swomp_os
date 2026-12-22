//! Один потребитель клавиатуры и ограниченный ASCII-редактор строки.

use crate::{
  allocator, memory, println,
  task::{Task, TaskId, executor::ExecutorHandle, keyboard::ScancodeStream},
  time, vga_buffer,
};
use futures_util::StreamExt;
use pc_keyboard::{DecodedKey, HandleControl, KeyCode, Keyboard, ScancodeSet1, layouts};

pub const MAX_LINE: usize = 72;
const HISTORY: usize = 8;
static RAMFS: spin::Mutex<crate::ramfs::RamFs> = spin::Mutex::new(crate::ramfs::RamFs::new());

#[derive(Clone, Copy)]
pub struct Line {
  bytes: [u8; MAX_LINE],
  len: usize,
}

impl Line {
  const fn new() -> Self {
    Self {
      bytes: [0; MAX_LINE],
      len: 0,
    }
  }

  pub fn as_str(&self) -> &str {
    // Записываются исключительно печатные ASCII-байты.
    core::str::from_utf8(&self.bytes[..self.len]).unwrap()
  }
}

pub struct Editor {
  line: Line,
  history: [Line; HISTORY],
  count: usize,
  position: Option<usize>,
  draft: Line,
}

impl Editor {
  pub const fn new() -> Self {
    Self {
      line: Line::new(),
      history: [Line::new(); HISTORY],
      count: 0,
      position: None,
      draft: Line::new(),
    }
  }

  pub fn line(&self) -> &str {
    self.line.as_str()
  }

  pub fn key(&mut self, key: DecodedKey) -> Option<Line> {
    match key {
      DecodedKey::Unicode('\n' | '\r') => {
        let line = self.line;
        if line.len != 0
          && (self.count == 0 || self.history[self.count - 1].as_str() != line.as_str())
        {
          if self.count == HISTORY {
            self.history.copy_within(1.., 0);
            self.count -= 1;
          }
          self.history[self.count] = line;
          self.count += 1;
        }
        self.line = Line::new();
        self.position = None;
        self.draft = Line::new();
        return Some(line);
      }
      DecodedKey::Unicode('\u{8}') => {
        self.line.len = self.line.len.saturating_sub(1);
      }
      DecodedKey::Unicode(c) if c.is_ascii() && !c.is_ascii_control() => {
        if self.line.len < MAX_LINE {
          self.line.bytes[self.line.len] = c as u8;
          self.line.len += 1;
        }
      }
      DecodedKey::RawKey(KeyCode::ArrowUp) if self.count != 0 => {
        let position = match self.position {
          None => {
            self.draft = self.line;
            self.count - 1
          }
          Some(position) => position.saturating_sub(1),
        };
        self.position = Some(position);
        self.line = self.history[position];
      }
      DecodedKey::RawKey(KeyCode::ArrowDown) => {
        if let Some(position) = self.position {
          if position + 1 < self.count {
            self.position = Some(position + 1);
            self.line = self.history[position + 1];
          } else {
            self.position = None;
            self.line = self.draft;
          }
        }
      }
      _ => {}
    }
    None
  }
}

pub fn number(text: &str) -> Result<u64, &'static str> {
  let (digits, radix) = text.strip_prefix("0x").map_or((text, 10), |s| (s, 16));
  if digits.is_empty() || !digits.bytes().all(|b| (b as char).is_digit(radix)) {
    return Err("expected unsigned decimal or 0x hexadecimal number");
  }
  u64::from_str_radix(digits, radix).map_err(|_| "number overflow")
}

pub fn execute(line: &str) -> Result<(), &'static str> {
  execute_with_tasks(line, None)
}

fn execute_with_tasks(line: &str, tasks: Option<&ExecutorHandle>) -> Result<(), &'static str> {
  let mut words = line.split_ascii_whitespace();
  let Some(command) = words.next() else {
    return Ok(());
  };
  if command == "write" {
    let rest = line
      .trim_start()
      .strip_prefix(command)
      .unwrap()
      .trim_start();
    let (name, data) = rest
      .split_once(char::is_whitespace)
      .map_or((rest, ""), |(name, data)| (name, data.trim_start()));
    RAMFS.lock().write(name, data.as_bytes())?;
    println!("wrote {} bytes to {}", data.len(), name);
    return Ok(());
  }
  let a = words.next();
  let b = words.next();
  if words.next().is_some() {
    return Err("too many arguments");
  }
  match (command, a, b) {
    ("help", None, None) => {
      println!("help | clear | mem | translate <address> | uptime | tasks");
      println!("counter <milliseconds> <count> | stop <task-id>");
      println!("ls | cat <name> | write <name> [text] | rm <name>");
      println!("run <program> | kill <pid>");
      println!("programs: hello fault spin badptr physfault nx regcheck badstack");
    }
    ("clear", None, None) => vga_buffer::clear(),
    ("ls", None, None) => {
      let fs = RAMFS.lock();
      for (name, size) in fs.list() {
        println!("{} {} bytes", name, size);
      }
      println!(
        "RAMFS files={}/16 bytes={}/8192",
        fs.files(),
        fs.used_bytes()
      );
    }
    ("cat", Some(name), None) => {
      let fs = RAMFS.lock();
      let contents = core::str::from_utf8(fs.read(name)?).map_err(|_| "not a UTF-8 file")?;
      println!("{}", contents);
    }
    ("rm", Some(name), None) => {
      RAMFS.lock().remove(name)?;
      println!("removed {}", name);
    }
    ("mem", None, None) => {
      let s = allocator::stats();
      println!(
        "heap={} requested={} fallback-free={}",
        s.total, s.requested, s.fallback_free
      );
      println!(
        "class-reserved={} class-cached={} (not fallback-free)",
        s.class_reserved, s.class_cached
      );
      if let Some(s) = memory::frame_stats() {
        println!(
          "frames: usable={} alloc={} freed={} live={} available={}",
          s.usable,
          s.allocations,
          s.releases,
          s.live,
          s.usable - s.live
        );
      }
    }
    ("translate", Some(address), None) => {
      let address = number(address)?;
      match memory::translate(address)? {
        Some(physical) => println!("{:#x} -> {:#x}", address, physical.as_u64()),
        None => println!("{:#x}: unmapped", address),
      }
    }
    ("uptime", None, None) => println!(
      "uptime={} ms ticks={} PIT divisor={}",
      time::uptime_ms(),
      time::ticks(),
      time::PIT_DIVISOR
    ),
    ("tasks", None, None) => {
      for task in tasks.ok_or("no executor")?.snapshot() {
        println!(
          "task {} {} {:?} protected={}",
          task.id.as_u64(),
          task.name,
          task.state,
          task.protected
        );
      }
      for process in crate::process::snapshot() {
        println!(
          "pid {} {} {:?} cpl={} progress={} ticks={} syscalls={} cr3={:#x}",
          process.id,
          process.name,
          process.state,
          process.cpl,
          process.progress,
          process.quanta,
          process.syscalls,
          process.cr3
        );
      }
    }
    ("run", Some(name), None) => {
      println!("started pid {}", crate::process::spawn(name)?);
    }
    ("kill", Some(id), None) => {
      crate::process::kill(number(id)?)?;
    }
    ("counter", Some(interval), Some(count)) => {
      let interval = number(interval)?;
      let count = number(count)?;
      if interval == 0 || interval > 3_600_000 || count == 0 || count > 10_000 {
        return Err("interval 1..3600000 ms, count 1..10000");
      }
      let task = Task::named("counter", false, async move {
        for i in 1..=count {
          if let Err(error) = time::sleep(interval).await {
            println!("counter timer: {}", error);
            break;
          }
          println!("counter {}ms: {}", interval, i);
        }
      });
      let id = tasks.ok_or("no executor")?.spawn(task)?;
      println!("started task {}", id.as_u64());
    }
    ("stop", Some(id), None) => {
      tasks
        .ok_or("no executor")?
        .cancel(TaskId::from_raw(number(id)?))?;
      println!("cancellation requested (between polls)");
    }
    (
      "help" | "clear" | "mem" | "translate" | "uptime" | "tasks" | "counter" | "stop" | "ls"
      | "cat" | "rm" | "run" | "kill",
      _,
      _,
    ) => {
      return Err("invalid arguments; see help");
    }
    _ => return Err("unknown command; see help"),
  }
  Ok(())
}

pub async fn run(tasks: ExecutorHandle) {
  let mut editor = Editor::new();
  let mut scancodes = ScancodeStream::new();
  let mut keyboard = Keyboard::new(
    ScancodeSet1::new(),
    layouts::Us104Key,
    HandleControl::Ignore,
  );
  vga_buffer::input("");
  println!("swomp_os: type help (ASCII, max 72 characters, history 8)");
  while let Some(scancode) = scancodes.next().await {
    if let Ok(Some(event)) = keyboard.add_byte(scancode) {
      if let Some(key) = keyboard.process_keyevent(event) {
        if let Some(line) = editor.key(key) {
          println!("swomp> {}", line.as_str());
          if let Err(error) = execute_with_tasks(line.as_str(), Some(&tasks)) {
            println!("error: {}", error);
          }
        }
        vga_buffer::input(editor.line());
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  fn type_text(editor: &mut Editor, text: &str) {
    for c in text.chars() {
      editor.key(DecodedKey::Unicode(c));
    }
  }

  #[test_case]
  fn length_backspace_history_and_draft() {
    let mut e = Editor::new();
    for _ in 0..MAX_LINE + 10 {
      type_text(&mut e, "a");
    }
    assert_eq!(e.line().len(), MAX_LINE);
    e.key(DecodedKey::Unicode('\u{8}'));
    assert_eq!(e.line().len(), MAX_LINE - 1);
    e.key(DecodedKey::Unicode('\n'));
    for _ in 0..HISTORY + 2 {
      type_text(&mut e, "help");
      e.key(DecodedKey::Unicode('\n'));
      type_text(&mut e, "mem");
      e.key(DecodedKey::Unicode('\n'));
    }
    assert_eq!(e.count, HISTORY);
    type_text(&mut e, "draft");
    e.key(DecodedKey::RawKey(KeyCode::ArrowUp));
    assert_eq!(e.line(), "mem");
    e.key(DecodedKey::RawKey(KeyCode::ArrowUp));
    assert_eq!(e.line(), "help");
    e.key(DecodedKey::RawKey(KeyCode::ArrowDown));
    e.key(DecodedKey::RawKey(KeyCode::ArrowDown));
    assert_eq!(e.line(), "draft");
  }

  #[test_case]
  fn malformed_commands_and_addresses() {
    for line in [
      "unknown",
      "help x",
      "mem x",
      "translate",
      "translate 1 2",
      "translate -1",
      "translate 0x",
      "translate 0xfffffffffffffffff",
    ] {
      assert!(execute(line).is_err(), "{}", line);
    }
    assert!(memory::translate(0x8000_0000_0000).is_err());
    assert_eq!(number("0xff"), Ok(255));
  }
}
