#!/usr/bin/env python3
"""Verify the playtest CLI against a loopback-only OpenAI-compatible fixture."""

from collections import deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import runpy
import sys
import tempfile
from threading import Thread
import unittest
from unittest.mock import patch

PLAYTEST = Path(__file__).with_name("playtest.py")


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        tools = {item["function"]["name"] for item in request.get("tools", [])}
        last = request["messages"][-1]
        message = {"role": "assistant", "content": "Герои идут дальше. <script>test</script>"}
        call = None
        if self.headers.get("Authorization") == "Bearer reject-fixture":
            self.send_error(401)
            return
        if last["role"] == "tool":
            pass
        elif "answer_question" in tools and ("?" in last["content"] or "propose_stakes" not in tools):
            self.server.story = deque([
                ("advance_scene", {"to": "west-arch"}), ("advance_scene", {"to": "finale"}),
                ("finish_campaign", {"outcome": "victory", "summary": "Партия победила."}),
                ("advance_scene", {"to": "act2-finale"}),
                ("finish_campaign", {"outcome": "victory", "summary": "Партия победила."}),
                ("advance_scene", {"to": "act3-finale"}),
                ("finish_campaign", {"outcome": "victory", "summary": "Партия победила."}),
            ])
            call = ("answer_question", {"answer": "У двери видны следы."})
        elif "propose_stakes" in tools:
            call = ("propose_stakes", {"understood_intent": "Продвинуться", "dc": None,
                                       "failure_cost": "", "safe_fallback": ""})
        elif "advance_scene" in tools:
            call = self.server.story.popleft()
        if call:
            name, args = call
            message = {"role": "assistant", "content": None, "tool_calls": [
                {"id": "test-call", "type": "function",
                 "function": {"name": name, "arguments": json.dumps(args)}},
            ]}
        body = json.dumps({"choices": [{"message": message, "finish_reason": "stop"}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class PlaytestCli(unittest.TestCase):
    def test_campaigns_and_reports(self):
        main = runpy.run_path(str(PLAYTEST))["main"]
        namespace = main.__globals__
        driver = namespace["build_driver"]()
        with tempfile.TemporaryDirectory() as temporary, ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            settings = {"LLM_BASE_URL": f"http://127.0.0.1:{server.server_port}/v1", "LLM_API_KEY": "fixture",
                        "LLM_MODEL_DM": "fixture-model", "LLM_ALLOW_PRIVATE_URLS": "true"}
            args = ["--campaign", "oneshot,evening,saga", "--players", "3",
                    "--resolve", "deadline", "--window", "15m", "--timeout", "45"]
            try:
                with patch.dict(namespace, ROOT=Path(temporary), local_settings=lambda: settings,
                                build_driver=lambda: driver), patch.object(sys, "argv", [str(PLAYTEST), *args]):
                    self.assertEqual(main(), 0)
                batch, = (Path(temporary) / ".dev-data/playtests").iterdir()
                (batch / "index.html").unlink()
                with patch.object(sys, "argv", [str(PLAYTEST), "--render", str(batch)]):
                    self.assertEqual(main(), 0)
                self.assertTrue((batch / "index.html").is_file())
                for mode, acts in namespace["CAMPAIGNS"].items():
                    folder = batch / mode
                    run = json.loads((folder / "run.json").read_text(encoding="utf-8"))
                    finish, = (entry for entry in run["entries"] if entry["kind"] == "finish")
                    self.assertEqual((finish["outcome"], finish["act"]), ("victory", acts))
                    html = (folder / "report.html").read_text(encoding="utf-8")
                    self.assertIn("&lt;script&gt;", html)
                    self.assertNotIn("<script>", html)
                    self.assertTrue((folder / "assets/tavern.png").read_bytes().startswith(b"\x89PNG"))
                run_mode = namespace["run_mode"]

                def reject_first(driver, folder, args, mode, credentials):
                    if mode == "oneshot":
                        credentials = {**credentials, "LLM_API_KEY": "reject-fixture"}
                    return run_mode(driver, folder, args, mode, credentials)

                with patch.dict(namespace, ROOT=Path(temporary), local_settings=lambda: settings,
                                build_driver=lambda: driver, run_mode=reject_first), patch.object(
                                    sys, "argv", [str(PLAYTEST), "--campaign", "oneshot,evening", "--timeout", "45"]
                                ):
                    self.assertEqual(main(), 1)
                partial, = (path for path in batch.parent.iterdir() if path != batch)
                report = json.loads((partial / "oneshot/run.json").read_text(encoding="utf-8"))
                self.assertTrue(report["error"])
                self.assertTrue(any(entry["kind"] == "window" for entry in report["entries"]))
                self.assertNotIn("reject-fixture", json.dumps(report))
                self.assertTrue((partial / "index.html").is_file())
                other = json.loads((partial / "evening/run.json").read_text(encoding="utf-8"))
                self.assertIsNone(other["error"])
            finally:
                server.shutdown()
                thread.join()


if __name__ == "__main__":
    unittest.main()
