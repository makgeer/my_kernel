use heapless::Vec;
use spin::Mutex;
use spin::Once;
use x86_64::instructions::port::Port;
use x86_64::instructions::interrupts;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};
use x86_64::structures::paging::PhysFrame;
use x86_64::structures::gdt::SegmentSelector;
use x86_64::{PhysAddr, PrivilegeLevel, VirtAddr};
use x86_64::registers::control::{Cr3, Cr3Flags};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

/// Счётчик тиков таймера — диагностика DOUBLE FAULT
pub static TIMER_TICKS: AtomicUsize = AtomicUsize::new(0);

/* IDT создаётся один раз через spin::Once и живёт в static — load() безопасен */
static IDT: Once<InterruptDescriptorTable> = Once::new();

pub fn init_idt() {
    let idt = IDT.call_once(|| {
        let mut idt = InterruptDescriptorTable::new();
        idt.breakpoint.set_handler_fn(breakpoint_handler);
        // #DF на собственном стеке (IST 1): даже при переполнении основного
        // стека ядра обработчик получает свежий стек — не будет triple fault
        let df = idt.double_fault.set_handler_fn(double_fault_handler);
        // unsafe: set_stack_index не проверяет диапазон, но индексы 1..=3
        // гарантированы константами инициализации TSS в gdt::init_gdt()
        unsafe { df.set_stack_index(crate::gdt::DOUBLE_FAULT_IST_INDEX) };
        // IRQ0 — таймер (вектор 0x20, PIC offset), свой стек IST 2.
        // Naked handler: сохраняет GPR, вызывает timer_schedule_rust,
        // модифицирует IRET-фрейм для переключения контекста, iretq.
        // set_handler_addr — CPU переходит на функцию напрямую без пролога.
        unsafe {
            idt[0x20]
                .set_handler_addr(VirtAddr::new(timer_handler_naked as *const () as u64))
                .set_stack_index(crate::gdt::TIMER_IST_INDEX);
        }
        // IRQ1 — клавиатура (вектор 0x21, PIC offset), свой стек IST 3
        let k = idt[0x21].set_handler_fn(keyboard_handler);
        unsafe { k.set_stack_index(crate::gdt::KEYBOARD_IST_INDEX) };
        // IRQ4 — serial COM1 (вектор 0x24, PIC offset), собственный IST 5.
        // Собирает байты из UART и кладёт в KEYBOARD_BUFFER —
        // это пробуждает sys_read из sti;hlt.
        let s = idt[0x24].set_handler_fn(serial_irq_handler);
        unsafe { s.set_stack_index(crate::gdt::SERIAL_IST_INDEX) };
        // ВСЕ остальные линии PIC (0x22, 0x23, 0x25..0x27, 0x28..0x2F)
        // обязаны иметь обработчик. Иначе spurious-прерывание (например,
        // IRQ7 от PIC) попадает на not-present запись IDT → #NP с error
        // code = селектор записи (0x13b = вектор 0x27) → #DF.
        // IRQ7/IRQ15 обрабатываются отдельно: у них spurious-семантика.
        for vector in 0x22u8..=0x2F {
            if vector == 0x24 || vector == 0x27 || vector == 0x2F {
                continue;
            }
            idt[vector].set_handler_fn(irq_default_handler);
        }
        idt[0x27].set_handler_fn(irq7_spurious_handler);
        idt[0x2F].set_handler_fn(irq15_spurious_handler);
        // #PF — page fault, нужен для диагностики проблем с маппингами
        // в user mode (отсутствует обработчик → DOUBLE FAULT).
        // Собственный IST-стек (IST 4): #PF может возникнуть в ring 3,
        // когда TSS.rsp0 (kernel stack) может быть проблемным — IST
        // гарантирует валидный стек для обработчика независимо от RSP0.
        let pf = idt.page_fault.set_handler_fn(page_fault_handler);
        unsafe { pf.set_stack_index(crate::gdt::PAGE_FAULT_IST_INDEX) };
        // #GP — диагностика: без обработчика #GP (например, от iretq с
        // невалидным SS/CS) сразу превращается в #DF, и исходная причина
        // теряется. Отдельный IST-стек, чтобы не упасть в #DF повторно.
        let gp = idt
            .general_protection_fault
            .set_handler_fn(general_protection_handler);
        unsafe { gp.set_stack_index(crate::gdt::GENERAL_PROTECTION_IST_INDEX) };
        // Ловушки для исключений без собственных обработчиков: без них
        // CPU пытается доставить #NP на пустой дескриптор IDT → #DF, и
        // исходный вектор теряется. Error code у #NP = номер этого вектора.
        let np = idt
            .segment_not_present
            .set_handler_fn(segment_not_present_handler);
        unsafe { np.set_stack_index(crate::gdt::GENERAL_PROTECTION_IST_INDEX) };
        let ud = idt.invalid_opcode.set_handler_fn(invalid_opcode_handler);
        unsafe { ud.set_stack_index(crate::gdt::GENERAL_PROTECTION_IST_INDEX) };
        // #SS — с error code (селектор SS). Второй вероятный кандидат
        // после #UD: iretq всегда загружает SS, даже в ring 0.
        let ss = idt.stack_segment_fault.set_handler_fn(stack_segment_handler);
        unsafe { ss.set_stack_index(crate::gdt::GENERAL_PROTECTION_IST_INDEX) };
        // int 0x80 — syscall из user mode (ring 3). DPL=3 разрешает
        // вызов int 0x80 из ring 3. Без DPL=3 → #GP при int 0x80 из user.
        // IST не используется — CPU переключается на TSS.rsp0 (kernel stack).
        //
        // Обработчик — asm-обёртка syscall_entry (naked): она сохраняет
        // ВСЕ регистры общего назначения на стек и вызывает Rust-обработчик
        // syscall_handler_rust с указателем на SyscallRegisters. Это нужно,
        // потому что InterruptStackFrame содержит только RIP/CS/RFLAGS/RSP/SS,
        // а номер syscall (eax) и аргументы (rdi/rsi/rdx) живут в GPR.
        //
        // set_handler_addr принимает сырой адрес функции — CPU переходит на
        // неё напрямую (без пролога), а корректный стек-фрейм она строит сама.
        unsafe {
            idt[0x80]
                .set_handler_addr(VirtAddr::new(syscall_entry as *const () as u64))
                .set_privilege_level(PrivilegeLevel::Ring3);
        }
        idt
    });

    // Загружаем IDT
    idt.load();

    // НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): MSR для `syscall`.
    init_syscall_msr();

    // Инициализируем PIC (ремапим на 0x20-0x2F)
    init_pic();

    // Программируем PIT на 100 Гц: без IRQ0 планировщик не тикает.
    init_pit();

    // Включаем прерывания
    interrupts::enable();
}

