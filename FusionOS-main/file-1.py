#!/usr/bin/env python3
"""Validate the workspace and build fusionos-upload.zip plus UPLOAD.md."""

import glob
import hashlib
import os
import re
import sys
import zipfile
from pathlib import Path, PurePosixPath

ROOT = Path.cwd()
ARCHIVE = ROOT / "fusionos-upload.zip"
GUIDE = ROOT / "UPLOAD.md"
TEMP_ARCHIVE = ROOT / ".fusionos-upload.zip.tmp"

SOURCE_DIRS = [
    "boot",
    "src",
    "web",
    "site",
    "tools",
    "scripts",
    "sw",
    "rtl",
    "sim",
    "docs",
]
CHIP_DIRS = {"rtl", "sim", "sw", "tools"}

REQUIRED_ROOT_FILES = [
    "Makefile",
    "Cargo.toml",
    ".cargo/config.toml",
    "rust-toolchain.toml",
    "x86_64-unknown-none.json",
    "grub.cfg",
    ".github/workflows/test.yml",
    ".gitignore",
    ".gitattributes",
    "README.md",
    "CHANGES.md",
]
OPTIONAL_ROOT_FILES = [
    "Cargo.lock",
    "HANDOFF_fusionOS_to_Fusion_chip.md",
    "NOTES_RV64.md",
    "PORTING.md",
    "SYSTEM_PARTITION.md",
]
REQUIRED_FILES = REQUIRED_ROOT_FILES + [
    "linker.ld",
    "src/main.rs",
    "src/arch/aarch64/main.rs",
    "src/arch/riscv64/main.rs",
    "src/platform/wasm.rs",
    "src/platform/shell.rs",
    "web/Cargo.toml",
    "web/index.html",
    "tools/embed_wasm.py",
    "tools/run_os.sh",
    "tools/build_m4.sh",
    "tools/bin2hex.py",
    "tools/fb2png.py",
]

WORKSPACE_ONLY = {
    "00_make_fusionos_upload.py",
    "fusionos-upload.zip",
    "UPLOAD.md",
    "5.x",
    "tools/fix_back_home.py",
    "tools/fix_back_home.ps1",
}
FORBIDDEN_DIRS = {".git", "target", "build", "ready-to-upload", "__pycache__"}
FORBIDDEN_SUFFIXES = {".iso", ".log", ".pyc"}
GENERATED_ROOT_FILES = {
    "disk.img",
    "fusionos-sdm845-boot.img",
}
GENERATED_REFERENCE_PATTERNS = [
    "*.o",
    "*.dtb",
    "*.iso",
    "*.log",
    "*.img",
    "*.bin",
    "*.hex",
    "*.png",
]

PATH_TOKEN = re.compile(
    r"(?<![A-Za-z0-9_$.:/-])"
    r"((?:[A-Za-z0-9_.*-]+/)+[A-Za-z0-9_.*-]+"
    r"|[A-Za-z0-9_.*-]+\."
    r"(?:asm|s|rs|toml|json|ld|cfg|py|sh|yml|yaml|html|md|txt|dts|"
    r"o|dtb|iso|img|log|bin|hex|png))"
)


class PackageError(Exception):
    pass


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def read_bytes(path):
    return path.read_bytes()


def forbidden(path):
    parts = path.split("/")
    name = parts[-1]
    if path in WORKSPACE_ONLY or name in WORKSPACE_ONLY:
        return True
    if any(part in FORBIDDEN_DIRS for part in parts):
        return True
    if any(name.endswith(suffix) for suffix in FORBIDDEN_SUFFIXES):
        return True
    if len(parts) == 1 and name in GENERATED_ROOT_FILES:
        return True
    if len(parts) == 2 and parts[0] == "boot" and (
        name.endswith(".o") or name.endswith(".dtb")
    ):
        return True
    if name.startswith("file-") and (name.endswith(".rs") or name.endswith(".txt")):
        return True
    return False


