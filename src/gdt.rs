// Модуль так нызывается потому, что создаёт глобальную таблицу
// дескрипторов (GDT)

use lazy_static::lazy_static;
use x86_64::VirtAddr;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;

pub const DOUBLE_FAULT_IST_INDEX: u16 = 0;
pub fn init() {
  use x86_64::instructions::segmentation::{CS, DS, ES, FS, GS, SS, Segment};
  use x86_64::instructions::tables::load_tss;

  GDT.0.load();
  // Селекторы относятся к только что загруженной GDT, а TSS живёт всё время работы ядра.
  unsafe {
    CS::set_reg(GDT.1.code_selector);
    SS::set_reg(GDT.1.data_selector);
    DS::set_reg(GDT.1.data_selector);
    ES::set_reg(GDT.1.data_selector);
    FS::set_reg(SegmentSelector(0));
    GS::set_reg(SegmentSelector(0));
    load_tss(GDT.1.tss_selector);
  }
}

lazy_static! {
  static ref GDT: (GlobalDescriptorTable, Selectors) = {
    let mut gdt = GlobalDescriptorTable::new();
    let code_selector = gdt.append(Descriptor::kernel_code_segment());
    let data_selector = gdt.append(Descriptor::kernel_data_segment());
    let user_code = gdt.append(Descriptor::user_code_segment());
    let user_data = gdt.append(Descriptor::user_data_segment());
    // Ассемблерный шлюз использует 0x10 для сегментов данных ядра.
    assert_eq!(data_selector.0, 0x10);
    let tss_selector = gdt.append(Descriptor::tss_segment(&TSS));
    (
      gdt,
      Selectors {
        code_selector,
        data_selector,
        user_code,
        user_data,
        tss_selector,
      },
    )
  };
}

struct Selectors {
  code_selector: SegmentSelector,
  data_selector: SegmentSelector,
  user_code: SegmentSelector,
  user_data: SegmentSelector,
  tss_selector: SegmentSelector,
}

pub fn user_selectors() -> (u16, u16) {
  (GDT.1.user_code.0, GDT.1.user_data.0)
}

lazy_static! {
  static ref TSS: TaskStateSegment = {
    let mut tss = TaskStateSegment::new();
    // Один CPU и невытесняемое ядро: общая входная площадка, а не стек
    // приостановленного syscall. Она никогда не освобождается вместе с процессом.
    #[repr(align(16))]
    struct EntryStack { _bytes: [u8; 32 * 1024] }
    static mut ENTRY_STACK: EntryStack = EntryStack { _bytes: [0; 32 * 1024] };
    tss.privilege_stack_table[0] = VirtAddr::from_ptr(&raw const ENTRY_STACK) + core::mem::size_of::<EntryStack>() as u64;
    tss.interrupt_stack_table[DOUBLE_FAULT_IST_INDEX as usize] = {
      const STACK_SIZE: usize = 4096 * 5;
      static mut STACK: [u8; STACK_SIZE] = [0; STACK_SIZE];

      let stack_start = VirtAddr::from_ptr(&raw const STACK);
      let stack_end = stack_start + STACK_SIZE as u64;
      stack_end
    };
    tss
  };
}