extern "x86-interrupt" fn breakpoint_handler(
    _stack_frame: InterruptStackFrame,
) {
    crate::println!("EXCEPTION: BREAKPOINT");
}

extern "x86-interrupt" fn double_fault_handler(
    stack_frame: InterruptStackFrame,
    _err_code: u64,
) -> ! {
    // Реальный RSP обработчика (на IST-стеке #DF). Сравнение с IST top
    // показывает, был ли стек переключён CPU или #DF наложилась на
    // уже повреждённый стек (тогда фрейм читается неверно).
    let entry_rsp: u64;
    unsafe {
        core::arch::asm!(
            "mov {rsp}, rsp",
            rsp = out(reg) entry_rsp,
            options(nomem, nostack, preserves_flags)
        );
    }
    // Диагностика: RSP — стек прерванного контекста, CR2 — адрес при #PF.
    // Если CR2 осмысленный (не 0) → было page fault, а не повреждение iretq.
    //
    // ВАЖНО: читаем через Cr2::read_raw(), а не инлайн-asm с att_syntax:
    // в ATT-синтаксисе порядок операндов обратный, и `mov {reg}, %cr2`
    // записывал в CR2 вместо чтения, из-за чего в лог попадал мусор.
    let cr2 = x86_64::registers::control::Cr2::read_raw();
    crate::println!(
        "EXCEPTION: DOUBLE FAULT (ticks={}, RIP: 0x{:x}, RSP: 0x{:x}, err: 0x{:x}, CR2: 0x{:x})",
        TIMER_TICKS.load(Ordering::Relaxed),
        stack_frame.instruction_pointer,
        stack_frame.stack_pointer,
        _err_code,
        cr2
    );
    // Прямая serial-диагностика без terminal — гарантирует вывод даже
    // если println (terminal/lock) недоступен.
    crate::debug::serial_write_str_direct("\n[DF] direct: RIP=0x");
    crate::debug::write_hex(stack_frame.instruction_pointer.as_u64());
    crate::debug::serial_write_str_direct(" CR2=0x");
    crate::debug::write_hex(cr2);
    crate::debug::serial_write_str_direct(" entry_rsp=0x");
    crate::debug::write_hex(entry_rsp);
    crate::debug::serial_write_str_direct(" df_ist_top=0x");
    crate::debug::write_hex(crate::gdt::double_fault_stack_top());
    crate::debug::serial_write_str_direct("\n");
    // Дамп IRET-фрейма, который iretq пытался вытолкнуть.
    // stack_frame.stack_pointer — это RSP на момент #DF; на нём (или рядом)
    // лежит фрейм прерванного/фейлящего iretq контекста.
    // Читаем 6 qword'ов: при iretq-#GP/#PF цепочка #GP→#NP накапливает
    // промежуточные фреймы — дамп покажет, что именно там лежит.
    let p = stack_frame.stack_pointer.as_u64() as *const u64;
    for i in 0..6 {
        let q: u64 = unsafe { *p.add(i) };
        crate::println!("  IRET frame[{}] = 0x{:016x}", i, q);
    }
    crate::println!(
        "  DF frame: CS: 0x{:x}, RFLAGS: 0x{:x}, SS: 0x{:x}",
        stack_frame.code_segment.0,
        stack_frame.cpu_flags.bits(),
        stack_frame.stack_segment.0
    );
    // Вместо зависания (hlt loop) — восстанавливаемся в shell.
    // kernel_panic восстановит kernel CR3, переключится на чистый
    // kernel стек и вызовет shell::shell(). Пользователь продолжит
    // работу, а не перезагрузит систему вручную.
    crate::gdt::kernel_panic("Double fault — recovering to kernel shell");
}

/// Обработчик IRQ, для которого нет отдельного драйвера (0x22, 0x23,
/// 0x25, 0x26, 0x28..0x2E). Подтверждает прерывание и считает его.
///
/// Нужен обязательно: без обработчика запись IDT остаётся not present,
/// и любое прерывание по этой линии даёт #NP (error code = селектор
/// записи), а следом #DF — система падает из-за незанятой линии PIC.
extern "x86-interrupt" fn irq_default_handler(_stack_frame: InterruptStackFrame) {
    IRQ_UNEXPECTED.fetch_add(1, Ordering::Relaxed);
    outb(PIC1, 0x20);
}

