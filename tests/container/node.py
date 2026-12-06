"""Start the local daemons and prepare the dedicated status export account."""

import os
from pathlib import Path
import pwd
import signal
import socket
import stat
import subprocess
import sys
import time


STATE = Path("/state")
EXPORT = Path("/srv/fleet-export")
SSHD = "/usr/sbin/sshd"


def private_write(path, data):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "wb") as file:
        file.write(data)


def run_node():
    operator = pwd.getpwnam("fleet-proof")
    host_key = STATE / "ssh-host"
    if not host_key.exists():
        subprocess.run(("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", host_key), check=True)
    Path("/run/sshd").mkdir(exist_ok=True)
    config = STATE / "sshd_config"
    private_write(config, f"""\
Port 2222
HostKey {host_key}
PidFile /run/sshd-proof.pid
AuthorizedKeysFile {EXPORT}/authorized_keys
AllowUsers fleet-export
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
PermitRootLogin no
PermitTTY no
PermitUserRC no
DisableForwarding yes
ForceCommand /bin/sh /harness/export.sh
""".encode())
    subprocess.run((SSHD, "-t", "-f", config), check=True)

    stopping = False

    def stop(_signal, _frame):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    children = []
    try:
        options = dict(user=operator.pw_uid, group=operator.pw_gid, extra_groups=[], cwd=STATE / "h")
        children.append(subprocess.Popen(("oxidepmd",), **options))
        children.append(subprocess.Popen(("fleetd",), **options))
        children.append(subprocess.Popen((SSHD, "-D", "-e", "-f", config)))
        while not stopping:
            for child in children:
                if child.poll() is not None:
                    raise RuntimeError(f"{child.args[0]} exited with status {child.returncode}")
            time.sleep(0.1)
    finally:
        for child in children:
            if child.poll() is None:
                child.terminate()
        for child in children:
            try:
                child.wait(timeout=2)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


def health():
    if not stat.S_ISSOCK((STATE / "o/daemon.sock").stat().st_mode):
        raise RuntimeError("OxidePM socket is unavailable")
    with socket.create_connection(("127.0.0.1", 2222), timeout=1):
        pass


def stage_export(name):
    limit = 512 * 1024
    data = sys.stdin.buffer.read(limit + 1)
    if not 0 < len(data) <= limit:
        raise ValueError("invalid export file size")
    user = pwd.getpwnam("fleet-export")
    staged = EXPORT / f".{name}.incoming"
    private_write(staged, data)
    os.chown(staged, user.pw_uid, user.pw_gid)
    staged.replace(EXPORT / name)


if __name__ == "__main__":
    os.umask(0o077)
    args = sys.argv[1:]
    if not args:
        run_node()
    elif args == ["health"]:
        health()
    elif args in (["export.json"], ["authorized_keys"]):
        stage_export(args[0])
    else:
        sys.exit("invalid proof node operation")
