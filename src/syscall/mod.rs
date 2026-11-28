//! Системные вызовы Malinka — единый диспетчер.
//!
//! # ABI (зафиксировано, не менять без обновления таблицы)
//!
//! - **Вектор**: `int 0x80`, DPL=3 (доступен из ring 3).
//! - **Номер вызова**: `rax`.
//! - **Аргументы**: `rdi, rsi, rdx, r10, r8, r9` (a0..a5) — как в
//!   SysV ABI / Linux x86_64. `rcx` и `r11` не используются: `int 0x80`
//!   их не затирает, но соглашение оставлено Linux-совместимым, чтобы
//!   user-space код переносился без правок.
//! - **Возврат**: `rax`; неотрицательное значение — успех,
//!   отрицательное `-errno` — ошибка (см. `errno`).
//! - **Память user-space**: только через `copy_from_user` /
//!   `copy_to_user` + `user_range_valid`; прямое разыменование
//!   user-указателей в ядре запрещено (п.12).
//!
//! # Таблица номеров
//!
//! | № | Имя | Аргументы (a0..) | Возврат |
//! |---|-----|------------------|---------|
//! | 0 | read | fd, buf, count | bytes / -errno |
//! | 1 | write | fd, buf, count | bytes / -errno |
//! | 2 | open | path, flags, mode | fd / -errno |
//! | 3 | close | fd | 0 / -errno |
//! | 4 | stat | path, statbuf | 0 / -errno |
//! | 5 | fstat | fd, statbuf | 0 / -errno |
//! | 7 | poll | fds, nfds, timeout(0) | ready / -errno |
//! | 8 | lseek | fd, offset, whence | pos / -errno |
//! | 9 | mmap | addr, len, prot, flags | addr / -errno |
//! | 11 | munmap | addr, len | 0 / -errno |
//! | 12 | brk | addr | new_brk / -errno |
//! | 16 | ioctl | fd, req, arg | 0 / -errno |
//! | 17 | pread64 | fd, buf, count, off | bytes / -errno |
//! | 18 | pwrite64 | fd, buf, count, off | bytes / -errno |
//! | 24 | yield | — | 0 |
//! | 35 | nanosleep | req, rem | 0 / -errno |
//! | 39 | getpid | — | pid |
//! | 40 | ipc_send | pid, buf, len | 0 / -errno |
//! | 41 | ipc_recv | buf, len | bytes / -errno |
//! | 42 | irq_wait | irq | 0 / -errno |
//! | 43 | io_in | port, width | value / -errno |
//! | 44 | irq_claim | irq | 0 / -errno |
//! | 57 | fork | — | -ENOSYS (не реализован) |
//! | 59 | execve | path, argv, envp | не возвращается |
//! | 60 | exit | code | не возвращается |
//! | 61 | wait4 | pid, status, options | pid / 0 / -errno |
//! | 62 | kill | pid | 0 / -errno |
//! | 63 | uname | buf | 0 / -errno |
//! | 78 | getdents | fd, buf, count | bytes / -errno |
//! | 79 | getcwd | buf, size | len / -errno |
//! | 80 | chdir | path | 0 / -errno |
//! | 102 | getuid | — | 0 |
//! | 104 | getgid | — | 0 |
//! | 110 | getppid | — | ppid |
//! | 186 | gettid | — | tid |
//! | 201 | time | — | seconds |
//! | 217 | getdents64 | fd, buf, count | bytes / -errno |
//! | 228 | clock_gettime | clock, timespec | 0 / -errno |
//! | 257 | openat | dirfd, path, flags, mode | fd / -errno |
//! | 262 | newfstatat | dirfd, path, statbuf, flags | 0 / -errno |
//! | 318 | getrandom | buf, len | bytes / -errno |
//! | 1000 | spawn | path | pid / -errno (Malinka) |
//! | 1001 | kupdate | buf, len | 0 / -errno (Malinka) |
//!
//! # Архитектура
//! - `SyscallArgs` — 6 аргументов в регистрах (rdi, rsi, rdx, r10, r8, r9);
//! - `SyscallContext` — доступ к регистрам, IRET-фрейму и возможность
//!   заблокировать/переключить текущий процесс;
//! - `dispatch()` — таблица номеров → обработчики;
//! - каждый подмодуль отвечает за свою группу вызовов.
//!
//! Соглашение о возврате: неотрицательное значение — успех,
//! отрицательное `-errno` — ошибка (см. `errno`).

