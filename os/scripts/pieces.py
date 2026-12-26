#!/usr/bin/env python3
"""Keeps of the last build what is still right, package by package. In the build container:
pieces.py OUTPUT_DIR        drops the packages whose recipe, options, patches or dependencies changed
pieces.py OUTPUT_DIR legal  completes legal-info for the packages built since"""
import csv, hashlib, json, os, pathlib, re, shutil, subprocess, sys, time

out = pathlib.Path(sys.argv[1])
BR, OS = pathlib.Path("/buildroot"), pathlib.Path("/repo/os")
# A file for each package, so that packages built on two machines can be put in one folder.
STATE = out / "pieces"
# What only the assembly of the image reads, or the commit: the rest of the configuration counts for every package.
LATE = re.compile(r"BR2_(EXTERNAL_|PACKAGE_|LINUX_KERNEL|ROOTFS_|SYSTEM_|DEFCONFIG|TARGET_(ROOTFS|GENERIC|GRUB2|ENABLE_ROOT|TZ|LOCALTIME))")
# Files a package puts in images/, a folder all share. The image takes linux-firmware from its root file system only.
IMAGES = {"linux": ["Image", "bzImage", "*.dtb"], "rpi-firmware": ["rpi-firmware"], "grub2": ["efi-part"], "linux-firmware": []}


def ours(name):
    return name.startswith("fliks-")


def rm(path):
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    else:
        path.unlink(missing_ok=True)


def digest(*paths, skip=()):
    h = hashlib.sha256()
    for top in paths:
        files = [top] if top.is_file() else sorted(top.rglob("*"))
        for f in files:
            rel = f.relative_to(top).as_posix()
            if "__pycache__" in f.parts or any(re.match(s, rel) for s in skip):
                continue
            if f.is_symlink():
                h.update(f"{rel}\0{os.readlink(f)}\0".encode())
            elif f.is_file():
                h.update(f"{rel}\0{f.stat().st_mode & 0o111}\0".encode() + hashlib.sha256(f.read_bytes()).digest())
    return h.hexdigest()


def make(o, *args, env=None, **kw):
    return subprocess.run(["make", "-s", "--no-print-directory", "-C", BR, f"O={o}", f"BR2_EXTERNAL={OS}", *args],
                          check=True, text=True, env={**os.environ, **(env or {})}, **kw)


def wanted():
    """Every package of this configuration with its key."""
    # An empty output folder: what a recipe says must not depend on what is already built.
    o = pathlib.Path("/tmp/keys")
    env = {"BR2_JLEVEL": "1", "BR2_DL_DIR": "/tmp/keys/dl", "BR2_CCACHE_DIR": "/tmp/keys/ccache"}
    o.mkdir()
    make(o, f"BR2_DEFCONFIG={out}/defconfig.in", "defconfig", env=env, stdout=subprocess.DEVNULL)
    info = json.loads(make(o, "show-info", env=env, stdout=subprocess.PIPE).stdout)
    info = {n: p for n, p in info.items() if p["type"] != "rootfs" and not ours(n)}

    def var(name):
        return re.sub(r"[-.]", "_", name.upper())
    prefixes = {var(n) for n in info} | {var(n.removeprefix("host-")) for n in info}
    text = make(o, "printvars", "VARS=" + " ".join(p + "_%" for p in sorted(prefixes)), env=env, stdout=subprocess.PIPE).stdout
    recipe, owner = {p: [] for p in prefixes}, None
    for line in text.splitlines():
        m = re.match(r"([A-Z][A-Za-z0-9_]*)=", line)
        if m:
            # LINUX_FIRMWARE_SITE belongs to linux-firmware, not to linux.
            parts = m[1].split("_")
            found = next((p for i in range(len(parts) - 1, 0, -1) if (p := "_".join(parts[:i])) in prefixes), None)
            # Who needs a package does not change it.
            owner = None if m[1].endswith("_RDEPENDENCIES") else found or owner
        if owner:
            recipe[owner].append(line)

    config = (o / ".config").read_text().splitlines()
    salt = digest(BR, skip=[r"(package|boot|toolchain|board)/[^/]+/", r"(linux|configs|docs)/"])
    container = OS / "board" / os.environ["FLIKS_IMAGE"] / "container"
    salt += digest(OS / "external.mk", OS / "Dockerfile", *([container] if container.exists() else []))
    salt += "\n".join(l for l in config if l.startswith("BR2_") and not LATE.match(l))
    patches = re.search(r'^BR2_GLOBAL_PATCH_DIR="(.*)"', "\n".join(config), re.M)[1]
    patches = [BR / d.replace("$(BR2_EXTERNAL_FLIKS_OS_PATH)", str(OS)) for d in patches.split()]

    keys = {}

    def key(name):
        if name not in keys:
            p, raw = info[name], name.removeprefix("host-")
            text = "\n".join(recipe.get(var(raw), []) + recipe.get(var("host-" + raw), []))
            files = [BR / p["package_dir"], *(d / raw for d in patches)]
            files += [pathlib.Path(f) for f in sorted(set(re.findall(r"/repo/os/(?!package/fliks-)[\w./+-]+", text)))]
            deps = [key(d) for d in sorted(p["dependencies"]) if not ours(d)]
            keys[name] = hashlib.sha256("\0".join([salt, text, digest(*(f for f in files if f.exists())), *deps]).encode()).hexdigest()
        return keys[name]

    return {n: {"key": key(n), "dir": pathlib.Path(p["stamp_dir"]).name, "images": p.get("install_images", False)}
            for n, p in info.items()}


