//! Модуль initrd — встроенный образ файловой системы.
//!
//! Каждый .elf файл из user_programs включается через include_bytes!
//! и регистрируется как узел FsNode в каталоге /bin.

use alloc::boxed::Box;
use alloc::vec;
use crate::fs::FsNode;

/// Все user-программы, доступные через VFS в /bin.
static INIT: &[u8] = include_bytes!("../user_programs/init.elf");
static HELLO: &[u8] = include_bytes!("../user_programs/hello.elf");
static LOOP_A: &[u8] = include_bytes!("../user_programs/loop_a.elf");
static LOOP_B: &[u8] = include_bytes!("../user_programs/loop_b.elf");
static SYSCALL_TEST: &[u8] = include_bytes!("../user_programs/syscall_test.elf");
static IPC_SENDER: &[u8] = include_bytes!("../user_programs/ipc_sender.elf");
static IPC_RECEIVER: &[u8] = include_bytes!("../user_programs/ipc_receiver.elf");
static ARROW_TEST: &[u8] = include_bytes!("../user_programs/arrow_test.elf");
static SYSINFO: &[u8] = include_bytes!("../user_programs/sysinfo.elf");
static KEYBOARDD: &[u8] = include_bytes!("../user_programs/keyboardd.elf");
static SERIALD: &[u8] = include_bytes!("../user_programs/seriald.elf");
static SYSCALL_FULL: &[u8] = include_bytes!("../user_programs/syscall_full.elf");
// Тест инструкции syscall.
static SYSCALL_INSN: &[u8] = include_bytes!("../user_programs/syscall_insn.elf");
// Статические бинарники
// musl и mlibc. Каждый включается своей фичей cargo: так собираются
// отдельные образы (boot-musl.iso / boot-mlibc.iso) без лишнего кода.
#[cfg(feature = "libc-musl")]
static HELLO_MUSL: &[u8] = include_bytes!("../user_programs/hello_musl.elf");
#[cfg(feature = "libc-mlibc")]
static HELLO_MLIBC: &[u8] = include_bytes!("../user_programs/hello_mlibc.elf");
// Нагрузочный тест libc.
#[cfg(feature = "libc-musl")]
static LIBC_TEST_MUSL: &[u8] =
    include_bytes!("../user_programs/libc_test_musl.elf");
#[cfg(feature = "libc-mlibc")]
static LIBC_TEST_MLIBC: &[u8] =
    include_bytes!("../user_programs/libc_test_mlibc.elf");
static USH: &[u8] = include_bytes!("../user_programs/ush.elf");

/// Содержимое /etc/motd.
///
/// Текст /etc/motd — информационный баннер системы.
///
/// Длиннее экрана намеренно (25 строк > порога пагинации 24): так
/// `cat /etc/motd` проверяет и вывод файла, и постраничную пагинацию
/// (`--More--`) без отдельного «тестового» файла.
static MOTD: &[u8] = b"\
======================================================\n\
Welcome to Malinka OS\n\
======================================================\n\
\n\
  Kernel version : 0.1 (no_std, ring 3 user shell)\n\
  Architecture   : x86_64, UP (single CPU)\n\
  Scheduler      : round-robin, quantum = 5 ticks\n\
  Filesystem     : initrd VFS (/bin, /etc)\n\
  Syscalls       : 40 (poll, wait4, spawn, kill, ipc)\n\
\n\
  Shell commands : help, echo, cd, pwd, ls, cat,\n\
                   run, pid, about, exit\n\
\n\
  Ctrl+C kills the running program\n\
  Ctrl+D on an empty line exits the shell\n\
\n\
  Known limits:\n\
    - poll supports timeout = 0 only\n\
    - no pipes and redirects yet (stage A4)\n\
    - no kernel signals: Ctrl+C is done by ush\n\
    - cwd is stored in the shell, not in the kernel\n\
\n\
  Platform: bare metal x86_64 (ACPI poweroff supported)\n\
======================================================\n\
End of message\n\
";