pub mod console;
pub mod errno;
pub mod fd;
pub mod fs;
pub mod ioctl;
pub mod mem;
pub mod poll;
pub mod proc;
pub mod time;
// Обновление ядра.
pub mod update;

use crate::interrupts::SyscallRegisters;
use crate::process_manager::WaitKind;
use x86_64::structures::idt::InterruptStackFrame;

// ── Номера системных вызовов (Linux x86_64-совместимые) ──────────────

pub const SYS_READ: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_OPEN: u64 = 2;
pub const SYS_CLOSE: u64 = 3;
pub const SYS_STAT: u64 = 4;
pub const SYS_FSTAT: u64 = 5;
pub const SYS_LSEEK: u64 = 8;
pub const SYS_MMAP: u64 = 9;
/// Смена прав страниц (RELRO у musl/mlibc).
pub const SYS_MPROTECT: u64 = 10;
pub const SYS_MUNMAP: u64 = 11;
pub const SYS_BRK: u64 = 12;
pub const SYS_IOCTL: u64 = 16;
pub const SYS_POLL: u64 = 7;
pub const SYS_PREAD64: u64 = 17;
pub const SYS_PWRITE64: u64 = 18;
/// writev для stdio.
pub const SYS_WRITEV: u64 = 20;
pub const SYS_YIELD: u64 = 24;
pub const SYS_NANOSLEEP: u64 = 35;
pub const SYS_GETPID: u64 = 39;
pub const SYS_IPC_SEND: u64 = 40;
pub const SYS_IPC_RECV: u64 = 41;
pub const SYS_IRQ_WAIT: u64 = 42;
pub const SYS_IO_IN: u64 = 43;
pub const SYS_IRQ_CLAIM: u64 = 44;
pub const SYS_FORK: u64 = 57;
pub const SYS_EXECVE: u64 = 59;
pub const SYS_EXIT: u64 = 60;
pub const SYS_WAIT4: u64 = 61;
pub const SYS_KILL: u64 = 62;
pub const SYS_UNAME: u64 = 63;
pub const SYS_GETDENTS: u64 = 78;
pub const SYS_GETCWD: u64 = 79;
pub const SYS_CHDIR: u64 = 80;
pub const SYS_GETUID: u64 = 102;
pub const SYS_GETGID: u64 = 104;
pub const SYS_GETPPID: u64 = 110;
pub const SYS_GETTID: u64 = 186;
/// TLS и потоки (musl).
pub const SYS_ARCH_PRCTL: u64 = 158;
pub const SYS_SET_TID_ADDRESS: u64 = 218;
pub const SYS_EXIT_GROUP: u64 = 231;
pub const SYS_TIME: u64 = 201;
pub const SYS_GETDENTS64: u64 = 217;
pub const SYS_CLOCK_GETTIME: u64 = 228;
pub const SYS_OPENAT: u64 = 257;
pub const SYS_NEWFSTATAT: u64 = 262;
pub const SYS_GETRANDOM: u64 = 318;
/// Собственный вызов Malinka: запуск ELF из VFS по пути.
pub const SYS_SPAWN: u64 = 1000;
/// Обновление ядра из буфера.
/// Аргументы: buf_addr (user), len. Возврат: 0 или -errno.
pub const SYS_KUPDATE: u64 = 1001;

/// Аргументы системного вызова.
#[derive(Clone, Copy)]
pub struct SyscallArgs {
    pub nr: u64,
    /// a1=rdi, a2=rsi, a3=rdx, a4=r10, a5=r8, a6=r9.
    pub a: [u64; 6],
}

