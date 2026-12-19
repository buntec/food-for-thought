"""Collect release notices from the locked sources installed by Cargo and npm."""
import json
import subprocess
from pathlib import Path


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def notices(directory):
    for file in sorted(directory.iterdir()):
        if file.name.lower().startswith(("license", "licence", "copying", "notice")):
            if file.is_file():
                yield file.read_text()
            elif file.is_dir():
                for child in sorted(file.rglob("*")):
                    if child.is_file():
                        yield child.read_text()


def include(name, license_id, directory, extra=()):
    texts = list(notices(directory)) + list(extra)
    if not texts or not license_id:
        raise SystemExit(f"Review missing license for {name}")
    print(f"\n==== {name} ({license_id}) ====\n")
    for text in texts:
        print(text.strip(), "\n")


print("""Third-party software in fft (includes build dependencies)
SQLite is in the public domain. See https://sqlite.org/copyright.html
Rust standard library notices are in COPYRIGHT-library.html.
The links below provide the unmodified crate sources, including MPL files.""")

host = run("rustc", "-vV").split("host: ")[1].splitlines()[0]
metadata = json.loads(run("cargo", "metadata", "--locked", "--format-version=1",
                          "--filter-platform", host))
nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
pending = [metadata["resolve"]["root"]]
used = set()
while pending:
    key = pending.pop()
    if key not in used:
        used.add(key)
        pending.extend(dep["pkg"] for dep in nodes[key]["deps"]
                       if any(k["kind"] != "dev" for k in dep["dep_kinds"]))

packages = [p for p in metadata["packages"] if p["id"] in used and p["source"]]
roots = {p["name"]: Path(p["manifest_path"]).parent for p in packages}
for package in packages:
    name, version = package["name"], package["version"]
    directory = Path(package["manifest_path"]).parent
    print(f"\nhttps://crates.io/api/v1/crates/{name}/{version}/download")
    # Some crates ship their license in a sibling package or source header.
    extra = []
    if name == "qrcodegen":
        extra.append((directory / "src/lib.rs").read_text().split("*/", 1)[0] + "*/")
    if name == "aws-lc-sys":
        third_party = directory / "aws-lc/third_party"
        extra.append((third_party / "fiat/LICENSE").read_text())
        # The crate omits the license beside the bundled Jitter Entropy source.
        # https://github.com/aws/aws-lc/blob/v5.16.0/third_party/jitterentropy/jitterentropy-library/LICENSE
        jitter = third_party / "jitterentropy/jitterentropy-library"
        if version != "0.48.0" or not (jitter / "src/jitterentropy-base.c").is_file():
            raise SystemExit("Review the bundled Jitter Entropy license for aws-lc-sys " + version)
        extra.append("Jitter Entropy library\n" + Path(__file__).with_name("jitterentropy.LICENSE").read_text())
    sibling = {"alloc-stdlib": "alloc-no-stdlib", "selectors": "cssparser",
               "mlua-sys": "mlua"}.get(name)
    include(f"{name} {version}", package["license"],
            roots[sibling] if sibling else directory, extra)

frontend = Path("frontend")
for path, package in json.loads((frontend / "package-lock.json").read_text())["packages"].items():
    if path and not package.get("dev"):
        directory = frontend / path
        # These Meta packages omit the file and carry the same MIT copyright as React.
        if path in ("node_modules/@astryxdesign/core", "node_modules/@astryxdesign/theme-neutral",
                    "node_modules/@stylexjs/stylex") and package["license"] == "MIT":
            directory = frontend / "node_modules/react"
        include(f"{path.split('node_modules/')[-1]} {package['version']}", package["license"], directory)

print((frontend / "node_modules/@astryxdesign/theme-neutral/fonts/figtree.LICENSE.txt").read_text())
