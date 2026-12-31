"""Makes the file that people download: Tela, the guide and every licence.

    python3 packaging/package.py <target> <folder for the result>

Run `cargo build --release --locked -p tela-fiscal --target <target>` first.
Only needs Python itself, so that the release needs no other tools.
"""

import json
import re
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PLATFORMS = {
    "x86_64-unknown-linux-musl": "linux-x86_64",
    "x86_64-pc-windows-msvc": "windows-x86_64",
}
LICENCE_FILE = re.compile(r"(licen[cs]e|copying|copyright|notice|unlicense)", re.IGNORECASE)


def run(*command):
    answer = subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE)
    return answer.stdout.decode("utf-8")


def licences(target):
    """The licence texts of everything that is built into this download."""
    metadata = json.loads(run("cargo", "metadata", "--format-version=1", "--locked"))
    packages = {(it["name"], it["version"]): it for it in metadata["packages"]}
    tree = run(
        "cargo", "tree", "--locked", "--package=tela-fiscal", "--edges=normal",
        f"--target={target}", "--prefix=none", "--format={p}",
    )
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    # Many crates have the same text, so each is only there once.
    texts = {}
    for name, version in sorted(used):
        package = packages[name, version.removeprefix("v")]
        if package["source"] is None:
            continue  # Tela itself.
        folder = Path(package["manifest_path"]).parent
        files = sorted(it for it in folder.iterdir() if it.is_file() and LICENCE_FILE.match(it.name))
        if not files:
            sys.exit(f"{name} {version} has no licence file, so it can't be given to others")
        for file in files:
            text = file.read_text("utf-8", errors="replace").replace("\r\n", "\n").strip()
            texts.setdefault(text, []).append(f"{name} {version} ({package['license']})")
    parts = [
        "Tela is built with the software below, under these licences.\n"
        "Rust's own library has its licences in RUST-LICENCES.html."
    ]
    for text, users in texts.items():
        parts.append("\n".join(dict.fromkeys(users)) + "\n\n" + text)
    return ("\n\n" + "=" * 78 + "\n\n").join(parts) + "\n"


def main(target, folder):
    platform = PLATFORMS[target]
    windows = "windows" in platform
    metadata = json.loads(run("cargo", "metadata", "--format-version=1", "--locked", "--no-deps"))
    version = next(it["version"] for it in metadata["packages"] if it["name"] == "tela-fiscal")
    program = "tela.exe" if windows else "tela"
    built = Path(metadata["target_directory"]) / target / "release" / program
    rust = Path(run("rustc", "--print=sysroot").strip()) / "share/doc/rust/COPYRIGHT-library.html"
    content = {
        program: built.read_bytes(),
        # Every computer can open a .txt file.
        "GETTING-STARTED.txt": (ROOT / "docs/getting-started.md").read_bytes(),
        "openapi.json": (ROOT / "crates/service/openapi.json").read_bytes(),
        "LICENSE.txt": (ROOT / "LICENSE").read_bytes(),
        "THIRD-PARTY-LICENCES.txt": licences(target).encode("utf-8"),
        "RUST-LICENCES.html": rust.read_bytes(),
    }

    name = f"tela-{version}-test-only-{platform}"
    folder.mkdir(parents=True, exist_ok=True)
    stage = folder / name
    stage.mkdir()
    for file, data in content.items():
        (stage / file).write_bytes(data)
        (stage / file).chmod(0o755 if file == program else 0o644)
    if windows:
        result = folder / f"{name}.zip"
        with zipfile.ZipFile(result, "w", zipfile.ZIP_DEFLATED) as archive:
            for file in content:
                archive.write(stage / file, f"{name}/{file}")
    else:
        result = folder / f"{name}.tar.gz"

        def nobody(entry):
            entry.uid = entry.gid = 0
            entry.uname = entry.gname = ""
            return entry

        with tarfile.open(result, "w:gz") as archive:
            archive.add(stage, name, filter=nobody)
    print(result)


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[1] not in PLATFORMS:
        sys.exit(__doc__)
    main(sys.argv[1], Path(sys.argv[2]))
