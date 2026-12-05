"""Check a packaged Tor helper's local managed transport handshake."""
import os
import re
import subprocess
import sys
import tempfile


def check(program):
    env = {key: value for key, value in os.environ.items() if not key.startswith("TOR_PT_")}
    with tempfile.TemporaryDirectory() as state:
        env.update(TOR_PT_MANAGED_TRANSPORT_VER="1", TOR_PT_STATE_LOCATION=state,
                   TOR_PT_CLIENT_TRANSPORTS="webtunnel", TOR_PT_EXIT_ON_STDIN_CLOSE="1")
        result = subprocess.run([program], env=env, input="", capture_output=True,
                                text=True, timeout=15, check=True)
    lines = result.stdout.splitlines()
    ports = re.findall(r"^CMETHOD webtunnel socks5 127\.0\.0\.1:(\d+)$", result.stdout, re.MULTILINE)
    if ("VERSION 1" not in lines or "CMETHODS DONE" not in lines or len(ports) != 1
            or not 0 < int(ports[0]) < 65536 or any("ERROR" in line for line in lines)):
        raise SystemExit("WebTunnel did not advertise a local SOCKS5 listener")
    print("WebTunnel managed transport ready on loopback")


if __name__ == "__main__":
    check(sys.argv[1])
