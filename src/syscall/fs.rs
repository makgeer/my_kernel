//! Файловые системные вызовы: open/close/read/write/lseek/stat/getdents.
//!
//! Все пути и буферы приходят из user space и проверяются через
//! `crate::usercopy`. Данные файлов копируются в `Vec<u8>` при open,
//! поэтому дальнейшие read/write не зависят от состояния VFS.

use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::FsNodeType;
use crate::syscall::fd::{self, FdEntry, FdKind, OpenFile};
use crate::syscall::{console, errno, SyscallContext};
use crate::usercopy::{
    copy_cstr_from_user, copy_from_user, copy_to_user, user_range_valid,
};

// ── Флаги open ───────────────────────────────────────────────────────

pub const O_RDONLY: u32 = 0;
pub const O_WRONLY: u32 = 1;
pub const O_RDWR: u32 = 2;
pub const O_CREAT: u32 = 0x40;
pub const O_TRUNC: u32 = 0x200;
pub const O_APPEND: u32 = 0x400;
pub const O_DIRECTORY: u32 = 0x10000;

// ── whence для lseek ─────────────────────────────────────────────────

pub const SEEK_SET: u64 = 0;
pub const SEEK_CUR: u64 = 1;
pub const SEEK_END: u64 = 2;

// ── Режимы файлов (st_mode) ──────────────────────────────────────────

const S_IFREG: u32 = 0o100000;
const S_IFDIR: u32 = 0o040000;
const S_IFCHR: u32 = 0o020000;
const S_IRUSR: u32 = 0o400;
const S_IWUSR: u32 = 0o200;
const S_IXUSR: u32 = 0o100;
const S_IRGRP: u32 = 0o040;
const S_IROTH: u32 = 0o004;

/// Структура stat (layout Linux x86_64, 144 байта).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Stat {
    pub st_dev: u64,
    pub st_ino: u64,
    pub st_nlink: u64,
    pub st_mode: u32,
    pub st_uid: u32,
    pub st_gid: u32,
    pub __pad0: u32,
    pub st_rdev: u64,
    pub st_size: i64,
    pub st_blksize: i64,
    pub st_blocks: i64,
    pub st_atime: i64,
    pub st_atime_nsec: i64,
    pub st_mtime: i64,
    pub st_mtime_nsec: i64,
    pub st_ctime: i64,
    pub st_ctime_nsec: i64,
    pub __reserved: [i64; 3],
}

impl Stat {
    const fn zero() -> Self {
        Self {
            st_dev: 0,
            st_ino: 0,
            st_nlink: 1,
            st_mode: 0,
            st_uid: 0,
            st_gid: 0,
            __pad0: 0,
            st_rdev: 0,
            st_size: 0,
            st_blksize: 512,
            st_blocks: 0,
            st_atime: 0,
            st_atime_nsec: 0,
            st_mtime: 0,
            st_mtime_nsec: 0,
            st_ctime: 0,
            st_ctime_nsec: 0,
            __reserved: [0; 3],
        }
    }

    fn file(size: usize) -> Self {
        let mut st = Self::zero();
        st.st_mode = S_IFREG | S_IRUSR | S_IWUSR | S_IRGRP | S_IROTH;
        st.st_size = size as i64;
        st.st_blocks = ((size + 511) / 512) as i64;
        st
    }

    fn dir() -> Self {
        let mut st = Self::zero();
        st.st_mode = S_IFDIR | S_IRUSR | S_IWUSR | S_IXUSR | S_IRGRP | S_IROTH;
        st
    }

    fn chardev() -> Self {
        let mut st = Self::zero();
        st.st_mode = S_IFCHR | S_IRUSR | S_IWUSR;
        st
    }
}

/// Копирует структуру в user space.
fn write_struct<T: Copy>(value: &T, addr: u64) -> bool {
    let size = core::mem::size_of::<T>();
    if !user_range_valid(addr, size, true) {
        return false;
    }
    copy_to_user(value as *const T as *const u8, addr, size)
}

