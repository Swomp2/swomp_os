//! Плоская файловая система в памяти без каталогов и выделений для метаданных.
//!
//! Лимит относится к длине живых данных. Атомарная перезапись временно требует
//! ещё до MAX_FILE_SIZE байт: старый буфер освобождается только после успеха.
//! Освобождение возвращает память аллокатору ядра, который может кешировать блоки.

use alloc::vec::Vec;

pub const MAX_FILES: usize = 16;
pub const MAX_NAME_LEN: usize = 32;
pub const MAX_FILE_SIZE: usize = 2048;
pub const MAX_TOTAL_BYTES: usize = 8192;

// VGA-консоль пока отображает только ASCII, в отличие от комментариев исходника.
const INVALID_NAME: &str = "invalid file name";
const NOT_FOUND: &str = "file not found";
const TOO_MANY_FILES: &str = "RAMFS file limit";
const FILE_TOO_LARGE: &str = "file too large";
const NO_SPACE: &str = "RAMFS byte limit";
const OUT_OF_MEMORY: &str = "out of memory";

struct File {
  name: [u8; MAX_NAME_LEN],
  name_len: usize,
  data: Vec<u8>,
}

impl File {
  fn name(&self) -> &str {
    // Имя записывается только после проверки ASCII; unsafe не требуется.
    core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
  }
}

pub struct RamFs {
  entries: [Option<File>; MAX_FILES],
  used_bytes: usize,
  files: usize,
}

impl RamFs {
  /// Создание не выделяет память; подходит для статической инициализации.
  pub const fn new() -> Self {
    Self {
      entries: [const { None }; MAX_FILES],
      used_bytes: 0,
      files: 0,
    }
  }

  /// Создаёт или целиком заменяет файл. Любая ошибка сохраняет прежнее состояние.
  pub fn write(&mut self, name: &str, data: &[u8]) -> Result<(), &'static str> {
    validate_name(name)?;
    if data.len() > MAX_FILE_SIZE {
      return Err(FILE_TOO_LARGE);
    }
    let existing = self.find(name);
    let index = existing
      .or_else(|| self.entries.iter().position(Option::is_none))
      .ok_or(TOO_MANY_FILES)?;
    let old_len = self.entries[index]
      .as_ref()
      .map_or(0, |file| file.data.len());
    let new_used = self.used_bytes - old_len + data.len();
    if new_used > MAX_TOTAL_BYTES {
      return Err(NO_SPACE);
    }

    // Свежий буфер не сохраняет ёмкость прежнего большого файла. После успешного
    // reserve копирование не выделяет память, а до этого состояние не меняется.
    let mut contents = Vec::new();
    contents
      .try_reserve_exact(data.len())
      .map_err(|_| OUT_OF_MEMORY)?;
    contents.extend_from_slice(data);
    let mut inline_name = [0; MAX_NAME_LEN];
    inline_name[..name.len()].copy_from_slice(name.as_bytes());
    self.entries[index] = Some(File {
      name: inline_name,
      name_len: name.len(),
      data: contents,
    });
    self.used_bytes = new_used;
    if existing.is_none() {
      self.files += 1;
    }
    Ok(())
  }

  pub fn read(&self, name: &str) -> Result<&[u8], &'static str> {
    validate_name(name)?;
    self
      .find(name)
      .and_then(|index| self.entries[index].as_ref())
      .map(|file| file.data.as_slice())
      .ok_or(NOT_FOUND)
  }

  /// Сразу освобождает буфер; свободный слот не хранит остаточную ёмкость.
  pub fn remove(&mut self, name: &str) -> Result<(), &'static str> {
    validate_name(name)?;
    let index = self.find(name).ok_or(NOT_FOUND)?;
    if let Some(file) = self.entries[index].take() {
      self.used_bytes -= file.data.len();
      self.files -= 1;
    }
    Ok(())
  }

  /// Обходит занятые слоты без выделений. Порядок не гарантируется.
  pub fn list(&self) -> impl Iterator<Item = (&str, usize)> + '_ {
    self
      .entries
      .iter()
      .filter_map(|entry| entry.as_ref().map(|file| (file.name(), file.data.len())))
  }

  pub fn used_bytes(&self) -> usize {
    self.used_bytes
  }

  pub fn files(&self) -> usize {
    self.files
  }

  fn find(&self, name: &str) -> Option<usize> {
    self
      .entries
      .iter()
      .position(|entry| entry.as_ref().is_some_and(|file| file.name() == name))
  }
}

impl Default for RamFs {
  fn default() -> Self {
    Self::new()
  }
}

