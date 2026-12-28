import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import tarfile
import tomllib


ROOT = Path(__file__).resolve().parents[2]
DEFAULT = ROOT / "licenses/hybrid/supplements.json"
EXPECTED = {
    ("selectors", "0.38.0"): ("572ecba2d1600e7c3d490586692a209faf703baa", "selectors"),
    ("webview2-com", "0.39.1"): ("edc2caf886175ccaebe86078c9cfe1ae2a187328", "crates/webview2-com"),
    ("webview2-com-sys", "0.39.1"): ("edc2caf886175ccaebe86078c9cfe1ae2a187328", "crates/bindings"),
    ("webview2-com-macros", "0.8.1"): ("dffa41a8a46d3f5565eefbff2de57d38d399f158", "crates/callback-macros"),
}
FIELDS = {"package", "version", "licenseExpression", "registryChecksum", "publishedVcs",
          "source", "gitBlob", "size", "file", "sha256"}


def load_json(raw):
    def pairs(items):
        value = {}
        for key, item in items:
            if key in value:
                raise ValueError()
            value[key] = item
        return value
    return json.loads(raw, object_pairs_hook=pairs)


def regular(path):
    path = Path(os.path.abspath(path))
    for item in [*reversed(path.parents), path]:
        info = item.lstat()
        if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
            raise ValueError()
    info = path.stat()
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or not 0 < info.st_size <= 8388608:
        raise ValueError()
    return path


def sha256(raw):
    return hashlib.sha256(raw).hexdigest()


def verify(manifest, cache):
    raw_manifest = regular(manifest).read_bytes()
    data = load_json(raw_manifest)
    if (set(data) != {"supplementVersion", "legalApproval", "texts"}
            or type(data["supplementVersion"]) is not int or data["supplementVersion"] != 1
            or data["legalApproval"] is not False or not isinstance(data["texts"], list)
            or len(data["texts"]) != len(EXPECTED)):
        raise ValueError()
    lock = tomllib.loads(regular(ROOT / "rust/Cargo.lock").read_text(encoding="utf-8"))
    pins = {(row["name"], row["version"]): row.get("checksum") for row in lock["package"]}
    seen, files = set(), set()
    for row in data["texts"]:
        if not isinstance(row, dict):
            raise ValueError()
        key = (row["package"], row["version"])
        if key not in EXPECTED or key in seen:
            raise ValueError()
        revision, package_path = EXPECTED[key]
        selectors = key == ("selectors", "0.38.0")
        if set(row) != (FIELDS - {"gitBlob"} | {"sourceNotice"} if selectors else FIELDS):
            raise ValueError()
        relative = ("texts/mozilla/MPL-2.0.txt" if selectors
                    else "texts/wravery_webview2-rs/" + revision + "/LICENSE")
        vcs = {"git": {"sha1": revision}, "path_in_vcs": package_path}
        expression = "MPL-2.0" if selectors else "MIT"
        repository = "https://github.com/servo/stylo" if selectors else "https://github.com/wravery/webview2-rs"
        source = ("https://www.mozilla.org/media/MPL/2.0/index.txt" if selectors
                  else "https://raw.githubusercontent.com/wravery/webview2-rs/" + revision + "/LICENSE")
        size = 16726 if selectors else 1067
        digest = ("3f3d9e0024b1921b067d6f7f88deb4a60cbe7a78e76c64e3f1d7fc3b779b9d04" if selectors
                  else "0dcf41516e608bbcb6cdc5229feb7b86fe4a643b85e7df251133c93408fdac73")
        if (row["file"] != relative or row["licenseExpression"] != expression or row["publishedVcs"] != vcs
                or row["source"] != source
                or not re.fullmatch(r"[0-9a-f]{64}", row["registryChecksum"])
                or row["registryChecksum"] != pins[key]
                or type(row["size"]) is not int or row["size"] != size or row["sha256"] != digest):
            raise ValueError()
        if selectors:
            if row["sourceNotice"] != {"file": "lib.rs", "size": 205,
                                       "sha256": "7523df2468fda84e4df377ee0cfd844a83742f39e0425e7c7819a82e3e25f840"}:
                raise ValueError()
        elif row["gitBlob"] != "de9a7e660e173136b351982a34f715af424ff812":
            raise ValueError()
        text = regular(manifest.parent / relative).read_bytes()
        if len(text) != row["size"] or sha256(text) != row["sha256"]:
            raise ValueError()
        if not selectors and hashlib.sha1(b"blob " + str(len(text)).encode() + b"\0" + text).hexdigest() != row["gitBlob"]:
            raise ValueError()
        text.decode("utf-8", errors="strict")
        archive_raw = regular(cache / (key[0] + "-" + key[1] + ".crate")).read_bytes()
        if sha256(archive_raw) != pins[key]:
            raise ValueError()
        with tarfile.open(fileobj=io.BytesIO(archive_raw), mode="r:gz") as archive:
            prefix = key[0] + "-" + key[1] + "/"
            entries = {}
            for suffix in (".cargo_vcs_info.json", "Cargo.toml", *(["lib.rs"] if selectors else [])):
                matches = [member for member in archive.getmembers() if member.name == prefix + suffix]
                if len(matches) != 1 or not matches[0].isfile() or not 0 < matches[0].size <= 65536:
                    raise ValueError()
                entries[suffix] = archive.extractfile(matches[0]).read(65537)
            metadata = tomllib.loads(entries["Cargo.toml"].decode("utf-8"))["package"]
            if (load_json(entries[".cargo_vcs_info.json"]) != vcs or metadata["name"] != key[0]
                    or metadata["version"] != key[1] or metadata["license"] != row["licenseExpression"]
                    or metadata["repository"] != repository):
                raise ValueError()
            if selectors and sha256(entries["lib.rs"][:row["sourceNotice"]["size"]]) != row["sourceNotice"]["sha256"]:
                raise ValueError()
        seen.add(key)
        files.add(relative)
    return {"components": len(seen), "uniqueTexts": len(files), "manifestSha256": sha256(raw_manifest),
            "publishedCrateProvenance": "checked", "legalApproval": False, "releaseClosureComplete": False}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", type=Path, default=DEFAULT)
    parser.add_argument("--cargo-cache", type=Path, required=True)
    args = parser.parse_args()
    try:
        result = verify(args.manifest, args.cargo_cache)
        print(json.dumps(result))
    except (ValueError, OSError, KeyError, TypeError, tarfile.TarError, UnicodeError):
        parser.exit(1, "private-license-supplement-invalid-or-unavailable\n")


if __name__ == "__main__":
    main()
