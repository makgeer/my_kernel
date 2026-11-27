//! Пользовательские процессы — структура и запуск в ring 3.
//!
//! Каждый процесс имеет:
//! - собственную P4 таблицу (изолированное адресное пространство)
//! - код и данные, замапленные в lower-half (user space)
//! - стек пользователя
//!
//! Переход в ring 3 выполняет планировщик (timer_schedule_rust):
//! он подменяет IRET-фрейм на стеке обработчика таймера, и iretq
//! возвращает CPU в user mode с CR3 процесса.

use x86_64::structures::paging::page_table::PageTableFlags;
use x86_64::structures::paging::PhysFrame;
use x86_64::registers::control::{Cr3, Cr3Flags};
use crate::pmm;
use crate::paging;
use crate::println;

/// Базовый виртуальный адрес для пользовательского кода.
/// Lower-half (бит 47 = 0) — пользовательское пространство.
pub const USER_CODE_BASE: u64 = 0x4000_0000_0000; // 0x0000400000000000

/// Базовый виртуальный адрес для пользовательского стека.
/// Растёт вниз от вершины.
pub const USER_STACK_TOP: u64 = 0x4000_0001_0000; // 0x0000400000010000
// НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): 4 страницы = 16 КиБ.
// Было 4*1024 (одна страница): musl укладывался, mlibc — нет
// (#PF на второй странице стека при инициализации).
pub const USER_STACK_SIZE: usize = 4 * 4096; // 4 страницы = 16 KB

/// Guard pages: одна незараплененная страница сверху и снизу стека.
/// При переполнении — #PF (stack overflow detected), а не silent corruption.
pub const STACK_GUARD_PAGES: usize = 1;

/// VGA text buffer (0xB8000) — kernel-страница, которую нужно замапить
/// в P4 процесса. При активной user CR3 обработчики прерываний
/// (#PF, #DF, syscall) выполняются с ЭТОЙ P4 и вызывают println!,
/// который пишет в VGA. Мапится с U/S=0 — ring 3 доступа не получит
/// (U/S проверяется на уровне P1, где стоит только PRESENT|WRITABLE).
pub const VGA_BUFFER_ADDR: u64 = 0xB8000;

/// Структура процесса.
#[derive(Clone, Copy)]
pub struct Process {
    /// Физический адрес P4 таблицы процесса.
    pub p4_phys: u64,
    /// Точка входа (виртуальный адрес в user space).
    pub entry_point: u64,
    /// Вершина стека пользователя (виртуальный адрес).
    pub stack_top: u64,
    /// PID в менеджере процессов (0 — процесс не зарегистрирован).
    pub pid: usize,
}

