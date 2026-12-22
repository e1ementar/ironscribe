#!/usr/bin/env python3
"""Minimal local dev server for Ironscribe's static site.

Serves `site/` with live reload and automatically runs `scripts/build-site.py`
whenever `scripts/build-site.py` or `CHANGELOG.md` changes.
"""

from __future__ import annotations

import argparse
import mimetypes
import os
import pathlib
import subprocess
import sys
import threading
import time
import urllib.parse
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = pathlib.Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
BUILD_SCRIPT = ROOT / "scripts" / "build-site.py"
BUILD_INPUTS = (BUILD_SCRIPT, ROOT / "CHANGELOG.md")
POLL_SECONDS = 0.3

RELOAD_SCRIPT = b"""(function () {
  var current = null;
  function poll() {
    fetch("/__dev/version", { cache: "no-store" })
      .then(function (r) { return r.ok ? r.text() : null; })
      .then(function (v) {
        if (v === null) return;
        if (current === null) {
          current = v;
        } else if (v !== current) {
          window.location.reload();
        }
      })
      .catch(function () {});
  }
  poll();
  window.setInterval(poll, 400);
})();
"""

RELOAD_TAG = b'<script src="/__dev/reload.js" defer></script>'


def snapshot_paths(paths: tuple[pathlib.Path, ...]) -> dict[str, int]:
    snap: dict[str, int] = {}
    for p in paths:
        try:
            snap[str(p)] = p.stat().st_mtime_ns
        except FileNotFoundError:
            pass
    return snap


def snapshot_tree(root: pathlib.Path) -> dict[str, int]:
    snap: dict[str, int] = {}
    for p in root.rglob("*"):
        if p.is_file():
            try:
                snap[str(p)] = p.stat().st_mtime_ns
            except FileNotFoundError:
                pass
    return snap


class DevState:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._version = 1

    @property
    def version(self) -> int:
        with self._lock:
            return self._version

    def bump(self) -> int:
        with self._lock:
            self._version += 1
            return self._version


def run_build() -> bool:
    result = subprocess.run(
        [sys.executable, str(BUILD_SCRIPT)],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    if result.returncode == 0:
        msg = result.stdout.strip()
        if msg:
            print(f"[build] {msg}", flush=True)
        return True
    err = (result.stderr or result.stdout).strip()
    print(f"[build] FAILED:\n{err}", file=sys.stderr, flush=True)
    return False


def watch_loop(state: DevState, stop: threading.Event) -> None:
    last_build = snapshot_paths(BUILD_INPUTS)
    last_site = snapshot_tree(SITE)

    while not stop.wait(POLL_SECONDS):
        cur_build = snapshot_paths(BUILD_INPUTS)
        if cur_build != last_build:
            last_build = cur_build
            print("[watch] Generator input changed, rebuilding...", flush=True)
            run_build()

        cur_site = snapshot_tree(SITE)
        if cur_site != last_site:
            last_site = cur_site
            v = state.bump()
            print(f"[reload] Site updated (v{v})", flush=True)


def resolve_site_path(raw_path: str) -> tuple[pathlib.Path | None, str | None]:
    """Return (file_path, redirect_location) for a request path."""
    path = urllib.parse.unquote(urllib.parse.urlsplit(raw_path).path)
    if path == "/ironscribe":
        return None, "/ironscribe/"
    if path.startswith("/ironscribe/"):
        path = path[len("/ironscribe") :]

    rel = path.lstrip("/")
    candidate = (SITE / rel).resolve()
    site_root = SITE.resolve()
    try:
        candidate.relative_to(site_root)
    except ValueError:
        return None, None

    if candidate.is_dir():
        if not path.endswith("/"):
            return None, urllib.parse.urlsplit(raw_path).path + "/"
        index = candidate / "index.html"
        return (index if index.is_file() else None), None

    return (candidate if candidate.is_file() else None), None


class SiteHandler(BaseHTTPRequestHandler):
    state: DevState

    def do_HEAD(self) -> None:
        self._handle(send_body=False)

    def do_GET(self) -> None:
        self._handle(send_body=True)

    def _handle(self, send_body: bool) -> None:
        parsed = urllib.parse.urlsplit(self.path)
        if parsed.path == "/__dev/version":
            self._send_bytes(
                HTTPStatus.OK,
                "text/plain; charset=utf-8",
                str(self.state.version).encode("ascii"),
                send_body,
            )
            return
        if parsed.path == "/__dev/reload.js":
            self._send_bytes(
                HTTPStatus.OK,
                "application/javascript; charset=utf-8",
                RELOAD_SCRIPT,
                send_body,
            )
            return

        target, redirect = resolve_site_path(self.path)
        if redirect is not None:
            location = redirect
            if parsed.query:
                location += "?" + parsed.query
            self.send_response(HTTPStatus.FOUND)
            self.send_header("Location", location)
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            return

        status = HTTPStatus.OK
        if target is None:
            status = HTTPStatus.NOT_FOUND
            fallback = SITE / "404.html"
            if fallback.is_file():
                target = fallback
            else:
                self._send_bytes(status, "text/plain; charset=utf-8", b"Not Found\n", send_body)
                return

        data = target.read_bytes()
        ctype, _ = mimetypes.guess_type(target.name)
        if ctype is None:
            ctype = "application/octet-stream"
        if ctype.startswith("text/") or ctype in ("application/javascript", "application/json", "image/svg+xml"):
            content_type = f"{ctype}; charset=utf-8"
        else:
            content_type = ctype

        if ctype == "text/html":
            marker = b"</body>"
            if marker in data:
                data = data.replace(marker, RELOAD_TAG + b"\n" + marker, 1)
            else:
                data = data + b"\n" + RELOAD_TAG

        self._send_bytes(status, content_type, data, send_body)

    def _send_bytes(self, status: HTTPStatus, content_type: str, data: bytes, send_body: bool) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        if send_body:
            self.wfile.write(data)

    def log_message(self, format: str, *args: object) -> None:
        if self.path.startswith("/__dev/"):
            return
        super().log_message(format, *args)


class ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


def main() -> int:
    parser = argparse.ArgumentParser(description="Serve site/ with auto-rebuild and live reload.")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=int(os.environ.get("PORT", "4173")))
    args = parser.parse_args()

    mimetypes.add_type("image/webp", ".webp")
    mimetypes.add_type("application/manifest+json", ".webmanifest")

    state = DevState()
    stop = threading.Event()
    watcher = threading.Thread(target=watch_loop, args=(state, stop), daemon=True)
    watcher.start()

    class BoundHandler(SiteHandler):
        pass

    BoundHandler.state = state

    server = ReusableThreadingHTTPServer((args.host, args.port), BoundHandler)
    print(f"Ironscribe site dev server: http://{args.host}:{args.port}/ (RU: /ru/)", flush=True)
    print("Watching scripts/build-site.py, CHANGELOG.md, and site/ ...", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nStopping dev server.", flush=True)
    finally:
        stop.set()
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