/// Spurious IRQ7 (вектор 0x27).
///
/// PIC выдаёт его, когда прерывание по линии 7 исчезло до подтверждения.
/// По документации 8259A: если в ISR master бит 7 не установлен, это
/// ложное прерывание и EOI посылать НЕЛЬЗЯ — иначе будет потеряно
/// реальное прерывание, обслуживаемое в этот момент.
extern "x86-interrupt" fn irq7_spurious_handler(_stack_frame: InterruptStackFrame) {
    let isr: u8;
    unsafe {
        outb(PIC1, 0x0B); // OCW3: read ISR
        let mut port = Port::<u8>::new(PIC1);
        isr = port.read();
    }
    if isr & 0x80 == 0 {
        IRQ_SPURIOUS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    outb(PIC1, 0x20);
}

/// Spurious IRQ15 (вектор 0x2F).
///
/// Для slave EOI посылается master (каскад), но не slave: если в ISR
/// slave бит 7 не установлен, прерывание ложное.
extern "x86-interrupt" fn irq15_spurious_handler(_stack_frame: InterruptStackFrame) {
    let isr: u8;
    unsafe {
        outb(PIC2, 0x0B); // OCW3: read ISR
        let mut port = Port::<u8>::new(PIC2);
        isr = port.read();
    }
    if isr & 0x80 == 0 {
        IRQ_SPURIOUS.fetch_add(1, Ordering::Relaxed);
        // Только master: slave ложное прерывание не подтверждаем.
        outb(PIC1, 0x20);
        return;
    }
    outb(PIC2, 0x20);
    outb(PIC1, 0x20);
}

/// Счётчики неожиданных и ложных прерываний (диагностика).
pub static IRQ_UNEXPECTED: AtomicUsize = AtomicUsize::new(0);
pub static IRQ_SPURIOUS: AtomicUsize = AtomicUsize::new(0);

/// Обработчик #GP (вектор 13) — только диагностика.
///
/// Зачем нужен: #DF вторичен. Если iretq выталкивает невалидный SS/CS
/// или недопустимый RFLAGS, CPU сначала даёт #GP; без обработчика #GP
/// он сразу эскалируется в #DF, и исходная причина теряется.
///
/// Error code: селектор, вызвавший нарушение (для #GP от iretq — SS или
/// CS), либо 0, если причина не в селекторе (например, RFLAGS).
///
/// Поля stack_frame при доставке через IST валидны всегда: CPU пушит
/// SS:RSP безусловно, в том числе для прерывания из ring 0.
extern "x86-interrupt" fn general_protection_handler(
    stack_frame: InterruptStackFrame,
    error_code: u64,
) {
    crate::debug::serial_write_str_direct("\n[GP] err=0x");
    crate::debug::write_hex(error_code);
    crate::debug::serial_write_str_direct(" rip=0x");
    crate::debug::write_hex(stack_frame.instruction_pointer.as_u64());
    crate::debug::serial_write_str_direct("\n");
    crate::gdt::kernel_panic("General protection fault");
}

/// Ловушка #NP (вектор 11). Error code — селектор not-present записи
/// (для исключений и прерываний) либо селектор сегмента.
extern "x86-interrupt" fn segment_not_present_handler(
    stack_frame: InterruptStackFrame,
    error_code: u64,
) {
    crate::debug::serial_write_str_direct("\n[NP] err=0x");
    crate::debug::write_hex(error_code);
    crate::debug::serial_write_str_direct(" rip=0x");
    crate::debug::write_hex(stack_frame.instruction_pointer.as_u64());
    crate::debug::serial_write_str_direct("\n");
    crate::gdt::kernel_panic("Segment not present");
}

/// Ловушка #SS (вектор 12). Error code — селектор SS, при загрузке
/// которого возникла ошибка.
extern "x86-interrupt" fn stack_segment_handler(
    stack_frame: InterruptStackFrame,
    error_code: u64,
) {
    crate::debug::serial_write_str_direct("\n[SS] err=0x");
    crate::debug::write_hex(error_code);
    crate::debug::serial_write_str_direct(" rip=0x");
    crate::debug::write_hex(stack_frame.instruction_pointer.as_u64());
    crate::debug::serial_write_str_direct("\n");
    crate::gdt::kernel_panic("Stack segment fault");
}

/// Ловушка #UD (вектор 6) — недопустимая инструкция.
extern "x86-interrupt" fn invalid_opcode_handler(stack_frame: InterruptStackFrame) {
    crate::debug::serial_write_str_direct("\n[UD] rip=0x");
    crate::debug::write_hex(stack_frame.instruction_pointer.as_u64());
    crate::debug::serial_write_str_direct("\n");
    crate::gdt::kernel_panic("Invalid opcode");
}

/* Увеличен буфер с 16 до 256 символов — клавиатура генерирует прерывания быстрее обработки */
/* Используем heapless::Vec для safe static allocation без volatile */
pub static KEYBOARD_BUFFER: Mutex<Vec<u8, 256>> = Mutex::new(Vec::new());

/// Приём данных от user-space сервиса через IPC (ipc_send на PID 0).
///
/// PID 0 — канал ВВОДА: байты попадают в буфер клавиатуры, откуда их
/// читает shell через sys_read. Так user-space драйвер (keyboardd,
/// seriald) поставляет нажатия, не имея доступа к ядру напрямую.
pub fn console_receive(data: &[u8]) {
    for &b in data {
        let mut buffer = KEYBOARD_BUFFER.lock();
        if buffer.push(b).is_err() {
            // Буфер переполнен — байт теряется, но система продолжает работу.
        }
    }
    // Разбудить процессы, заблокированные в read(fd=0).
    crate::process_manager::wake_console_readers();
}

/// Приём текста от user-space сервиса через IPC (ipc_send на PID 1).
///
/// PID 1 — канал ВЫВОДА (консольный сервис ядра): байты сразу
/// печатаются в VGA/serial/framebuffer. Драйверы используют его для
/// диагностических сообщений.
pub fn console_output(data: &[u8]) {
    for &b in data {
        match b {
            b'\n' | b'\r' | 0x09 | 0x20..=0x7e => crate::print!("{}", b as char),
            _ => {}
        }
    }
}

const PIC1: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2: u16 = 0xA0;
const PIC2_DATA: u16 = 0xA1;

pub fn init_pic() {
    // Полная инициализация ОБОИХ контроллеров (master + slave).
    // Ранее инициализировался только master с указанием каскада на IRQ2,
    // но slave (PIC2) не проходил свою последовательность ICW — каскад
    // оставался в неопределённом состоянии.
    // ICW1: сигнал инициализации (0x11 = ICW4 needed, cascade mode)
    outb(PIC1, 0x11);
    outb(PIC2, 0x11);
    // ICW2: базовые оффсеты векторов прерываний
    outb(PIC1_DATA, 0x20); // master: IRQ0-7 → 0x20-0x27
    outb(PIC2_DATA, 0x28); // slave: IRQ8-15 → 0x28-0x2F
    // ICW3: каскадирование
    outb(PIC1_DATA, 0x04); // master: slave подключён к IRQ2
    outb(PIC2_DATA, 0x02); // slave: каскадный ID = 2
    // ICW4: режим 8086
    outb(PIC1_DATA, 0x01);
    outb(PIC2_DATA, 0x01);
    // Маска master: в PIC бит 1 = замаскирован, 0 = разрешён.
    // 0xEC = 0b11101100 — разрешены IRQ0 (таймер), IRQ1 (клавиатура)
    // и IRQ4 (serial COM1). Остальные замаскированы.
    //
    // ВАЖНО: раньше здесь стояло 0xEF (0b11101111) с комментарием
    // «разрешены IRQ0, IRQ1 и IRQ4», но это разрешало ТОЛЬКО IRQ4:
    // таймер и клавиатура были замаскированы. Из-за этого не работало
    // вытеснение (нет IRQ0) и PS/2 (нет IRQ1).
    outb(PIC1_DATA, 0xEC);
    // Маска slave: 0xFF — маскируем все IRQ 8-15 (в т.ч. RTC IRQ8,
    // spurious IRQ15). Обработчики для них не зарегистрированы.
    outb(PIC2_DATA, 0xFF);
    // EOI для обоих контроллеров
    outb(PIC1, 0x20);
    outb(PIC2, 0x20);
}

fn outb(port: u16, value: u8) {
    let mut port_obj = Port::<u8>::new(port);
    unsafe { port_obj.write(value); }
}

/// Программирует канал 0 PIT (8253/8254) на периодические прерывания.
///
/// Без этого IRQ0 не приходит вообще: PIC маскирует только то, что мы
/// сами замаскировали (маска 0xEC разрешает IRQ0), но таймер молчит,
/// пока ему не задан режим и делитель. Планировщик работает только по
/// тику, поэтому без PIT вытеснения нет: заблокированный процесс
/// (irq_wait) больше никогда не запустится.
pub fn init_pit() {
    const PIT_CH0: u16 = 0x40;
    const PIT_CMD: u16 = 0x43;
    const PIT_FREQ: u32 = 1_193_182;
    /// Частота тика планировщика, Гц.
    const HZ: u32 = 100;

    let divisor = (PIT_FREQ / HZ) as u16; // 11932 → ~100 Гц
    // 0x36 = channel 0, access lobyte/hibyte, mode 3 (square wave), binary
    outb(PIT_CMD, 0x36);
    outb(PIT_CH0, (divisor & 0xFF) as u8);
    outb(PIT_CH0, (divisor >> 8) as u8);
}

/// Naked timer handler для вытесняющего планировщика.
///
/// Заменяет extern "x86-interrupt" timer_handler на векторе 0x20.
///
/// Layout стека при входе (IST, без error code — timer IRQ не пушит код):
///   RSP + 0x00: RIP     ← push'd last by CPU
///   RSP + 0x08: CS
///   RSP + 0x10: RFLAGS
///   RSP + 0x18: RSP_user
///   RSP + 0x20: SS      ← push'd first by CPU
///
/// Handler:
/// 1. Пушит все 15 GPR (rax..r15) → на стеке 15*8 = 120 байт GPR + 40 IRET
/// 2. mov rdi = rsp (указатель на GPR), lea rsi = [rsp + 120] (указатель на IRET-фрейм),
///    mov rdx = rsp (RSP на входе — для восстановления стека ring 0)
/// 3. call timer_schedule_rust(regs, frame, rsp_at_entry)
/// 4. Если вернула false — просто pop GPR, EOI, iretq (нет переключения)
/// 5. Если вернула true — GPR и IRET-фрейм уже модифицированы планировщиком
/// 6. pop GPR (возможно изменённые), EOI, iretq → переход к следующему процессу
#[unsafe(naked)]
unsafe extern "C" fn timer_handler_naked() -> ! {
    core::arch::naked_asm!(
        // Сохраняем все GPR (порядок: r15 первым → rax последним)
        "push r15",
        "push r14",
        "push r13",
        "push r12",
        "push r11",
        "push r10",
        "push r9",
        "push r8",
        "push rbp",
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push rbx",
        "push rax",
        // rdi = указатель на сохранённые GPR (начало массива push'ей)
        "mov rdi, rsp",
        // rsi = указатель на IRET-фрейм (после 15 GPR = 15*8 = 0x78)
        "lea rsi, [rsp + 0x78]",
        // rdx = RSP на входе в обработчик. Не используется Rust-стороной:
        // таймер доставляется через IST, и CPU в long mode всегда пушит
        // 5-словный фрейм (SS:RSP входят в него и из ring 0).
        "mov rdx, rsp",
        // Вызываем Rust-планировщик
        "call {func}",
        // EOI в PIC — ДО восстановления GPR.
        // push rax: сохраняем RAX, т.к. out портит AL через mov al.
        "push rax",
        "mov dx, 0x20",
        "mov al, 0x20",
        "out dx, al",
        "pop rax",
        // Восстанавливаем GPR (порядок: rax первым → r15 последним)
        "pop rax",
        "pop rbx",
        "pop rcx",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "pop rbp",
        "pop r8",
        "pop r9",
        "pop r10",
        "pop r11",
        "pop r12",
        "pop r13",
        "pop r14",
        "pop r15",
        // Возврат к (возможно другому) процессу
        "iretq",
        func = sym crate::process_manager::timer_schedule_rust,
    );
}

/// Состояние модификатора Shift (PS/2 set-1 make/break коды).
/// Разделяемое с прерываниями → только атомарные fetch_or/fetch_and
/// (правило .kodaruls п.12: без «в лоб» read-modify-write).
static SHIFT_STATE: AtomicU8 = AtomicU8::new(0);
const SHIFT_L: u8 = 1 << 0; // 0x2A make / 0xAA break
const SHIFT_R: u8 = 1 << 1; // 0x36 make / 0xB6 break

/// Признак того, что предыдущий скан-код был префиксом 0xE0
/// (extended scancode: стрелки, Home/End, Delete и т.п.).
static EXTENDED_SCANCODE: AtomicBool = AtomicBool::new(false);

/// Разбирает один скан-код PS/2 (набор set 1) в байты ввода.
///
/// НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): поддержка Shift.
///
/// Записывает в `out` до 4 байт и возвращает их число; 0 означает, что
/// коду символ не соответствует — модификатор, break-код (отпускание)
/// или неизвестная клавиша.
///
/// Состояние Shift обновляется по make/break-кодам 0x2A/0xAA (левый) и
/// 0x36/0xB6 (правый). Оно разделяется с прерываниями, поэтому доступ
/// только атомарными `fetch_or`/`fetch_and`/`load` (правило п.12).
///
/// Функция не обращается к портам и не печатает: её вызывает и
/// обработчик IRQ1, и `tests::test_keyboard`. Так самопроверка гоняет
/// ровно тот код, который работает в бою, а не его копию.
pub fn decode_scancode(scancode: u8, out: &mut [u8; 4]) -> usize {
    // Префикс extended-сканкода: сам по себе символом не является.
    if scancode == 0xE0 {
        EXTENDED_SCANCODE.store(true, Ordering::SeqCst);
        return 0;
    }

    // Make/break модификатора Shift. Отпускание одного из двух снимает
    // только свой бит — состояние другого сохраняется.
    match scancode {
        0x2A => {
            SHIFT_STATE.fetch_or(SHIFT_L, Ordering::SeqCst);
            return 0;
        }
        0x36 => {
            SHIFT_STATE.fetch_or(SHIFT_R, Ordering::SeqCst);
            return 0;
        }
        0xAA => {
            SHIFT_STATE.fetch_and(!SHIFT_L, Ordering::SeqCst);
            return 0;
        }
        0xB6 => {
            SHIFT_STATE.fetch_and(!SHIFT_R, Ordering::SeqCst);
            return 0;
        }
        _ => {}
    }

    // Extended-сканкод: стрелки приводим к тому же виду, в котором они
    // приходят из serial (ESC [ A/B/C/D). Тогда shell разбирает стрелки
    // единообразно независимо от источника ввода.
    if EXTENDED_SCANCODE.swap(false, Ordering::SeqCst) {
        let sequence: &[u8] = match scancode {
            0x48 => b"\x1b[A", // Up
            0x50 => b"\x1b[B", // Down
            0x4D => b"\x1b[C", // Right
            0x4B => b"\x1b[D", // Left
            _ => b"",
        };
        let n = sequence.len().min(out.len());
        out[..n].copy_from_slice(&sequence[..n]);
        return n;
    }

    // Break-код печатной клавиши (make | 0x80) — символ не выдаём.
    // Раньше такой код отсекался случайно (его не было в таблице);
    // теперь проверка явная, чтобы правка таблицы не открыла дыру.
    if scancode & 0x80 != 0 {
        return 0;
    }

    let shift = SHIFT_STATE.load(Ordering::SeqCst) != 0;
    match scancode_to_char(scancode, shift) {
        Some(b) => {
            out[0] = b;
            1
        }
        None => 0,
    }
}

extern "x86-interrupt" fn keyboard_handler(_stack_frame: InterruptStackFrame) {
    // Если IRQ1 заявлен user-space драйвером (keyboardd), ядро НЕ читает
    // порт 0x60: иначе байт будет потерян для драйвера. Ядро только
    // учитывает прерывание и будит ожидающий процесс.
    if crate::process_manager::irq_owner(1).is_some() {
        crate::process_manager::notify_irq(1);
        outb(PIC1, 0x20);
        return;
    }

    let mut port = Port::<u8>::new(0x60);
    let scancode = unsafe { port.read() };

    // Разбор — в decode_scancode (общий код с test_keyboard).
    let mut bytes = [0u8; 4];
    let n = decode_scancode(scancode, &mut bytes);
    if n == 0 {
        outb(PIC1, 0x20);
        return;
    }

    {
        let mut buffer = KEYBOARD_BUFFER.lock();
        // FIFO: push добавляет в конец
        for &b in &bytes[..n] {
            if buffer.push(b).is_err() {
                // Если буфер переполнен — символ теряется, но не ломает систему
                crate::println!(
                    "Keyboard buffer overflow, dropped scancode: 0x{:02x}",
                    scancode
                );
                break;
            }
        }
    }
    // Разбудить процессы, ожидающие ввод (read fd=0).
    crate::process_manager::wake_console_readers();

    outb(PIC1, 0x20);
}

/// Обработчик IRQ4 (serial COM1) — читает принятые байты из UART и
/// кладёт в KEYBOARD_BUFFER. Это пробуждает sys_read, который спит
/// в sti; hlt: когда байт попадает в буфер, цикл read_loop находит
/// его и возвращается в user-процесс.
extern "x86-interrupt" fn serial_irq_handler(_stack_frame: InterruptStackFrame) {
    const COM1: u16 = 0x3F8;

    // IRQ4 заявлен user-space драйвером (seriald) — ядро не читает UART,
    // только учитывает прерывание и будит драйвер.
    if crate::process_manager::irq_owner(4).is_some() {
        crate::process_manager::notify_irq(4);
        outb(PIC1, 0x20);
        return;
    }

    // Пока есть принятые байты в UART FIFO — читаем все
    loop {
        let lsr = unsafe { Port::<u8>::new(COM1 + 5).read() };
        if (lsr & 0x01) == 0 {
            break; // нет данных
        }
        let byte = unsafe { Port::<u8>::new(COM1).read() };
        let mut buffer = KEYBOARD_BUFFER.lock();
        if buffer.push(byte).is_err() {
            // буфер переполнен — байт теряется
        }
        drop(buffer);
    }
    // Разбудить процессы, ожидающие ввод (read fd=0).
    crate::process_manager::wake_console_readers();
    outb(PIC1, 0x20);
}

extern "x86-interrupt" fn page_fault_handler(
    stack_frame: InterruptStackFrame,
    err_code: PageFaultErrorCode,
) {
    // Адрес, вызвавший #PF. Cr2::read_raw() — см. комментарий в
    // double_fault_handler про att_syntax.
    let cr2 = x86_64::registers::control::Cr2::read_raw();
    // Прямая serial-диагностика (без println/terminal/lock): #PF может
    // возникнуть в контексте, где terminal или lock повреждены.
    crate::debug::serial_write_str_direct("\n[PF] direct: CR2=0x");
    crate::debug::write_hex(cr2);
    crate::debug::serial_write_str_direct(" err=0x");
    crate::debug::write_hex(err_code.bits() as u64);
    crate::debug::serial_write_str_direct(" RIP=0x");
    crate::debug::write_hex(stack_frame.instruction_pointer.as_u64());
    crate::debug::serial_write_str_direct(" CS=0x");
    crate::debug::write_hex(stack_frame.code_segment.0 as u64);
    crate::debug::serial_write_str_direct("\n");

    crate::println!(
        "PAGE FAULT (ticks={}, err=0x{:x}, RIP=0x{:x}, CR2=0x{:x})",
        TIMER_TICKS.load(Ordering::Relaxed),
        err_code.bits(),
        stack_frame.instruction_pointer,
        cr2
    );
    crate::println!(
        "  SS=0x{:x}, CS=0x{:x}, RFLAGS=0x{:x}",
        stack_frame.stack_segment.0,
        stack_frame.code_segment.0,
        stack_frame.cpu_flags.bits()
    );

    // Проверяем: если CS.RPL == 3 (user mode) — переключаем CR3
    // на user P4 процесса. Это нужно, потому что iretq выполняется
    // с kernel CR3 (ядро маппировано), а user code изолирован
    // в своей P4. После переключения — возвращаемся в user mode.
    let cs_rpl = stack_frame.code_segment.rpl();
    if cs_rpl == x86_64::PrivilegeLevel::Ring3 {
        // Проверяем: guard page violation (stack overflow)?
        // Guard pages НЕ мапятся — если CR2 = USER_STACK_TOP или
        // USER_STACK_TOP - (USER_STACK_SIZE/4096 + 1)*4096 → overflow.
        let stack_top = crate::process::USER_STACK_TOP;
        let stack_size = crate::process::USER_STACK_SIZE;
        let stack_bottom = stack_top - (stack_size / 4096 + crate::process::STACK_GUARD_PAGES) as u64 * 4096;
        
        if cr2 == stack_top || cr2 == stack_bottom {
            crate::println!("  → GUARD PAGE HIT: stack overflow detected!");
            crate::println!("  Stack range: 0x{:x}..0x{:x}", stack_bottom, stack_top);
            // Уничтожаем процесс для защиты системы
            crate::process_manager::PROCESS_MANAGER.lock().panic_current("Stack overflow");
            return;
        }

        crate::println!("  → User mode PF, CR3 switch needed");
        // В текущей реализации: run_process переходит через user_mode_entry,
        // который переключает CR3 ДО iretq к user code.
        // Если мы здесь — значит user_mode_entry не вызван или сломан.
        crate::gdt::kernel_panic("Unexpected page fault in user mode");
    }

    // Если мы в kernel mode — это реальная ошибка
    crate::gdt::kernel_panic("Page fault in kernel mode");
}

/// Сохранённые регистры общего назначения при входе в int 0x80.
///
/// Порядок полей = порядок на стеке после push в syscall_entry:
/// последний push (r15) оказывается по наименьшему адресу → первое поле.
/// Структура точно повторяет layout стека, поэтому syscall_handler_rust
/// читает регистры как обычные поля структуры.
#[repr(C)]
pub struct SyscallRegisters {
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
    pub rbx: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rax: u64,
}

// Layout SyscallRegisters обязан совпадать со стеком после 15 push в
// syscall_entry: 15 * 8 = 120 байт. Иначе syscall_handler_rust читает
// регистры со сдвигом, а IRET-фрейм ищется не там, где лежит.
// size_of сам по себе не гарантирует ПОРЯДОК полей (перестановка двух
// u64 размер не меняет), поэтому проверяются и крайние смещения:
// r15 (последний push — наименьший адрес) и rax (первый push —
// наибольший). Перестановка полей уронит сборку, а не уедет молча.
const _: () = assert!(core::mem::size_of::<SyscallRegisters>() == 120);
const _: () = assert!(core::mem::offset_of!(SyscallRegisters, r15) == 0);
const _: () = assert!(core::mem::offset_of!(SyscallRegisters, rax) == 112);

/// asm-обёртка системного вызова int 0x80.
///
/// Порядок действий:
///   1. Сохраняет ВСЕ GPR на стек (push в порядке, обратном полям
///      SyscallRegisters — чтобы сохранённые регистры были одним блоком);
///   2. Передаёт указатель на них в Rust-обработчик syscall_handler_rust
///      (первый аргумент по SysV ABI — rdi);
///   3. После возврата восстанавливает регистры из стека (модифицированные
///      значения возвращаются на свои места — так syscall может передать
///      результат в user space через rax);
///   4. iretq — по (возможно, модифицированному) IRET-фрейму. Для возврата
///      в kernel mode обработчик меняет фрейм, и iretq переводит CPU в ring 0.
#[unsafe(naked)]
unsafe extern "C" fn syscall_entry() -> ! {
    core::arch::naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "push rbx",
        "push rbp",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        // rdi = указатель на SyscallRegisters (первый аргумент Rust-функции)
        "mov rdi, rsp",
        "call {handler}",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rbp",
        "pop rbx",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "iretq",
        handler = sym syscall_handler_rust,
    );
}

