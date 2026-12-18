"""Unit tests for basalt-manager (stdlib only; run: python -m unittest discover -s tests -v)."""
from __future__ import annotations

import http.server
import io
import json
import os
import sys
import tarfile
import tempfile
import threading
import unittest
import zipfile

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from basalt_manager import config, releases, server, sysutil, upgrade  # noqa: E402
from basalt_manager import cli  # noqa: E402


class VersionTests(unittest.TestCase):
    def test_parse(self):
        self.assertEqual(releases.parse_version("v0.8.0"), (0, 8, 0))
        self.assertEqual(releases.parse_version("0.8"), (0, 8, 0))
        self.assertEqual(releases.parse_version("basalt v1.2.3 built today"), (1, 2, 3))
        self.assertIsNone(releases.parse_version("no digits"))
        self.assertIsNone(releases.parse_version(None))

    def test_version_str(self):
        self.assertEqual(releases.version_str((0, 8, 0)), "v0.8.0")
        self.assertEqual(releases.version_str((1, 10, 2)), "v1.10.2")


SAMPLE_RELEASE = {
    "tag_name": "v0.8.0",
    "name": "Basalt 0.8.0",
    "published_at": "2026-12-15T17:17:53Z",
    "html_url": "https://github.com/jesdga95/basalt/releases/tag/v0.8.0",
    "body": "notes",
    "assets": [
        {"name": "basalt-v0.8.0-linux-arm64.tar.gz", "size": 93423347, "browser_download_url": "https://x/1"},
        {"name": "basalt-v0.8.0-linux-x64.tar.gz", "size": 95759592, "browser_download_url": "https://x/2"},
        {"name": "basalt-v0.8.0-windows-arm64.zip", "size": 90896089, "browser_download_url": "https://x/3"},
        {"name": "basalt-v0.8.0-windows-x64.zip", "size": 91517185, "browser_download_url": "https://x/4"},
        {"name": "release.json", "size": 1088, "browser_download_url": "https://x/5"},
        {"name": "release.json.minisig", "size": 275, "browser_download_url": "https://x/6"},
    ],
}


class ReleaseTests(unittest.TestCase):
    def test_release_info(self):
        info = releases.release_info(SAMPLE_RELEASE)
        self.assertEqual(info["tag"], "v0.8.0")
        self.assertEqual(info["version"], (0, 8, 0))
        self.assertEqual(len(info["assets"]), 6)
        self.assertEqual(info["assets"][0]["url"], "https://x/1")

    def test_select_asset(self):
        assets = SAMPLE_RELEASE["assets"]
        self.assertEqual(releases.select_asset(assets, (0, 8, 0), "windows-x64")["name"], "basalt-v0.8.0-windows-x64.zip")
        self.assertEqual(releases.select_asset(assets, (0, 8, 0), "linux-x64")["name"], "basalt-v0.8.0-linux-x64.tar.gz")
        self.assertEqual(releases.select_asset(assets, (0, 8, 0), "linux-arm64")["name"], "basalt-v0.8.0-linux-arm64.tar.gz")
        self.assertIsNone(releases.select_asset(assets, (0, 9, 0), "windows-x64"))
        self.assertIsNone(releases.sum_asset(assets, "basalt-v0.8.0-windows-x64.zip"))

    def test_sum_asset(self):
        assets = [{"name": "a.zip", "size": 1, "url": "u"}, {"name": "a.zip.sha256", "size": 64, "url": "s"}]
        self.assertEqual(releases.sum_asset(assets, "a.zip")["url"], "s")


class ConfigTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.cfg_path = os.path.join(self.tmp.name, "config.json")
        os.environ["BASALT_MANAGER_CONFIG"] = self.cfg_path
        os.environ["BASALT_MANAGER_STATE_DIR"] = os.path.join(self.tmp.name, "state")
        self.addCleanup(lambda: os.environ.pop("BASALT_MANAGER_CONFIG", None))
        self.addCleanup(lambda: os.environ.pop("BASALT_MANAGER_STATE_DIR", None))

    def test_roundtrip(self):
        cfg = dict(config.DEFAULTS)
        cfg.update({"port": 8123, "model_pack": "x.basalt", "models_dir": self.tmp.name})
        config.save_config(cfg)
        loaded = config.load_config()
        self.assertEqual(loaded["port"], 8123)
        self.assertEqual(loaded["engine_args"]["max-context"], 262144)

    def test_missing_config_raises(self):
        with self.assertRaises(SystemExit):
            config.load_config()

    def test_model_path_relative_and_absolute(self):
        cfg = {"models_dir": self.tmp.name, "model_pack": "m.basalt"}
        self.assertEqual(config.model_path(cfg), os.path.normpath(os.path.join(self.tmp.name, "m.basalt")))
        abs_pack = os.path.join(self.tmp.name, "sub", "m.basalt")
        self.assertEqual(config.model_path({"model_pack": abs_pack}), os.path.normpath(abs_pack))

    def test_health_base(self):
        self.assertEqual(config.health_base({"host": "0.0.0.0", "port": 8080}), "http://127.0.0.1:8080")
        self.assertEqual(config.health_base({"host": "127.0.0.1", "port": 9000}), "http://127.0.0.1:9000")

    def test_state_roundtrip(self):
        config.save_state({"pid": 42})
        self.assertEqual(config.load_state()["pid"], 42)
        config.clear_state()
        self.assertEqual(config.load_state(), {})


class ServeConfigTests(unittest.TestCase):
    def test_generate_serve_config(self):
        tmp = tempfile.mkdtemp()
        engine_dir = os.path.join(tmp, "engines", "basalt-v0.8.0-" + sysutil.platform_tag())
        os.makedirs(engine_dir)
        cfg = {
            "engines_dir": os.path.join(tmp, "engines"),
            "engine_dir": engine_dir,
            "models_dir": tmp,
            "model_pack": "m.basalt",
            "model_alias": "qwen4",
            "host": "0.0.0.0",
            "port": 8080,
            "engine_args": {"kv": "int8", "max-context": 262144, "ple-io": "ram", "draft": False, "spec": 0},
        }
        sc = server.generate_serve_config(cfg)
        self.assertEqual(sc["version"], 2)
        entry = sc["models"][0]
        self.assertEqual(entry["alias"], "qwen4")
        self.assertEqual(entry["kv"], "int8")
        self.assertEqual(entry["max-context"], 262144)
        self.assertEqual(entry["ple-io"], "ram")
        self.assertEqual(entry["spec"], 0)          # 0 is kept
        self.assertNotIn("draft", entry)            # False is dropped
        self.assertEqual(sc["server"], {"host": "0.0.0.0", "port": 8080})
        self.assertTrue(entry["model"].endswith("/m.basalt"))
        self.assertNotIn("\\", entry["model"])


class PidTests(unittest.TestCase):
    def test_self_alive_bogus_dead(self):
        self.assertTrue(sysutil.pid_alive(os.getpid()))
        self.assertFalse(sysutil.pid_alive(999999999))
        self.assertFalse(sysutil.pid_alive(0))

    def test_platform_tag(self):
        self.assertIn(sysutil.platform_tag(), ("windows-x64", "windows-arm64", "linux-x64", "linux-arm64"))

    def test_lan_ips_are_strings(self):
        for ip in sysutil.lan_ipv4s():
            self.assertNotIn(ip, ("127.0.0.1", "0.0.0.0"))


