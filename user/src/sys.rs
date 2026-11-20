//! Обёртки системных вызовов Malinka.
//!
//! Соглашение — как в Linux x86_64: номер в rax, аргументы в
//! rdi/rsi/rdx/r10/r8/r9, результат в rax. Ошибка — отрицательное
//! значение (`-errno`). Вход в ядро — `int 0x80`.

use core::arch::asm;

// ── Номера системных вызовов ────────────────────────────────────────

pub const SYS_READ: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_OPEN: u64 = 2;
pub const SYS_CLOSE: u64 = 3;
pub const SYS_LSEEK: u64 = 8;
pub const SYS_POLL: u64 = 7;
pub const SYS_IOCTL: u64 = 16;
pub const SYS_MMAP: u64 = 9;
pub const SYS_BRK: u64 = 12;
pub const SYS_GETPID: u64 = 39;
pub const SYS_YIELD: u64 = 24;
pub const SYS_EXIT: u64 = 60;
pub const SYS_WAIT4: u64 = 61;
pub const SYS_KILL: u64 = 62;
pub const SYS_GETDENTS64: u64 = 217;
/// Собственный вызов Malinka: запуск ELF из VFS.
pub const SYS_SPAWN: u64 = 1000;

// ── Флаги open ──────────────────────────────────────────────────────

pub const O_RDONLY: u64 = 0;

// ── Ошибки (errno) ─────────────────────────────────────────────────

pub const ECHILD: i64 = 10;

// ── Флаги wait4 ─────────────────────────────────────────────────────

/// Не блокироваться, если завершённого ребёнка нет (вернётся 0).
pub const WNOHANG: u64 = 1;

// ── ioctl ───────────────────────────────────────────────────────────

pub const TIOCGWINSZ: u64 = 0x5413;

/// Размер терминала (struct winsize).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WinSize {
    pub ws_row: u16,
    pub ws_col: u16,
    pub ws_xpixel: u16,
    pub ws_ypixel: u16,
}

impl WinSize {
    pub const fn zero() -> Self {
        Self {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }
    }
}

// ── poll ────────────────────────────────────────────────────────────

/// Событие: на дескрипторе есть данные для чтения.
pub const POLLIN: i16 = 0x0001;

/// Один элемент массива для `poll`.
///
/// Layout как в Linux x86_64: `int fd` + `short events` + `short
/// revents` = 8 байт, align 4. `packed` НЕ используется: он дал бы
/// align_of == 1 (не ABI Linux) и запретил бы ссылки на поля
/// packed-структуры (UB). Типы `i16` соответствуют C `short`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

// Инвариант ABI: layout совпадает с Linux struct pollfd.
const _: () = assert!(core::mem::size_of::<PollFd>() == 8);
const _: () = assert!(core::mem::align_of::<PollFd>() == 4);

impl PollFd {
    pub const fn new(fd: i32, events: i16) -> Self {
        Self {
            fd,
            events,
            revents: 0,
        }
    }
}

/// Опрос дескрипторов с явным timeout.
///
/// Возвращает число дескрипторов с готовыми событиями либо `-errno`.
///
/// ОГРАНИЧЕНИЕ ядра: поддерживается только `timeout == 0`
/// (неблокирующий опрос). При `timeout != 0` ядро возвращает `-ENOSYS`
/// — см. заголовок `src/syscall/poll.rs`.
pub fn poll_timeout(fds: &mut [PollFd], timeout: i32) -> i64 {
    if fds.is_empty() {
        return 0;
    }
    unsafe {
        // SAFETY: срез жив всё время вызова; ядро проверяет диапазон
        // через user_range_valid и работает через copy_*_user.
        syscall6(
            SYS_POLL,
            fds.as_mut_ptr() as u64,
            fds.len() as u64,
            timeout as u64,
            0,
            0,
            0,
        )
    }
}

/// Неблокирующий опрос (`timeout == 0`).
pub fn poll(fds: &mut [PollFd]) -> i64 {
    poll_timeout(fds, 0)
}

/// Есть ли данные на stdin (fd 0) прямо сейчас.
pub fn stdin_ready() -> bool {
    let mut fds = [PollFd::new(0, POLLIN)];
    poll(&mut fds) > 0 && (fds[0].revents & POLLIN) != 0
}

/// Завершает процесс по PID (`kill(pid, sig)`; сигнал ядро игнорирует).
pub fn kill(pid: i64) -> i64 {
    unsafe { syscall6(SYS_KILL, pid as u64, 0, 0, 0, 0, 0) }
}

// ── brk / mmap ───────────────────────────────────────────────────────

/// Запрашивает или получает текущий конец heap процесса.
///
/// `addr == 0` — возвращает текущий brk.
/// `addr > 0` — ядро расширяет heap до `addr` и возвращает новый brk
/// (или -ENOMEM при неудаче).
pub fn brk(addr: u64) -> i64 {
    unsafe { syscall6(SYS_BRK, addr, 0, 0, 0, 0, 0) }
}

/// Анонимный mmap (MAP_ANONYMOUS | MAP_PRIVATE, PROT_READ | PROT_WRITE).
///
/// Возвращает базовый адрес или -errno. Используется аллокатором
/// как fallback, когда brk не может расширить heap.
pub fn mmap_anon(len: u64) -> i64 {
    const PROT_READ: u64 = 1;
    const PROT_WRITE: u64 = 2;
    const MAP_PRIVATE: u64 = 0x02;
    const MAP_ANONYMOUS: u64 = 0x20;
    unsafe {
        syscall6(
            SYS_MMAP,
            0,
            len,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS,
            u64::MAX, // fd = -1 (анонимная память)
            0,
        )
    }
}