// ---------------------------------------------------------------------------
// НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): инструкция `syscall` (MSR).
//
// musl (и mlibc с linux-ABI) делает системные вызовы инструкцией `syscall`,
// а не `int 0x80`. Для неё нужны:
//   - EFER.SCE = 1 (разрешение SYSCALL/SYSRET);
//   - IA32_STAR  — селекторы CS/SS для входа и база для SYSRET;
//   - IA32_LSTAR — адрес точки входа;
//   - IA32_FMASK — какие биты RFLAGS гасить на входе (IF обязателен,
//     иначе прерывание может прийти до переключения на kernel-стек).
//
// Вход `syscall` НЕ переключает стек: RSP остаётся user-стеком, а CPU
// кладёт в RCX адрес возврата, в R11 — RFLAGS. Поэтому обёртка сразу
// переключается на статический kernel-стек и строит на нём ТАКОЙ ЖЕ
// IRET-фрейм, какой CPU строит для int 0x80. Дальше работает общий
// syscall_handler_rust — без дублирования диспетчера.
//
// Почему можно использовать один общий стек: вытеснение из ring 0
// запрещено (process_manager), поэтому вложенных входов в syscall нет.
// При block/exit контекст процесса сохраняется в PCB до переключения,
// и глобальный SAVED_USER_RSP больше не нужен.
// ---------------------------------------------------------------------------

