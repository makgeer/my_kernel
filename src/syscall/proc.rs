//! Процессные системные вызовы: exit/wait/spawn/kill, IPC и IRQ.

use alloc::string::String;
use x86_64::instructions::port::Port;

use crate::process_manager::{self, WaitKind};
use crate::syscall::{errno, SyscallContext};
use crate::usercopy::{copy_cstr_from_user, copy_from_user, copy_to_user, user_range_valid};

fn read_path(addr: u64) -> Option<String> {
    let mut buf = [0u8; 256];
    let len = copy_cstr_from_user(addr, &mut buf)?;
    if len == 0 {
        return None;
    }
    core::str::from_utf8(&buf[..len]).ok().map(String::from)
}

/// getpid().
pub fn sys_getpid(_ctx: &mut SyscallContext) -> i64 {
    process_manager::current_pid().unwrap_or(0) as i64
}

/// gettid() — в текущей модели поток = процесс.
pub fn sys_gettid(_ctx: &mut SyscallContext) -> i64 {
    process_manager::current_pid().unwrap_or(0) as i64
}

/// getppid().
pub fn sys_getppid(_ctx: &mut SyscallContext) -> i64 {
    process_manager::current_parent_pid().unwrap_or(0) as i64
}

/// exit(code).
pub fn sys_exit(ctx: &mut SyscallContext) {
    let code = ctx.args.arg(0) as i64;
    match process_manager::current_pid() {
        Some(pid) => crate::println!("  PID={} exit({})", pid, code),
        None => crate::println!("  exit({})", code),
    }
    ctx.exit_current(code);
}

/// spawn(path) — загружает ELF из VFS и создаёт процесс.
/// Возвращает PID нового процесса.
pub fn sys_spawn(ctx: &mut SyscallContext) -> i64 {
    let path = match read_path(ctx.args.arg(0)) {
        Some(p) => p,
        None => return -errno::EFAULT,
    };
    match crate::process::load_program_from_fs(&path) {
        Ok(proc) => proc.pid as i64,
        Err(e) => {
            crate::println!("  spawn: {} failed: {}", path, e);
            -errno::ENOEXEC
        }
    }
}

/// execve(path, argv, envp) — пока не поддерживается.
///
/// Полноценный exec требует заменить адресное пространство текущего
/// процесса и сформировать новый стек с argv/envp. Это следующий шаг
/// после стабилизации spawn/wait.
pub fn sys_execve(_ctx: &mut SyscallContext) -> i64 {
    -errno::ENOSYS
}

/// wait4(pid, status, options, rusage).
///
/// pid > 0 — ждать конкретного ребёнка; pid == -1 — любого.
/// options: WNOHANG (1) — не блокироваться, если ребёнка ещё нет.
/// Возвращает PID завершившегося ребёнка и записывает exit-код в status.
pub fn sys_wait4(ctx: &mut SyscallContext) -> i64 {
    let pid = ctx.args.arg(0) as i64;
    let status_addr = ctx.args.arg(1);
    // ABI wait4(pid, status, options, rusage): options — третий аргумент.
    let options = ctx.args.arg(2);

    let parent = process_manager::current_pid().unwrap_or(0);
    if parent == 0 {
        return -errno::ECHILD;
    }

    if let Some((child, code)) = process_manager::take_child_exit(parent, pid) {
        if status_addr != 0 {
            // Linux wait status: код завершения в старших 8 битах.
            let status = ((code as i32) & 0xFF) << 8;
            if !user_range_valid(status_addr, 4, true)
                || !copy_to_user(
                    &status as *const i32 as *const u8,
                    status_addr,
                    4,
                )
            {
                return -errno::EFAULT;
            }
        }
        return child as i64;
    }

    // Несуществующий ребёнок — ECHILD даже при WNOHANG.
    if pid > 0 && !process_manager::has_child(parent, pid) {
        return -errno::ECHILD;
    }

    // WNOHANG: завершённых детей нет — вернуть 0 без блокировки.
    if options & 1 != 0 {
        return 0;
    }

    if ctx.block(WaitKind::Child(pid)) {
        return 0;
    }

    -errno::EAGAIN
}

/// kill(pid, sig) — завершает процесс (signal игнорируется).
pub fn sys_kill(ctx: &mut SyscallContext) -> i64 {
    let pid = ctx.args.arg(0) as usize;
    if process_manager::terminate_by_pid(pid) {
        0
    } else {
        -errno::ESRCH
    }
}

