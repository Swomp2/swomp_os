#[test_case]
fn trivial_assertion() {
  assert_eq!(1, 1);
}

#[test_case]
fn test_serial_println_empty() {
  crate::serial_println!();
}

// Тест, который проверяет выводится ли что нибудь в vga буфер
#[test_case]
fn test_println_simple() {
  crate::println!("test_println_simple output");
}

// Тест работы vga буфера после того, как выводится много строк
#[test_case]
fn test_println_many() {
  for _ in 0..200 {
    crate::println!("test_println_many output");
  }
}