/// Размер kernel-стека для входа по `syscall` (16 КиБ).
const SYSCALL_STACK_SIZE: usize = 16384;

#[repr(C, align(16))]
struct SyscallStack([u8; SYSCALL_STACK_SIZE]);

/// Kernel-стек для инструкции `syscall`. Отдельный от TSS.rsp0:
/// SYSCALL не переключает стек автоматически.
static mut SYSCALL_STACK: SyscallStack = SyscallStack([0; SYSCALL_STACK_SIZE]);

/// User-RSP на момент входа в `syscall` (нужен только до построения
/// IRET-фрейма; далее RSP процесса живёт в PCB/фрейме).
static mut SAVED_USER_RSP: u64 = 0;

// MSR-адреса SYSCALL/SYSRET.
const MSR_EFER: u32 = 0xC000_0080;
const MSR_STAR: u32 = 0xC000_0081;
const MSR_LSTAR: u32 = 0xC000_0082;
const MSR_FMASK: u32 = 0xC000_0084;

/// Биты RFLAGS, сбрасываемые на входе в `syscall` (как в Linux):
/// TF, IF, DF, IOPL, NT, AC. IF гасится, чтобы прерывание не пришло
/// до переключения на kernel-стек.
const SYSCALL_FMASK: u64 = 0x100 | 0x200 | 0x400 | 0x3000 | 0x4000 | 0x40000;

