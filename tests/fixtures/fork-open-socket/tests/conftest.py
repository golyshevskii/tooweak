import socket

LEFT, RIGHT = socket.socketpair()
LEFT.send(b"x")
