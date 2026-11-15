//! ioctl: параметры консоли и framebuffer.
//!
//! Графический сервер (XFSE) получает через эти вызовы размеры экрана,
//! pitch, bpp и физический адрес LFB, а затем маппит его через mmap.

use crate::syscall::fd::{self, FdKind};
use crate::syscall::{errno, SyscallContext};
use crate::usercopy::{copy_to_user, user_range_valid};

pub const TIOCGWINSZ: u64 = 0x5413;
pub const FBIOGET_VSCREENINFO: u64 = 0x4600;
pub const FBIOGET_FSCREENINFO: u64 = 0x4602;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WinSize {
    pub ws_row: u16,
    pub ws_col: u16,
    pub ws_xpixel: u16,
    pub ws_ypixel: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FbBitfield {
    pub offset: u32,
    pub length: u32,
    pub msb_right: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FbVarScreenInfo {
    pub xres: u32,
    pub yres: u32,
    pub xres_virtual: u32,
    pub yres_virtual: u32,
    pub xoffset: u32,
    pub yoffset: u32,
    pub bits_per_pixel: u32,
    pub grayscale: u32,
    pub red: FbBitfield,
    pub green: FbBitfield,
    pub blue: FbBitfield,
    pub transp: FbBitfield,
    pub nonstd: u32,
    pub activate: u32,
    pub height: u32,
    pub width: u32,
    pub accel_flags: u32,
    pub pixclock: u32,
    pub left_margin: u32,
    pub right_margin: u32,
    pub upper_margin: u32,
    pub lower_margin: u32,
    pub hsync_len: u32,
    pub vsync_len: u32,
    pub sync: u32,
    pub vmode: u32,
    pub rotate: u32,
    pub colorspace: u32,
    pub reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FbFixScreenInfo {
    pub id: [u8; 16],
    pub smem_start: u64,
    pub smem_len: u32,
    pub type_: u32,
    pub type_aux: u32,
    pub visual: u32,
    pub xpanstep: u16,
    pub ypanstep: u16,
    pub ywrapstep: u16,
    pub line_length: u32,
    pub mmio_start: u64,
    pub mmio_len: u32,
    pub accel: u32,
    pub capabilities: u16,
    pub reserved: [u16; 2],
}

fn write_struct<T: Copy>(value: &T, addr: u64) -> bool {
    let size = core::mem::size_of::<T>();
    if !user_range_valid(addr, size, true) {
        return false;
    }
    copy_to_user(value as *const T as *const u8, addr, size)
}

/// ioctl(fd, request, arg).
pub fn sys_ioctl(ctx: &mut SyscallContext) -> i64 {
    let fd_num = ctx.args.arg(0) as usize;
    let request = ctx.args.arg(1);
    let arg = ctx.args.arg(2);

    let entry = match fd::get(fd_num) {
        Some(e) => e,
        None => return -errno::EBADF,
    };

    match request {
        TIOCGWINSZ => {
            if entry.kind != FdKind::ConsoleIn && entry.kind != FdKind::ConsoleOut {
                return -errno::ENOTTY;
            }
            let ws = WinSize {
                ws_row: 25,
                ws_col: 80,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            if write_struct(&ws, arg) {
                0
            } else {
                -errno::EFAULT
            }
        }
        FBIOGET_VSCREENINFO => {
            if entry.kind != FdKind::FrameBuffer {
                return -errno::ENOTTY;
            }
            let info = match var_info() {
                Some(v) => v,
                None => return -errno::ENODEV,
            };
            if write_struct(&info, arg) {
                0
            } else {
                -errno::EFAULT
            }
        }
        FBIOGET_FSCREENINFO => {
            if entry.kind != FdKind::FrameBuffer {
                return -errno::ENOTTY;
            }
            let info = match fix_info() {
                Some(v) => v,
                None => return -errno::ENODEV,
            };
            if write_struct(&info, arg) {
                0
            } else {
                -errno::EFAULT
            }
        }
        _ => -errno::ENOTTY,
    }
}

fn var_info() -> Option<FbVarScreenInfo> {
    #[cfg(feature = "fb")]
    {
        let (_, width, height, _pitch) = crate::video::fb_debug_state();
        if width == 0 || height == 0 {
            return None;
        }
        Some(FbVarScreenInfo {
            xres: width as u32,
            yres: height as u32,
            xres_virtual: width as u32,
            yres_virtual: height as u32,
            xoffset: 0,
            yoffset: 0,
            bits_per_pixel: 32,
            grayscale: 0,
            red: FbBitfield { offset: 16, length: 8, msb_right: 0 },
            green: FbBitfield { offset: 8, length: 8, msb_right: 0 },
            blue: FbBitfield { offset: 0, length: 8, msb_right: 0 },
            transp: FbBitfield { offset: 24, length: 8, msb_right: 0 },
            nonstd: 0,
            activate: 0,
            height: 0,
            width: 0,
            accel_flags: 0,
            pixclock: 0,
            left_margin: 0,
            right_margin: 0,
            upper_margin: 0,
            lower_margin: 0,
            hsync_len: 0,
            vsync_len: 0,
            sync: 0,
            vmode: 0,
            rotate: 0,
            colorspace: 0,
            reserved: [0; 4],
        })
    }
    #[cfg(not(feature = "fb"))]
    {
        None
    }
}

fn fix_info() -> Option<FbFixScreenInfo> {
    #[cfg(feature = "fb")]
    {
        let (_, _, _, pitch) = crate::video::fb_debug_state();
        let phys = crate::video::fb_phys_addr()?;
        let size = crate::video::fb_byte_size() as u32;
        let mut id = [0u8; 16];
        id[..6].copy_from_slice(b"malinka");
        Some(FbFixScreenInfo {
            id,
            smem_start: phys,
            smem_len: size,
            type_: 0,
            type_aux: 0,
            visual: 2,
            xpanstep: 0,
            ypanstep: 0,
            ywrapstep: 0,
            line_length: pitch as u32,
            mmio_start: 0,
            mmio_len: 0,
            accel: 0,
            capabilities: 0,
            reserved: [0; 2],
        })
    }
    #[cfg(not(feature = "fb"))]
    {
        None
    }
}
