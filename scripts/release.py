#!/usr/bin/env python3
"""Offline AccordCode candidate builder and owner-controlled signing tools."""
import argparse
import base64
import gzip
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "desktop"))
import release_client as client

JAVA = ROOT / "android/app/src/main/java/su/accordcode/work/Updates.java"
CLIENT = ROOT / "desktop/release_client.py"
WRAPPER = ROOT / "scripts/install.sh"
check = client.require


def run(*args, cwd=ROOT):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def encoded(data):
    return (json.dumps(data, sort_keys=True, separators=(",", ":"), ensure_ascii=True) + "\n").encode()


def info(file):
    check(client.regular(file), "Expected regular artifact")
    return {"size": file.stat().st_size, "sha256": client.digest(file)}


def replace(path, pattern, line):
    new, count = re.subn(pattern, lambda _: line, path.read_text(), flags=re.M)
    check(count == 1, "Missing or ambiguous pin slot")
    path.write_text(new)


def pin(args):
    pins = []
    for path in args.public:
        check(b"PRIVATE KEY" not in path.read_bytes(), "Pass only exported public keys")
        text = run("openssl", "rsa", "-pubin", "-in", path.absolute(), "-text", "-noout")
        check("Public-Key: (3072 bit)" in text and "Exponent: 65537 " in text, "Use RSA-3072 with exponent 65537")
        der = subprocess.check_output(["openssl", "rsa", "-pubin", "-in", path, "-outform", "DER"])
        pins.append(base64.b64encode(der).decode())
        print("SPKI SHA256", hashlib.sha256(der).hexdigest())
    check(0 < len(set(pins)) == len(pins) <= 4, "Expected 1 to 4 distinct owner keys")
    replace(CLIENT, r"^PINS = .*$", "PINS = " + repr(tuple(pins)))
    replace(JAVA, r"^    private static final String\[\] PINS = .*$",
            "    private static final String[] PINS = {" + ", ".join(map(json.dumps, pins)) + "};")
    replace(WRAPPER, r"^client_sha=.*$", "client_sha=" + client.digest(CLIENT))
    print("Review and commit only public pin changes before building.")


def tree():
    check(not subprocess.call(["git", "diff", "--quiet", "HEAD", "--"], cwd=ROOT),
          "Commit changes before packaging")
    rev = run("git", "rev-parse", "HEAD")
    epoch = int(run("git", "show", "-s", "--format=%ct", "HEAD"))
    workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
    details = workspace["metadata"]["accordcode"]
    v = workspace["package"]["version"]
    client.version(v)
    check(details["release_epoch"] == 1 and details["build"] >= client.MIN_BUILD, "Invalid release identity")
    check(("client_sha=" + client.digest(CLIENT) + "\n") in WRAPPER.read_text(), "Refresh installer digest")
    if os.getenv("GITHUB_REF_TYPE") == "tag":
        check(os.environ["GITHUB_REF_NAME"] == "v" + v, "Tag mismatch")
    return dict(schema=2, product="AccordCode/stable", release_epoch=1, revision=rev,
                version=v, build=details["build"]), epoch


def sbom(meta):
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
    components = []
    for package in lock["package"]:
        name, v = package["name"], package["version"]
        component = {"type": "library", "name": name, "version": v, "bom-ref": f"{name}@{v}"}
        if "source" in package:
            check(package["source"] == "registry+https://github.com/rust-lang/crates.io-index"
                  and re.fullmatch("[a-f0-9]{64}", package["checksum"]), "Unpinned package")
            component["purl"] = f"pkg:cargo/{name}@{v}"
            component["hashes"] = [{"alg": "SHA-256", "content": package["checksum"]}]
        else:
            component["licenses"] = [{"license": {"id": "MIT"}}]
        components.append(component)
    return encoded({"bomFormat": "CycloneDX", "specVersion": "1.5", "version": 1,
                    "metadata": {"component": {"type": "application", "name": "AccordCode",
                                               "version": meta["version"] + "+" + str(meta["build"])}},
                    "components": components})


def checksums(dist, names):
    return "".join(f"{client.digest(dist/name)}  {name}\n" for name in sorted(names)).encode()


def emit(dist, meta, epoch, tools, targets):
    shutil.copyfile(CLIENT, dist / CLIENT.name)
    (dist / "release.cdx.json").write_bytes(sbom(meta))
    subjects = sorted(list(targets) + [CLIENT.name, "release.cdx.json"])
    provenance = {
        "_type": "https://in-toto.io/Statement/v1",
        "subject": [{"name": n, "digest": {"sha256": client.digest(dist/n)}} for n in subjects],
        "predicateType": "https://slsa.dev/provenance/v1",
        "predicate": {
            "buildDefinition": {
                "buildType": "https://github.com/erskrayy/accordcode/blob/" + meta["revision"] + "/scripts/release.py",
                "externalParameters": meta.copy(),
                "internalParameters": {"sourceDateEpoch": epoch, "tools": tools},
                "resolvedDependencies": [
                    {"uri": "git+" + client.REPO, "digest": {"gitCommit": meta["revision"]}},
                    {"uri": "file:Cargo.lock", "digest": {"sha256": client.digest(ROOT/"Cargo.lock")}}]},
            "runDetails": {"builder": {"id": "https://github.com/erskrayy/accordcode/tree/" + meta["revision"] + "/scripts"}}}}
    (dist / "provenance.json").write_bytes(encoded(provenance))
    subjects.append("provenance.json")
    (dist / "SHA256SUMS").write_bytes(checksums(dist, subjects))
    subjects.append("SHA256SUMS")
    candidate = meta | {"artifacts": {name: info(dist/name) for name in subjects}}
    client.validate(candidate | {"issued": epoch, "expires": epoch+86400}, now=epoch)
    (dist / "candidate.json").write_bytes(encoded(candidate))


