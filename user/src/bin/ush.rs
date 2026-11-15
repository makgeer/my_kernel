//! ush — user-space shell Malinka (ring 3).
//!
//! Читает строки с stdin (fd 0), разбирает команды и либо выполняет
//! встроенные, либо запускает ELF из /bin через spawn (#1000) и ждёт
//! завершения через wait4 (#61). Ядро в это время не читает ввод:
//! kernel shell ждёт завершения ush.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use malinka_user::line::LineEditor;
use malinka_user::sys;

const PROMPT: &str = "ush> ";

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys::write_str("ush: panic\n");
    sys::exit(134)
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    sys::write_str("\nMalinka user shell (ring 3)\n");
    sys::write_str("Type 'help' for commands, 'exit' to return to kernel\n");

    let mut editor = LineEditor::new(PROMPT);
    while let Some(len) = editor.read_line() {
        run(editor.line(len));
    }
    sys::exit(0)
}

fn run(line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let (name, args) = match line.find(' ') {
        Some(i) => (&line[..i], line[i + 1..].trim()),
        None => (line, ""),
    };

    match name {
        "help" => help(),
        "echo" => {
            sys::write_str(args);
            sys::write_str("\n");
        }
        "clear" => sys::write_str("\x1b[2J\x1b[H"),
        "about" => about(),
        "ls" => ls(if args.is_empty() { "/" } else { args }),
        "cat" => cat(args),
        "run" => run_program(args),
        "pid" => {
            print_num(sys::getpid());
            sys::write_str("\n");
        }
        "exit" => {
            sys::write_str("ush: bye\n");
            sys::exit(0);
        }
        _ => {
            sys::write_str("ush: command not found: ");
            sys::write_str(name);
            sys::write_str("\n");
        }
    }
}

fn help() {
    sys::write_str("Commands:\n");
    sys::write_str("  help            this help\n");
    sys::write_str("  echo <text>     print text\n");
    sys::write_str("  clear           clear the screen\n");
    sys::write_str("  ls [path]       list VFS directory\n");
    sys::write_str("  cat <path>      print file contents\n");
    sys::write_str("  run <program>   run /bin/<program>.elf and wait\n");
    sys::write_str("  pid             current PID\n");
    sys::write_str("  about           about Malinka\n");
    sys::write_str("  exit            return to kernel shell\n");
}

fn about() {
    sys::write_str("Malinka user shell v0.1\n");
    sys::write_str("Ring 3 process; syscalls via int 0x80\n");
    sys::write_str("Built with the user-space Rust runtime\n");
}

fn print_num(mut v: i64) {
    if v < 0 {
        sys::write_str("-");
        v = -v;
    }
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    if v == 0 {
        i -= 1;
        buf[i] = b'0';
    }
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    let _ = sys::write(1, &buf[i..]);
}

fn errno(what: &str, code: i64) {
    sys::write_str("ush: ");
    sys::write_str(what);
    sys::write_str(": error ");
    print_num(code);
    sys::write_str("\n");
}

/// Список каталога: формат linux_dirent64
/// (d_ino u64, d_off i64, d_reclen u16, d_type u8, d_name[]).
fn ls(path: &str) {
    let fd = sys::open(path, sys::O_RDONLY);
    if fd < 0 {
        errno("ls", fd);
        return;
    }
    let mut buf = [0u8; 512];
    loop {
        let n = sys::getdents64(fd, &mut buf);
        if n < 0 {
            errno("ls", n);
            break;
        }
        if n == 0 {
            break;
        }
        let n = n as usize;
        let mut off = 0usize;
        while off + 19 <= n {
            let reclen = u16::from_le_bytes([buf[off + 16], buf[off + 17]]) as usize;
            if reclen == 0 || off + reclen > n {
                break;
            }
            let dtype = buf[off + 18];
            let start = off + 19;
            let mut end = start;
            while end < off + reclen && buf[end] != 0 {
                end += 1;
            }
            let name = core::str::from_utf8(&buf[start..end]).unwrap_or("?");
            sys::write_str(if dtype == 4 { "d  " } else { "-  " });
            sys::write_str(name);
            sys::write_str("\n");
            off += reclen;
        }
    }
    sys::close(fd);
}

fn cat(path: &str) {
    if path.is_empty() {
        sys::write_str("usage: cat <path>\n");
        return;
    }
    let fd = sys::open(path, sys::O_RDONLY);
    if fd < 0 {
        errno("cat", fd);
        return;
    }
    let mut buf = [0u8; 256];
    loop {
        let n = sys::read(fd, &mut buf);
        if n < 0 {
            errno("cat", n);
            break;
        }
        if n == 0 {
            break;
        }
        let _ = sys::write(1, &buf[..n as usize]);
    }
    sys::close(fd);
}

/// Формирует путь к программе: `/bin/<name>` (+ `.elf`, если нет).
fn program_path<'a>(name: &str, out: &'a mut [u8; 96]) -> Option<&'a str> {
    let bytes = name.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let n = if bytes[0] == b'/' {
        let take = bytes.len().min(out.len() - 1);
        out[..take].copy_from_slice(&bytes[..take]);
        take
    } else {
        let prefix = b"/bin/";
        out[..prefix.len()].copy_from_slice(prefix);
        let mut n = prefix.len();
        let take = bytes.len().min(out.len() - n - 4);
        out[n..n + take].copy_from_slice(&bytes[..take]);
        n += take;
        if !name.ends_with(".elf") {
            out[n..n + 4].copy_from_slice(b".elf");
            n += 4;
        }
        n
    };
    core::str::from_utf8(&out[..n]).ok()
}

fn run_program(name: &str) {
    if name.is_empty() {
        sys::write_str("usage: run <program>\n");
        return;
    }
    let mut buf = [0u8; 96];
    let path = match program_path(name, &mut buf) {
        Some(p) => p,
        None => {
            sys::write_str("ush: bad path\n");
            return;
        }
    };

    sys::write_str("ush: spawn ");
    sys::write_str(path);
    sys::write_str("\n");

    let pid = sys::spawn(path);
    if pid < 0 {
        errno("run", pid);
        return;
    }

    let mut status: i32 = 0;
    let r = sys::wait4(pid, &mut status);
    if r < 0 {
        errno("wait4", r);
        return;
    }
    sys::write_str("ush: exit code ");
    print_num(((status >> 8) & 0xff) as i64);
    sys::write_str("\n");
}