impl SyscallArgs {
    /// Извлекает аргументы из сохранённых регистров.
    pub fn from_regs(regs: &SyscallRegisters) -> Self {
        Self {
            nr: regs.rax,
            a: [regs.rdi, regs.rsi, regs.rdx, regs.r10, regs.r8, regs.r9],
        }
    }

    #[inline]
    pub fn arg(&self, index: usize) -> u64 {
        self.a.get(index).copied().unwrap_or(0)
    }
}

/// Контекст выполнения системного вызова.
///
/// Даёт обработчикам доступ к регистрам (результат в rax) и IRET-фрейму,
/// а также возможность блокировки с переключением на другой процесс.
pub struct SyscallContext<'a> {
    pub regs: &'a mut SyscallRegisters,
    pub frame: &'a mut InterruptStackFrame,
    pub args: SyscallArgs,
    /// true, если контекст уже переключён на другой процесс/ядро.
    /// Диспетчер не должен перезаписывать rax после переключения.
    pub switched: bool,
}

impl<'a> SyscallContext<'a> {
    pub fn new(regs: &'a mut SyscallRegisters, frame: &'a mut InterruptStackFrame) -> Self {
        let args = SyscallArgs::from_regs(regs);
        Self {
            regs,
            frame,
            args,
            switched: false,
        }
    }

    /// Устанавливает результат системного вызова (если не было переключения).
    pub fn set_result(&mut self, value: i64) {
        if !self.switched {
            self.regs.rax = value as u64;
        }
    }

    /// Блокирует текущий процесс и переключается на следующий готовый.
    ///
    /// Возвращает true, если произошло переключение (контекст изменён),
    /// false — если готовых процессов нет и блокировка откатана.
    ///
    /// RIP для возобновления — на 2 байта назад (начало `int 0x80`):
    /// после пробуждения процесс повторит системный вызов и заново
    /// проверит условие (данные появились, ребёнок завершился и т.д.).
    pub fn block(&mut self, wait: WaitKind) -> bool {
        let gpr = [
            self.regs.rax, self.regs.rbx, self.regs.rcx, self.regs.rdx,
            self.regs.rsi, self.regs.rdi, self.regs.rbp,
            self.regs.r8, self.regs.r9, self.regs.r10, self.regs.r11,
            self.regs.r12, self.regs.r13, self.regs.r14, self.regs.r15,
        ];
        let rip = self.frame.instruction_pointer.as_u64();
        let rsp = self.frame.stack_pointer.as_u64();
        let cs = self.frame.code_segment.0 as u64;
        let ss = self.frame.stack_segment.0 as u64;
        let rflags = self.frame.cpu_flags.bits() as u64;

        match crate::process_manager::block_current_and_switch(
            &gpr, rip, rsp, cs, ss, rflags, wait,
        ) {
            Some((_idx, info)) => {
                crate::interrupts::apply_process_switch(self.regs, self.frame, &info);
                self.switched = true;
                true
            }
            None => false,
        }
    }

    /// Завершает текущий процесс и переключается на следующий.
    /// Возврата в user space этого процесса не будет.
    pub fn exit_current(&mut self, code: i64) {
        crate::process_manager::set_exit_code_and_wake_parent(code);
        match crate::process_manager::terminate_current() {
            Some(idx) => {
                let info = crate::process_manager::switch_to_next_after_exit(idx);
                crate::interrupts::apply_process_switch(self.regs, self.frame, &info);
            }
            None => {
                crate::interrupts::switch_to_kernel_shell(self.regs, self.frame);
            }
        }
        self.switched = true;
    }

    /// Добровольно отдаёт квант планировщику.
    pub fn yield_now(&mut self) {
        let gpr = [
            self.regs.rax, self.regs.rbx, self.regs.rcx, self.regs.rdx,
            self.regs.rsi, self.regs.rdi, self.regs.rbp,
            self.regs.r8, self.regs.r9, self.regs.r10, self.regs.r11,
            self.regs.r12, self.regs.r13, self.regs.r14, self.regs.r15,
        ];
        let rip = self.frame.instruction_pointer.as_u64();
        let rsp = self.frame.stack_pointer.as_u64();
        let cs = self.frame.code_segment.0 as u64;
        let ss = self.frame.stack_segment.0 as u64;
        let rflags = self.frame.cpu_flags.bits() as u64;

        if let Some((_idx, info)) =
            crate::process_manager::yield_current_and_switch(&gpr, rip, rsp, cs, ss, rflags)
        {
            crate::interrupts::apply_process_switch(self.regs, self.frame, &info);
            self.switched = true;
        }
    }
}

