//! Единственная точка входа/выхода CPL3. Ядро не вытесняется.
//!
//! interrupt gate кладёт аппаратный кадр на общий TSS.RSP0. Шлюз сохраняет
//! регистры, возвращает событие на исходный стек/CR3 ядра и только затем Rust
//! обрабатывает syscall/fault. IRQ не обращается к менеджерам ресурсов.
//! Kernel-IRQ сохраняет GP/сегменты; Rust ядра обязан оставаться soft-float
//! без SIMD/MMX/x87 (swomp_os.json). User FX сохраняется до первого Rust-вызова.

use core::{
  arch::global_asm,
  sync::atomic::{AtomicU64, Ordering},
};
use x86_64::{PrivilegeLevel, VirtAddr, structures::idt::InterruptDescriptorTable};

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct Context {
  pub gs: u64,
  pub fs: u64,
  pub es: u64,
  pub ds: u64,
  pub r15: u64,
  pub r14: u64,
  pub r13: u64,
  pub r12: u64,
  pub r11: u64,
  pub r10: u64,
  pub r9: u64,
  pub r8: u64,
  pub rdi: u64,
  pub rsi: u64,
  pub rbp: u64,
  pub rdx: u64,
  pub rcx: u64,
  pub rbx: u64,
  pub rax: u64,
  pub vector: u64,
  pub error: u64,
  pub rip: u64,
  pub cs: u64,
  pub rflags: u64,
  pub rsp: u64,
  pub ss: u64,
}

const _: () = assert!(core::mem::size_of::<Context>() == 26 * 8);
const _: () = assert!(core::mem::offset_of!(Context, cs) == 176);

#[repr(C, align(16))]
pub struct FxState([u8; 512]);
impl FxState {
  pub fn new() -> Self {
    let mut state = Self([0; 512]);
    // Пустой x87 stack, FCW=0x037f, MXCSR=0x1f80 (исключения маскированы).
    state.0[0..2].copy_from_slice(&0x037fu16.to_le_bytes());
    state.0[24..28].copy_from_slice(&0x1f80u32.to_le_bytes());
    state
  }
}

static FAULT_ADDRESS: AtomicU64 = AtomicU64::new(0);
pub fn fault_address() -> u64 {
  FAULT_ADDRESS.load(Ordering::Relaxed)
}

pub fn init_cpu() {
  use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags};
  unsafe {
    Cr0::update(|f| {
      f.remove(Cr0Flags::EMULATE_COPROCESSOR | Cr0Flags::TASK_SWITCHED);
      f.insert(Cr0Flags::MONITOR_COPROCESSOR);
    });
    Cr4::update(|f| {
      f.insert(Cr4Flags::OSFXSR | Cr4Flags::OSXMMEXCPT_ENABLE);
      // FXSAVE не сохраняет AVX; TLS через FSGSBASE не входит в этот ABI.
      f.remove(Cr4Flags::OSXSAVE | Cr4Flags::FSGSBASE);
    });
  }
}

unsafe extern "C" {
  fn swomp_enter(context: *mut Context, fx: *mut FxState, cr3: u64);
  fn swomp_irq_timer();
  fn swomp_irq_keyboard();
  fn swomp_breakpoint();
  fn swomp_syscall();
  fn swomp_divide();
  fn swomp_debug();
  fn swomp_invalid();
  fn swomp_nm();
  fn swomp_tss();
  fn swomp_segment();
  fn swomp_stack();
  fn swomp_gp();
  fn swomp_pf();
  fn swomp_x87();
  fn swomp_align();
  fn swomp_simd();
}

pub fn install(idt: &mut InterruptDescriptorTable) {
  // Сигнатуры шлюзов соответствуют наличию/отсутствию error code процессора.
  unsafe {
    idt[32].set_handler_addr(VirtAddr::new(swomp_irq_timer as *const () as u64));
    idt[33].set_handler_addr(VirtAddr::new(swomp_irq_keyboard as *const () as u64));
    idt
      .breakpoint
      .set_handler_addr(VirtAddr::new(swomp_breakpoint as *const () as u64))
      .set_privilege_level(PrivilegeLevel::Ring3);
    idt[0x80]
      .set_handler_addr(VirtAddr::new(swomp_syscall as *const () as u64))
      .set_privilege_level(PrivilegeLevel::Ring3);
    idt
      .divide_error
      .set_handler_addr(VirtAddr::new(swomp_divide as *const () as u64));
    idt
      .debug
      .set_handler_addr(VirtAddr::new(swomp_debug as *const () as u64));
    idt
      .invalid_opcode
      .set_handler_addr(VirtAddr::new(swomp_invalid as *const () as u64));
    idt
      .device_not_available
      .set_handler_addr(VirtAddr::new(swomp_nm as *const () as u64));
    idt
      .invalid_tss
      .set_handler_addr(VirtAddr::new(swomp_tss as *const () as u64));
    idt
      .segment_not_present
      .set_handler_addr(VirtAddr::new(swomp_segment as *const () as u64));
    idt
      .stack_segment_fault
      .set_handler_addr(VirtAddr::new(swomp_stack as *const () as u64));
    idt
      .general_protection_fault
      .set_handler_addr(VirtAddr::new(swomp_gp as *const () as u64));
    idt
      .page_fault
      .set_handler_addr(VirtAddr::new(swomp_pf as *const () as u64));
    idt
      .x87_floating_point
      .set_handler_addr(VirtAddr::new(swomp_x87 as *const () as u64));
    idt
      .alignment_check
      .set_handler_addr(VirtAddr::new(swomp_align as *const () as u64));
    idt
      .simd_floating_point
      .set_handler_addr(VirtAddr::new(swomp_simd as *const () as u64));
  }
}

