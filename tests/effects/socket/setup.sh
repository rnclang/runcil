python3 - <<'PY'
import os
import socket

with socket.socket(socket.AF_UNIX) as endpoint:
    endpoint.bind("/srv/endpoint.sock")
os.chmod("/srv/endpoint.sock", 0o660)
PY
