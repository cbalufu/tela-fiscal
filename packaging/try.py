"""Unpacks a finished download and checks that it starts and answers.

    python3 packaging/try.py <tela-….tar.gz or .zip>

It doesn't contact ZIMRA. The tests cover the rest.
"""

import json
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

PORT = 18437


def call(path, token=None):
    request = urllib.request.Request(f"http://127.0.0.1:{PORT}{path}")
    if token:
        request.add_header("Authorization", f"Bearer {token}")
    # Without the proxy that some machines set for everything.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=10) as answer:
            return answer.status, json.load(answer)
    except urllib.error.HTTPError as error:
        return error.code, json.load(error)


def main(download):
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as place:
        place = Path(place)
        shutil.unpack_archive(download, place)
        (unpacked,) = place.iterdir()
        program = next(it for it in unpacked.iterdir() if it.stem == "tela")
        text = subprocess.run([program, "help"], check=True, stdout=subprocess.PIPE).stdout
        assert b"TEST system only" in text, text

        passphrase = place / "passphrase"
        passphrase.write_text("only for this check")
        passphrase.chmod(0o600)
        data = place / "tela-data"
        command = [program, "serve", "--port", str(PORT), "--folder", data, "--passphrase-file", passphrase]
        service = subprocess.Popen(command)
        try:
            for _ in range(100):
                assert service.poll() is None, "it stopped by itself"
                try:
                    status, _ = call("/v1/health")
                    break
                except (urllib.error.URLError, ConnectionError):
                    time.sleep(0.1)
            else:
                sys.exit("it never answered")
            assert status == 401, "it answered without a token"
            token = (data / "api-token").read_text()
            status, health = call("/v1/health", token)
            assert status == 200 and health["environment"] == "test", health
            assert f"tela-{health['version']}-test-only-" in Path(download).name, health
            assert call("/v1/devices/1/status", token)[1]["code"] == "device_not_found"
        finally:
            service.kill()
            service.wait()
    print(f"{Path(download).name} works")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