/// Читает путь из user space.
fn read_path(addr: u64) -> Option<String> {
    let mut buf = [0u8; 256];
    let len = copy_cstr_from_user(addr, &mut buf)?;
    if len == 0 {
        return None;
    }
    core::str::from_utf8(&buf[..len]).ok().map(|s| String::from(s))
}

/// Открывает VFS-узел и регистрирует его в таблице открытых файлов.
fn open_node(path: &str, flags: u32) -> i64 {
    // Специальное устройство: framebuffer для графического сервера.
    // Доступ к нему в будущем будет ограничен capability, сейчас —
    // обычный open("/dev/fb0") с последующим mmap.
    if path == "/dev/fb0" || path == "dev/fb0" {
        let entry = FdEntry {
            kind: FdKind::FrameBuffer,
            index: 0,
            offset: 0,
            flags,
        };
        return match fd::alloc(entry) {
            Some(fd) => fd as i64,
            None => -errno::EMFILE,
        };
    }

    let node = match crate::fs::lookup(path) {
        Some(n) => n,
        None => return -errno::ENOENT,
    };

    let writable = (flags & (O_WRONLY | O_RDWR)) != 0;

    match node.node_type {
        FsNodeType::Directory => {
            if writable {
                return -errno::EISDIR;
            }
            let mut dir_entries: Vec<(String, u8)> = Vec::new();
            {
                let children = node.children.lock();
                for child in children.iter() {
                    let dtype = match child.node_type {
                        FsNodeType::Directory => 4u8,
                        FsNodeType::File => 8u8,
                    };
                    dir_entries.push((child.name.clone(), dtype));
                }
            }
            let file = OpenFile {
                data: Vec::new(),
                name: String::from(path),
                writable: false,
                dir_entries,
            };
            let index = match fd::add_open_file(file) {
                Some(i) => i,
                None => return -errno::ENOMEM,
            };
            let entry = FdEntry {
                kind: FdKind::Directory,
                index,
                offset: 0,
                flags,
            };
            match fd::alloc(entry) {
                Some(fd) => fd as i64,
                None => {
                    fd::remove_open_file(index);
                    -errno::EMFILE
                }
            }
        }
        FsNodeType::File => {
            if (flags & O_DIRECTORY) != 0 {
                return -errno::ENOTDIR;
            }
            let mut data = node.data.to_vec();
            if (flags & O_TRUNC) != 0 && writable {
                data.clear();
            }
            let file = OpenFile {
                data,
                name: String::from(path),
                writable,
                dir_entries: Vec::new(),
            };
            let index = match fd::add_open_file(file) {
                Some(i) => i,
                None => return -errno::ENOMEM,
            };
            let entry = FdEntry {
                kind: FdKind::Vfs,
                index,
                offset: 0,
                flags,
            };
            match fd::alloc(entry) {
                Some(fd) => fd as i64,
                None => {
                    fd::remove_open_file(index);
                    -errno::EMFILE
                }
            }
        }
    }
}

