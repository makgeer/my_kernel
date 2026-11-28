//! Управление памятью из user space: mmap / munmap / brk.
//!
//! Адресное пространство процесса:
//! - код и стек — фиксированные адреса из `process.rs`;
//! - heap (`brk`) растёт вверх от `USER_HEAP_BASE`;
//! - mmap-область растёт вверх от `USER_MMAP_BASE`.
//!
//! Для framebuffer mmap возвращает user-маппинг физических страниц LFB:
//! так графический сервер сможет рисовать напрямую, не копируя кадры
//! через ядро.

use spin::Mutex;
use x86_64::instructions::tlb;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::page_table::PageTableFlags;
use x86_64::VirtAddr;

use crate::paging;
use crate::pmm;
use crate::process_manager::MAX_PROCESSES;
use crate::syscall::fd::{self, FdKind};
use crate::syscall::{errno, SyscallContext};

// ── PROT_* ───────────────────────────────────────────────────────────

pub const PROT_READ: u64 = 1;
pub const PROT_WRITE: u64 = 2;
pub const PROT_EXEC: u64 = 4;

// ── MAP_* ────────────────────────────────────────────────────────────

pub const MAP_SHARED: u64 = 0x01;
pub const MAP_PRIVATE: u64 = 0x02;
pub const MAP_FIXED: u64 = 0x10;
pub const MAP_ANONYMOUS: u64 = 0x20;

/// Начало heap процесса (растёт вверх).
pub const USER_HEAP_BASE: u64 = 0x4000_0002_0000;
/// Начало mmap-области (растёт вверх).
pub const USER_MMAP_BASE: u64 = 0x5000_0000_0000;

/// Максимальный размер одного mmap/brk-расширения.
const MAX_MAP_LEN: u64 = 16 * 1024 * 1024;
const PAGE_SIZE: u64 = 4096;

/// Состояние памяти процесса.
#[derive(Clone, Copy)]
pub struct ProcMm {
    pub brk_start: u64,
    pub brk: u64,
    pub mmap_next: u64,
}

impl ProcMm {
    const fn new() -> Self {
        Self {
            brk_start: USER_HEAP_BASE,
            brk: USER_HEAP_BASE,
            mmap_next: USER_MMAP_BASE,
        }
    }
}

static PROC_MM: Mutex<[ProcMm; MAX_PROCESSES]> = Mutex::new([ProcMm::new(); MAX_PROCESSES]);

/// Сбрасывает состояние памяти при создании процесса.
pub fn init_process(pid: usize) {
    if let Some(slot) = crate::process_manager::slot_of_pid(pid) {
        PROC_MM.lock()[slot] = ProcMm::new();
    }
}

fn with_current_mm<R>(f: impl FnOnce(&mut ProcMm) -> R) -> Option<R> {
    let slot = crate::process_manager::current_slot()?;
    let mut table = PROC_MM.lock();
    Some(f(&mut table[slot]))
}