/// ipc_send(pid, buf, len).
pub fn sys_ipc_send(ctx: &mut SyscallContext) -> i64 {
    let to_pid = ctx.args.arg(0) as usize;
    let buf_addr = ctx.args.arg(1);
    let len = (ctx.args.arg(2) as usize).min(process_manager::IPC_MSG_SIZE);
    let caller_pid = process_manager::current_pid().unwrap_or(0);

    let mut kbuf = [0u8; process_manager::IPC_MSG_SIZE];
    if len > 0 && !copy_from_user(kbuf.as_mut_ptr(), buf_addr, len) {
        return -errno::EFAULT;
    }

    if to_pid == 0 {
        // Канал ввода: только владелец IRQ1/IRQ4 может поставлять
        // нажатия в консоль (иначе любой процесс подделает ввод shell).
        let allowed = process_manager::irq_owner(1) == Some(caller_pid)
            || process_manager::irq_owner(4) == Some(caller_pid);
        if !allowed {
            return -errno::EPERM;
        }
        crate::interrupts::console_receive(&kbuf[..len]);
        process_manager::IPC_SENT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        return 0;
    }

    if to_pid == 1 {
        // Канал вывода: только процесс-драйвер (владеет IRQ).
        let is_driver = (0..16u8).any(|irq| process_manager::irq_owner(irq) == Some(caller_pid));
        if !is_driver {
            return -errno::EPERM;
        }
        crate::interrupts::console_output(&kbuf[..len]);
        process_manager::IPC_SENT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        return 0;
    }

    let res = process_manager::ipc_send(to_pid, &kbuf[..len]);
    if res == process_manager::IPC_FULL {
        if ctx.block(WaitKind::IpcSend(to_pid)) {
            return 0;
        }
        return -errno::EAGAIN;
    }
    if res != 0 {
        return -errno::ESRCH;
    }
    0
}

/// ipc_recv(buf, len).
///
/// Возвращает PID отправителя; длина сообщения — в rdx.
pub fn sys_ipc_recv(ctx: &mut SyscallContext) -> i64 {
    let buf_addr = ctx.args.arg(0);
    let len = ctx.args.arg(1) as usize;

    if !user_range_valid(buf_addr, len.min(process_manager::IPC_MSG_SIZE), true) {
        return -errno::EFAULT;
    }

    let mut kbuf = [0u8; process_manager::IPC_MSG_SIZE];
    if let Some((from_pid, n)) = process_manager::ipc_recv(&mut kbuf) {
        let copy_len = n.min(len);
        if !copy_to_user(kbuf.as_ptr(), buf_addr, copy_len) {
            return -errno::EFAULT;
        }
        ctx.regs.rdx = copy_len as u64;
        return from_pid as i64;
    }

    if ctx.block(WaitKind::IpcRecv) {
        return 0;
    }
    -errno::EAGAIN
}

/// irq_wait(irq) — блокирующее ожидание аппаратного прерывания.
pub fn sys_irq_wait(ctx: &mut SyscallContext) -> i64 {
    let irq = ctx.args.arg(0) as u8;
    if irq >= 16 {
        return -errno::EINVAL;
    }
    if process_manager::irq_try_consume(irq) {
        return 0;
    }
    if ctx.block(WaitKind::Irq(irq)) {
        return 0;
    }
    -errno::EAGAIN
}

/// irq_claim(irq) — заявить владение IRQ.
pub fn sys_irq_claim(ctx: &mut SyscallContext) -> i64 {
    let irq = ctx.args.arg(0) as u8;
    let pid = process_manager::current_pid().unwrap_or(0);
    if process_manager::claim_irq(irq, pid) {
        crate::println!("  irq_claim: IRQ{} -> PID={}", irq, pid);
        0
    } else {
        -errno::EPERM
    }
}

/// io_in(port) — чтение 8-битного порта (только для драйверов).
pub fn sys_io_in(ctx: &mut SyscallContext) -> i64 {
    let port = ctx.args.arg(0) as u16;
    let pid = process_manager::current_pid().unwrap_or(0);

    let is_driver = (0..16u8).any(|irq| process_manager::irq_owner(irq) == Some(pid));
    if !is_driver || !crate::interrupts::port_allowed(port) {
        return -errno::EPERM;
    }
    let value = unsafe { Port::<u8>::new(port).read() };
    value as i64
}