/// read(fd, buf, count).
pub fn sys_read(ctx: &mut SyscallContext) -> i64 {
    let fd_num = ctx.args.arg(0) as usize;
    let buf_addr = ctx.args.arg(1);
    let count = (ctx.args.arg(2) as usize).min(4096);

    if count == 0 {
        return 0;
    }

    let entry = match fd::get(fd_num) {
        Some(e) => e,
        // Процессы, созданные без регистрации в менеджере (run_user),
        // не имеют fd-таблицы: для них fd 0/1/2 означают консоль.
        None if fd_num == 0 => FdEntry::console_in(),
        None if fd_num == 1 || fd_num == 2 => FdEntry::console_out(),
        None => return -errno::EBADF,
    };

    match entry.kind {
        FdKind::ConsoleIn => {
            let mut kbuf = [0u8; 4096];
            let n = console::try_read(&mut kbuf[..count]);
            let n = if n == 0 {
                // Данных нет — пробуем заблокироваться до IRQ1/IRQ4.
                if ctx.block(crate::process_manager::WaitKind::ConsoleIn) {
                    return 0;
                }
                // Нет других процессов — ждём ввод с разрешёнными прерываниями.
                console::blocking_read(&mut kbuf[..count])
            } else {
                n
            };
            if !copy_to_user(kbuf.as_ptr(), buf_addr, n) {
                return -errno::EFAULT;
            }
            n as i64
        }
        FdKind::Vfs => {
            let mut kbuf = [0u8; 4096];
            let mut n = 0usize;
            fd::with_open_file(entry.index, |f| {
                let start = entry.offset as usize;
                if start < f.data.len() {
                    n = (f.data.len() - start).min(count).min(kbuf.len());
                    kbuf[..n].copy_from_slice(&f.data[start..start + n]);
                }
            });
            if n == 0 {
                return 0;
            }
            if !copy_to_user(kbuf.as_ptr(), buf_addr, n) {
                return -errno::EFAULT;
            }
            let mut updated = entry;
            updated.offset += n as u64;
            fd::update(fd_num, updated);
            n as i64
        }
        FdKind::Directory => -errno::EISDIR,
        FdKind::FrameBuffer => -errno::EINVAL,
        FdKind::ConsoleOut => -errno::EBADF,
        FdKind::Free => -errno::EBADF,
    }
}

/// Запись буфера,
/// уже скопированного из user space. Общая часть write и writev.
fn write_kernel_buf(fd_num: usize, kbuf: &[u8]) -> i64 {
    let count = kbuf.len();
    if count == 0 {
        return 0;
    }

    let entry = match fd::get(fd_num) {
        Some(e) => e,
        None if fd_num == 1 || fd_num == 2 => FdEntry::console_out(),
        None => return -errno::EBADF,
    };

    match entry.kind {
        FdKind::ConsoleOut => {
            console::write(kbuf);
            count as i64
        }
        FdKind::Vfs => {
            if !entry_is_writable(&entry) {
                return -errno::EBADF;
            }
            let res = fd::with_open_file(entry.index, |f| {
                if !f.writable {
                    return -errno::EBADF;
                }
                let start = entry.offset as usize;
                if start > f.data.len() {
                    f.data.resize(start, 0);
                }
                let end = start + count;
                if end > f.data.len() {
                    f.data.resize(end, 0);
                }
                f.data[start..end].copy_from_slice(kbuf);
                count as i64
            });
            match res {
                Some(v) => {
                    if v >= 0 {
                        let mut updated = entry;
                        updated.offset += count as u64;
                        fd::update(fd_num, updated);
                    }
                    v
                }
                None => -errno::EBADF,
            }
        }
        FdKind::Directory => -errno::EISDIR,
        FdKind::FrameBuffer => -errno::EINVAL,
        FdKind::ConsoleIn => -errno::EBADF,
        FdKind::Free => -errno::EBADF,
    }
}

/// write(fd, buf, count).
pub fn sys_write(ctx: &mut SyscallContext) -> i64 {
    let fd_num = ctx.args.arg(0) as usize;
    let buf_addr = ctx.args.arg(1);
    let count = (ctx.args.arg(2) as usize).min(4096);

    if count == 0 {
        return 0;
    }

    let mut kbuf = [0u8; 4096];
    if !copy_from_user(kbuf.as_mut_ptr(), buf_addr, count) {
        return -errno::EFAULT;
    }

    write_kernel_buf(fd_num, &kbuf[..count])
}