/// Настраивает MSR для инструкции `syscall`.
pub fn init_syscall_msr() {
    use x86_64::registers::model_specific::Msr;

    // CPUID.80000001H:EDX[11] — поддержка SYSCALL/SYSRET.
    let cpuid = unsafe { core::arch::x86_64::__cpuid(0x8000_0001) };
    if cpuid.edx & (1 << 11) == 0 {
        crate::println!("SYSCALL: not supported by CPU, int 0x80 only");
        return;
    }

    // SAFETY: WRMSR/RDMSR — привилегированные инструкции, выполняются
    // из ring 0 при инициализации. MSR-адреса стандартные для x86_64.
    unsafe {
        let mut efer = Msr::new(MSR_EFER);
        efer.write(efer.read() | 1); // EFER.SCE

        // STAR[47:32] = kernel CS (SS = +8);
        // STAR[63:48] = база user-селекторов: SYSRET даёт CS=+16, SS=+8.
        // 0x23 + 16 = 0x33 (USER_CODE), 0x23 + 8 = 0x2b (USER_DATA).
        let star = ((crate::gdt::KERNEL_CODE_SELECTOR as u64) << 32)
            | ((crate::gdt::USER_CODE_SELECTOR as u64 - 16) << 48);
        Msr::new(MSR_STAR).write(star);

        Msr::new(MSR_LSTAR)
            .write(syscall_entry_syscall as *const () as u64);
        Msr::new(MSR_FMASK).write(SYSCALL_FMASK);
    }
}