/// Создаёт новый процесс с заданным кодом.
///
/// # Аргументы
/// - `code` — байты пользовательского кода (будут скопированы в user space)
/// - `entry_offset` — смещение точки входа от начала кода
///
/// # Возвращает
/// Структуру Process или сообщение об ошибке.
///
/// # Что делает
/// 1. Создаёт новую P4 (create_user_p4): копия higher-half kernel
///    маппингов (256-511), нижняя половина — чистая (user space)
/// 2. Мапит VGA buffer (0xB8000) с U/S=0 — для println из обработчиков
/// 3. Выделяет физические фреймы для кода и стека
/// 4. Мапит код в USER_CODE_BASE с PRESENT | USER_ACCESSIBLE
/// 5. Мапит стек ниже USER_STACK_TOP с PRESENT | WRITABLE | USER_ACCESSIBLE
/// 6. Копирует код в выделенные фреймы через HHDM
pub fn create_process(code: &[u8], entry_offset: u64) -> Result<Process, &'static str> {
    // 1. Создаём изолированную P4 таблицу
    let p4_phys = paging::create_user_p4()?;

    // VGA text buffer: нужен обработчикам прерываний (#PF, #DF, syscall),
    // которые при активной user P4 вызывают println!. U/S=0 — ring 3
    // получить доступ к VGA не сможет (U/S проверяется на P1).
    paging::map_page_in_p4(
        p4_phys,
        VGA_BUFFER_ADDR,
        VGA_BUFFER_ADDR,
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
    )?;

    // 2. Выделяем и мапим страницы для кода
    // Сколько страниц нужно для кода
    let code_pages = (code.len() + 4095) / 4096;
    if code_pages == 0 {
        return Err("process: empty code");
    }

    let code_flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;

    for i in 0..code_pages {
        let phys = pmm::alloc_frame().ok_or("process: OOM for code page")?;
        let virt = USER_CODE_BASE + (i as u64) * 4096;
        paging::map_page_in_p4(p4_phys, virt, phys, code_flags)?;

        // Копируем код в физический фрейм через HHDM
        let hhdm = paging::hhdm_offset();
        unsafe {
            let dst = (phys + hhdm) as *mut u8;
            let src_start = i * 4096;
            let copy_len = if src_start + 4096 <= code.len() {
                4096
            } else {
                code.len() - src_start
            };
            core::ptr::copy_nonoverlapping(
                code.as_ptr().add(src_start),
                dst,
                copy_len,
            );
            // Остаток страницы заполняем нулями (padding)
            if copy_len < 4096 {
                core::ptr::write_bytes(dst.add(copy_len), 0, 4096 - copy_len);
            }
        }
    }

    // 3. Выделяем и мапим стек (растёт вниз от USER_STACK_TOP).
    // Guard page сверху (USER_STACK_TOP) — не мапим: при переполнении вверх → #PF.
    // Stack pages: от USER_STACK_TOP - 4K до USER_STACK_TOP - (stack_pages+1)*4K.
    // Guard page снизу: USER_STACK_TOP - (stack_pages+2)*4K — не мапим.
    let stack_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
    let stack_pages = USER_STACK_SIZE / 4096;

    // Верхний guard page: НЕ мапим (по адресу USER_STACK_TOP)
    // Это предотвращает переполнение стека вверх (push за пределами stack_top).

    // Мапим stack_pages страниц стека
    for i in 0..stack_pages {
        let phys = pmm::alloc_frame().ok_or("process: OOM for stack page")?;
        // Стек растёт вниз: верхняя страница у USER_STACK_TOP - 4K,
        // следующая ниже и т.д.
        let virt = USER_STACK_TOP - ((i + 1) as u64) * 4096;
        paging::map_page_in_p4(p4_phys, virt, phys, stack_flags)?;
    }

    // Нижний guard page: НЕ мапим (по адресу USER_STACK_TOP - (stack_pages+1)*4096)
    // Это предотвращает переполнение стека вниз (буферное переполнение).

    let entry_point = USER_CODE_BASE + entry_offset;

    // Копирование user-маппингов в kernel P4 не нужно: переход в ring 3
    // выполняет планировщик (timer_schedule_rust) — он переключает CR3
    // на P4 процесса ДО iretq. Раньше здесь копировались P4-записи для
    // user_mode_entry, но эта функция удалена.
    //
    // ВАЖНО: copy_user_mapping_to_kernel нельзя вызывать из syscall:
    // Cr3::read() там возвращает P4 ТЕКУЩЕГО процесса, и запись уходит
    // не в kernel P4, а в user P4 вызывающего — его маппинги ломаются.

    println!(
        "Process created: P4=0x{:016x}, entry=0x{:016x}, stack_top=0x{:016x}",
        p4_phys, entry_point, USER_STACK_TOP
    );

    Ok(Process {
        p4_phys,
        entry_point,
        stack_top: USER_STACK_TOP,
        pid: 0,
    })
}

/// НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): построение начального
/// стека процесса (argc/argv/envp/auxv).
///
/// Формат — Linux x86_64 System V ABI, его читают musl (`__init_libc`)
/// и mlibc:
///
/// ```text
///   RSP + 0        : argc
///   RSP + 8        : argv[0] ... argv[argc-1], NULL
///   ...            : envp[0] ... NULL
///   ...            : auxv: (type, value) ..., AT_NULL, 0
///   выше           : строки (argv[0], AT_EXECFN), 16 байт AT_RANDOM
/// ```
///
/// Без auxv musl падает: `__init_libc` читает AT_PHDR/AT_PHNUM/
/// AT_PHENT/AT_PAGESZ/AT_RANDOM/AT_EXECFN.
///
/// Безопасность (п.12): все записи идут через `write_user_bytes`,
/// который транслирует КАЖДУЮ страницу через `translate_in_p4` и
/// проверяет границы; переполнение стека ловится по нижней границе.
mod stack_build {
    use super::USER_STACK_TOP;

    /// Значения auxv (Linux x86_64).
    const AT_NULL: u64 = 0;
    const AT_PHDR: u64 = 3;
    const AT_PHENT: u64 = 4;
    const AT_PHNUM: u64 = 5;
    const AT_PAGESZ: u64 = 6;
    const AT_BASE: u64 = 7;
    const AT_ENTRY: u64 = 9;
    const AT_UID: u64 = 11;
    const AT_EUID: u64 = 12;
    const AT_GID: u64 = 13;
    const AT_EGID: u64 = 14;
    const AT_HWCAP: u64 = 16;
    const AT_RANDOM: u64 = 25;
    const AT_EXECFN: u64 = 31;
    const AT_SECURE: u64 = 23;

    /// Нижняя граница стека (первая замапленная страница).
    const STACK_LOW: u64 = USER_STACK_TOP - super::USER_STACK_SIZE as u64;