/// writev (#20).
///
/// Нужен musl и mlibc: stdio собирает вывод из нескольких кусков
/// (буфер + строка) и пишет одним writev. Без него printf молча
/// ничего не выводил (-ENOSYS), хотя программа завершалась кодом 0.
///
/// Безопасность (п.12):
/// - массив iovec проверяется целиком ДО чтения (checked_mul);
/// - каждый iov_base/iov_len проверяется user_range_valid;
/// - суммарный объём за вызов ограничен 1 МиБ;
/// - данные копируются кусками по 4 КиБ через copy_from_user.
pub fn sys_writev(ctx: &mut SyscallContext) -> i64 {
    /// Максимум элементов iovec (Linux IOV_MAX).
    const IOV_MAX: usize = 1024;
    /// Максимум байт на один writev.
    const WRITEV_MAX: usize = 1 << 20;
    /// Размер элемента struct iovec: { void *base; size_t len; }.
    const IOV_SIZE: usize = 16;

    let fd_num = ctx.args.arg(0) as usize;
    let iov_addr = ctx.args.arg(1);
    let iovcnt = ctx.args.arg(2) as usize;

    if iovcnt == 0 {
        return 0;
    }
    if iovcnt > IOV_MAX {
        return -errno::EINVAL;
    }
    let table_len = match iovcnt.checked_mul(IOV_SIZE) {
        Some(v) => v,
        None => return -errno::EINVAL,
    };
    if !user_range_valid(iov_addr, table_len, false) {
        return -errno::EFAULT;
    }

    let mut total: usize = 0;
    let mut kbuf = [0u8; 4096];

    for i in 0..iovcnt {
        let mut raw = [0u8; IOV_SIZE];
        let off = match (i as u64).checked_mul(IOV_SIZE as u64) {
            Some(v) => v,
            None => return -errno::EINVAL,
        };
        if !copy_from_user(raw.as_mut_ptr(), iov_addr + off, IOV_SIZE) {
            return -errno::EFAULT;
        }
        let base = u64::from_le_bytes(match raw[0..8].try_into() {
            Ok(b) => b,
            Err(_) => return -errno::EFAULT,
        });
        let len = u64::from_le_bytes(match raw[8..16].try_into() {
            Ok(b) => b,
            Err(_) => return -errno::EFAULT,
        }) as usize;
        if len == 0 {
            continue;
        }
        if !user_range_valid(base, len, false) {
            return -errno::EFAULT;
        }
        match total.checked_add(len) {
            Some(v) if v <= WRITEV_MAX => total = v,
            _ => return -errno::EINVAL,
        }

        // Копируем кусками: kbuf ограничен 4 КиБ.
        let mut done: usize = 0;
        while done < len {
            let chunk = (len - done).min(kbuf.len());
            if !copy_from_user(kbuf.as_mut_ptr(), base + done as u64, chunk) {
                return -errno::EFAULT;
            }
            let r = write_kernel_buf(fd_num, &kbuf[..chunk]);
            if r < 0 {
                // Частичная запись: вернуть сколько уже записано.
                return if done > 0 { done as i64 } else { r };
            }
            done += chunk;
        }
    }

    total as i64
}

fn entry_is_writable(entry: &FdEntry) -> bool {
    (entry.flags & (O_WRONLY | O_RDWR)) != 0
}

/// open(path, flags, mode).
pub fn sys_open(ctx: &mut SyscallContext) -> i64 {
    let path = match read_path(ctx.args.arg(0)) {
        Some(p) => p,
        None => return -errno::EFAULT,
    };
    let flags = ctx.args.arg(1) as u32;
    open_node(&path, flags)
}

/// openat(dirfd, path, flags, mode) — dirfd игнорируется.
pub fn sys_openat(ctx: &mut SyscallContext) -> i64 {
    let path = match read_path(ctx.args.arg(1)) {
        Some(p) => p,
        None => return -errno::EFAULT,
    };
    let flags = ctx.args.arg(2) as u32;
    open_node(&path, flags)
}

/// close(fd).
pub fn sys_close(ctx: &mut SyscallContext) -> i64 {
    let fd_num = ctx.args.arg(0) as usize;
    match fd::close(fd_num) {
        Some(entry) => {
            if entry.kind == FdKind::Vfs || entry.kind == FdKind::Directory {
                fd::remove_open_file(entry.index);
            }
            0
        }
        None => -errno::EBADF,
    }
}

