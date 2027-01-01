"""Package only the specified executables, public guides and redistribution notices."""
import argparse
from hashlib import sha256
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]
DEBIAN = {"linux-x86_64": "amd64", "linux-arm64": "arm64"}


def checksums(paths):
    return "".join(f"{sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in paths)


def stage(args, directory):
    binaries = ["zato"] if args.gateway_only else ["zato", "zato-tailnet"]
    for binary in binaries:
        dest = directory / binary
        shutil.copyfile(args.bin_dir / binary, dest)
        dest.chmod(0o755)
    (directory / "zato.sha256").write_text(checksums(directory / b for b in binaries))
    subprocess.run(["sh", "scripts/package-agent-docs.sh"], cwd=ROOT, check=True)
    guides = (ROOT / "scripts/agent-docs.txt").read_text().splitlines()
    for guide in guides:
        if (guide != "llms.txt" and not guide.startswith("docs/")) or ".." in Path(guide).parts:
            raise ValueError(f"Bad public guide path: {guide}")
        (directory / guide).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / guide, directory / guide)
    for source in ["LICENSE", "docs/QUICKSTART.md", "target/llms-full.txt",
                   "ui/fonts/manrope-OFL.txt", "ui/fonts/nunito-OFL.txt"]:
        shutil.copyfile(ROOT / source, directory / Path(source).name)
    if args.notices:
        shutil.copyfile(args.notices, directory / "THIRD-PARTY-NOTICES.txt")


def deb(directory, arch, output):
    root = directory.parent / "deb"
    docs = root / "usr/share/doc/zato"
    docs.mkdir(parents=True)
    (root / "usr/bin").mkdir()
    (root / "DEBIAN").mkdir()
    for name in ("zato", "zato-tailnet"):
        shutil.copy(directory / name, root / "usr/bin")
    for name in ("QUICKSTART.md", "llms-full.txt"):
        shutil.copyfile(directory / name, docs / name)
    with (docs / "copyright").open("wb") as copyright_file:
        for name in ("LICENSE", "manrope-OFL.txt", "nunito-OFL.txt", "THIRD-PARTY-NOTICES.txt"):
            copyright_file.write(name.encode() + b"\n\n" + (directory / name).read_bytes() + b"\n\n")
    version = PACKAGE["version"] + "-1"
    size = sum((p.stat().st_size + 1023) // 1024 for p in root.rglob("*") if p.is_file())
    (root / "DEBIAN/control").write_text(f"""Package: zato
Version: {version}
Section: net
Priority: optional
Architecture: {arch}
Installed-Size: {size}
Maintainer: ZATO contributors <animamechanica@users.noreply.github.com>
Homepage: {PACKAGE['homepage']}
Description: self-hosted AI gateway with an OpenAI-compatible API
 Routes requests to your model servers. Includes the web console and
 optional Tailscale and Headscale helper. No service starts on install.
""")
    path = output / f"zato_{version}_{arch}.deb"
    subprocess.run(["dpkg-deb", "--root-owner-group", "-Zxz", "--build", root, path], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=[*DEBIAN, "macos-universal"])
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/release")
    parser.add_argument("--output", type=Path, default=ROOT / "target")
    parser.add_argument("--deb", action="store_true", help="Also build a Debian package for static Linux binaries")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--notices", type=Path, help="Third-party notices for both executables")
    mode.add_argument("--gateway-only", action="store_true", help="Test the standalone Cargo build")
    args = parser.parse_args()
    if args.deb and (args.platform not in DEBIAN or args.gateway_only):
        parser.error("--deb requires a full Linux build")
    os.umask(0o022)
    args.output.mkdir(parents=True, exist_ok=True)
    name = "zato-" + args.platform
    with tempfile.TemporaryDirectory() as work:
        directory = Path(work) / name
        directory.mkdir()
        stage(args, directory)
        archive = args.output / (name + ".tar.gz")
        with tarfile.open(archive, "w:gz", compresslevel=6) as tar:
            for path in sorted(directory.rglob("*")):
                if path.is_file():
                    # Do not publish local paths, account names or file owners.
                    info = tarfile.TarInfo(str(path.relative_to(work)))
                    info.size = path.stat().st_size
                    info.mode = path.stat().st_mode & 0o777
                    with path.open("rb") as src:
                        tar.addfile(info, src)
        (args.output / (archive.name + ".sha256")).write_text(checksums([archive]))
        if args.deb:
            deb(directory, DEBIAN[args.platform], args.output)


if __name__ == "__main__":
    main()
