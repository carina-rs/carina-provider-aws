#!/usr/bin/env bash
# Exercise revision validation, cache isolation and retries with an offline curl fixture.
set -euo pipefail
repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
python3 - "$repo_root" <<'PY'
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import threading
import unittest

REPO = Path(sys.argv.pop(1)).resolve()
BASH = shutil.which("bash")
CURL = shutil.which("curl")
MODEL_HOST = "https://raw.githubusercontent.com"


class SmithyModelDownloadTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="carina-smithy-models-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "repository with spaces"
        self.scripts = self.root / "scripts"
        self.scripts.mkdir(parents=True)
        for name in ("download-smithy-models.sh", "smithy-models-dir.sh"):
            shutil.copy2(REPO / "scripts" / name, self.scripts / name)
        self.pin = self.root / "smithy-models.rev"
        shutil.copy2(REPO / "smithy-models.rev", self.pin)
        self.revision = self.pin.read_text().strip()
        self.cache = self.root / "carina-provider-aws/tests/fixtures/smithy"
        self.trace = self.root / "curl.jsonl"
        binary = self.root / "bin"
        binary.mkdir()
        curl = binary / "curl"
        curl.write_text(textwrap.dedent("""\
            #!/usr/bin/env python3
            from pathlib import Path
            import json
            import os
            import sys

            arguments = sys.argv[1:]
            with open(os.environ["SMITHY_TEST_CURL_TRACE"], "a") as trace:
                trace.write(json.dumps(arguments) + "\\n")
            url = next(value for value in arguments if value.startswith("https://"))
            server = os.environ.get("SMITHY_TEST_SERVER")
            if server:
                # Run the real curl with the script's own flags against the local server.
                arguments[arguments.index(url)] = url.replace(os.environ["SMITHY_TEST_HOST"], server)
                real = os.environ["SMITHY_TEST_REAL_CURL"]
                os.execv(real, [real, *arguments])
            output = Path(arguments[arguments.index("-o") + 1])
            output.write_text("incomplete" if os.environ.get("SMITHY_TEST_CURL_FAIL")
                              else url)
            sys.exit(23 if os.environ.get("SMITHY_TEST_CURL_FAIL") else 0)
        """))
        curl.chmod(0o755)
        # Record the waits between retries instead of sleeping.
        self.waits = self.root / "sleep.log"
        sleep = binary / "sleep"
        sleep.write_text('#!/bin/sh\necho "$1" >> "$SMITHY_TEST_SLEEP_LOG"\n')
        sleep.chmod(0o755)
        self.environment = dict(os.environ, PATH=f"{binary}{os.pathsep}{os.environ['PATH']}",
                                SMITHY_TEST_CURL_TRACE=str(self.trace),
                                SMITHY_TEST_SLEEP_LOG=str(self.waits))

    def run_script(self, name="download-smithy-models.sh", expected_status=0):
        result = subprocess.run([BASH, str(self.scripts / name)], cwd=self.root.parent,
                                env=self.environment, capture_output=True, text=True,
                                timeout=30)
        self.assertEqual(result.returncode, expected_status, result.stdout + result.stderr)
        return result

    def requests(self):
        return [json.loads(line) for line in self.trace.read_text().splitlines()]

    def urls(self):
        return [next(value for value in arguments if value.startswith("https://"))
                for arguments in self.requests()]

    def serve(self, respond):
        """Answer real curl requests with respond(path, attempt) -> (status, headers)."""
        attempts = {}

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                attempts[self.path] = attempts.get(self.path, 0) + 1
                status, headers = respond(self.path, attempts[self.path])
                body = f"{status} {self.path}".encode()
                self.send_response(status)
                for name, value in headers.items():
                    self.send_header(name, value)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *arguments):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.environment.update(SMITHY_TEST_SERVER=f"http://127.0.0.1:{server.server_port}",
                                SMITHY_TEST_HOST=MODEL_HOST, SMITHY_TEST_REAL_CURL=CURL,
                                no_proxy="127.0.0.1")
        return attempts

    def test_missing_revision_fails_before_network_or_cache_creation(self):
        self.pin.unlink()
        result = self.run_script(expected_status=1)
        self.assertIn("Missing Smithy model revision file", result.stderr)
        self.assertIn("smithy-models.rev", result.stderr)
        self.assertFalse(self.trace.exists())
        self.assertFalse(self.cache.exists())

    def test_malformed_revisions_fail_before_network_or_cache_creation(self):
        for value in ("", "main\n", "a" * 39, "a" * 41, "g" * 40,
                      f" {self.revision}\n", f"{self.revision} \n",
                      f"{self.revision}\n{self.revision}\n"):
            with self.subTest(value=value):
                self.pin.write_text(value)
                result = self.run_script(expected_status=1)
                self.assertIn("smithy-models.rev must contain a full 40-character hex commit SHA",
                              result.stderr)
                self.assertFalse(self.trace.exists())
                self.assertFalse(self.cache.exists())

    def test_path_helper_accepts_full_hex_with_or_without_final_newline(self):
        for revision in (self.revision, self.revision.upper()):
            for ending in ("", "\n"):
                with self.subTest(revision=revision, ending=ending):
                    self.pin.write_text(revision + ending)
                    result = self.run_script("smithy-models-dir.sh")
                    self.assertEqual(result.stdout, f"{self.cache / revision}\n")
        self.assertFalse(self.cache.exists())
        self.assertFalse(self.trace.exists())

    def test_downloads_use_pinned_urls_and_ignore_the_legacy_flat_cache(self):
        self.cache.mkdir(parents=True)
        legacy = self.cache / "ec2.json"
        legacy.write_text("stale model from main")
        self.run_script()
        urls = self.urls()
        self.assertEqual(len(urls), 11)
        for url in urls:
            self.assertTrue(url.startswith(
                f"https://raw.githubusercontent.com/aws/api-models-aws/{self.revision}/models/"))
        models = list((self.cache / self.revision).glob("*.json"))
        self.assertEqual(len(models), 11)
        self.assertEqual(legacy.read_text(), "stale model from main")
        self.assertIn(f"/{self.revision}/models/ec2/",
                      (self.cache / self.revision / "ec2.json").read_text())

    def test_second_download_reuses_the_same_revision(self):
        self.run_script()
        requests = self.requests()
        result = self.run_script()
        self.assertEqual(self.requests(), requests)
        self.assertNotIn("Downloading ", result.stdout)

    def test_changed_pin_uses_a_separate_cache(self):
        self.run_script()
        old_model = self.cache / self.revision / "ec2.json"
        old_contents = old_model.read_text()
        other = ("0" if self.revision[0] != "0" else "1") + self.revision[1:]
        self.pin.write_text(other + "\n")
        result = self.run_script("smithy-models-dir.sh")
        self.assertEqual(result.stdout, f"{self.cache / other}\n")
        self.run_script()
        self.assertEqual(len(self.urls()), 22)
        for url in self.urls()[11:]:
            self.assertIn(f"/{other}/models/", url)
        self.assertIn(f"/{other}/models/", (self.cache / other / "ec2.json").read_text())
        self.assertEqual(old_model.read_text(), old_contents)

    def test_failed_download_cannot_be_reused_as_a_cached_model(self):
        self.environment["SMITHY_TEST_CURL_FAIL"] = "1"
        self.run_script(expected_status=23)
        self.assertEqual(list((self.cache / self.revision).iterdir()), [])
        del self.environment["SMITHY_TEST_CURL_FAIL"]
        self.run_script()
        self.assertEqual(len(self.requests()), 12)
        self.assertIn(f"/{self.revision}/models/", (self.cache / self.revision / "ec2.json").read_text())

    def test_one_transient_error_does_not_fail_the_download(self):
        for status in (408, 429, 500, 502, 503, 504):
            with self.subTest(status=status):
                shutil.rmtree(self.cache, ignore_errors=True)
                attempts = self.serve(lambda path, attempt: (
                    status if "/ec2/" in path and attempt == 1 else 200, {}))
                self.run_script()
                self.assertEqual(sorted(attempts.values()), [1] * 10 + [2])
                models = list((self.cache / self.revision).iterdir())
                self.assertEqual(len(models), 11)
                for model in models:
                    # The error body of the first attempt must not reach the model.
                    self.assertRegex(model.read_text(), r"^200 /\S+$")

    def test_persistent_transient_error_fails_after_bounded_retries(self):
        # A long Retry-After must neither extend the wait nor turn the failure into success.
        for headers in ({}, {"Retry-After": "3600"}):
            with self.subTest(headers=headers):
                self.waits.unlink(missing_ok=True)
                attempts = self.serve(lambda path, attempt: (503, headers))
                result = self.run_script(expected_status=22)
                self.assertIn("503", result.stderr)
                self.assertEqual(list(attempts.values()), [6])
                self.assertEqual(self.waits.read_text().split(), ["1", "2", "4", "8", "16"])
                self.assertEqual(list((self.cache / self.revision).iterdir()), [])

    def test_permanent_errors_fail_at_once(self):
        for status in (400, 403, 404):
            with self.subTest(status=status):
                attempts = self.serve(lambda path, attempt: (status, {}))
                result = self.run_script(expected_status=22)
                self.assertIn(str(status), result.stderr)
                self.assertEqual(list(attempts.values()), [1])
                self.assertFalse(self.waits.exists())
                self.assertEqual(list((self.cache / self.revision).iterdir()), [])


unittest.main()
PY
