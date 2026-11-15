//! Время и системная информация: clock_gettime / nanosleep / time /
//! uname / getrandom.
//!
//! Единственный источник времени — счётчик тиков PIT (100 Гц).

use core::sync::atomic::Ordering;

use crate::interrupts::TIMER_TICKS;
use crate::process_manager::WaitKind;
use crate::syscall::{errno, SyscallContext};
use crate::usercopy::{copy_from_user, copy_to_user, user_range_valid};

pub const CLOCK_REALTIME: u64 = 0;
pub const CLOCK_MONOTONIC: u64 = 1;

const HZ: u64 = 100;
const NS_PER_TICK: u64 = 1_000_000_000 / HZ;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

fn write_struct<T: Copy>(value: &T, addr: u64) -> bool {
    let size = core::mem::size_of::<T>();
    if !user_range_valid(addr, size, true) {
        return false;
    }
    copy_to_user(value as *const T as *const u8, addr, size)
}

fn read_struct<T: Copy>(addr: u64) -> Option<T> {
    let size = core::mem::size_of::<T>();
    if !user_range_valid(addr, size, false) {
        return None;
    }
    let mut value = core::mem::MaybeUninit::<T>::uninit();
    if !copy_from_user(value.as_mut_ptr() as *mut u8, addr, size) {
        return None;
    }
    Some(unsafe { value.assume_init() })
}

fn now_ticks() -> u64 {
    TIMER_TICKS.load(Ordering::Relaxed) as u64
}

/// clock_gettime(clockid, tp).
pub fn sys_clock_gettime(ctx: &mut SyscallContext) -> i64 {
    let clockid = ctx.args.arg(0);
    if clockid > CLOCK_MONOTONIC {
        return -errno::EINVAL;
    }
    let ticks = now_ticks();
    let ts = Timespec {
        tv_sec: (ticks / HZ) as i64,
        tv_nsec: ((ticks % HZ) * NS_PER_TICK) as i64,
    };
    if write_struct(&ts, ctx.args.arg(1)) {
        0
    } else {
        -errno::EFAULT
    }
}

/// nanosleep(req, rem).
///
/// Блокирует процесс до наступления срока. При возобновлении syscall
/// повторяется (RIP откатан на int 0x80) и проверяет время снова.
pub fn sys_nanosleep(ctx: &mut SyscallContext) -> i64 {
    let req_addr = ctx.args.arg(0);
    let ts: Timespec = match read_struct(req_addr) {
        Some(v) => v,
        None => return -errno::EFAULT,
    };
    if ts.tv_sec < 0 || ts.tv_nsec < 0 || ts.tv_nsec >= 1_000_000_000 {
        return -errno::EINVAL;
    }

    let delta = (ts.tv_sec as u64)
        .saturating_mul(HZ)
        .saturating_add((ts.tv_nsec as u64) / NS_PER_TICK)
        .max(1);
    let until = now_ticks().saturating_add(delta);

    loop {
        if now_ticks() >= until {
            return 0;
        }
        if ctx.block(WaitKind::Sleep(until)) {
            return 0;
        }
        // Нет других готовых процессов — ждём тик с разрешёнными
        // прерываниями (аналог idle).
        unsafe {
            core::arch::asm!("sti", "hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

/// time(tloc) — секунды с запуска.
pub fn sys_time(ctx: &mut SyscallContext) -> i64 {
    let seconds = (now_ticks() / HZ) as i64;
    let tloc = ctx.args.arg(0);
    if tloc != 0 && !write_struct(&seconds, tloc) {
        return -errno::EFAULT;
    }
    seconds
}

/// Структура uname (6 полей по 65 байт).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UtsName {
    pub sysname: [u8; 65],
    pub nodename: [u8; 65],
    pub release: [u8; 65],
    pub version: [u8; 65],
    pub machine: [u8; 65],
    pub domainname: [u8; 65],
}

fn set_field(dst: &mut [u8; 65], src: &str) {
    let bytes = src.as_bytes();
    let n = bytes.len().min(64);
    dst[..n].copy_from_slice(&bytes[..n]);
}

/// uname(buf).
pub fn sys_uname(ctx: &mut SyscallContext) -> i64 {
    let mut uts = UtsName {
        sysname: [0; 65],
        nodename: [0; 65],
        release: [0; 65],
        version: [0; 65],
        machine: [0; 65],
        domainname: [0; 65],
    };
    set_field(&mut uts.sysname, "Malinka");
    set_field(&mut uts.nodename, "malinka");
    set_field(&mut uts.release, "0.1.0");
    set_field(&mut uts.version, "#1 (rust, ring3)");
    set_field(&mut uts.machine, "x86_64");
    set_field(&mut uts.domainname, "(none)");

    if write_struct(&uts, ctx.args.arg(0)) {
        0
    } else {
        -errno::EFAULT
    }
}

/// getrandom(buf, buflen, flags) — xorshift64.
pub fn sys_getrandom(ctx: &mut SyscallContext) -> i64 {
    let buf_addr = ctx.args.arg(0);
    let len = (ctx.args.arg(1) as usize).min(4096);
    if len == 0 {
        return 0;
    }
    if !user_range_valid(buf_addr, len, true) {
        return -errno::EFAULT;
    }

    let mut state = now_ticks()
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(buf_addr)
        .wrapping_add(0xD1B5_4A32_D192_ED03)
        | 1;
    let mut out = [0u8; 4096];
    for i in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out[i] = state as u8;
    }
    if !copy_to_user(out.as_ptr(), buf_addr, len) {
        return -errno::EFAULT;
    }
    len as i64
}
