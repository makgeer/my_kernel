//! Построчный редактор для user-space shell.
//!
//! Возможности: Backspace (в том числе в середине строки), стрелки
//! влево/вправо, история последних команд по стрелкам вверх/вниз.
//! Ввод и вывод — через syscalls read(0)/write(1), поэтому редактор
//! работает и с PS/2-клавиатурой, и с COM1: ядро приводит стрелки
//! к последовательностям ESC [ A/B/C/D в обоих случаях.
//!
//! Редактирование в середине строки перерисовывает её целиком:
//! `\r` + `ESC[K` + prompt + буфер. Это дешевле, чем считать позицию
//! курсора по экрану, и не зависит от ширины терминала.

use crate::sys;

/// Максимальная длина строки.
pub const LINE_MAX: usize = 128;

/// Байты, прочитанные «мимо» редактора (например, при опросе stdin во
/// время ожидания ребёнка), но не относящиеся к Ctrl+C. Возвращаются в
/// поток ввода перед следующим обращением к ядру, чтобы не терять
/// набранное пользователем.
const UNREAD_MAX: usize = 128;
/// Глубина истории команд.
const HISTORY_MAX: usize = 8;
/// Размер буфера упреждающего чтения.
const PENDING_MAX: usize = 64;

pub struct LineEditor {
    prompt: &'static str,
    buf: [u8; LINE_MAX],
    len: usize,
    cursor: usize,
    /// Кольцевой буфер истории: [0] — самая старая.
    hist: [[u8; LINE_MAX]; HISTORY_MAX],
    hist_len: [usize; HISTORY_MAX],
    hist_count: usize,
    /// 0 — текущая набираемая строка, 1 — последняя команда и т.д.
    hist_pos: usize,
    pending: [u8; PENDING_MAX],
    pending_len: usize,
    pending_pos: usize,
    /// Байты, прочитанные вне редактора (опрос stdin при ожидании
    /// ребёнка). Доставляются раньше обращений к ядру.
    unread: [u8; UNREAD_MAX],
    unread_len: usize,
}

impl LineEditor {
    pub const fn new(prompt: &'static str) -> Self {
        Self {
            prompt,
            buf: [0u8; LINE_MAX],
            len: 0,
            cursor: 0,
            hist: [[0u8; LINE_MAX]; HISTORY_MAX],
            hist_len: [0usize; HISTORY_MAX],
            hist_count: 0,
            hist_pos: 0,
            pending: [0u8; PENDING_MAX],
            pending_len: 0,
            pending_pos: 0,
            unread: [0u8; UNREAD_MAX],
            unread_len: 0,
        }
    }

    /// Возвращает байты, прочитанные вне редактора, в поток ввода.
    ///
    /// Используется, когда опрос stdin во время ожидания ребёнка
    /// вытащил байты, не относящиеся к управляющим последовательностям:
    /// без этого набранное пользователем молча терялось бы.
    /// Если буфер переполнен — лишние байты отбрасываются (ввод всё
    /// равно уже изъят из ядра, а вешать shell из-за переполнения
    /// нельзя).
    pub fn push_unread(&mut self, bytes: &[u8]) {
        let free = UNREAD_MAX - self.unread_len;
        let n = bytes.len().min(free);
        self.unread[self.unread_len..self.unread_len + n].copy_from_slice(&bytes[..n]);
        self.unread_len += n;
    }

    /// Текущая строка (после успешного read_line).
    pub fn line(&self, len: usize) -> &str {
        core::str::from_utf8(&self.buf[..len]).unwrap_or("")
    }