def drop():
    STATE.mkdir(exist_ok=True)
    old = {f.stem: json.loads(f.read_text()) for f in STATE.glob("*.json")}
    seen = STATE / "inputs"
    inputs = digest(BR, OS / "package", OS / "board", OS / "external.mk", OS / "Dockerfile", OS / "scripts/pieces.py", out / "defconfig.in",
                    skip=["docs/", r"\w+/rootfs/"])
    new = old if seen.exists() and seen.read_text() == inputs else wanted()
    kept = {n for n in new if old.get(n) == new[n] and (out / "build" / new[n]["dir"]).is_dir()}
    lost = sorted(new.keys() - kept)
    # Out of the list first: an interrupted run must not leave half a package in it.
    for n in [*(old.keys() - kept), "inputs"]:
        (STATE / (n if n == "inputs" else f"{n}.json")).unlink(missing_ok=True)
    dirs = {new[n]["dir"] for n in kept}
    gone = [d for d in (out / "build").glob("*/") if d.name not in dirs and d.name != "buildroot-config"]
    gone += [d for d in (out / "per-package").glob("*/") if d.name not in kept]
    for n in {**old, **new}.keys() - kept:
        if {**old, **new}[n]["images"]:
            gone += [f for g in IMAGES[n] for f in (out / "images").glob(g)]
    # Put together again from the packages by each build.
    for d in [*gone, out / "target", out / "host"]:
        rm(d)
    # make compares dates, and the files of a fresh checkout are newer than what they built.
    now = time.time_ns()
    for n in kept:
        stamps = [f for f in (out / "build" / new[n]["dir"]).glob(".*") if f.name == ".config" or f.name.startswith(".stamp_")]
        times = {f: f.stat().st_mtime_ns for f in stamps}
        order = sorted(set(times.values()))
        # In the same order, but all after those files.
        for f, t in times.items():
            os.utime(f, ns=(now + order.index(t) * 1000,) * 2)
        # CI keeps the kernel without the tools it was built with.
        (out / "per-package" / n / "host").mkdir(parents=True, exist_ok=True)
    for n in new:
        (STATE / f"{n}.json").write_text(json.dumps(new[n]))
    seen.write_text(inputs)
    names = f": {' '.join(lost) if kept else 'everything'}" if lost and old else ""
    print(f"pieces: {len(kept)} packages kept, {len(lost)} to build{names}", flush=True)


def legal():
    info = json.loads(make(out, "show-info", stdout=subprocess.PIPE).stdout)
    info = {n: p for n, p in info.items() if p["type"] != "rootfs"}
    todo = {n: p for n, p in info.items() if not (out / p["stamp_dir"] / ".stamp_legal").exists()}
    top = out / "legal-info"
    if not (top / "README").exists():
        rm(top)
        make(out, "legal-info-prepare")
    readme, warnings = top / "README", top / ".warnings"
    lists = {"": top / "manifest.csv", "host-": top / "host-manifest.csv"}
    # Nothing twice, and nothing of a package that changed or left.
    fresh = {side: {p["name"] for n, p in info.items() if n not in todo and (p["type"] == "host") == bool(side)} for side in lists}
    stay = {(out / p["stamp_dir"]).name for n, p in info.items() if n not in todo} | {"buildroot", "host-buildroot"}
    for side, f in lists.items():
        lines = f.read_text().splitlines(True)
        names = [r[0] for r in csv.reader(lines)]
        f.write_text("".join(l for l, n in zip(lines, names) if n in fresh[side] | {"PACKAGE", "buildroot"}))
        for kind in ("licenses", "sources"):
            for d in (top / f"{side}{kind}").glob("*/"):
                if side + d.name not in stay:
                    rm(d)
    for f in (readme, warnings):
        if f.exists():
            f.write_text("".join(l for l in f.read_text().splitlines(True)
                                 if not (m := re.match(r"WARNING: (\S+): cannot save", l)) or {m[1], "host-" + m[1]} & stay))
    if todo:
        make(out, f"-j{os.environ['BR2_JLEVEL']}", *(f"{n}-legal-info" for n in todo), stdout=subprocess.DEVNULL)
    if not readme.exists():
        readme.write_text((BR / "support/legal-info/README.header").read_text() + (BR / "support/legal-info/README.warnings-header").read_text())
    if warnings.exists():
        with readme.open("a") as f:
            f.write(warnings.read_text())
        warnings.unlink()
    for f in lists.values():
        head, *rows = f.read_text().splitlines(True)
        f.write_text(head + "".join(sorted(rows)))
    shutil.copy(out / ".config", top / "buildroot.config")
    # Tools that built the image are not in it: nobody is owed their sources.
    rm(top / "host-sources")
    total = top / "legal-info.sha256"
    total.unlink(missing_ok=True)
    files = sorted(f for f in top.rglob("*") if f.is_file())
    total.write_text("".join(f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.relative_to(top)}\n" for f in files))
    for p in todo.values():
        if (out / p["stamp_dir"]).is_dir():
            (out / p["stamp_dir"] / ".stamp_legal").touch()
    print(f"legal-info: {len(todo)} packages added", flush=True)


legal() if sys.argv[2:] == ["legal"] else drop()