def package(bundle, archive, epoch):
    with archive.open("xb") as file, gzip.GzipFile(filename="", mode="wb", fileobj=file,
                                                  mtime=0, compresslevel=9) as stream:
        with tarfile.open(fileobj=stream, mode="w|", format=tarfile.USTAR_FORMAT) as tar:
            for path in [bundle, *sorted(bundle.rglob("*"))]:
                item = tar.gettarinfo(str(path), str(path.relative_to(bundle.parent)))
                item.mtime, item.uid, item.gid, item.uname, item.gname = epoch, 0, 0, "", ""
                item.mode = 0o755 if item.isdir() or path.name in ("accordcode", "install.sh") else 0o644
                if item.isdir():
                    tar.addfile(item)
                else:
                    with path.open("rb") as f:
                        tar.addfile(item, f)


def build(args):
    meta, epoch = tree()
    check(sys.platform == "linux" and platform.machine() in ("x86_64", "aarch64"), "Unsupported Linux host")
    dest = args.dist.absolute()
    check(not dest.is_symlink() and (not dest.exists() or not any(dest.iterdir())), "Use an empty output directory")
    dest.parent.mkdir(parents=True, exist_ok=True)
    v, rev = meta["version"], meta["revision"]
    toolchain = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
    tools = {k: run(k, "--version").splitlines()[0] for k in ("cargo", "rustc", "cc", "ld")}
    tools["python"] = platform.python_version()
    check(all(tools[k].split()[1] == toolchain for k in ("rustc", "cargo")), "Rust toolchain mismatch")
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        tmp = Path(tmp)
        source, out = tmp/"source", tmp/"out"
        source.mkdir()
        out.mkdir()
        # Git sources under review are trusted. Never unpack distribution files via tar.
        with tempfile.TemporaryFile() as f:
            subprocess.run(["git", "archive", rev], cwd=ROOT, stdout=f, check=True)
            f.seek(0)
            subprocess.run(["tar", "-xf", "-"], cwd=source, stdin=f, check=True)
        cargo_home = Path(os.environ.get("CARGO_HOME", Path.home()/".cargo")).resolve()
        env = {k: os.environ[k] for k in ("PATH", "HOME", "CARGO_HOME", "RUSTUP_HOME", "LD_LIBRARY_PATH",
                                         "CARGO_BUILD_JOBS") if k in os.environ}
        env.update(LC_ALL="C", TZ="UTC", SOURCE_DATE_EPOCH=str(epoch), CARGO_INCREMENTAL="0",
                   ACCORDCODE_REVISION=rev, ACCORDCODE_BUILD=str(meta["build"]),
                   CFLAGS=f"-ffile-prefix-map={tmp}=/build -ffile-prefix-map={cargo_home}=/cargo",
                   RUSTFLAGS=f"--remap-path-prefix={tmp}=/build --remap-path-prefix={cargo_home}=/cargo")
        if args.standalone:
            targets = os.environ.get("ACCORDCODE_RELEASE_TARGETS", "").split() or [client.host()]
            names = []
            for target in dict.fromkeys(targets):
                check(re.fullmatch(r"[a-zA-Z0-9_]+(?:-[a-zA-Z0-9_]+){2,4}", target), "Invalid target")
                subprocess.run(["cargo", "build", "--release", "--frozen", "--bin", "accordcode",
                                "--target", target, "--target-dir", tmp/"build"], cwd=source, env=env, check=True)
                name = f"accordcode-{v}-{target}"
                shutil.copyfile(tmp/"build"/target/"release"/"accordcode", out/name)
                (out/name).chmod(0o755)
                if target == client.host():
                    client.engine(out/name, v, meta)
                names.append(name)
            emit(out, meta, epoch, tools, names)
            os.replace(out, dest)
            print("Unsigned candidate SHA256", client.digest(dest/"candidate.json"))
            return
        subprocess.run(["cargo", "build", "--release", "--frozen", "--bin", "accordcode",
                        "--target-dir", tmp/"build"], cwd=source, env=env, check=True)
        name = f"AccordCode-{v}-linux-{platform.machine()}"
        bundle = tmp / name
        bundle.mkdir()
        for rel in client.FIXED - {"revision", "accordcode"}:
            (bundle/rel).parent.mkdir(exist_ok=True)
            shutil.copyfile(source/rel, bundle/rel)
        (bundle/"revision").write_text(rev+"\n")
        shutil.copyfile(tmp/"build/release/accordcode", bundle/"accordcode")
        client.engine(bundle/"accordcode", v, meta)
        (bundle/"SHA256SUMS").write_bytes(checksums(bundle, client.FIXED))
        (bundle/"install.sh").write_text(
            '#!/usr/bin/env bash\nset -euo pipefail\ncd "$(dirname -- "$0")"\n'
            'exec bash scripts/install.sh --bundle "$PWD" "$@"\n')
        archive = name + ".tar.gz"
        package(bundle, out/archive, epoch)
        cli = f"accordcode-{v}-{client.host()}"
        shutil.copyfile(bundle/"accordcode", out/cli)
        (out/cli).chmod(0o755)
        emit(out, meta, epoch, tools, [archive, cli])
        os.replace(out, dest)
    print("Unsigned candidate SHA256", client.digest(dest/"candidate.json"))