fn validate_name(name: &str) -> Result<(), &'static str> {
  if name.is_empty()
    || name.len() > MAX_NAME_LEN
    || name == "."
    || name == ".."
    || !name
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
  {
    return Err(INVALID_NAME);
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test_case]
  fn create_read_overwrite_remove() {
    let mut fs = RamFs::new();
    assert_eq!(fs.files(), 0);
    assert_eq!(fs.used_bytes(), 0);
    assert_eq!(fs.list().count(), 0);
    fs.write("hello.txt", b"hello").unwrap();
    assert_eq!(fs.read("hello.txt"), Ok(&b"hello"[..]));
    assert_eq!(fs.list().next(), Some(("hello.txt", 5)));
    fs.write("hello.txt", b"hi").unwrap();
    assert_eq!(fs.read("hello.txt"), Ok(&b"hi"[..]));
    assert_eq!((fs.files(), fs.used_bytes()), (1, 2));
    fs.remove("hello.txt").unwrap();
    assert_eq!((fs.files(), fs.used_bytes()), (0, 0));
    assert_eq!(fs.list().count(), 0);
    assert!(fs.entries.iter().all(Option::is_none));
  }

  #[test_case]
  fn missing_and_invalid_names() {
    let mut fs = RamFs::new();
    assert_eq!(fs.read("missing"), Err(NOT_FOUND));
    assert_eq!(fs.remove("missing"), Err(NOT_FOUND));
    for name in [
      "",
      ".",
      "..",
      "/file",
      "a/b",
      "a\\b",
      "a b",
      "рус",
      "a\0b",
      "a:b",
      "abcdefghijklmnopqrstuvwxyz1234567",
    ] {
      assert_eq!(fs.write(name, b"x"), Err(INVALID_NAME));
      assert_eq!(fs.read(name), Err(INVALID_NAME));
      assert_eq!(fs.remove(name), Err(INVALID_NAME));
    }
    fs.write("ABCDEFGHIJKLMNOPQRSTUVWXYZ012345", b"").unwrap();
    fs.write("a_z-0.txt", b"").unwrap();
    assert_eq!(fs.read("a_z-0.txt"), Ok(&b""[..]));
    assert_eq!((fs.files(), fs.used_bytes()), (2, 0));
  }

  #[test_case]
  fn file_count_limit_and_slot_reuse() {
    let mut fs = RamFs::new();
    for byte in b'a'..=b'p' {
      let name = [byte];
      fs.write(core::str::from_utf8(&name).unwrap(), b"").unwrap();
    }
    assert_eq!(fs.files(), MAX_FILES);
    assert_eq!(fs.write("extra", b""), Err(TOO_MANY_FILES));
    fs.write("a", b"replacement").unwrap();
    assert_eq!(fs.files(), MAX_FILES);
    fs.remove("b").unwrap();
    fs.write("extra", b"").unwrap();
    assert_eq!(fs.list().count(), MAX_FILES);
  }

  #[test_case]
  fn byte_limits_and_atomic_failed_overwrite() {
    let mut fs = RamFs::new();
    let full = [42; MAX_FILE_SIZE];
    for name in ["a", "b", "c", "d"] {
      fs.write(name, &full).unwrap();
    }
    fs.write("empty", b"").unwrap();
    assert_eq!(fs.used_bytes(), MAX_TOTAL_BYTES);
    assert_eq!(fs.write("new", b"x"), Err(NO_SPACE));
    assert_eq!(fs.write("empty", b"x"), Err(NO_SPACE));
    assert_eq!(fs.read("empty"), Ok(&b""[..]));
    assert_eq!(fs.write("a", &[0; MAX_FILE_SIZE + 1]), Err(FILE_TOO_LARGE));
    assert_eq!(fs.read("a"), Ok(&full[..]));
    assert_eq!((fs.files(), fs.used_bytes()), (5, MAX_TOTAL_BYTES));
    // При полном объёме замена того же размера должна проходить.
    fs.write("a", &full).unwrap();
    fs.write("a", b"x").unwrap();
    assert_eq!(fs.used_bytes(), MAX_TOTAL_BYTES - MAX_FILE_SIZE + 1);
    fs.remove("b").unwrap();
    assert_eq!(fs.used_bytes(), MAX_TOTAL_BYTES - 2 * MAX_FILE_SIZE + 1);
    for name in ["a", "c", "d", "empty"] {
      fs.remove(name).unwrap();
    }
    assert_eq!((fs.files(), fs.used_bytes()), (0, 0));
  }

  #[test_case]
  fn repeated_cycles_release_buffers() {
    let mut fs = RamFs::new();
    for _ in 0..128 {
      fs.write("cycle", &[7; MAX_FILE_SIZE]).unwrap();
      fs.write("cycle", b"x").unwrap();
      let file = fs.entries[fs.find("cycle").unwrap()].as_ref().unwrap();
      assert_eq!(file.data.capacity(), 1);
      fs.write("cycle", b"").unwrap();
      let file = fs.entries[fs.find("cycle").unwrap()].as_ref().unwrap();
      assert_eq!(file.data.capacity(), 0);
      fs.remove("cycle").unwrap();
      assert_eq!((fs.files(), fs.used_bytes()), (0, 0));
      assert!(fs.entries.iter().all(Option::is_none));
    }
  }
}