/// Сырой вызов с шестью аргументами.
///
/// # Safety
/// Ядро доверяет только указателям внутри user-пространства:
/// передавать адреса ядра или невалидную память нельзя.
#[inline(always)]
pub unsafe fn syscall6(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64) -> i64 {
    let mut ret: u64 = nr;
    asm!(
        "int 0x80",
        inlateout("rax") ret,
        in("rdi") a1,
        in("rsi") a2,
        in("rdx") a3,
        in("r10") a4,
        in("r8") a5,
        in("r9") a6,
        lateout("rcx") _,
        lateout("r11") _,
        options(nostack),
    );
    ret as i64
}

// ── Обёртки ─────────────────────────────────────────────────────────

pub fn read(fd: i64, buf: &mut [u8]) -> i64 {
    unsafe {
        syscall6(
            SYS_READ,
            fd as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
            0,
            0,
            0,
        )
    }
}

pub fn write(fd: i64, buf: &[u8]) -> i64 {
    unsafe {
        syscall6(
            SYS_WRITE,
            fd as u64,
            buf.as_ptr() as u64,
            buf.len() as u64,
            0,
            0,
            0,
        )
    }
}

/// Выводит строку в stdout. Ошибки игнорируются: в shell это
/// единственный канал связи с пользователем.
pub fn write_str(s: &str) {
    let _ = write(1, s.as_bytes());
}

pub fn write_byte(b: u8) {
    let _ = write(1, &[b]);
}

/// Открывает путь (C-строка формируется внутри, максимум 127 байт).
pub fn open(path: &str, flags: u64) -> i64 {
    let mut p = [0u8; 128];
    let n = path.len().min(127);
    p[..n].copy_from_slice(&path.as_bytes()[..n]);
    unsafe { syscall6(SYS_OPEN, p.as_ptr() as u64, flags, 0, 0, 0, 0) }
}

pub fn close(fd: i64) -> i64 {
    unsafe { syscall6(SYS_CLOSE, fd as u64, 0, 0, 0, 0, 0) }
}

pub fn lseek(fd: i64, offset: i64, whence: u64) -> i64 {
    unsafe { syscall6(SYS_LSEEK, fd as u64, offset as u64, whence, 0, 0, 0) }
}

pub fn getdents64(fd: i64, buf: &mut [u8]) -> i64 {
    unsafe {
        syscall6(
            SYS_GETDENTS64,
            fd as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
            0,
            0,
            0,
        )
    }
}

pub fn ioctl(fd: i64, request: u64, arg: &mut WinSize) -> i64 {
    unsafe {
        syscall6(
            SYS_IOCTL,
            fd as u64,
            request,
            arg as *mut WinSize as u64,
            0,
            0,
            0,
        )
    }
}

/// Размер терминала. `None` — ioctl не поддерживается.
pub fn winsize() -> Option<WinSize> {
    let mut ws = WinSize::zero();
    if ioctl(0, TIOCGWINSZ, &mut ws) < 0 {
        return None;
    }
    Some(ws)
}

pub fn getpid() -> i64 {
    unsafe { syscall6(SYS_GETPID, 0, 0, 0, 0, 0, 0) }
}

/// Добровольно отдаёт квант планировщику (SYS_YIELD = 24).
///
/// Используется в опрашивающих циклах (ожидание ребёнка с параллельным
/// контролем stdin), чтобы не сжигать CPU и не морить голодом другие
/// процессы.
pub fn yield_now() {
    unsafe {
        syscall6(SYS_YIELD, 0, 0, 0, 0, 0, 0);
    }
}

/// Запускает ELF из VFS. Возвращает PID ребёнка или `-errno`.
pub fn spawn(path: &str) -> i64 {
    let mut p = [0u8; 128];
    let n = path.len().min(127);
    p[..n].copy_from_slice(&path.as_bytes()[..n]);
    unsafe { syscall6(SYS_SPAWN, p.as_ptr() as u64, 0, 0, 0, 0, 0) }
}

/// Ожидает завершения ребёнка, записывает wait-статус.
///
/// `options` — биты WNOHANG. Возвращает PID ребёнка, 0 при WNOHANG
/// без готового ребёнка, либо `-errno`.
pub fn wait4(pid: i64, status: &mut i32, options: u64) -> i64 {
    unsafe {
        // SAFETY: статус передаётся ядру как указатель в наше адресное
        // пространство; ядро проверяет его через user_range_valid +
        // copy_to_user перед записью.
        syscall6(
            SYS_WAIT4,
            pid as u64,
            status as *mut i32 as u64,
            options,
            0,
            0,
            0,
        )
    }
}

/// Неблокирующая проверка: Some((pid, code)), если ребёнок завершился;
/// None — если ещё жив или ошибка (отличается по pid < 0 в сырой версии).
pub fn wait4_nowait(pid: i64) -> i64 {
    let mut status: i32 = 0;
    wait4(pid, &mut status, WNOHANG)
}

pub fn exit(code: i64) -> ! {
    unsafe {
        syscall6(SYS_EXIT, code as u64, 0, 0, 0, 0, 0);
    }
    loop {
        core::hint::spin_loop();
    }
}