/// fstat(fd, statbuf).
pub fn sys_fstat(ctx: &mut SyscallContext) -> i64 {
    let fd_num = ctx.args.arg(0) as usize;
    let stat_addr = ctx.args.arg(1);
    let entry = match fd::get(fd_num) {
        Some(e) => e,
        None => return -errno::EBADF,
    };

    let st = match entry.kind {
        FdKind::Vfs => fd::with_open_file(entry.index, |f| Stat::file(f.data.len())),
        FdKind::Directory => Some(Stat::dir()),
        FdKind::ConsoleIn | FdKind::ConsoleOut | FdKind::FrameBuffer => Some(Stat::chardev()),
        FdKind::Free => None,
    };

    match st {
        Some(st) => {
            if write_struct(&st, stat_addr) {
                0
            } else {
                -errno::EFAULT
            }
        }
        None => -errno::EBADF,
    }
}

/// stat(path, statbuf).
pub fn sys_stat(ctx: &mut SyscallContext) -> i64 {
    stat_path(ctx.args.arg(0), ctx.args.arg(1))
}

/// newfstatat(dirfd, path, statbuf, flags) — dirfd/flags игнорируются.
pub fn sys_newfstatat(ctx: &mut SyscallContext) -> i64 {
    stat_path(ctx.args.arg(1), ctx.args.arg(2))
}

fn stat_path(path_addr: u64, stat_addr: u64) -> i64 {
    let path = match read_path(path_addr) {
        Some(p) => p,
        None => return -errno::EFAULT,
    };
    let node = match crate::fs::lookup(&path) {
        Some(n) => n,
        None => return -errno::ENOENT,
    };
    let st = match node.node_type {
        FsNodeType::File => Stat::file(node.size()),
        FsNodeType::Directory => Stat::dir(),
    };
    if write_struct(&st, stat_addr) {
        0
    } else {
        -errno::EFAULT
    }
}

/// lseek(fd, offset, whence).
pub fn sys_lseek(ctx: &mut SyscallContext) -> i64 {
    let fd_num = ctx.args.arg(0) as usize;
    let offset = ctx.args.arg(1) as i64;
    let whence = ctx.args.arg(2);

    let entry = match fd::get(fd_num) {
        Some(e) => e,
        None => return -errno::EBADF,
    };
    if entry.kind == FdKind::Directory {
        return -errno::EISDIR;
    }
    if entry.kind == FdKind::ConsoleIn || entry.kind == FdKind::ConsoleOut {
        return -errno::ESPIPE;
    }

    let size = fd::with_open_file(entry.index, |f| f.data.len() as i64).unwrap_or(0);
    let base = match whence {
        SEEK_SET => 0,
        SEEK_CUR => entry.offset as i64,
        SEEK_END => size,
        _ => return -errno::EINVAL,
    };
    let new_offset = base.saturating_add(offset);
    if new_offset < 0 {
        return -errno::EINVAL;
    }

    let mut updated = entry;
    updated.offset = new_offset as u64;
    fd::update(fd_num, updated);
    new_offset
}

/// pread64(fd, buf, count, offset).
pub fn sys_pread64(ctx: &mut SyscallContext) -> i64 {
    let fd_num = ctx.args.arg(0) as usize;
    let buf_addr = ctx.args.arg(1);
    let count = (ctx.args.arg(2) as usize).min(4096);
    let offset = ctx.args.arg(3);

    let entry = match fd::get(fd_num) {
        Some(e) => e,
        None => return -errno::EBADF,
    };
    if entry.kind != FdKind::Vfs {
        return -errno::EBADF;
    }

    let mut kbuf = [0u8; 4096];
    let mut n = 0usize;
    fd::with_open_file(entry.index, |f| {
        let start = offset as usize;
        if start < f.data.len() {
            n = (f.data.len() - start).min(count).min(kbuf.len());
            kbuf[..n].copy_from_slice(&f.data[start..start + n]);
        }
    });
    if n == 0 {
        return 0;
    }
    if !copy_to_user(kbuf.as_ptr(), buf_addr, n) {
        return -errno::EFAULT;
    }
    n as i64
}

