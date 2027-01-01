"""After the other side has closed: can a waiting time still be set, and the rest be read?"""
import socket, struct, sys, time


def pair():
    with socket.create_server(("127.0.0.1", 0)) as server:
        one = socket.create_connection(server.getsockname())
        two, _ = server.accept()
    return one, two


def wait(sock):
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVTIMEO, struct.pack("qi4x" if sys.platform == "darwin" else "qq", 1, 0))


for how in ("only its sending side", "altogether", "altogether, with unread data of ours"):
    near, far = pair()
    if how.endswith("ours"):
        near.sendall(b"x" * 100)
    far.sendall(b"d" * 50_000)
    far.shutdown(socket.SHUT_WR) if how.startswith("only") else far.close()
    time.sleep(0.3)
    got = 0
    try:
        for step in range(100):
            wait(near)
            more = near.recv(8192)
            if not more:
                break
            got += len(more)
            if step == 0 and not how.startswith("only"):
                try:
                    near.sendall(b"ack")  # a TLS client may still write
                except OSError as error:
                    print("   write:", error)
                time.sleep(0.2)
        print(f"closed {how}: read {got} of 50000, end")
    except OSError as error:
        print(f"closed {how}: read {got} of 50000, {error!r}")