def sign_bytes(payload, key):
    key = key.resolve()
    check(ROOT not in key.parents and client.regular(key) and not key.stat().st_mode & 0o077,
          "Owner key must be private and outside the checkout")
    check(client.PINS, "Provision public keys before signing")
    signature = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", str(key)], input=payload)
    client.verify(payload, signature)
    return signature


def sign(args):
    meta, epoch = tree()
    dist = args.dist.resolve()
    check(dist not in args.key.resolve().parents, "Keep owner keys outside release output")
    raw = client.read(dist/"candidate.json", 65536)
    check(hashlib.sha256(raw).hexdigest() == args.approve, "Candidate approval digest mismatch")
    candidate = client.decode(raw)
    issued = args.issued or int(time.time())
    m = client.validate(candidate | {"issued": issued, "expires": issued + args.days * 86400})
    check(candidate == meta | {"artifacts": m["artifacts"]}, "Wrong checkout or candidate")
    files = m["artifacts"]
    for name, entry in files.items():
        check(info(dist/name) == entry, "Changed candidate file: " + name)
    check(client.digest(CLIENT) == files[CLIENT.name]["sha256"], "Wrong installer")
    check((dist/"release.cdx.json").read_bytes() == sbom(meta), "SBOM mismatch")
    check((dist/"SHA256SUMS").read_bytes() == checksums(dist, files.keys() - {"SHA256SUMS"}), "Checksum mismatch")
    provenance = client.decode(client.read(dist/"provenance.json", 65536))
    definition = provenance["predicate"]["buildDefinition"]
    check(definition["externalParameters"] == meta and definition["internalParameters"]["sourceDateEpoch"] == epoch,
          "Wrong provenance")
    check(provenance["subject"] == [{"name": n, "digest": {"sha256": files[n]["sha256"]}}
          for n in sorted(files.keys() - {"SHA256SUMS", "provenance.json"})], "Incorrect provenance subjects")
    v = meta["version"]
    names = ["manifest.json", f"manifest-{v}.json"]
    for name in files:
        if name.endswith(".tar.gz"):
            arch = name[:-7].split("-")[-1]
            with tempfile.TemporaryDirectory() as tmp:
                folder = client.unpack(dist/name, name[:-7], Path(tmp))
                client.identity(folder, m, f"accordcode-{v}-{arch}-unknown-linux-gnu")
                for rel in client.FIXED - {"revision", "accordcode"}:
                    check(client.digest(folder/rel) == client.digest(ROOT/rel), "Unexpected file: " + rel)
            names.append(client.LINUX)
    payload = encoded(m)
    signature = sign_bytes(payload, args.key)
    for name in names:
        client.atomic(dist/(name + ".sig"), signature, mode=0o644)
        client.atomic(dist/name, payload, mode=0o644)
    print("Verified signed metadata for build", m["build"])
    print("Distribute this complete command through an authenticated channel:")
    digest = files[CLIENT.name]["sha256"]
    print("""bash -c 'set -eu; d=$(mktemp -d); trap "rm -rf -- \\"\\$d\\"" EXIT; cd "$d"; curl -qfsSL --proto =https --proto-redir =https --max-time 60 --max-filesize 131072 """ +
          client.BASE + """/release_client.py -o client; echo """ + digest +
          """  client | sha256sum -c --status -; python3 -I -B client "$@"' accordcode""")


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(required=True)
    p = sub.add_parser("pin")
    p.add_argument("public", type=Path, nargs="+")
    p.set_defaults(func=pin)
    p = sub.add_parser("build")
    p.add_argument("dist", type=Path)
    p.add_argument("--standalone", action="store_true")
    p.set_defaults(func=build)
    p = sub.add_parser("sign")
    p.add_argument("dist", type=Path)
    p.add_argument("--key", type=Path, required=True)
    p.add_argument("--approve", required=True)
    p.add_argument("--issued", type=int)
    p.add_argument("--days", type=int, default=14)
    p.set_defaults(func=sign)
    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"Release refused: {error}")
