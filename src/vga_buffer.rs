use core::fmt;
use lazy_static::lazy_static;
use spin::Mutex;
use volatile::Volatile;

// Перечисление цветов
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Color {
  Black = 0,
  Blue = 1,
  Green = 2,
  Cyan = 3,
  Red = 4,
  Magenta = 5,
  Brown = 6,
  LightGrey = 7,
  DarkGray = 8,
  LightBlue = 9,
  LightGreen = 10,
  LightCyan = 11,
  LightRed = 12,
  Pink = 13,
  Yellow = 14,
  White = 15,
}

// Полный код цвета для символов и их фона
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
struct ColorCode(u8);

impl ColorCode {
  fn new(foreground: Color, background: Color) -> ColorCode {
    ColorCode((background as u8) << 4 | (foreground as u8))
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct ScreenChar {
  ascii_character: u8,
  color_code: ColorCode,
}

const BUFFER_HEIGHT: usize = 25;
const BUFFER_WIDTH: usize = 80;

#[repr(transparent)]
// Обёртка для буфера. Нужна, чтобы при компиляции не помечалось как ненужное
struct Buffer {
  chars: [[Volatile<ScreenChar>; BUFFER_WIDTH]; BUFFER_HEIGHT],
}

// Поддержка макроса write!
impl fmt::Write for Writer {
  fn write_str(&mut self, s: &str) -> fmt::Result {
    self.write_string(s);
    Ok(())
  }
}

// Writer всегда пишет в последнюю строку, а остальные строки сдвигает вверх
pub struct Writer {
  column_position: usize,
  color_code: ColorCode,
  buffer: &'static mut Buffer,
  input_mode: bool,
}

// Метод для записи одного ascii байта
impl Writer {
  pub fn write_byte(&mut self, byte: u8) {
    match byte {
      b'\n' => self.new_line(),
      byte => {
        if self.column_position >= BUFFER_WIDTH {
          self.new_line();
        }

        let row = self.output_row();
        let col = self.column_position;

        let color_code = self.color_code;
        self.buffer.chars[row][col].write(ScreenChar {
          ascii_character: byte,
          color_code,
        });
        self.column_position += 1;
      }
    }
  }

  fn new_line(&mut self) {
    let last = self.output_row();
    for row in 1..=last {
      for col in 0..BUFFER_WIDTH {
        let character = self.buffer.chars[row][col].read();
        self.buffer.chars[row - 1][col].write(character);
      }
    }

    self.clear_row(last);
    self.column_position = 0;
  }

  fn output_row(&self) -> usize {
    BUFFER_HEIGHT - 1 - usize::from(self.input_mode)
  }

  fn input(&mut self, line: &str) {
    self.input_mode = true;
    self.clear_row(BUFFER_HEIGHT - 1);
    for (col, byte) in b"swomp> "
      .iter()
      .copied()
      .chain(line.bytes())
      .take(BUFFER_WIDTH)
      .enumerate()
    {
      self.buffer.chars[BUFFER_HEIGHT - 1][col].write(ScreenChar {
        ascii_character: byte,
        color_code: self.color_code,
      });
    }
    // Аппаратный курсор всегда находится в строке ввода, не в выводе задач.
    let position = ((BUFFER_HEIGHT - 1) * BUFFER_WIDTH + 7 + line.len().min(72)) as u16;
    unsafe {
      let mut index = x86_64::instructions::port::Port::<u8>::new(0x3d4);
      let mut data = x86_64::instructions::port::Port::<u8>::new(0x3d5);
      index.write(0x0f);
      data.write(position as u8);
      index.write(0x0e);
      data.write((position >> 8) as u8);
    }
  }

  fn clear_row(&mut self, row: usize) {
    let blank = ScreenChar {
      ascii_character: b' ',
      color_code: self.color_code,
    };

    for col in 0..BUFFER_WIDTH {
      self.buffer.chars[row][col].write(blank);
    }
  }
}

// Метод для записи строк целиком
impl Writer {
  pub fn write_string(&mut self, s: &str) {
    for byte in s.bytes() {
      match byte {
        // Печатаемый ascii байт или перевод строки
        0x20..=0x7e | b'\n' => self.write_byte(byte),

        // Не входит в диапазон печатаемых ascii
        _ => self.write_byte(0xfe),
      }
    }
  }
}

lazy_static! {
  pub static ref WRITER: Mutex<Writer> = Mutex::new(Writer {
    column_position: 0,
    color_code: ColorCode::new(Color::Yellow, Color::Black),
    buffer: unsafe { &mut *(0xb8000 as *mut Buffer) },
    input_mode: false,
  });
}

// Копии макросов println и print
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => ($crate::vga_buffer::_print(format_args!($($arg)*)));
}

// macro_export экспортирует имена макросов в корень проекта
// поэтому их не надо специально импортировать
#[macro_export]
macro_rules! println {
    () => ($crate::print!("\n"));
    ($($arg:tt)*) => ($crate::print!("{}\n", format_args!($($arg)*)));
}

// Выводит переданную форматированную строку в текстовый буфер VGA
// через глобальный экземпляр `WRITER`
#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
  use core::fmt::Write;
  use x86_64::instructions::interrupts;

  interrupts::without_interrupts(|| {
    WRITER.lock().write_fmt(args).unwrap();
  });
  crate::serial::_print(args);
}

pub fn input(line: &str) {
  x86_64::instructions::interrupts::without_interrupts(|| WRITER.lock().input(line));
}

pub fn clear() {
  x86_64::instructions::interrupts::without_interrupts(|| {
    let mut writer = WRITER.lock();
    for row in 0..BUFFER_HEIGHT {
      writer.clear_row(row);
    }
    writer.column_position = 0;
  });
}

#[test_case]
fn background_output_preserves_input() {
  use core::fmt::Write;
  x86_64::instructions::interrupts::without_interrupts(|| {
    let mut writer = WRITER.lock();
    writer.input("partial command");
    for _ in 0..30 {
      writeln!(writer, "background output").unwrap();
    }
    for (i, byte) in b"swomp> partial command".iter().enumerate() {
      assert_eq!(writer.buffer.chars[24][i].read().ascii_character, *byte);
    }
    writer.input_mode = false;
    writer.column_position = 0;
  });
}

// Тест, который проверяет действительно ли строки вывелись на экран
#[test_case]
fn test_println_output() {
  use core::fmt::Write;
  use x86_64::instructions::interrupts;

  let s = "Some test string that fits on a single line";
  interrupts::without_interrupts(|| {
    let mut writer = WRITER.lock();
    writeln!(writer, "\n{}", s).expect("writeln failed");
    for (i, c) in s.chars().enumerate() {
      let screen_char = writer.buffer.chars[BUFFER_HEIGHT - 2][i].read();
      assert_eq!(char::from(screen_char.ascii_character), c);
    }
  });
}