/// asm-обёртка инструкции `syscall`.
///
/// На входе (после CPU): RCX = RIP возврата, R11 = RFLAGS,
/// RSP = user-стек, прерывания выключены (FMASK).
///
/// Строит на kernel-стеке IRET-фрейм и блок GPR в том же порядке, что
/// и `syscall_entry` для int 0x80, поэтому дальше вызывается тот же
/// `syscall_handler_rust`, а возврат — всегда `iretq` (он же корректно
/// обрабатывает переключение на другой процесс из block/exit).
#[unsafe(naked)]
unsafe extern "C" fn syscall_entry_syscall() -> ! {
    core::arch::naked_asm!(
        // Переключаемся на kernel-стек, запомнив user-RSP.
        "mov [rip + {saved_rsp}], rsp",
        "lea rsp, [rip + {stack}]",
        "add rsp, {stack_size}",
        // IRET-фрейм: RIP, CS, RFLAGS, RSP, SS (сверху вниз).
        "push {user_ss}",
        "push qword ptr [rip + {saved_rsp}]",
        "push r11",
        "push {user_cs}",
        "push rcx",
        // Блок GPR — точно как в syscall_entry (int 0x80).
        "push rax",
        "push rcx",
        "push rdx",
        "push rbx",
        "push rbp",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov rdi, rsp",
        "call {handler}",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rbp",
        "pop rbx",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "iretq",
        saved_rsp = sym SAVED_USER_RSP,
        stack = sym SYSCALL_STACK,
        stack_size = const SYSCALL_STACK_SIZE,
        user_cs = const crate::gdt::USER_CODE_SELECTOR as u64,
        user_ss = const crate::gdt::USER_DATA_SELECTOR as u64,
        handler = sym syscall_handler_rust,
    );
}

// ---------------------------------------------------------------------------
// Безопасная работа с user-памятью вынесена в `crate::usercopy`.
// ---------------------------------------------------------------------------

/// Применяет переключение на следующий процесс: восстанавливает GPR
/// из сохранённого контекста, переключает CR3 и модифицирует IRET-фрейм
/// так, чтобы iretq в syscall_entry вернул управление в ring 3 уже
/// в адресном пространстве следующего процесса.
pub(crate) fn apply_process_switch(
    regs: &mut SyscallRegisters,
    frame: &mut InterruptStackFrame,
    info: &crate::process_manager::NextProcessInfo,
) {
    regs.rax = info.rax;
    regs.rbx = info.rbx;
    regs.rcx = info.rcx;
    regs.rdx = info.rdx;
    regs.rsi = info.rsi;
    regs.rdi = info.rdi;
    regs.rbp = info.rbp;
    regs.r8 = info.r8;
    regs.r9 = info.r9;
    regs.r10 = info.r10;
    regs.r11 = info.r11;
    regs.r12 = info.r12;
    regs.r13 = info.r13;
    regs.r14 = info.r14;
    regs.r15 = info.r15;

    // НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): база TLS (%fs).
    // musl/mlibc держат в %fs pthread-структуру; ядро не использует %fs,
    // поэтому при возврате в ring 3 FS_BASE должен принадлежать процессу.
    // Сохраняем текущее значение в контекст текущего процесса (если
    // переключаемся из user mode) и загружаем значение следующего.
    {
        let cur = x86_64::registers::model_specific::FsBase::read().as_u64();
        crate::process_manager::set_current_fs_base(cur);
        if info.fs_base != cur {
            // SAFETY: wrmsr IA32_FS_BASE (0xC0000100) доступен из ring 0;
            // значение — виртуальный адрес TLS-блока процесса.
            x86_64::registers::model_specific::FsBase::write(
                VirtAddr::new(info.fs_base),
            );
        }
    }

    // Переключаем CR3 на P4 следующего процесса.
    unsafe {
        let phys_frame = PhysFrame::containing_address(PhysAddr::new(info.cr3));
        Cr3::write(phys_frame, Cr3Flags::empty());
    }

    // Модифицируем IRET-фрейм для входа в ring 3.
    unsafe {
        let mut m = frame.as_mut();
        m.update(|f| {
            f.instruction_pointer = VirtAddr::new(info.rip);
            f.code_segment = SegmentSelector::new(
                (info.cs as u16) >> 3,
                PrivilegeLevel::Ring3,
            );
            f.stack_segment = SegmentSelector::new(
                (info.ss as u16) >> 3,
                PrivilegeLevel::Ring3,
            );
            f.stack_pointer = VirtAddr::new(info.rsp);
            f.cpu_flags = x86_64::registers::rflags::RFlags::from_bits_truncate(info.rflags);
        });
    }
}

/// Белый список портов ввода-вывода, доступных user-space драйверам
/// через sys_io_in. Всё остальное (в частности, порты PCI-конфигурации
/// и DMA) закрыто: драйвер получает только то, что нужно устройству.
pub(crate) fn port_allowed(port: u16) -> bool {
    matches!(
        port,
        // PS/2 контроллер: данные и статус/команды
        0x60 | 0x64
        // COM1 (UART 16550)
        | 0x3F8..=0x3FF
        // ATA primary: data + control
        | 0x1F0..=0x1F7
        | 0x3F6
        // ATA secondary: data + control
        | 0x170..=0x177
        | 0x376
    )
}