/// Создаёт каталог /bin с программами.
fn create_bin_dir() -> FsNode {
    let bin = FsNode::dir("bin");
    bin.add_child(Box::new(FsNode::file("init.elf", INIT)));
    bin.add_child(Box::new(FsNode::file("hello.elf", HELLO)));
    bin.add_child(Box::new(FsNode::file("loop_a.elf", LOOP_A)));
    bin.add_child(Box::new(FsNode::file("loop_b.elf", LOOP_B)));
    bin.add_child(Box::new(FsNode::file("syscall_test.elf", SYSCALL_TEST)));
    bin.add_child(Box::new(FsNode::file("ipc_sender.elf", IPC_SENDER)));
    bin.add_child(Box::new(FsNode::file("ipc_receiver.elf", IPC_RECEIVER)));
    bin.add_child(Box::new(FsNode::file("arrow_test.elf", ARROW_TEST)));
    bin.add_child(Box::new(FsNode::file("sysinfo.elf", SYSINFO)));
    bin.add_child(Box::new(FsNode::file("keyboardd.elf", KEYBOARDD)));
    bin.add_child(Box::new(FsNode::file("seriald.elf", SERIALD)));
    bin.add_child(Box::new(FsNode::file("syscall_full.elf", SYSCALL_FULL)));
    bin.add_child(Box::new(FsNode::file("syscall_insn.elf", SYSCALL_INSN)));
    #[cfg(feature = "libc-musl")]
    bin.add_child(Box::new(FsNode::file("hello_musl.elf", HELLO_MUSL)));
    #[cfg(feature = "libc-mlibc")]
    bin.add_child(Box::new(FsNode::file("hello_mlibc.elf", HELLO_MLIBC)));
    #[cfg(feature = "libc-musl")]
    bin.add_child(Box::new(FsNode::file(
        "libc_test_musl.elf",
        LIBC_TEST_MUSL,
    )));
    #[cfg(feature = "libc-mlibc")]
    bin.add_child(Box::new(FsNode::file(
        "libc_test_mlibc.elf",
        LIBC_TEST_MLIBC,
    )));
    bin.add_child(Box::new(FsNode::file("ush.elf", USH)));
    bin
}

/// Считает переводы строк — для проверки длины motd на этапе компиляции.
const fn count_lines(bytes: &[u8]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            n += 1;
        }
        i += 1;
    }
    n
}

/// Высота экрана, которую отдаёт `ioctl(0, TIOCGWINSZ)` (см.
/// `syscall/ioctl.rs`: 25 строк). Пагинация ush ставит `--More--` на
/// строке `rows - 1 = 24`, поэтому motd обязан быть не короче 25 строк,
/// иначе шаг `cat /etc/motd` в probe_ush.py перестанет проверять
/// пагинацию. Проверка — на этапе компиляции, чтобы правка текста не
/// сломала тест молча.
const _: () = assert!(count_lines(MOTD) >= 25);

/// Создаёт каталог /etc с одним текстовым узлом (motd).
/// Нужен как проверка cat по не-ELF файлу в initrd.
fn create_etc_dir() -> FsNode {
    let etc = FsNode::dir("etc");
    etc.add_child(Box::new(FsNode::file("motd", MOTD)));
    etc
}

/// Монтирует initrd в VFS.
pub fn mount() {
    let bin = create_bin_dir();
    let etc = create_etc_dir();
    // Счётчик считается по факту, а не хардкодом: отчёт о монтировании
    // не должен расходиться с содержимым VFS.
    let n_bin = bin.children.lock().len();
    let n_etc = etc.children.lock().len();
    crate::fs::mount_root(vec![Box::new(bin), Box::new(etc)]);
    crate::println!(
        "initrd: mounted /bin ({} files), /etc ({} files)",
        n_bin, n_etc
    );
}

