"""Run the real credential-helper test in an owned Secret Service and D-Bus session."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def run_session():
    with tempfile.TemporaryDirectory(prefix="studio-registry-store-") as directory:
        root = Path(directory)
        env = os.environ.copy()
        for key in ["GNOME_KEYRING_CONTROL", "GNOME_KEYRING_PID"]:
            env.pop(key, None)
        for key, name in [("XDG_DATA_HOME", "data"), ("XDG_CONFIG_HOME", "config"),
                          ("XDG_CACHE_HOME", "cache"), ("XDG_RUNTIME_DIR", "runtime")]:
            path = root / name
            path.mkdir(mode=0o700)
            env[key] = str(path)
        control = root / "control"
        control.mkdir(mode=0o700)
        daemon = subprocess.Popen(
            [env.get("STUDIO_TEST_KEYRING_DAEMON", "gnome-keyring-daemon"),
             "--foreground", "--unlock", "--components=secrets", "--control-directory", str(control)],
            env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            daemon.stdin.write(b"owned-test-store-password\n")
            daemon.stdin.close()
            deadline = time.monotonic() + 10
            while True:
                assert daemon.poll() is None, "Owned credential service exited"
                ready = subprocess.run(
                    ["dbus-send", "--session", "--dest=org.freedesktop.DBus", "--type=method_call",
                     "--print-reply", "/org/freedesktop/DBus", "org.freedesktop.DBus.NameHasOwner",
                     "string:org.freedesktop.secrets"], env=env, capture_output=True, timeout=2)
                if ready.returncode == 0 and b"boolean true" in ready.stdout:
                    break
                assert time.monotonic() < deadline, "Owned credential service did not start"
                time.sleep(0.1)
            subprocess.run(
                ["cargo", "test", "--locked", "--lib",
                 "registry_credentials::tests::native_store_retains_signin_after_source_helper_is_removed",
                 "--", "--ignored", "--exact"], env=env, check=True, timeout=1200)
        finally:
            if daemon.poll() is None:
                daemon.terminate()
                try:
                    daemon.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    daemon.kill()
                    daemon.wait(timeout=5)


if __name__ == "__main__":
    if sys.argv[1:] == ["--owned-session"]:
        run_session()
    else:
        subprocess.run(["dbus-run-session", "--", sys.executable, __file__, "--owned-session"], check=True)