/// # Безопасность
/// Один CPU, IF=0, все блокировки освобождены. CR3/context/fx принадлежат
/// остановленному процессу; ядро/стек/TSS отображены supervisor-only в обоих
/// CR3. Context и fx живут до возврата и не доступны пользовательскому коду.
pub unsafe fn enter(context: &mut Context, fx: &mut FxState, cr3: u64) {
  assert!(!x86_64::instructions::interrupts::are_enabled());
  unsafe { swomp_enter(context, fx, cr3) };
}

#[unsafe(no_mangle)]
extern "C" fn swomp_trap(context: &Context) {
  if context.vector == 32 {
    crate::time::on_tick();
    crate::interrupts::end_master_irq();
  } else if context.vector == 33 {
    crate::interrupts::keyboard_irq();
  } else if context.vector == 3 && context.cs & 3 == 0 {
    crate::println!("EXCEPTION: BREAKPOINT rip={:#x}", context.rip);
  } else if context.cs & 3 == 0 {
    panic!(
      "kernel trap {} error={:#x} rip={:#x}",
      context.vector, context.error, context.rip
    );
  }
  if context.vector == 14 {
    let address: u64;
    unsafe {
      core::arch::asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags))
    };
    FAULT_ADDRESS.store(address, Ordering::Relaxed);
  }
}

global_asm!(
  r#"
.section .bss
.balign 16
swomp_kernel_fx: .skip 512
swomp_kernel_rsp: .quad 0
swomp_kernel_cr3: .quad 0
swomp_current_context: .quad 0
swomp_current_fx: .quad 0
.section .text
.global swomp_enter
swomp_enter:
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    mov [rip + swomp_kernel_rsp], rsp
    mov rax, cr3
    mov [rip + swomp_kernel_cr3], rax
    mov [rip + swomp_current_context], rdi
    mov [rip + swomp_current_fx], rsi
    fxsave64 [rip + swomp_kernel_fx]
    fxrstor64 [rsi]
    mov cr3, rdx
    mov rsp, rdi
    jmp swomp_restore

.macro NOERROR name, vector
.global \name
\name:
    push 0
    push \vector
    jmp swomp_common
.endm
.macro ERROR name, vector
.global \name
\name:
    push \vector
    jmp swomp_common
.endm
NOERROR swomp_irq_timer, 32
NOERROR swomp_irq_keyboard, 33
NOERROR swomp_breakpoint, 3
NOERROR swomp_syscall, 128
NOERROR swomp_divide, 0
NOERROR swomp_debug, 1
NOERROR swomp_invalid, 6
NOERROR swomp_nm, 7
ERROR swomp_tss, 10
ERROR swomp_segment, 11
ERROR swomp_stack, 12
ERROR swomp_gp, 13
ERROR swomp_pf, 14
NOERROR swomp_x87, 16
ERROR swomp_align, 17
NOERROR swomp_simd, 19

swomp_common:
    push rax
    push rbx
    push rcx
    push rdx
    push rbp
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    xor eax, eax
    mov ax, ds
    push rax
    mov ax, es
    push rax
    mov ax, fs
    push rax
    mov ax, gs
    push rax
    cld
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    xor eax, eax
    mov fs, ax
    mov gs, ax
    test byte ptr [rsp + 176], 3
    jz swomp_call_trap
    mov rax, [rip + swomp_current_fx]
    fxsave64 [rax]
    fxrstor64 [rip + swomp_kernel_fx]
swomp_call_trap:
    mov rdi, rsp
    mov rbx, rsp
    and rsp, -16
    call swomp_trap
    mov rsp, rbx
    test byte ptr [rsp + 176], 3
    jz swomp_restore
    mov rsi, rsp
    mov rdi, [rip + swomp_current_context]
    mov ecx, 26
    rep movsq
    mov rax, [rip + swomp_kernel_cr3]
    mov cr3, rax
    fxrstor64 [rip + swomp_kernel_fx]
    mov rsp, [rip + swomp_kernel_rsp]
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret

swomp_restore:
    pop rax
    mov gs, ax
    pop rax
    mov fs, ax
    pop rax
    mov es, ax
    pop rax
    mov ds, ax
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rdi
    pop rsi
    pop rbp
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq
"#
);
