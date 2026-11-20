//! Poll для stdin/stdout (SYS_POLL = 7).
//!
//! ОГРАНИЧЕНИЕ: реализован ТОЛЬКО неблокирующий режим (timeout == 0).
//! При timeout != 0 syscall возвращает -ENOSYS, чтобы не создавать
//! ложного ожидания блокировки. Блокирующий poll требует
//! WaitKind::Poll и разбудки по таймеру — это задача этапа E (POSIX).
//! Фактически это `select`-опрос «есть ли данные прямо сейчас».
//!
//! Layout struct pollfd — как в Linux x86_64: `int fd` + `short events`
//! + `short revents` = 8 байт, align 4. `packed` НЕ используется:
//! он дал бы align_of == 1 (не ABI Linux) и запретил бы ссылки на
//! поля packed-структуры.

use crate::syscall::console;
use crate::syscall::{errno, SyscallContext};
use crate::usercopy::{copy_from_user, copy_to_user, user_range_valid};

/// Один элемент массива pollfd.
///
/// Типы событий — `i16`, как `short` в Linux C ABI. Флаги POLLIN/
/// POLLOUT не используют знаковый бит, поэтому i16 и u16 дают
/// одинаковый layout; i16 выбран, чтобы совпасть с C и с обёрткой
/// в `user/src/sys.rs`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

// Инвариант ABI: layout совпадает с Linux struct pollfd.
const _: () = assert!(core::mem::size_of::<PollFd>() == 8);
const _: () = assert!(core::mem::align_of::<PollFd>() == 4);

/// Флаги событий (Linux values).
const POLLIN: i16 = 0x0001;
const POLLERR: i16 = 0x0008;
const POLLNVAL: i16 = 0x0020;

/// Обработчик SYS_POLL.
///
/// Аргументы:
///   arg0 — указатель на массив pollfd в user space;
///   arg1 — nfds;
///   arg2 — timeout (int): поддерживается только 0.
pub fn sys_poll(ctx: &mut SyscallContext) -> i64 {
    let fds_addr = ctx.args.arg(0);
    let nfds = ctx.args.arg(1) as usize;
    // Linux: timeout — int (миллисекунды). -1 = бесконечно.
    let timeout = ctx.args.arg(2) as i32;

    if timeout != 0 {
        // Блокирующий poll не реализован — см. заголовок модуля.
        return -errno::ENOSYS;
    }

    if nfds == 0 {
        return 0;
    }

    // Проверка переполнения: nfds * size_of::<PollFd>().
    let total_size = match nfds.checked_mul(core::mem::size_of::<PollFd>()) {
        Some(n) => n,
        None => return -errno::ENOMEM,
    };

    // Ограничение на размер массива: не позволяем user задать
    // абсурдно большой nfds даже при валидном диапазоне.
    if total_size > 4096 {
        return -errno::EINVAL;
    }

    // Диапазон проверяется на запись: pollfd пишется revents.
    if !user_range_valid(fds_addr, total_size, true) {
        return -errno::EFAULT;
    }

    let mut found = 0i64;

    for i in 0..nfds {
        let elem_addr = fds_addr + i as u64 * core::mem::size_of::<PollFd>() as u64;
        let mut kpollfd = PollFd::default();

        if !copy_from_user(
            core::ptr::addr_of_mut!(kpollfd) as *mut u8,
            elem_addr,
            core::mem::size_of::<PollFd>(),
        ) {
            return -errno::EFAULT;
        }

        let mut revents: i16 = 0;

        match kpollfd.fd {
            0 => {
                // stdin: проверка без извлечения данных (poll не должен
                // «съедать» ввод, который потом прочитает read).
                if kpollfd.events & POLLIN != 0 && console::has_input() {
                    revents |= POLLIN;
                }
            }
            1 | 2 => {
                // stdout/stderr: POLLIN не поддерживается.
            }
            _ => {
                // Неизвестный fd.
                revents = POLLERR | POLLNVAL;
            }
        }

        kpollfd.revents = revents;
        if !copy_to_user(
            core::ptr::addr_of!(kpollfd) as *const u8,
            elem_addr,
            core::mem::size_of::<PollFd>(),
        ) {
            return -errno::EFAULT;
        }

        if revents != 0 {
            found += 1;
        }
    }

    found
}