/// Возвращает управление в kernel shell.
///
/// Порядок приоритетов:
/// 1. Сохранённый idle-контекст (shell был вытеснен таймером) —
///    явное восстановление RSP и jmp в точку прерывания. iretq здесь
///    не подходит: при возврате в ring 0 он не загружает RSP.
/// 2. Иначе (процесс запущен напрямую) — переход на
///    kernel_return_to_shell, который восстановит точку возврата shell.
pub(crate) fn switch_to_kernel_shell(
    _regs: &mut SyscallRegisters,
    frame: &mut InterruptStackFrame,
) {
    // 1. Есть сохранённый контекст ядра — возвращаемся в него.
    //    Функция не возвращается при успехе.
    if crate::process_manager::resume_idle_context() {
        unreachable!();
    }

    // 2. Запасной путь: kernel_return_to_shell вернёт управление после
    //    вызова run_process.
    let kernel_p4 = crate::paging::kernel_p4_phys();
    if kernel_p4 != 0 {
        unsafe {
            let phys_frame = PhysFrame::containing_address(PhysAddr::new(kernel_p4));
            Cr3::write(phys_frame, Cr3Flags::empty());
        }
    }

    unsafe {
        let mut m = frame.as_mut();
        m.update(|f| {
            f.instruction_pointer =
                VirtAddr::new(kernel_return_to_shell as *const () as u64);
            f.code_segment = SegmentSelector::new(
                crate::gdt::KERNEL_CODE_SELECTOR >> 3,
                PrivilegeLevel::Ring0,
            );
            f.stack_segment = SegmentSelector::new(
                crate::gdt::KERNEL_DATA_SELECTOR >> 3,
                PrivilegeLevel::Ring0,
            );
            f.stack_pointer =
                VirtAddr::new((crate::gdt::kernel_return_stack_top() - 256) & !0xF);
        });
    }
}

/// Rust-обработчик системного вызова. Вызывается из asm-обёртки
/// syscall_entry, когда все регистры уже сохранены.
///
/// `regs` — указатель на сохранённые GPR в момент входа в int 0x80.
/// Сразу после структуры SyscallRegisters на стеке лежит
/// InterruptStackFrame (SS, RSP, RFLAGS, CS, RIP), вытолкнутый CPU
/// при входе в обработчик.
///
/// Для возврата в kernel mode (вместо возврата в user) мы:
/// 1. Восстанавливаем kernel CR3 (адресное пространство ядра)
/// 2. Модифицируем IRET-фрейм: CS/SS → kernel selectors,
///    RIP → kernel_return_to_shell, RSP → KERNEL_RETURN_STACK top
/// 3. iretq в syscall_entry возвращает в kernel mode
fn syscall_handler_rust(regs: &mut SyscallRegisters) {
    // InterruptStackFrame расположен сразу за SyscallRegisters на стеке.
    // unsafe: фрейм реально лежит там (его положил CPU перед push в
    // syscall_entry), выравнивание 8 байт у обеих структур совпадает.
    let frame = unsafe {
        let ptr = (regs as *mut SyscallRegisters as *mut u8)
            .add(core::mem::size_of::<SyscallRegisters>());
        &mut *(ptr as *mut InterruptStackFrame)
    };

    // Единый диспетчер: 6 аргументов, errno, блокировки и переключения.
    let mut ctx = crate::syscall::SyscallContext::new(regs, frame);
    crate::syscall::dispatch(&mut ctx);
}

/// Старый монолитный обработчик. Оставлен на время перехода:
/// он используется как справка и страховка, пока новый диспетчер
/// не проверен в Bochs. После рантайм-проверки будет удалён.
/// Точка возврата из user mode в kernel.
/// Вызывается после iretq из syscall_handler (через модифицированный IRET-фрейм).
/// Перезапускает shell — пользователь может продолжить работу.
#[inline(never)]
fn kernel_return_to_shell() -> ! {
    crate::println!("Returned from user mode to kernel");
    // Страховка: ядро активно, таймер не должен запускать процессы,
    // пока shell печатает и держит TERMINAL.lock.
    crate::process_manager::set_shell_idle(false);
    crate::shell::shell();
    loop {}
}

fn scancode_to_char(scancode: u8, shift: bool) -> Option<u8> {
    // Управляющие клавиши — специальные коды (не печатные символы).
    // Shift на них не влияет.
    match scancode {
        // Enter
        0x1C => return Some(b'\n'),
        // Backspace
        0x0E => return Some(0x08),
        // Escape
        0x01 => return Some(0x1b),
        // Tab
        0x0F => return Some(b'\t'),
        _ => {}
    }
    // Печатные символы US-раскладки.
    // Возвращает кортеж: (без Shift, с Shift).
    let (lower, upper): (u8, u8) = match scancode {
        // Буквы
        0x1E => (b'a', b'A'), 0x30 => (b'b', b'B'), 0x2E => (b'c', b'C'),
        0x20 => (b'd', b'D'), 0x12 => (b'e', b'E'), 0x21 => (b'f', b'F'),
        0x22 => (b'g', b'G'), 0x23 => (b'h', b'H'), 0x17 => (b'i', b'I'),
        0x24 => (b'j', b'J'), 0x25 => (b'k', b'K'), 0x26 => (b'l', b'L'),
        0x32 => (b'm', b'M'), 0x31 => (b'n', b'N'), 0x18 => (b'o', b'O'),
        0x19 => (b'p', b'P'), 0x10 => (b'q', b'Q'), 0x13 => (b'r', b'R'),
        0x1F => (b's', b'S'), 0x14 => (b't', b'T'), 0x16 => (b'u', b'U'),
        0x2F => (b'v', b'V'), 0x11 => (b'w', b'W'), 0x2D => (b'x', b'X'),
        0x15 => (b'y', b'Y'), 0x2C => (b'z', b'Z'),
        // Цифры: 1! 2@ 3# 4$ 5% 6^ 7& 8* 9( 0)
        0x02 => (b'1', b'!'), 0x03 => (b'2', b'@'), 0x04 => (b'3', b'#'),
        0x05 => (b'4', b'$'), 0x06 => (b'5', b'%'), 0x07 => (b'6', b'^'),
        0x08 => (b'7', b'&'), 0x09 => (b'8', b'*'), 0x0A => (b'9', b'('),
        0x0B => (b'0', b')'),
        // Знаки препинания
        0x29 => (b'`', b'~'), 0x0C => (b'-', b'_'), 0x0D => (b'=', b'+'),
        0x1A => (b'[', b'{'), 0x1B => (b']', b'}'), 0x2B => (b'\\', b'|'),
        0x27 => (b';', b':'), 0x28 => (b'\'', b'"'), 0x33 => (b',', b'<'),
        0x34 => (b'.', b'>'), 0x35 => (b'/', b'?'),
        // Пробел — Shift не меняет
        0x39 => (b' ', b' '),
        _ => return None,
    };
    Some(if shift { upper } else { lower })
}
