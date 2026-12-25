"""Assemble all distributions on Linux from the four tested maturin builds."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile


# GitHub archive suffix -> (npm variant, supported wheel platform)
TARGETS = {
    "macos-arm64": ("darwin-arm64", "macosx_*_arm64"),
    "macos-x86_64": ("darwin-x64", "macosx_*_x86_64"),
    "linux-arm64": ("linux-arm64", "manylinux_2_17_aarch64.manylinux2014_aarch64"),
    "linux-x86_64": ("linux-x64", "manylinux_2_17_x86_64.manylinux2014_x86_64"),
}
DIST = Path("dist")


def package_wheel(target, version, platform):
    [source] = (Path("builds") / f"build-{target}").glob("*.whl")
    if not source.match(f"fast_resume-{version}-py3-none-{platform}.whl"):
        raise ValueError(f"Unexpected wheel for {target}: {source.name}")

    # Only change ZIP compression. RECORD hashes the uncompressed files.
    with zipfile.ZipFile(source) as build, zipfile.ZipFile(DIST / source.name, "x") as wheel:
        for entry in build.infolist():
            wheel.writestr(entry, build.read(entry), compress_type=zipfile.ZIP_DEFLATED)

    with zipfile.ZipFile(DIST / source.name) as wheel:
        scripts = f"fast_resume-{version}.data/scripts"
        if wheel.read(f"{scripts}/fast-resume") != Path("python/fast_resume.data/scripts/fast-resume").read_bytes():
            raise ValueError(f"Unexpected wrapper in {source.name}")
        return wheel.read(f"{scripts}/fr")


def pack_npm(source, version, binary=None):
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp) / source.name
        shutil.copytree(source, stage)
        metadata = json.loads((stage / "package.json").read_text())
        if metadata["name"] != "fast-resume" or metadata["version"] != version:
            raise ValueError(f"Unexpected npm metadata in {source}")
        shutil.copy("LICENSE", stage)
        if binary is not None:
            (stage / "bin").mkdir()
            (stage / "bin/fr").write_bytes(binary)
            (stage / "bin/fr").chmod(0o755)
        subprocess.run(
            ["npm", "pack", stage, "--ignore-scripts", "--pack-destination", DIST], check=True
        )
    with tarfile.open(DIST / f"fast-resume-{version}.tgz") as package:
        if binary is not None:
            member = package.getmember("package/bin/fr")
            if not member.mode & 0o111 or package.extractfile(member).read() != binary:
                raise ValueError(f"Invalid npm executable for {version}")


def package(version):
    DIST.mkdir()
    for target, (variant, platform) in TARGETS.items():
        binary = package_wheel(target, version, platform)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "fr"
            root.mkdir(mode=0o755)
            (root / "fr").write_bytes(binary)
            (root / "fr").chmod(0o755)
            (root / "fast-resume").symlink_to("fr")
            with tarfile.open(DIST / f"fast-resume-{version}-{target}.tar.gz", "w:gz") as archive:
                archive.add(root, arcname="fr")
        pack_npm(Path("npm/platforms") / f"fast-resume-{variant}", f"{version}-{variant}", binary)
    pack_npm(Path("npm/fast-resume"), version)


if __name__ == "__main__":
    package(sys.argv[1])
