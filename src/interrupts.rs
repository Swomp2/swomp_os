use crate::{gdt, task::keyboard};
use lazy_static::lazy_static;
use pic8259::ChainedPics;
use spin;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame};

pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;

pub static PICS: spin::Mutex<ChainedPics> =
  spin::Mutex::new(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });

// Закрепление прервыния таймера
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum InterruptIndex {
  Timer = PIC_1_OFFSET,
  Keyboard,
}

#[test_case]
fn test_breakpoint_exception() {
  x86_64::instructions::interrupts::int3();
}

lazy_static! {
  static ref IDT: InterruptDescriptorTable = {
    let mut idt = InterruptDescriptorTable::new();
    // gdt::init загружает TSS до IDT; этот стек выделен только для double fault.
    unsafe {
      idt.double_fault.set_handler_fn(double_fault_handler)
        .set_stack_index(gdt::DOUBLE_FAULT_IST_INDEX);
    }
    crate::process::arch::install(&mut idt);
    idt
  };
}

pub fn init_idt() {
  IDT.load();
}

// Вызывается общим шлюзом. Прямой iretq отсюда запрещён: пользователь мог
// установить неканонический RSP, который требуется проверить вне IRQ.
pub(crate) fn keyboard_irq() {
  use x86_64::instructions::port::Port;

  let mut port = Port::new(0x60);

  let scancode: u8 = unsafe { port.read() };
  // IRQ только публикует байт и будит задачу; декодирование и печать — в executor.
  keyboard::add_scancode(scancode);

  end_master_irq();
}

/// IRQ0/1 приходят только от master PIC. EOI не требует общей блокировки.
pub(crate) fn end_master_irq() {
  unsafe { x86_64::instructions::port::Port::<u8>::new(0x20).write(0x20) };
}

// Обработчик исключения double fault
extern "x86-interrupt" fn double_fault_handler(
  stack_frame: InterruptStackFrame,
  _error_code: u64,
) -> ! {
  panic!("EXCEPTION: DOUBLE FAULT\n{:#?}", stack_frame);
}