def validate_shell(text):
    errors = []

    definitions = re.findall(r"\bfn\s+osk_clear_pending\s*\(", text)
    if len(definitions) != 1:
        errors.append(
            "src/platform/shell.rs must contain exactly one osk_clear_pending definition"
        )

    dead_arm = re.compile(
        r"Event::Swipe\s*\{\s*dir:\s*Dir::Up,\s*\.\.\s*\}\s*"
        r"if\s*self\.app\.is_some\(\)\s*=>\s*self\.go_home\(\)"
    )
    if dead_arm.search(text):
        errors.append("the dead app swipe-up go_home arm is still present")

    if "strideas" in text.lower():
        errors.append("invalid token 'strideas' is present")

    go_home_start = text.find("    fn go_home(&mut self) {")
    go_home_end = text.find("\n    fn app_event(", go_home_start)
    if go_home_start < 0 or go_home_end < 0:
        errors.append("Shell::go_home could not be located")
    else:
        body = text[go_home_start:go_home_end]
        hide = body.find("osk_hide();")
        clear = body.find("osk_clear_pending();")
        if hide < 0 or clear < 0 or clear < hide:
            errors.append("go_home must call osk_hide and then osk_clear_pending")
        for statement in ("self.start = (0, 0);", "self.key_input.clear();"):
            if statement not in body:
                errors.append("go_home is missing {!r}".format(statement))

    clear_start = text.find("fn osk_clear_pending() {")
    clear_end = text.find("\npub fn osk_take_key()", clear_start)
    if clear_start < 0 or clear_end < 0:
        errors.append("osk_clear_pending body could not be located")
    else:
        body = text[clear_start:clear_end]
        for statement in (
            "osk.pending = [None; OSK_QUEUE];",
            "osk.head = 0;",
            "osk.len = 0;",
        ):
            if statement not in body:
                errors.append("osk_clear_pending is missing {!r}".format(statement))

    event_start = text.find("    fn event(&mut self, ev: Event, now: u64) {")
    event_end = text.find("    /// Return every transient surface", event_start)
    if event_start < 0 or event_end < 0:
        errors.append("Shell::event could not be located")
    else:
        body = text[event_start:event_end]
        escape = body.find("if ev == Event::KeyDown(KEY_ESCAPE)")
        locked = body.find("if self.locked {")
        early = body.find("if matches!(ev, Event::Swipe { dir: Dir::Up, .. })")
        early_home = body.find("self.go_home();", early) if early >= 0 else -1
        dock = body.find("// The dock remains a launcher")
        overlay = body.find("if self.overlay != Overlay::None")
        sheet = body.find("if self.sheet != Sheet::None")
        if not (0 <= escape < locked < early < early_home < dock < overlay < sheet):
            errors.append(
                "Escape and early swipe-up Home are not ordered before dock, overlay and sheet dispatch"
            )

    frame_start = text.find("    fn frame(&mut self, target: FrameTarget) {")
    if frame_start < 0:
        errors.append("Shell::frame could not be located")
    else:
        body = text[frame_start:]
        home = body.find(
            "let home = ev == Event::KeyDown(KEY_ESCAPE) "
            "|| matches!(ev, Event::Swipe { dir: Dir::Up, .. });"
        )
        dispatch = body.find("if home || self.locked || !osk_event(ev) {")
        if home < 0 or dispatch < 0 or home >= dispatch:
            errors.append("Escape/swipe-up do not bypass osk_event before keyboard dispatch")

    if errors:
        raise PackageError(
            "corrected shell validation failed:\n  - " + "\n  - ".join(errors)
        )


def source_references(path):
    text = path.read_text(encoding="utf-8")
    text = text.replace("$(FUSION)/", "").replace("-T", " ")
    references = set()
    for line in text.splitlines():
        if line.lstrip().startswith("#"):
            continue
        code = line.split(" #", 1)[0]
        for match in PATH_TOKEN.finditer(code):
            reference = match.group(1).rstrip(".,;:)")
            if reference.startswith("../") or reference.startswith("/"):
                continue
            if reference.startswith(("target/", "build/", "iso/")):
                continue
            if any(
                PurePosixPath(reference).match(pattern)
                for pattern in GENERATED_REFERENCE_PATTERNS
            ):
                continue
            references.add(reference)
    return references


def resolve_reference(reference):
    pattern = str(ROOT / reference)
    if any(character in reference for character in "*?["):
        return [Path(match) for match in glob.glob(pattern)]
    return [Path(pattern)]


def tree_digest(files):
    digest = hashlib.sha256()
    for relative in sorted(files):
        if relative.split("/", 1)[0] not in CHIP_DIRS:
            continue
        digest.update(relative.encode("utf-8"))
        digest.update(b"\0")
        digest.update(sha256(read_bytes(ROOT / relative)).encode("ascii"))
        digest.update(b"\n")
    return digest.hexdigest()


def walk_error(error):
    raise PackageError("cannot read {}: {}".format(error.filename, error))


