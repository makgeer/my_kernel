#!/usr/bin/env python3
"""probe_keyboard.py — рантайм-проверка разбора PS/2-скан-кодов без GUI.

Зачем отдельный скрипт: probe_ush.py и probe_syscall.py вводят команды по
serial (COM1), а serial-путь отдаёт готовые ASCII-байты и минует разбор
скан-кодов. Состояние Shift живёт именно в этом разборе, поэтому проверить
его serial-вводом нельзя — нужен self-test внутри ядра (команда
`test_keyboard`), а этот скрипт запускает его и читает вывод из serial-лога.

Bochs: nogui + COM1 socket. Окно не создаётся, экран не затрагивается.

Запуск: python3 tools/probe_keyboard.py [--timeout СЕК]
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
SERIAL_LOG = os.path.join(ROOT, "probe_keyboard.log")
BOCHS_LOG = os.path.join(ROOT, "probe_keyboard_bochs.out")

COMMAND = "test_keyboard\n"


class Reader(threading.Thread):
    def __init__(self, sock):
        super().__init__(daemon=True)
        self.sock = sock
        self.buf = bytearray()
        self.lock = threading.Lock()
        self.stop = False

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

    def wait_for(self, marker, timeout):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if marker in self.text():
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
    try:
        if not reader.wait_for("Welcome to Malinka shell!", timeout):
            result = "NO_PROMPT"
        else:
            time.sleep(1)
            sock.sendall(COMMAND.encode())
            if reader.wait_for("KEYBOARD OK", timeout):
                result = "KEYBOARD OK"
            elif reader.wait_for("KEYBOARD FAIL", 10):
                result = "KEYBOARD FAIL"
            else:
                result = "NO_RESULT"
    finally:
        reader.stop = True
        # exit не отправляем: в kernel shell это cli+hlt (останов системы),
        # а VM завершается через terminate() ниже.
        try:
            sock.close()
        except OSError:
            pass
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
        out.close()
        size = reader.dump()
        print(f"RESULT: {result}")
        print(f"serial: {SERIAL_LOG} ({size} bytes)")
        print("--- keyboard test output ---")
        lines = reader.text().splitlines()
        # Печатаем только релевантные строки теста, а не весь лог загрузки.
        started = False
        for line in lines:
            if "[test_keyboard]" in line:
                started = True
            if started:
                print(line)
        if not started:
            print("(маркер [test_keyboard] не найден — последние 30 строк)")
            for line in lines[-30:]:
                print(line)


if __name__ == "__main__":
    main()
