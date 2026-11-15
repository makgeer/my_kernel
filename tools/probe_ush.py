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
STEPS = [
    ("ush> ", "ush\n", 40),
    ("Commands:", "help\n", 20),
    ("hello-from-ring3", "echo hello-from-ring3\n", 20),
    ("hello.elf", "ls /bin\n", 20),
    ("ush: exit code 0", "run hello\n", 30),
    ("ush> ", "pid\n", 20),
    ("user shell (PID", "exit\n", 20),
]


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
    failed = None
    try:
        if not reader.wait_for("Welcome to Malinka shell!", timeout):
            result = "NO_PROMPT"
        else:
            time.sleep(1)
            result = "OK"
            for marker, command, step_timeout in STEPS:
                sock.sendall(command.encode())
                if not reader.wait_for(marker, step_timeout):
                    result = f"MISSING: {marker!r} after {command!r}"
                    failed = marker
                    break
                time.sleep(0.4)
    finally:
        reader.stop = True
        try:
            sock.sendall(b"exit\n")
            time.sleep(1)
        except OSError:
            pass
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