def collect_files():
    files = set()
    excluded = set()
    errors = []

    def add(path, required):
        relative = path.relative_to(ROOT).as_posix()
        if forbidden(relative):
            if required:
                errors.append("required path is forbidden output: {}".format(relative))
            else:
                excluded.add(relative)
            return
        if path.is_symlink():
            errors.append("symbolic links are not supported: {}".format(relative))
            return
        if not path.is_file():
            errors.append("required path is not a regular file: {}".format(relative))
            return
        files.add(relative)

    for relative in REQUIRED_FILES:
        path = ROOT / relative
        if not path.exists():
            errors.append("missing required file: {}".format(relative))
        else:
            add(path, True)

    linker_files = sorted(ROOT.glob("linker*.ld"))
    if not linker_files:
        errors.append("missing root linker*.ld files")
    for path in linker_files:
        add(path, True)

    for relative in OPTIONAL_ROOT_FILES:
        path = ROOT / relative
        if path.exists():
            add(path, False)

    for directory in SOURCE_DIRS:
        root = ROOT / directory
        if not root.is_dir():
            errors.append("missing required directory: {}/".format(directory))
            continue
        for base, directories, names in os.walk(root, onerror=walk_error):
            base_path = Path(base)
            kept = []
            for name in sorted(directories):
                path = base_path / name
                relative = path.relative_to(ROOT).as_posix()
                if forbidden(relative):
                    excluded.add(relative)
                elif path.is_symlink():
                    errors.append("symbolic links are not supported: {}".format(relative))
                else:
                    kept.append(name)
            directories[:] = kept
            for name in sorted(names):
                path = base_path / name
                relative = path.relative_to(ROOT).as_posix()
                if forbidden(relative):
                    excluded.add(relative)
                elif path.is_symlink():
                    errors.append("symbolic links are not supported: {}".format(relative))
                elif not path.is_file():
                    errors.append("unsupported filesystem entry: {}".format(relative))
                else:
                    files.add(relative)

    references = set()
    for source in ("Makefile", ".github/workflows/test.yml"):
        references.update(source_references(ROOT / source))
    for reference in sorted(references):
        matches = resolve_reference(reference)
        if not matches:
            errors.append("missing Makefile/workflow reference: {}".format(reference))
            continue
        for path in matches:
            if path.is_file():
                add(path, True)
            else:
                errors.append("Makefile/workflow reference is not a file: {}".format(reference))

    if errors:
        raise PackageError("tree validation failed:\n  - " + "\n  - ".join(errors))
    return files, references, excluded


def validate_archive(path, files):
    with zipfile.ZipFile(path) as archive:
        bad = archive.testzip()
        if bad is not None:
            raise PackageError("CRC validation failed for {}".format(bad))
        names = archive.namelist()
        if len(names) != len(set(names)):
            raise PackageError("archive contains duplicate paths")
        if sorted(names) != sorted(files):
            raise PackageError("archive manifest differs from the selected source files")
        for name in names:
            pure = PurePosixPath(name)
            if pure.is_absolute() or ".." in pure.parts or "\\" in name:
                raise PackageError("unsafe archive path: {}".format(name))
            if forbidden(name):
                raise PackageError("forbidden output entered the archive: {}".format(name))
        for name in sorted(files):
            if archive.read(name) != read_bytes(ROOT / name):
                raise PackageError("archived bytes differ from workspace: {}".format(name))


def top_level_summary(files):
    summary = {}
    for relative in files:
        top = relative.split("/", 1)[0] if "/" in relative else "(root)"
        count, size = summary.get(top, (0, 0))
        summary[top] = (count + 1, size + (ROOT / relative).stat().st_size)
    return summary


def guide_text(files, references, archive_bytes, archive_size, make_hash, chip_digest):
    source_size = sum((ROOT / relative).stat().st_size for relative in files)
    workflow = (ROOT / ".github/workflows/test.yml").read_text(encoding="utf-8")
    makefile = (ROOT / "Makefile").read_text(encoding="utf-8")
    explicit_checkout = re.search(r"^\s+repository\s*:", workflow, re.MULTILINE) is not None
    rv64_targets = [
        target for target in ("kernel-rv64", "rv64-sim") if target in workflow
    ]
    workflow_has_fusion_main = "FusionOS-main" in workflow
    external_fusion = re.search(r"^\s*FUSION\s*\?=\s*\.\./fusion\s*$", makefile, re.MULTILINE)

    lines = [
        "# FusionOS upload guide",
        "",
        "This guide was generated by `00_make_fusionos_upload.py`. The repository archive is:",
        "",
        "- `fusionos-upload.zip`",
        "- {} files".format(len(files)),
        "- {} source bytes ({:.2f} MiB)".format(source_size, source_size / (1024 * 1024)),
        "- {} archive bytes ({:.2f} MiB)".format(archive_size, archive_size / (1024 * 1024)),
        "- SHA-256 `{}`".format(sha256(archive_bytes)),
        "",
        "The generator, this guide, and the zip are not included in the repository archive.",
        "",
        "## Repository-path caveat",
        "",
        "The supplied Action log path is:",
        "",
        "