//! Позиционно-независимые образы CPL3: каждый целиком помещается в страницу кода.
//! Абсолютны только адреса пользовательских страниц; строки и константы — RIP-relative.

core::arch::global_asm!(
    r#"
    .pushsection .rodata.user_images,"a",@progbits
    .balign 16
    .global user_hello_start, user_hello_end
user_hello_start:
    .set .Lhello_length, .Lhello_text_end - .Lhello_text
    mov ax, cs
    movzx eax, ax
    mov rdx, {data}
    mov [rdx + 8], rax
    and eax, 3
    cmp eax, 3
    jne .Lhello_fail
    mov eax, 1
    lea rdi, [rip + .Lhello_text]
    mov esi, offset .Lhello_length
    int 0x80
    cmp rax, offset .Lhello_length
    jne .Lhello_fail
    mov eax, 3
    int 0x80
    test rax, rax
    jne .Lhello_fail
    mov eax, 4
    mov edi, 30
    int 0x80
    test rax, rax
    jne .Lhello_fail
    xor edi, edi
    jmp .Lhello_exit
.Lhello_fail:
    mov edi, 99
.Lhello_exit:
    mov eax, 2
    int 0x80
    ud2
.Lhello_text:
    .ascii "hello from CPL3\n"
.Lhello_text_end:
user_hello_end:

    .balign 16
    .global user_fault_start, user_fault_end
user_fault_start:
    mov eax, 0xb8000
    mov rax, [rax]
    mov edi, 99
    mov eax, 2
    int 0x80
    ud2
user_fault_end:

    .balign 16
    .global user_physfault_start, user_physfault_end
user_physfault_start:
    // RDI при входе содержит supervisor-only физическое окно загрузчика.
    mov rax, [rdi]
    mov edi, 99
    mov eax, 2
    int 0x80
    ud2
user_physfault_end:

    .balign 16
    .global user_nx_start, user_nx_end
user_nx_start:
    mov rax, {data}
    jmp rax
user_nx_end:

    .balign 16
    .global user_spin_start, user_spin_end
user_spin_start:
    mov rdx, {data}
    xor eax, eax
.Lspin_loop:
    inc rax
    mov [rdx], rax
    jmp .Lspin_loop
user_spin_end:

    .balign 16
    .global user_badstack_start, user_badstack_end
user_badstack_start:
    // MOV RSP не проверяет каноничность. Вход IRQ использует TSS.RSP0;
    // ядро обязано отбраковать этот RSP, а не fault'ить при IRETQ в CPL0.
    mov rsp, 0x0000800000000000
.Lbadstack_loop:
    pause
    jmp .Lbadstack_loop
user_badstack_end:

    .balign 16
    .global user_badptr_start, user_badptr_end
user_badptr_start:
    .set .Lbadptr_length, .Lbadptr_text_end - .Lbadptr_text
    // Нулевая задержка и пустой write не требуют таймера/доступного указателя.
    mov eax, 4
    xor edi, edi
    int 0x80
    test rax, rax
    jne .Lbadptr_fail
    mov eax, 1
    mov rdi, -1
    xor esi, esi
    int 0x80
    test rax, rax
    jne .Lbadptr_fail
    mov edi, 0xb8000
    mov esi, 1
    mov eax, 1
    int 0x80
    cmp rax, -14
    jne .Lbadptr_fail
    // Бит 47 установлен без знакового расширения: неканонический адрес.
    mov rdi, 0x0000800000000000
    mov esi, 1
    mov eax, 1
    int 0x80
    cmp rax, -14
    jne .Lbadptr_fail
    mov rdi, -1
    mov esi, 2
    mov eax, 1
    int 0x80
    cmp rax, -14
    jne .Lbadptr_fail
    // Первая страница доступна, но следующий байт попадает в дырку.
    mov rdi, {data} + 4095
    mov esi, 2
    mov eax, 1
    int 0x80
    cmp rax, -14
    jne .Lbadptr_fail
    mov rdi, {data}
    mov esi, 257
    mov eax, 1
    int 0x80
    cmp rax, -22
    jne .Lbadptr_fail
    // Последний нулевой байт кода и первый нулевой байт данных доступны.
    mov rdi, {data} - 1
    mov esi, 2
    mov eax, 1
    int 0x80
    cmp rax, 2
    jne .Lbadptr_fail
    mov eax, 0x7fffffff
    int 0x80
    cmp rax, -38
    jne .Lbadptr_fail
    lea rdi, [rip + .Lbadptr_text]
    mov esi, offset .Lbadptr_length
    mov eax, 1
    int 0x80
    cmp rax, offset .Lbadptr_length
    jne .Lbadptr_fail
    xor edi, edi
    jmp .Lbadptr_exit
.Lbadptr_fail:
    mov edi, 99
.Lbadptr_exit:
    mov eax, 2
    int 0x80
    ud2
.Lbadptr_text:
    .ascii "pointer checks passed\n"
.Lbadptr_text_end:
user_badptr_end:

    .balign 16
    .global user_regcheck_start, user_regcheck_end
user_regcheck_start:
    sub rsp, 64
    mov qword ptr [rsp], 0x12345678
    mov [rsp + 8], rsp
    mov dword ptr [rsp + 16], 0x3f80
    ldmxcsr [rsp + 16]
    fninit
    mov word ptr [rsp + 40], 0x077f
    fldcw [rsp + 40]
    fld qword ptr [rip + .Lreg_float]
    movdqu xmm0, [rip + .Lreg_vector]
    movdqu xmm15, [rip + .Lreg_vector]
    mov ebx, 0x123401
    mov ecx, 0x123402
    mov edx, 0x123403
    mov esi, 0x123404
    mov edi, 30
    mov ebp, 0x123405
    mov r8d, 0x123408
    mov r9d, 0x123409
    mov r10d, 0x12340a
    mov r11d, 0x12340b
    mov r12d, 0x12340c
    mov r13d, 0x12340d
    mov r14d, 0x12340e
    mov r15d, 0x12340f
    xor eax, eax
    // Здесь нет системных вызовов: только таймер может отобрать процессор.
    mov qword ptr [rsp + 32], 20000000
.Lreg_busy:
    dec qword ptr [rsp + 32]
    jnz .Lreg_busy

    // Макрос не меняет проверяемые GPR (кроме результата RAX) и ST(0).
    .macro user_check_registers
    test rax, rax
    jne .Lreg_fail
    cmp rbx, 0x123401
    jne .Lreg_fail
    cmp rcx, 0x123402
    jne .Lreg_fail
    cmp rdx, 0x123403
    jne .Lreg_fail
    cmp rsi, 0x123404
    jne .Lreg_fail
    cmp rdi, 30
    jne .Lreg_fail
    cmp rbp, 0x123405
    jne .Lreg_fail
    cmp r8, 0x123408
    jne .Lreg_fail
    cmp r9, 0x123409
    jne .Lreg_fail
    cmp r10, 0x12340a
    jne .Lreg_fail
    cmp r11, 0x12340b
    jne .Lreg_fail
    cmp r12, 0x12340c
    jne .Lreg_fail
    cmp r13, 0x12340d
    jne .Lreg_fail
    cmp r14, 0x12340e
    jne .Lreg_fail
    cmp r15, 0x12340f
    jne .Lreg_fail
    cmp qword ptr [rsp], 0x12345678
    jne .Lreg_fail
    cmp [rsp + 8], rsp
    jne .Lreg_fail
    stmxcsr [rsp + 20]
    cmp dword ptr [rsp + 20], 0x3f80
    jne .Lreg_fail
    fnstcw [rsp + 42]
    cmp word ptr [rsp + 42], 0x077f
    jne .Lreg_fail
    fst qword ptr [rsp + 48]
    mov rax, 0x3ff8000000000000
    cmp [rsp + 48], rax
    jne .Lreg_fail
    movdqu xmm1, [rip + .Lreg_vector]
    pcmpeqb xmm1, xmm0
    pmovmskb eax, xmm1
    cmp eax, 0xffff
    jne .Lreg_fail
    movdqu xmm1, [rip + .Lreg_vector]
    pcmpeqb xmm1, xmm15
    pmovmskb eax, xmm1
    cmp eax, 0xffff
    jne .Lreg_fail
    .endm

    user_check_registers
    // POPFQ в CPL3 меняет арифметические флаги, не требует привилегий.
    push 0x247
    popfq
    mov eax, 4
    int 0x80
    pushfq
    pop qword ptr [rsp + 24]
    user_check_registers
    mov eax, [rsp + 24]
    and eax, 0xcd5
    cmp eax, 0x45
    jne .Lreg_fail
    push 0x247
    popfq
    mov eax, 3
    int 0x80
    pushfq
    pop qword ptr [rsp + 24]
    user_check_registers
    mov eax, [rsp + 24]
    and eax, 0xcd5
    cmp eax, 0x45
    jne .Lreg_fail
    xor edi, edi
    jmp .Lreg_exit
.Lreg_fail:
    mov edi, 99
.Lreg_exit:
    mov eax, 2
    int 0x80
    ud2
    .purgem user_check_registers
.Lreg_float:
    .quad 0x3ff8000000000000
.Lreg_vector:
    .quad 0x0123456789abcdef, 0xfedcba9876543210
user_regcheck_end:
    .popsection
"#,
    data = const super::address_space::USER_DATA,
);