#[inline]
fn align_up(value: u64) -> u64 {
    (value + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

#[inline]
fn align_down(value: u64) -> u64 {
    value & !(PAGE_SIZE - 1)
}

fn prot_to_flags(prot: u64) -> PageTableFlags {
    let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    if (prot & PROT_WRITE) != 0 {
        flags |= PageTableFlags::WRITABLE;
    }
    if (prot & PROT_EXEC) == 0 {
        flags |= PageTableFlags::NO_EXECUTE;
    }
    flags
}

/// mmap(addr, len, prot, flags, fd, offset).
pub fn sys_mmap(ctx: &mut SyscallContext) -> i64 {
    let addr = ctx.args.arg(0);
    let len = align_up(ctx.args.arg(1));
    let prot = ctx.args.arg(2);
    let flags = ctx.args.arg(3);
    let fd_num = ctx.args.arg(4) as i64;
    let offset = ctx.args.arg(5);

    if len == 0 || len > MAX_MAP_LEN {
        return -errno::EINVAL;
    }
    if (flags & MAP_FIXED) != 0 && (addr & (PAGE_SIZE - 1)) != 0 {
        return -errno::EINVAL;
    }

    let pte = prot_to_flags(prot);
    let pages = (len / PAGE_SIZE) as usize;

    // Анонимная память: выделяем физические фреймы.
    if (flags & MAP_ANONYMOUS) != 0 {
        let base = if (flags & MAP_FIXED) != 0 && addr != 0 {
            addr
        } else {
            match with_current_mm(|mm| {
                let base = mm.mmap_next;
                mm.mmap_next = mm.mmap_next.saturating_add(len);
                base
            }) {
                Some(b) => b,
                None => return -errno::EPERM,
            }
        };

        for i in 0..pages {
            let phys = match pmm::alloc_frame() {
                Some(p) => p,
                None => return -errno::ENOMEM,
            };
            if let Err(_) = paging::map_page(base + (i as u64) * PAGE_SIZE, phys, pte) {
                pmm::dealloc_frame(phys);
                return -errno::ENOMEM;
            }
            // Обнуляем страницу: mmap по POSIX отдаёт нулевую память.
            unsafe {
                core::ptr::write_bytes(
                    (phys + paging::hhdm_offset()) as *mut u8,
                    0,
                    PAGE_SIZE as usize,
                );
            }
        }
        return base as i64;
    }

    // Файловый маппинг: поддерживаем только framebuffer.
    let entry = match fd::get(fd_num as usize) {
        Some(e) => e,
        None => return -errno::EBADF,
    };
    if entry.kind != FdKind::FrameBuffer {
        return -errno::ENODEV;
    }

    let (fb_phys, fb_size) = match fb_info() {
        Some(v) => v,
        None => return -errno::ENODEV,
    };
    if offset >= fb_size || offset.saturating_add(len) > fb_size {
        return -errno::EINVAL;
    }

    let base = if (flags & MAP_FIXED) != 0 && addr != 0 {
        addr
    } else {
        match with_current_mm(|mm| {
            let base = mm.mmap_next;
            mm.mmap_next = mm.mmap_next.saturating_add(len);
            base
        }) {
            Some(b) => b,
            None => return -errno::EPERM,
        }
    };

    for i in 0..pages {
        let phys = fb_phys + offset + (i as u64) * PAGE_SIZE;
        if let Err(_) = paging::map_page(base + (i as u64) * PAGE_SIZE, phys, pte) {
            return -errno::ENOMEM;
        }
    }

    base as i64
}

/// mprotect(addr, len, prot).
///
/// Нужен musl и mlibc
/// для RELRO (после релокаций .data.rel.ro переводится в PROT_READ).
/// Политика W^X: PROT_WRITE|PROT_EXEC одновременно запрещены.
///
/// Безопасность (п.12):
/// - addr выровнен на страницу, len и addr+len проверены на переполнение;
/// - prot — только известные биты, неизвестные → EINVAL;
/// - меняются только user-страницы (U/S=1) активной P4;
/// - физический маппинг не меняется — только флаги P1;
/// - TLB сбрасывается для каждой изменённой страницы.
pub fn sys_mprotect(ctx: &mut SyscallContext) -> i64 {
    const PROT_GROWSDOWN: u64 = 0x0100_0000;
    const PROT_GROWSUP: u64 = 0x0200_0000;
    const PROT_KNOWN: u64 =
        PROT_READ | PROT_WRITE | PROT_EXEC | PROT_GROWSDOWN | PROT_GROWSUP;

    let addr = ctx.args.arg(0);
    let len_arg = ctx.args.arg(1);
    let prot = ctx.args.arg(2);

    if (prot & !PROT_KNOWN) != 0 {
        return -errno::EINVAL;
    }
    if (addr & (PAGE_SIZE - 1)) != 0 {
        return -errno::EINVAL;
    }
    if len_arg == 0 {
        return 0;
    }
    // len с округлением вверх; checked_add ловит переполнение u64.
    let len = match len_arg.checked_add(PAGE_SIZE - 1) {
        Some(v) => v & !(PAGE_SIZE - 1),
        None => return -errno::ENOMEM,
    };
    let last = match addr.checked_add(len - 1) {
        Some(v) => v,
        None => return -errno::ENOMEM,
    };
    // Диапазон обязан целиком лежать в user space.
    if !crate::usercopy::addr_in_user_space(addr)
        || !crate::usercopy::addr_in_user_space(last)
    {
        return -errno::EFAULT;
    }

    let writable = (prot & PROT_WRITE) != 0;
    let executable = (prot & PROT_EXEC) != 0;
    // W^X: страница не может быть одновременно записываемой и исполняемой.
    if writable && executable {
        return -errno::EINVAL;
    }
    // PROT_NONE (0) — снять PRESENT, сохранив адрес фрейма в PTE.
    let present = prot != 0;

    let (p4_frame, _) = Cr3::read();
    let p4_phys = p4_frame.start_address().as_u64();
    let pages = (len / PAGE_SIZE) as usize;
    for i in 0..pages {
        let page = addr + (i as u64) * PAGE_SIZE;
        match paging::protect_page_in_p4(
            p4_phys, page, writable, executable, present,
        ) {
            Ok(()) => {}
            Err(paging::ProtectError::NotUser) => return -errno::EPERM,
            Err(_) => return -errno::ENOMEM,
        }
        tlb::flush(VirtAddr::new(page));
    }
    0
}

/// munmap(addr, len).
pub fn sys_munmap(ctx: &mut SyscallContext) -> i64 {
    let addr = align_down(ctx.args.arg(0));
    let len = align_up(ctx.args.arg(1));
    if len == 0 || addr == 0 {
        return -errno::EINVAL;
    }

    let fb = fb_info();
    let pages = (len / PAGE_SIZE) as usize;
    for i in 0..pages {
        let page = addr + (i as u64) * PAGE_SIZE;
        let phys = paging::translate(page);
        let _ = paging::unmap_page(page);
        // Страницы framebuffer принадлежат устройству — их нельзя
        // возвращать в PMM.
        if let Some(p) = phys {
            let is_fb = fb
                .map(|(start, size)| p >= start && p < start + size)
                .unwrap_or(false);
            if !is_fb {
                pmm::dealloc_frame(p);
            }
        }
    }
    0
}

/// brk(addr).
pub fn sys_brk(ctx: &mut SyscallContext) -> i64 {
    let addr = ctx.args.arg(0);

    match with_current_mm(|mm| {
        if addr == 0 {
            return mm.brk as i64;
        }
        if addr < mm.brk_start {
            return -errno::EINVAL;
        }

        let old = mm.brk;
        if addr > old {
            if addr - old > MAX_MAP_LEN {
                return -errno::ENOMEM;
            }
            let start = align_up(old);
            let end = align_up(addr);
            let flags = PageTableFlags::PRESENT
                | PageTableFlags::WRITABLE
                | PageTableFlags::USER_ACCESSIBLE
                | PageTableFlags::NO_EXECUTE;
            let mut page = start;
            while page < end {
                let phys = match pmm::alloc_frame() {
                    Some(p) => p,
                    None => return -errno::ENOMEM,
                };
                if paging::map_page(page, phys, flags).is_err() {
                    pmm::dealloc_frame(phys);
                    return -errno::ENOMEM;
                }
                unsafe {
                    core::ptr::write_bytes(
                        (phys + paging::hhdm_offset()) as *mut u8,
                        0,
                        PAGE_SIZE as usize,
                    );
                }
                page += PAGE_SIZE;
            }
        } else if addr < old {
            let start = align_up(addr);
            let end = align_up(old);
            let mut page = start;
            while page < end {
                if let Some(phys) = paging::translate(page) {
                    pmm::dealloc_frame(phys);
                }
                let _ = paging::unmap_page(page);
                page += PAGE_SIZE;
            }
        }

        mm.brk = addr;
        addr as i64
    }) {
        Some(v) => v,
        None => -errno::EPERM,
    }
}

/// Возвращает (физический адрес, размер) framebuffer.
fn fb_info() -> Option<(u64, u64)> {
    #[cfg(feature = "fb")]
    {
        let addr = crate::video::fb_phys_addr()?;
        let size = crate::video::fb_byte_size() as u64;
        if size == 0 {
            return None;
        }
        Some((addr, size))
    }
    #[cfg(not(feature = "fb"))]
    {
        None
    }
}