/// Единая точка входа для всех системных вызовов.
pub fn dispatch(ctx: &mut SyscallContext) {
    let result: i64 = match ctx.args.nr {
        SYS_READ => fs::sys_read(ctx),
        SYS_WRITE => fs::sys_write(ctx),
        // writev.
        SYS_WRITEV => fs::sys_writev(ctx),
        SYS_OPEN => fs::sys_open(ctx),
        SYS_OPENAT => fs::sys_openat(ctx),
        SYS_CLOSE => fs::sys_close(ctx),
        SYS_STAT => fs::sys_stat(ctx),
        SYS_NEWFSTATAT => fs::sys_newfstatat(ctx),
        SYS_FSTAT => fs::sys_fstat(ctx),
        SYS_LSEEK => fs::sys_lseek(ctx),
        SYS_GETDENTS => fs::sys_getdents(ctx),
        SYS_GETDENTS64 => fs::sys_getdents64(ctx),
        SYS_PREAD64 => fs::sys_pread64(ctx),
        SYS_PWRITE64 => fs::sys_pwrite64(ctx),

        SYS_MMAP => mem::sys_mmap(ctx),
        SYS_MPROTECT => mem::sys_mprotect(ctx),
        SYS_MUNMAP => mem::sys_munmap(ctx),
        SYS_BRK => mem::sys_brk(ctx),

        SYS_GETPID => proc::sys_getpid(ctx),
        SYS_GETPPID => proc::sys_getppid(ctx),
        SYS_GETTID => proc::sys_gettid(ctx),
        // musl-совместимость.
        SYS_ARCH_PRCTL => proc::sys_arch_prctl(ctx),
        SYS_SET_TID_ADDRESS => proc::sys_set_tid_address(ctx),
        SYS_EXIT_GROUP => {
            proc::sys_exit_group(ctx);
            0
        }
        SYS_EXIT => {
            proc::sys_exit(ctx);
            0
        }
        SYS_YIELD => {
            ctx.yield_now();
            0
        }
        SYS_SPAWN => proc::sys_spawn(ctx),
        // Обновление ядра.
        SYS_KUPDATE => update::sys_kupdate(ctx),
        SYS_EXECVE => proc::sys_execve(ctx),
        SYS_WAIT4 => proc::sys_wait4(ctx),
        SYS_KILL => proc::sys_kill(ctx),
        SYS_FORK => -errno::ENOSYS,

        SYS_IPC_SEND => proc::sys_ipc_send(ctx),
        SYS_IPC_RECV => proc::sys_ipc_recv(ctx),
        SYS_IRQ_WAIT => proc::sys_irq_wait(ctx),
        SYS_IRQ_CLAIM => proc::sys_irq_claim(ctx),
        SYS_IO_IN => proc::sys_io_in(ctx),

        SYS_IOCTL => ioctl::sys_ioctl(ctx),
        SYS_POLL => poll::sys_poll(ctx),
        SYS_CLOCK_GETTIME => time::sys_clock_gettime(ctx),
        SYS_NANOSLEEP => time::sys_nanosleep(ctx),
        SYS_TIME => time::sys_time(ctx),
        SYS_UNAME => time::sys_uname(ctx),
        SYS_GETRANDOM => time::sys_getrandom(ctx),

        SYS_GETUID => 0,
        SYS_GETGID => 0,
        SYS_GETCWD => fs::sys_getcwd(ctx),
        SYS_CHDIR => fs::sys_chdir(ctx),

        _ => -errno::ENOSYS,
    };

    ctx.set_result(result);
}