class HttpHealthTests(unittest.TestCase):
    def setUp(self):
        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path == "/health":
                    body = json.dumps({"status": "ok", "loaded": True, "model": "qwen4", "max_context": 262144}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                else:
                    self.send_response(404)
                    self.end_headers()

            def log_message(self, *args):
                pass

        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self.httpd.server_close)
        self.addCleanup(self.httpd.shutdown)

    def test_get_health(self):
        cfg = {"host": "127.0.0.1", "port": self.port}
        h = server.get_health(cfg, timeout=3)
        self.assertEqual(h["status"], "ok")
        self.assertTrue(h["loaded"])
        self.assertIsNone(server.get_health({"host": "127.0.0.1", "port": 1}, timeout=0.3))


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)

    def _zip(self, path, entries):
        with zipfile.ZipFile(path, "w") as z:
            for name, data in entries.items():
                z.writestr(name, data)

    def _tar(self, path, entries):
        with tarfile.open(path, "w:gz") as t:
            for name, data in entries.items():
                info = tarfile.TarInfo(name)
                info.size = len(data)
                t.addfile(info, io.BytesIO(data))

    def test_extract_zip_flattens_root(self):
        arc = os.path.join(self.tmp.name, "a.zip")
        self._zip(arc, {"basalt-v0.8.0-windows-x64/bin/basalt.exe": "MZ", "basalt-v0.8.0-windows-x64/README.md": "hi"})
        target = os.path.join(self.tmp.name, "engines", "basalt-v0.8.0-windows-x64")
        upgrade.extract_archive(arc, target)
        self.assertTrue(os.path.exists(os.path.join(target, "bin", "basalt.exe")))
        self.assertTrue(os.path.exists(os.path.join(target, "README.md")))

    def test_extract_tar_flattens_root(self):
        arc = os.path.join(self.tmp.name, "a.tar.gz")
        self._tar(arc, {"basalt-v0.8.0-linux-x64/bin/basalt": b"#!/bin/sh\n", "basalt-v0.8.0-linux-x64/x": b"1"})
        target = os.path.join(self.tmp.name, "engines", "basalt-v0.8.0-linux-x64")
        upgrade.extract_archive(arc, target)
        self.assertTrue(os.path.exists(os.path.join(target, "bin", "basalt")))

    def test_zip_traversal_is_rejected(self):
        arc = os.path.join(self.tmp.name, "evil.zip")
        self._zip(arc, {"../evil.txt": "x"})
        target = os.path.join(self.tmp.name, "engines", "evil")
        with self.assertRaises(RuntimeError):
            upgrade.extract_archive(arc, target)
        self.assertFalse(os.path.exists(os.path.join(self.tmp.name, "evil.txt")))

    def test_engine_discovery_and_target_dir(self):
        root = os.path.join(self.tmp.name, "engines")
        tag = sysutil.platform_tag()
        for name in (f"basalt-v0.7.0-{tag}", f"basalt-v0.8.0-{tag}", "not-an-engine", f"basalt-v0.9.0-other-tag"):
            os.makedirs(os.path.join(root, name))
        inst = upgrade.installed_engines(root)
        self.assertEqual([v for _, v, _ in inst], ["v0.8.0", "v0.7.0"])
        self.assertEqual(upgrade.target_dir(root, (0, 8, 1)), os.path.join(root, f"basalt-v0.8.1-{tag}"))
        self.assertEqual(upgrade.installed_engines(os.path.join(root, "nope")), [])


class FileTests(unittest.TestCase):
    def test_tail_file(self):
        with tempfile.NamedTemporaryFile("w", delete=False, suffix=".log") as f:
            for i in range(50):
                f.write(f"line {i}\n")
            path = f.name
        self.addCleanup(lambda: os.remove(path))
        lines = server.tail_file(path, 5)
        self.assertEqual(lines, [f"line {i}" for i in range(45, 50)])
        self.assertEqual(server.tail_file(path + ".missing", 5), [])
        self.assertEqual(server.tail_file(path, 0), [])


class CliParserTests(unittest.TestCase):
    def test_subcommands_parse(self):
        p = cli.build_parser()
        a = p.parse_args(["start", "--no-wait"])
        self.assertEqual(a.command, "start")
        self.assertTrue(a.no_wait)
        a = p.parse_args(["--config", "x.json", "upgrade", "--version", "v0.8.0", "--no-restart"])
        self.assertEqual((a.config, a.version, a.no_restart), ("x.json", "v0.8.0", True))
        a = p.parse_args(["stop"])
        self.assertEqual(a.timeout, 20.0)
        a = p.parse_args(["monitor", "--once"])
        self.assertTrue(a.once)
        a = p.parse_args(["init", "--engines-dir", "E", "--models-dir", "M", "--model-pack", "p.basalt", "--context", "262144"])
        self.assertEqual(a.context, 262144)
        commands = {"init": ["init"], "start": ["start"], "stop": ["stop"], "restart": ["restart"],
                    "status": ["status"], "monitor": ["monitor"], "logs": ["logs"], "check": ["check"],
                    "upgrade": ["upgrade"], "install": ["install"], "versions": ["versions"],
                    "use": ["use", "v0.8.0"], "doctor": ["doctor"], "open": ["open"], "config": ["config"]}
        for name, argv in commands.items():
            self.assertTrue(callable(getattr(p.parse_args(argv), "func", None)), name)


if __name__ == "__main__":
    unittest.main()