    /// Записывает байты в user-память процесса по виртуальному адресу.
    ///
    /// Транслирует каждую страницу отдельно: запись может пересекать
    /// границу страниц (AT_RANDOM/строки). Возвращает false, если
    /// диапазон выходит за стек или страница не замаплена.
    fn write_user_bytes(p4_phys: u64, virt: u64, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let end = match virt.checked_add(data.len() as u64) {
            Some(e) => e,
            None => return false,
        };
        if virt < STACK_LOW || end > USER_STACK_TOP {
            return false;
        }
        let hhdm = crate::paging::hhdm_offset();
        let mut written = 0usize;
        while written < data.len() {
            let cur = virt + written as u64;
            let page = cur & !0xFFF;
            let off = (cur - page) as usize;
            let phys = match crate::paging::translate_in_p4(p4_phys, page) {
                Some(p) => p,
                None => return false,
            };
            let chunk = (4096 - off).min(data.len() - written);
            // SAFETY: phys — физический адрес замапленной страницы,
            // полученный из page table процесса; HHDM отображает всю
            // физическую память. chunk не выходит за границу страницы.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    data.as_ptr().add(written),
                    (phys + hhdm + off as u64) as *mut u8,
                    chunk,
                );
            }
            written += chunk;
        }
        true
    }

    /// Пишет u64 на стек (с проверкой через write_user_bytes).
    fn push_u64(p4_phys: u64, rsp: &mut u64, value: u64) -> bool {
        *rsp = match rsp.checked_sub(8) {
            Some(v) => v,
            None => return false,
        };
        write_user_bytes(p4_phys, *rsp, &value.to_le_bytes())
    }

    /// Строит начальный стек процесса.
    ///
    /// `argv0` — имя программы (например, "/bin/hello_musl.elf").
    /// Возвращает RSP для входа в `_start` либо None при ошибке.
    pub fn build(
        p4_phys: u64,
        argv0: &str,
        phdr_addr: u64,
        phnum: u16,
        phentsize: u16,
        entry: u64,
    ) -> Option<u64> {
        let mut rsp = USER_STACK_TOP;

        // 1. Строка argv[0] + NUL.
        let mut name = [0u8; 96];
        let n = argv0.len().min(name.len() - 1);
        name[..n].copy_from_slice(&argv0.as_bytes()[..n]);
        rsp = rsp.checked_sub((n + 1) as u64)?;
        if !write_user_bytes(p4_phys, rsp, &name[..n + 1]) {
            return None;
        }
        let argv0_addr = rsp;

        // 2. AT_RANDOM: 16 байт. Источник — TIMER_TICKS и адрес стека;
        //    криптостойкость не требуется (это canary для SSP), но
        //    нули сделали бы защиту бесполезной.
        let ticks = crate::interrupts::TIMER_TICKS
            .load(core::sync::atomic::Ordering::Relaxed);
        let mut rnd = [0u8; 16];
        let seed = (ticks as u64) ^ p4_phys.rotate_left(17) ^ entry;
        for (i, b) in rnd.iter_mut().enumerate() {
            *b = ((seed >> ((i % 8) * 8)) as u8) ^ (i as u8).wrapping_mul(31);
        }
        rsp = rsp.checked_sub(16)?;
        if !write_user_bytes(p4_phys, rsp, &rnd) {
            return None;
        }
        let random_addr = rsp;

        // 3. Выравнивание: на входе в _start RSP % 16 == 0.
        rsp &= !0xF;

        // 4. auxv в обратном порядке (стек растёт вниз), затем AT_NULL.
        let auxv: [(u64, u64); 14] = [
            (AT_NULL, 0),
            (AT_EXECFN, argv0_addr),
            (AT_SECURE, 0),
            (AT_RANDOM, random_addr),
            (AT_HWCAP, 0),
            (AT_EGID, 0),
            (AT_GID, 0),
            (AT_EUID, 0),
            (AT_UID, 0),
            (AT_ENTRY, entry),
            (AT_BASE, 0),
            (AT_PAGESZ, 4096),
            (AT_PHENT, phentsize as u64),
            (AT_PHNUM, phnum as u64),
        ];
        for (t, v) in auxv.iter() {
            if !push_u64(p4_phys, &mut rsp, *v) {
                return None;
            }
            if !push_u64(p4_phys, &mut rsp, *t) {
                return None;
            }
        }
        // AT_PHDR — первым в массиве выше, добавляем отдельно, чтобы
        // не путать порядок: пары идут (type, value) от высоких адресов.
        if !push_u64(p4_phys, &mut rsp, phdr_addr) {
            return None;
        }
        if !push_u64(p4_phys, &mut rsp, AT_PHDR) {
            return None;
        }

        // 5. envp: пустой (NULL-терминатор).
        if !push_u64(p4_phys, &mut rsp, 0) {
            return None;
        }
        // 6. argv: [argv0, NULL] — пушим в обратном порядке.
        if !push_u64(p4_phys, &mut rsp, 0) {
            return None;
        }
        if !push_u64(p4_phys, &mut rsp, argv0_addr) {
            return None;
        }
        // 7. argc = 1.
        if !push_u64(p4_phys, &mut rsp, 1) {
            return None;
        }

        Some(rsp)
    }
}

/// Создаёт новый процесс из ELF64-файла.
///
/// # Аргументы
/// - `elf_bytes` — сырые байты ELF64 (ET_EXEC, x86_64), например из
///   `include_bytes!` встроенного в ядро файла.
///
/// # Что делает
/// 1. Создаёт новую P4 (create_user_p4) с копией всех kernel-маппингов
/// 2. Загружает PT_LOAD сегменты через elf::load_elf (PMM + paging + копия данных)
/// 3. Выделяет и мапит пользовательский стек (USER_STACK_SIZE страниц)
/// 4. Возвращает Process с entry_point из ELF header (e_entry)
///
/// В отличие от create_process (сырые байты кода по фиксированному
/// USER_CODE_BASE), здесь виртуальные адреса сегментов берутся из самого
/// ELF — процесс может загрузиться по любому адресу, заданному линкером.
pub fn create_elf_process(elf_bytes: &[u8]) -> Result<Process, &'static str> {
    create_elf_process_named(elf_bytes, "")
}

/// НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): вариант с именем
/// программы для argv[0]/AT_EXECFN.
pub fn create_elf_process_named(
    elf_bytes: &[u8],
    name: &str,
) -> Result<Process, &'static str> {
    // 1. Создаём изолированную P4 таблицу
    let p4_phys = paging::create_user_p4()?;

    // VGA text buffer: нужен обработчикам прерываний при активной user P4
    // (см. комментарий в create_process). U/S=0 — ring 3 не получит доступ.
    paging::map_page_in_p4(
        p4_phys,
        VGA_BUFFER_ADDR,
        VGA_BUFFER_ADDR,
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
    )?;

    // 2. Загружаем сегменты ELF в адресное пространство процесса
    let load_result = crate::elf::load_elf(elf_bytes, p4_phys)?;

    // Копирование ELF-страниц в kernel P4 не требуется: CR3 переключается
    // планировщиком до iretq (см. комментарий в create_process). Вызов
    // copy_user_mapping_to_kernel из syscall испортил бы P4 вызывающего
    // процесса: Cr3::read() возвращает его user P4, а не kernel P4.

    // 3. Выделяем и мапим стек (растёт вниз от USER_STACK_TOP).
    // Guard page сверху (USER_STACK_TOP) — не мапим: при переполнении → #PF.
    // Guard page снизу — не мапим.
    let stack_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
    let stack_pages = USER_STACK_SIZE / 4096;

    // Мапим stack_pages страниц стека (без guard pages — они НЕ мапятся)
    for i in 0..stack_pages {
        let phys = pmm::alloc_frame().ok_or("create_elf_process: OOM for stack page")?;
        // Стек растёт вниз: верхняя страница у USER_STACK_TOP - 4K,
        // следующая ниже и т.д.
        let virt = USER_STACK_TOP - ((i + 1) as u64) * 4096;
        paging::map_page_in_p4(p4_phys, virt, phys, stack_flags)?;
    }

    // Guard pages НЕ мапятся:
    // - Верхний: USER_STACK_TOP (не мапим)
    // - Нижний: USER_STACK_TOP - (stack_pages+1)*4096 (не мапим)
    // При переполнении стека → #PF → можно поймать и обработать.

    // НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): начальный стек
    // с argc/argv/envp/auxv — обязателен для musl и mlibc.
    // AT_PHDR указывает на таблицу program headers в адресном
    // пространстве процесса: load_bias + e_phoff.
    let phdr_addr = load_result.load_bias.wrapping_add(load_result.phoff);
    let rsp = stack_build::build(
        p4_phys,
        if name.is_empty() { "program" } else { name },
        phdr_addr,
        load_result.phnum,
        load_result.phentsize,
        load_result.entry_point,
    )
    .ok_or("create_elf_process: failed to build initial stack")?;

    println!(
        "ELF process created: P4=0x{:016x}, entry=0x{:016x}, rsp=0x{:016x}",
        p4_phys, load_result.entry_point, rsp
    );

    // Регистрируем процесс в менеджере процессов (для вытесняющего
    // планировщика). PID присваивается менеджером. Если менеджер
    // переполнен — процесс всё равно создаётся, но не планируется.
    let mut pid = 0usize;
    match crate::process_manager::spawn(
        "elf",
        p4_phys,
        load_result.entry_point,
        rsp,
    ) {
        Ok(new_pid) => {
            pid = new_pid;
            // Инициализируем fd-таблицу (stdin/stdout/stderr) и
            // состояние памяти (brk/mmap) нового процесса.
            crate::syscall::fd::init_process(new_pid);
            crate::syscall::mem::init_process(new_pid);
            println!("  Registered in process manager: PID={}", new_pid);
        }
        Err(e) => {
            println!("  WARNING: process manager full: {}", e);
        }
    }

    Ok(Process {
        p4_phys,
        entry_point: load_result.entry_point,
        stack_top: rsp,
        pid,
    })
}

