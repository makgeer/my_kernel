#!/usr/bin/env python3
"""probe_ush.py — проверка user-space shell (ring 3) без GUI.

Запускает Bochs (nogui + COM1 socket), ждёт приглашение kernel shell,
выполняет `ush`, затем набор команд внутри user shell и сохраняет
serial-лог. Окно не создаётся, экран не затрагивается.

Запуск: python3 tools/probe_ush.py [--timeout СЕК]
"""

import os
import socket
import subprocess
import sys
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BOCHS = os.path.join(ROOT, "bochs-bin", "bin", "bochs")
CONF = "bochsrc.bxrc"
HOST = "127.0.0.1"
PORT = 8888
SERIAL_LOG = os.path.join(ROOT, "probe_ush.log")
BOCHS_LOG = os.path.join(ROOT, "probe_ush_bochs.out")

# Сценарий: (что ждём, что отправляем, таймаут)
#
# Поиск маркеров ПОСЛЕДОВАТЕЛЬНЫЙ (Reader.wait_for_new): каждый шаг
# рассматривает только вывод, появившийся после предыдущего маркера.
# Иначе "/bin" совпал бы с эхом команды `cd /bin`, а "--More--" — с
# более ранним выводом, и тест проходил бы, ничего не проверяя.
#
# `\x03` = Ctrl+C, `\x04` = Ctrl+D (отправляются без Enter: их читает
# poll/read внутри ush).
#
# Последний шаг — Ctrl+D, а НЕ `exit`: ush выходит, остаётся kernel
# shell, а `exit` в kernel shell останавливает систему (cli+hlt),
# поэтому слать его в завершающей фазе нельзя.
STEPS = [
    ("ush> ", "ush\n", 40),
    ("Commands:", "help\n", 20),
    ("hello-from-ring3", "echo hello-from-ring3\n", 20),
    ("hello.elf", "ls /bin\n", 20),
    # A3: run резолвит относительное имя в /bin/<name>.elf и ждёт ребёнка.
    ("ush: exit code 0", "run hello\n", 30),
    # A3.3: Ctrl+C убивает запущенную программу, shell остаётся жив.
    ("ush: spawn /bin/loop_a.elf", "run loop_a\n", 30),
    ("ush: interrupted", "\x03", 30),
    ("ush> ", "pid\n", 20),
    # A3.4: cd/pwd и ls без аргумента (ls резолвит путь от cwd).
    ("ush> ", "cd /bin\n", 20),
    ("/bin", "pwd\n", 20),
    ("init.elf", "ls\n", 20),
    # A3.6 + A3.5: cat текстового узла вне /bin и постраничный вывод.
    ("--More--", "cat /etc/motd\n", 30),
    ("End of message", "\n", 20),
    # A3.3: Ctrl+D на пустой строке возвращает в kernel shell.
    ("user shell (PID", "exit\n", 20),
    ("ush> ", "ush\n", 40),
    ("user shell (PID", "\x04", 20),
]


class Reader(threading.Thread):
    def __init__(self, sock):
        super().__init__(daemon=True)
        self.sock = sock
        self.buf = bytearray()
        self.lock = threading.Lock()
        self.stop = False
        # Курсор последовательного поиска: позиция, до которой вывод уже
        # был сопоставлен с маркером. Двигает его только основной поток.
        self.consumed = 0

    def run(self):
        while not self.stop:
            try:
                data = self.sock.recv(4096)
                if not data:
                    break
                with self.lock:
                    self.buf.extend(data)
            except socket.timeout:
                continue
            except OSError:
                break

    def text(self):
        with self.lock:
            return self.buf.decode("utf-8", "replace")

    def wait_for_new(self, marker, timeout):
        """Ждёт `marker` в выводе, появившемся после предыдущего шага.

        Возвращает True и сдвигает курсор за найденный маркер. Такой
        поиск не даёт совпасть с более ранним выводом (в отличие от
        поиска по всему буферу).
        """
        deadline = time.time() + timeout
        while time.time() < deadline:
            text = self.text()
            idx = text.find(marker, self.consumed)
            if idx >= 0:
                self.consumed = idx + len(marker)
                return True
            time.sleep(0.2)
        return False

    def dump(self):
        with self.lock:
            data = bytes(self.buf)
        with open(SERIAL_LOG, "wb") as f:
            f.write(data)
        return len(data)


def connect(deadline):
    last = None
    while time.time() < deadline:
        try:
            s = socket.create_connection((HOST, PORT), timeout=2)
            s.settimeout(1)
            return s
        except OSError as e:
            last = e
            time.sleep(0.5)
    sys.exit(f"COM1 connect failed: {last}")


def main():
    timeout = 120
    if "--timeout" in sys.argv:
        timeout = int(sys.argv[sys.argv.index("--timeout") + 1])

    if not os.path.exists(BOCHS):
        sys.exit(f"no bochs binary: {BOCHS}")

    out = open(BOCHS_LOG, "wb")
    proc = subprocess.Popen(
        [BOCHS, "-q", "-unlock", "-f", CONF],
        cwd=ROOT,
        stdout=out,
        stderr=subprocess.STDOUT,
        stdin=subprocess.DEVNULL,
    )
    sock = connect(time.time() + 60)
    reader = Reader(sock)
    reader.start()

    result = "UNKNOWN"
    failed = None
    try:
        if not reader.wait_for_new("Welcome to Malinka shell!", timeout):
            result = "NO_PROMPT"
        else:
            time.sleep(1)
            result = "OK"
            for marker, command, step_timeout in STEPS:
                sock.sendall(command.encode())
                if not reader.wait_for_new(marker, step_timeout):
                    result = f"MISSING: {marker!r} after {command!r}"
                    failed = marker
                    break
                time.sleep(0.4)
    finally:
        # ВАЖНО: просто close() при работающем фоновом recv() оставляет
        # сокет в CLOSE-WAIT — серверная сторона (Bochs) висит в
        # FIN-WAIT-2, порт 8888 остаётся занятым, и СЛЕДУЮЩИЙ запуск
        # Bochs падает с "com1: bind() or listen() failed".
        # Порядок обязателен: shutdown (будит recv) -> join -> close.
        reader.stop = True
        try:
            sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        reader.join(timeout=2)
        try:
            sock.close()
        except OSError:
            pass
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
        size = reader.dump()
        print(f"RESULT: {result}")
        print(f"serial: {SERIAL_LOG} ({size} bytes)")
        print("--- last 50 lines ---")
        lines = reader.text().splitlines()
        for line in lines[-50:]:
            print(line)
        if failed:
            sys.exit(1)


if __name__ == "__main__":
    main()
