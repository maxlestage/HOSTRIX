"""An HTTP API in Python (Flask), ready for HOSTRIX: gunicorn serves it on
$PORT, it answers /health, and gunicorn stops it cleanly on SIGTERM."""

from flask import Flask

app = Flask(__name__)


@app.get("/")
def hello():
    return {"message": "Hello from Python"}


@app.get("/health")
def health():
    return "ok"