    /// Копирует текущую строку в предоставленный буфер.
    ///
    /// Используется, когда editor должен быть передан как &mut
    /// (например, в run_program для ожидания ребёнка), но borrow
    /// строки (&str из line()) блокирует mutable borrow.
    pub fn line_copy(&self, len: usize, out: &mut [u8; LINE_MAX]) -> usize {
        let n = len.min(out.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        n
    }

    /// Читает порцию байт из stdin. `false` — конец ввода.
    fn fill(&mut self) -> bool {
        let n = sys::read(0, &mut self.pending);
        if n <= 0 {
            return false;
        }
        self.pending_len = n as usize;
        self.pending_pos = 0;
        true
    }

    fn next_byte(&mut self) -> Option<u8> {
        // Сначала — байты, возвращённые извне (см. push_unread).
        if self.unread_len > 0 {
            let b = self.unread[0];
            self.unread.copy_within(1..self.unread_len, 0);
            self.unread_len -= 1;
            return Some(b);
        }
        if self.pending_pos >= self.pending_len && !self.fill() {
            return None;
        }
        let b = self.pending[self.pending_pos];
        self.pending_pos += 1;
        Some(b)
    }

    /// НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): читает один байт из stdin (через unread/pending).
    ///
    /// Используется пагинацией ush: между страницами shell ждёт
    /// Enter/`q`, не перерисовывая строку. Возвращает `None` при
    /// закрытии ввода.
    pub fn read_byte(&mut self) -> Option<u8> {
        self.next_byte()
    }

    /// Читает хвост ESC-последовательности и возвращает финальный
    /// символ (A/B/C/D) или 0, если последовательность неизвестна.
    fn read_csi(&mut self) -> u8 {
        if self.next_byte() != Some(b'[') {
            return 0;
        }
        match self.next_byte() {
            Some(c @ (b'A' | b'B' | b'C' | b'D')) => c,
            _ => 0,
        }
    }

    fn put(s: &str) {
        sys::write_str(s);
    }

    /// Перерисовывает строку и ставит курсор в позицию `cursor`.
    fn redraw(&self) {
        Self::put("\r\x1b[K");
        Self::put(self.prompt);
        let _ = sys::write(1, &self.buf[..self.len]);
        for _ in self.cursor..self.len {
            Self::put("\x1b[D");
        }
    }

    fn insert(&mut self, b: u8) {
        if self.len >= LINE_MAX {
            return;
        }
        if self.cursor == self.len {
            self.buf[self.len] = b;
            self.len += 1;
            self.cursor += 1;
            sys::write_byte(b);
        } else {
            self.buf.copy_within(self.cursor..self.len, self.cursor + 1);
            self.buf[self.cursor] = b;
            self.len += 1;
            self.cursor += 1;
            self.redraw();
        }
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        if self.cursor == self.len {
            self.len -= 1;
            self.cursor -= 1;
            Self::put("\x08 \x08");
        } else {
            self.buf.copy_within(self.cursor..self.len, self.cursor - 1);
            self.len -= 1;
            self.cursor -= 1;
            self.redraw();
        }
    }

    fn push_history(&mut self) {
        if self.len == 0 {
            return;
        }
        // Дубликат последней команды не записываем.
        if self.hist_count > 0 {
            let last = (self.hist_count - 1) % HISTORY_MAX;
            if self.hist_len[last] == self.len
                && self.hist[last][..self.len] == self.buf[..self.len]
            {
                return;
            }
        }
        let idx = self.hist_count % HISTORY_MAX;
        self.hist[idx][..self.len].copy_from_slice(&self.buf[..self.len]);
        self.hist_len[idx] = self.len;
        self.hist_count += 1;
    }

    /// Загружает строку истории в буфер и перерисовывает её.
    fn load_history(&mut self) {
        if self.hist_pos == 0 {
            self.len = 0;
        } else {
            // hist_pos=1 — самая свежая команда.
            let back = self.hist_pos - 1;
            let idx = (self.hist_count - 1 - back) % HISTORY_MAX;
            let n = self.hist_len[idx];
            self.buf[..n].copy_from_slice(&self.hist[idx][..n]);
            self.len = n;
        }
        self.cursor = self.len;
        self.redraw();
    }

    /// Читает строку до Enter. Возвращает её длину или None при
    /// закрытии stdin.
    pub fn read_line(&mut self) -> Option<usize> {
        self.len = 0;
        self.cursor = 0;
        self.hist_pos = 0;
        Self::put(self.prompt);

        loop {
            let b = self.next_byte()?;
            match b {
                b'\r' | b'\n' => {
                    // Терминал ядра сам превращает '\n' в CRLF при выводе,
                    // поэтому достаточно одного '\n' (иначе в логе "\r\r\n").
                    Self::put("\n");
                    let n = self.len;
                    self.push_history();
                    return Some(n);
                }
                0x7f | 0x08 => self.backspace(),
                // Ctrl+C: отменить набираемую строку, оставить чистый
                // prompt. Строка не выполняется и не попадает в историю.
                0x03 => {
                    Self::put("^C\n");
                    self.len = 0;
                    self.cursor = 0;
                    self.hist_pos = 0;
                    Self::put(self.prompt);
                }
                // Ctrl+D: на пустой строке — EOF (read_line -> None,
                // shell завершается). На непустой — игнорируется,
                // чтобы не удалять набор случайно.
                0x04 => {
                    if self.len == 0 {
                        Self::put("\n");
                        return None;
                    }
                }
                0x1b => match self.read_csi() {
                    b'A' => {
                        if self.hist_pos < self.hist_count {
                            self.hist_pos += 1;
                            self.load_history();
                        }
                    }
                    b'B' => {
                        if self.hist_pos > 0 {
                            self.hist_pos -= 1;
                            self.load_history();
                        }
                    }
                    b'C' => {
                        if self.cursor < self.len {
                            self.cursor += 1;
                            Self::put("\x1b[C");
                        }
                    }
                    b'D' => {
                        if self.cursor > 0 {
                            self.cursor -= 1;
                            Self::put("\x1b[D");
                        }
                    }
                    _ => {}
                },
                // Управляющие символы (Tab, Ctrl-*) игнорируем.
                b if (0x20..0x7f).contains(&b) => self.insert(b),
                _ => {}
            }
        }
    }
}