/// Загружает программу из VFS по пути и создаёт процесс.
///
/// Читает ELF-файл из initrd (см. fs_initrd.rs), затем создаёт
/// процесс через create_elf_process. Это позволяет shell запускать
/// программы по имени (run hello.elf) вместо жёстко зашитых
/// include_bytes в tests.rs.
pub fn load_program_from_fs(path: &str) -> Result<Process, &'static str> {
    let data = crate::fs::read_file(path)
        .ok_or("fs: file not found")?;
    if data.is_empty() {
        return Err("fs: empty file");
    }
    create_elf_process_named(&data, path)
}

/// Запускает процесс: переключает адресное пространство и переходит в ring 3.
///
/// Это высокоуровневая обёртка над enter_ring3:
/// 1. Переключает CR3 на P4 процесса
/// 2. Вызывает enter_ring3(entry_point, stack_top)
///
/// После возврата из user mode (через прерывание) нужно восстановить
/// kernel CR3 — это будет в обработчике syscall.
///
/// ВАЖНО: P4 процесса содержит higher-half kernel-маппинги (256-511:
/// ядро, HHDM, framebuffer) + VGA buffer (0xB8000, U/S=0). Поэтому после
/// переключения CR3 kernel-функции (println!, VGA-вывод) работают
/// корректно, а ring 3 изолирован в чистой lower-half (user space).
///
/// Порядок выполнения:
/// 1. run_process формирует IRETQ-фрейм на kernel-стеке
/// 2. iretq → user_mode_entry (с kernel CS/SS, kernel CR3)
/// 3. user_mode_entry переключает CR3 на user P4
/// 4. user_mode_entry формирует новый IRETQ-фрейм с USER CS/SS
/// 5. iretq → user code (с USER CS/SS, user CR3)
/// Готовит процесс к запуску в ring 3 и возвращает управление в shell.
///
/// Процесс уже зарегистрирован в менеджере (spawn в create_*_process)
/// в состоянии Ready. Реальный переход в user mode выполняет таймер:
/// shell возвращается в цикл, входит в idle (sti; hlt), выставляет
/// SHELL_IDLE, и timer_schedule_rust переключается на процесс, сохранив
/// idle-контекст ядра. Возврат из процесса (exit/block) идёт через
/// take_idle_context — в ту же точку shell, без повторного вызова
/// shell() и без роста стека.
///
/// Раньше здесь был прямой iretq в user_mode_entry. При завершении
/// процесса управление возвращалось через kernel_return_to_shell,
/// который заново вызывал shell() с RSP на вершине KERNEL_RETURN_STACK.
/// Это давало рекурсию shell() и падение на границе стека (#DF).
pub fn run_process(proc: &Process) {
    println!("Scheduling ring 3 at entry 0x{:016x}...", proc.entry_point);

    // Диагностика маппингов в P4 процесса:
    // код, VGA и верхняя страница стека должны быть замаплены.
    let code_map = paging::check_mapping_in_p4(proc.p4_phys, proc.entry_point);
    let vga_map = paging::check_mapping_in_p4(proc.p4_phys, VGA_BUFFER_ADDR);
    let stack_map = paging::check_mapping_in_p4(proc.p4_phys, proc.stack_top - 8);
    println!(
        "  check_map: code=0x{:x?}, vga=0x{:x?}, stack=0x{:x?}",
        code_map, vga_map, stack_map
    );

    println!("  process will start from scheduler idle (PID registered)");
}

/// Восстанавливает kernel CR3 после возврата из user mode.
/// Вызывается из обработчика syscall/int при возврате в kernel mode.
/// Сейчас используется в syscall_handler (interrupts.rs).
pub fn restore_kernel_cr3() {
    let kernel_p4 = paging::kernel_p4_phys();
    if kernel_p4 != 0 {
        unsafe {
            let frame = PhysFrame::containing_address(x86_64::PhysAddr::new(kernel_p4));
            Cr3::write(frame, Cr3Flags::empty());
        }
    }
}