/// pwrite64(fd, buf, count, offset).
pub fn sys_pwrite64(ctx: &mut SyscallContext) -> i64 {
    let fd_num = ctx.args.arg(0) as usize;
    let buf_addr = ctx.args.arg(1);
    let count = (ctx.args.arg(2) as usize).min(4096);
    let offset = ctx.args.arg(3);

    let entry = match fd::get(fd_num) {
        Some(e) => e,
        None => return -errno::EBADF,
    };
    if entry.kind != FdKind::Vfs {
        return -errno::EBADF;
    }

    let mut kbuf = [0u8; 4096];
    if !copy_from_user(kbuf.as_mut_ptr(), buf_addr, count) {
        return -errno::EFAULT;
    }

    let res = fd::with_open_file(entry.index, |f| {
        if !f.writable {
            return -errno::EBADF;
        }
        let start = offset as usize;
        if start > f.data.len() {
            f.data.resize(start, 0);
        }
        let end = start + count;
        if end > f.data.len() {
            f.data.resize(end, 0);
        }
        f.data[start..end].copy_from_slice(&kbuf[..count]);
        count as i64
    });
    res.unwrap_or(-errno::EBADF)
}

/// getdents64(fd, buf, count) — формат linux_dirent64.
pub fn sys_getdents64(ctx: &mut SyscallContext) -> i64 {
    getdents_common(ctx.args.arg(0) as usize, ctx.args.arg(1), ctx.args.arg(2) as usize, true)
}

/// getdents(fd, buf, count) — для совместимости отдаём тот же формат.
pub fn sys_getdents(ctx: &mut SyscallContext) -> i64 {
    getdents_common(ctx.args.arg(0) as usize, ctx.args.arg(1), ctx.args.arg(2) as usize, true)
}

fn getdents_common(fd_num: usize, buf_addr: u64, count: usize, _is64: bool) -> i64 {
    if count == 0 {
        return 0;
    }
    let entry = match fd::get(fd_num) {
        Some(e) => e,
        None => return -errno::EBADF,
    };
    if entry.kind != FdKind::Directory {
        return -errno::ENOTDIR;
    }

    let mut out: Vec<u8> = Vec::new();
    let mut next_index = entry.offset as usize;

    fd::with_open_file(entry.index, |f| {
        let mut i = next_index;
        while i < f.dir_entries.len() {
            let (name, dtype) = &f.dir_entries[i];
            let reclen = (19 + name.len() + 1 + 7) & !7;
            if out.len() + reclen > count {
                break;
            }
            out.extend_from_slice(&((i as u64) + 1).to_le_bytes()); // d_ino
            out.extend_from_slice(&((i as i64) + 1).to_le_bytes()); // d_off
            out.extend_from_slice(&(reclen as u16).to_le_bytes());
            out.push(*dtype);
            out.extend_from_slice(name.as_bytes());
            out.push(0);
            while out.len() % 8 != 0 {
                out.push(0);
            }
            i += 1;
        }
        next_index = i;
    });

    if out.is_empty() {
        return 0;
    }
    if !copy_to_user(out.as_ptr(), buf_addr, out.len()) {
        return -errno::EFAULT;
    }
    let mut updated = entry;
    updated.offset = next_index as u64;
    fd::update(fd_num, updated);
    out.len() as i64
}

/// getcwd(buf, size) — корень VFS.
pub fn sys_getcwd(ctx: &mut SyscallContext) -> i64 {
    let buf_addr = ctx.args.arg(0);
    let size = ctx.args.arg(1) as usize;
    if size < 2 {
        return -errno::EINVAL;
    }
    let cwd = b"/\0";
    if !copy_to_user(cwd.as_ptr(), buf_addr, cwd.len()) {
        return -errno::EFAULT;
    }
    2
}

/// chdir(path) — проверяет, что путь существует и является каталогом.
/// Текущий каталог не хранится: VFS использует абсолютные пути.
pub fn sys_chdir(ctx: &mut SyscallContext) -> i64 {
    let path = match read_path(ctx.args.arg(0)) {
        Some(p) => p,
        None => return -errno::EFAULT,
    };
    match crate::fs::lookup(&path) {
        Some(node) if node.node_type == FsNodeType::Directory => 0,
        Some(_) => -errno::ENOTDIR,
        None => -errno::ENOENT,
    }
}
