//! ush — user-space shell Malinka (ring 3).
//!
//! Читает строки с stdin (fd 0), разбирает команды и либо выполняет
//! встроенные, либо запускает ELF из /bin через spawn (#1000) и ждёт
//! завершения через wait4 (#61) с WNOHANG, параллельно опрашивая stdin
//! через poll (#7) — так работают Ctrl+C (прервать ребёнка) и Ctrl+D
//! (выход на пустой строке). Ядро в это время не читает ввод:
//! kernel shell ждёт завершения ush.

#![no_std]
#![no_main]

extern crate alloc;

use core::panic::PanicInfo;
use malinka_user::line::LineEditor;
use malinka_user::sys;
use malinka_user::usr_alloc::UserAllocator;

/// Глобальный аллокатор heap процесса (см. `user/src/usr_alloc.rs`).
/// Объявляется именно здесь, в бинарнике, а не в rlib.
#[global_allocator]
static GLOBAL: UserAllocator = UserAllocator;

const PROMPT: &str = "ush> ";

/// Текущий рабочий каталог. Хранится в shell, не в ядре
/// (sys_getcwd в ядре всегда возвращает "/", cwd per-process не реализован).
/// Инициализируется корнем; cd меняет его.
static mut CWD: [u8; 256] = [0u8; 256];
static mut CWD_LEN: usize = 1; // "/"

/// Возвращает текущий рабочий каталог как &str.
fn cwd() -> &'static str {
    unsafe {
        core::str::from_utf8(&CWD[..CWD_LEN]).unwrap_or("/")
    }
}

/// Устанавливает рабочий каталог.
fn set_cwd(path: &str) {
    unsafe {
        let n = path.len().min(CWD.len() - 1);
        CWD[..n].copy_from_slice(&path.as_bytes()[..n]);
        CWD_LEN = n;
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys::write_str("ush: panic\n");
    sys::exit(134)
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    sys::write_str("\nMalinka user shell (ring 3)\n");
    sys::write_str("Type 'help' for commands, 'exit' to return to kernel\n");
    set_cwd("/");

    let mut editor = LineEditor::new(PROMPT);
    let mut line_buf = [0u8; 128];
    while let Some(len) = editor.read_line() {
        let n = editor.line_copy(len, &mut line_buf);
        let line = core::str::from_utf8(&line_buf[..n]).unwrap_or("");
        run(line, &mut editor);
    }
    sys::exit(0)
}

fn run(line: &str, editor: &mut LineEditor) {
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
        "cd" => cd(args),
        "pwd" => pwd(),
        "ls" => {
            let mut buf = [0u8; 256];
            let path: &str = if args.is_empty() {
                cwd()
            } else {
                resolve_path(args, &mut buf)
            };
            ls(path, editor);
        }
        "cat" => {
            let mut buf = [0u8; 256];
            let path = resolve_path(args, &mut buf);
            cat(path, editor);
        }
        // run НЕ использует resolve_path: program_path внутри сам
        // добавляет /bin/ prefix и .elf к относительным именам.
        "run" => {
            run_program(args, editor);
        }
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
    sys::write_str("  cd <path>       change directory\n");
    sys::write_str("  pwd             print working directory\n");
    sys::write_str("  ls [path]       list VFS directory\n");
    sys::write_str("  cat <path>      print file contents\n");
    sys::write_str("  run <program>   run /bin/<program>.elf and wait\n");
    sys::write_str("  pid             current PID\n");
    sys::write_str("  about           about Malinka\n");
    sys::write_str("  exit            return to kernel shell\n");
    sys::write_str("Ctrl+C cancels a line / kills the running program,\n");
    sys::write_str("Ctrl+D on an empty line exits.\n");
}

fn about() {
    sys::write_str("Malinka user shell v0.1\n");
    sys::write_str("Ring 3 process; syscalls via int 0x80\n");
    sys::write_str("Built with the user-space Rust runtime\n");
}

/// cd <path> — сменить рабочий каталог.
fn cd(path: &str) {
    if path.is_empty() {
        sys::write_str("ush: cd: usage: cd <path>\n");
        return;
    }
    // Проверяем, что каталог существует (open + getdents).
    let mut buf = [0u8; 256];
    let resolved = resolve_path(path, &mut buf);
    let fd = sys::open(resolved, sys::O_RDONLY);
    if fd < 0 {
        errno("cd", fd);
        return;
    }
    // Проверяем, что это каталог (getdents должен вернуть данные).
    let mut tmp = [0u8; 512];
    let n = sys::getdents64(fd, &mut tmp);
    sys::close(fd);
    if n < 0 {
        errno("cd", n);
        return;
    }
    set_cwd(resolved);
}

/// pwd — вывести текущий рабочий каталог.
fn pwd() {
    sys::write_str(cwd());
    sys::write_str("\n");
}

/// resolve_path(path, out) — резолвит относительный путь от cwd.
///
/// Если path начинается с '/' — копирует как есть.
/// Иначе prepend cwd + "/". Возвращает &str из out.
fn resolve_path<'a>(path: &str, out: &'a mut [u8; 256]) -> &'a str {
    if path.is_empty() {
        return cwd();
    }
    let bytes = path.as_bytes();
    if bytes[0] == b'/' {
        let n = path.len().min(out.len() - 1);
        out[..n].copy_from_slice(&bytes[..n]);
        return core::str::from_utf8(&out[..n]).unwrap_or("/");
    }
    // Относительный путь: cwd + "/" + path.
    let cwd_str = cwd();
    let mut n = 0usize;
    if cwd_str != "/" {
        let cb = cwd_str.as_bytes();
        n = cb.len().min(out.len() - 1);
        out[..n].copy_from_slice(&cb[..n]);
    }
    if n + 1 < out.len() {
        out[n] = b'/';
        n += 1;
    }
    let take = path.len().min(out.len() - n - 1);
    out[n..n + take].copy_from_slice(&bytes[..take]);
    n += take;
    core::str::from_utf8(&out[..n]).unwrap_or("/")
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

/// НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): постраничный вывод (A3.5).
///
/// Высота экрана берётся из `ioctl(0, TIOCGWINSZ)`. Если запрос не
/// поддерживается или строки равны нулю — пагинация молча выключается:
/// отсутствие размера окна не ошибка и не должно останавливать shell.
/// Страница на одну строку меньше экрана, чтобы `--More--` не съедал
/// последнюю видимую строку.
struct Pager {
    /// Строк на страницу; 0 — пагинация выключена.
    rows: usize,
    /// Строк, выведенных в текущую страницу.
    drawn: usize,
    /// Вывод прерван (`q` или Ctrl+C).
    stopped: bool,
}

impl Pager {
    fn new() -> Self {
        let rows = match sys::winsize() {
            Some(ws) => (ws.ws_row as usize).saturating_sub(1),
            None => 0,
        };
        Self {
            rows,
            drawn: 0,
            stopped: false,
        }
    }

    /// Учитывает законченную строку. Возвращает `true`, если вывод
    /// нужно прекратить (пользователь нажал `q`).
    fn note_line(&mut self, editor: &mut LineEditor) -> bool {
        if self.rows == 0 || self.stopped {
            return self.stopped;
        }
        self.drawn += 1;
        if self.drawn < self.rows {
            return false;
        }
        self.page_break(editor);
        self.stopped
    }

    /// Печатает `--More--` и ждёт: Enter/Space — следующая страница,
    /// `q` или Ctrl+C — конец вывода. Прочие байты игнорируются.
    fn page_break(&mut self, editor: &mut LineEditor) {
        sys::write_str("--More--");
        loop {
            match editor.read_byte() {
                Some(b'\n') | Some(b'\r') | Some(b' ') => {
                    // Убираем подсказку, чтобы она не осталась в выводе.
                    sys::write_str("\r\x1b[K");
                    self.drawn = 0;
                    return;
                }
                Some(b'q') | Some(0x03) => {
                    sys::write_str("\n");
                    self.stopped = true;
                    return;
                }
                // EOF: читать больше нечего, вывод останавливаем.
                None => {
                    self.stopped = true;
                    return;
                }
                _ => {}
            }
        }
    }
}

/// Список каталога: формат linux_dirent64
/// (d_ino u64, d_off i64, d_reclen u16, d_type u8, d_name[]).
fn ls(path: &str, editor: &mut LineEditor) {
    let fd = sys::open(path, sys::O_RDONLY);
    if fd < 0 {
        errno("ls", fd);
        return;
    }
    let mut pager = Pager::new();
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
            if pager.note_line(editor) {
                break;
            }
            off += reclen;
        }
        // Пагинация остановлена на внутренней странице — выходим и из
        // внешнего цикла, иначе getdents продолжал бы вывод.
        if pager.stopped {
            break;
        }
    }
    sys::close(fd);
}