unsafe extern "C" {
  static user_hello_start: u8;
  static user_hello_end: u8;
  static user_fault_start: u8;
  static user_fault_end: u8;
  static user_spin_start: u8;
  static user_spin_end: u8;
  static user_badstack_start: u8;
  static user_badstack_end: u8;
  static user_badptr_start: u8;
  static user_badptr_end: u8;
  static user_physfault_start: u8;
  static user_physfault_end: u8;
  static user_nx_start: u8;
  static user_nx_end: u8;
  static user_regcheck_start: u8;
  static user_regcheck_end: u8;
}

/// Возвращает байты встроенного образа для копирования по адресу USER_BASE.
pub fn image(name: &str) -> Result<&'static [u8], &'static str> {
  let (start, end) = match name {
    "hello" => (&raw const user_hello_start, &raw const user_hello_end),
    "fault" => (&raw const user_fault_start, &raw const user_fault_end),
    "spin" => (&raw const user_spin_start, &raw const user_spin_end),
    "badstack" => (&raw const user_badstack_start, &raw const user_badstack_end),
    "badptr" => (&raw const user_badptr_start, &raw const user_badptr_end),
    "physfault" => (
      &raw const user_physfault_start,
      &raw const user_physfault_end,
    ),
    "nx" => (&raw const user_nx_start, &raw const user_nx_end),
    "regcheck" => (&raw const user_regcheck_start, &raw const user_regcheck_end),
    _ => return Err("unknown user image"),
  };
  // Символы ограничивают один непрерывный неизменяемый участок .rodata;
  // конец не разыменовывается, память живёт столько же, сколько ядро.
  let length = end as usize - start as usize;
  if length == 0 || length > 4096 {
    return Err("invalid user image size");
  }
  Ok(unsafe { core::slice::from_raw_parts(start, length) })
}