/// Вывод файла постранично (см. `Pager`).
fn cat(path: &str, editor: &mut LineEditor) {
    if path.is_empty() {
        sys::write_str("usage: cat <path>\n");
        return;
    }
    let fd = sys::open(path, sys::O_RDONLY);
    if fd < 0 {
        errno("cat", fd);
        return;
    }
    let mut pager = Pager::new();
    let mut buf = [0u8; 256];
    'read: loop {
        let n = sys::read(fd, &mut buf);
        if n < 0 {
            errno("cat", n);
            break;
        }
        if n == 0 {
            break;
        }
        // read возвращает число байт из ring 0 — явный потолок по
        // размеру буфера, чтобы срез buf[..n] не вышел за границы.
        let n = (n as usize).min(buf.len());
        let mut start = 0usize;
        while start < n {
            let mut end = start;
            while end < n && buf[end] != b'\n' {
                end += 1;
            }
            let line_done = end < n;
            // Хвост блока без перевода строки печатается целиком:
            // строка может продолжаться в следующем блоке.
            let take = if line_done { end + 1 } else { n };
            let _ = sys::write(1, &buf[start..take]);
            start = take;
            if line_done && pager.note_line(editor) {
                break 'read;
            }
        }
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

/// Результат ожидания ребёнка.
enum ChildOutcome {
    /// Ребёнок завершился сам; в поле — wait-статус.
    Exited(i32),
    /// Ребёнок убит по Ctrl+C.
    Interrupted,
    /// Ребёнок уже завершён и его статус забран (wait4 вернул -ECHILD).
    /// Это не ошибка — ребёнок просто не ждал завершения.
    Gone,
    /// Ошибка syscall (код -errno, включая EPERM и т.п.).
    Failed(i64),
}

/// Ожидает завершения ребёнка, параллельно следя за stdin.
///
/// Каждой итерацией: опрос stdin (`poll`, timeout=0) -> неблокирующий
/// `wait4(WNOHANG)` -> `yield`, чтобы не морить голодом планировщик.
///
/// ОГРАНИЧЕНИЕ: чтобы увидеть Ctrl+C, shell вынужден читать stdin,
/// пока ребёнок запущен. Байты, введённые в этот момент и не являющиеся
/// Ctrl+C, теряются — интерактивным детям (читающим stdin) в это время
/// ввод не дойдёт. Сигналов в ядре нет, поэтому перехват 0x03 делает
/// сам shell. Все текущие программы в /bin stdin не читают.
/// Ожидание ребёнка с параллельным контролем stdin.
///
/// Цикл: poll(stdin, timeout=0) -> wait4(WNOHANG) -> yield. Так shell
/// не теряет управление: Ctrl+C прерывает ребёнка, а завершение
/// ребёнка обнаруживается без блокировки.
///
/// Байты, не являющиеся Ctrl+C, возвращаются редактору через
/// `push_unread` — набранное пользователем не теряется.
///
/// Гонка (задокументирована в README): между poll и read другой
/// процесс может забрать байт, тогда read() заблокируется до
/// следующего нажатия. Это задерживает реакцию на Ctrl+C, но не
/// вешает систему: следующий символ разбудит чтение.
fn wait_child(pid: i64, editor: &mut LineEditor) -> ChildOutcome {
    let mut status: i32 = 0;
    loop {
        if sys::stdin_ready() {
            let mut buf = [0u8; 64];
            let n = sys::read(0, &mut buf);
            if n > 0 {
                let bytes = &buf[..n as usize];
                if bytes.contains(&0x03) {
                    // Байты до Ctrl+C не возвращаем: ^C отбрасывает
                    // строку целиком (как в POSIX-shell).
                    sys::write_str("^C\n");
                    if sys::kill(pid) < 0 {
                        // Ребёнок уже завершился сам.
                        break;
                    }
                    // Забираем статус, чтобы не оставлять exit_pending.
                    sys::wait4(pid, &mut status, sys::WNOHANG);
                    return ChildOutcome::Interrupted;
                }
                editor.push_unread(bytes);
            }
        }

        match sys::wait4(pid, &mut status, sys::WNOHANG) {
            r if r == pid => return ChildOutcome::Exited(status),
            // -ECHILD: ребёнок уже завершён и его статус забран другим
            // вызовом wait4 (например, после kill). Это не ошибка.
            r if r == -sys::ECHILD => return ChildOutcome::Gone,
            r if r < 0 => return ChildOutcome::Failed(r),
            // 0 — ребёнок жив, идём дальше.
            _ => sys::yield_now(),
        }
    }

    match sys::wait4(pid, &mut status, sys::WNOHANG) {
        r if r == pid => ChildOutcome::Exited(status),
        _ => ChildOutcome::Interrupted,
    }
}

fn run_program(name: &str, editor: &mut LineEditor) {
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

    match wait_child(pid, editor) {
        ChildOutcome::Exited(status) => {
            sys::write_str("ush: exit code ");
            print_num(((status >> 8) & 0xff) as i64);
            sys::write_str("\n");
        }
        ChildOutcome::Interrupted => sys::write_str("ush: interrupted\n"),
        ChildOutcome::Gone => {}
        ChildOutcome::Failed(code) => errno("wait4", code),
    }
}
