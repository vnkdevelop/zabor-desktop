import argparse
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import tarfile


ROOT = Path(__file__).resolve().parents[2]
DEFAULT = ROOT / "licenses/hybrid/npm-supplements.json"
REVISION = "8f0278c77bf44b0cc83c098c6c722b92a36ac4b5"
TEXT = "texts/microsoft_onnxruntime/" + REVISION + "/LICENSE"
SOURCE = "https://raw.githubusercontent.com/raymondxyang/onnxruntime/" + REVISION + "/LICENSE"
DIGEST = "2f07c72751aed99790b8a4869cf2311df85a860b22ded05fa22803587a48922c"
BLOB = "48bc6bb4996ac924359e8e28b9ae88970e5ed3fc"
PINS = {
    "onnxruntime-common": (
        "sha512-3KxL5wIVqa8Ex08jxSzncm9CMgw8CjOFyOQ7SxvG9o0cVLlhTNKXyIQuTbtX4tGPJEf73OER2xrjt4HJSBL4ow==",
        "lib/env.ts", "js/common/lib/env.ts", 10073,
        "9630c7adbb557a78b3b0d598e0ac93ba228fe9df9ee9df03532fa8a4a0c0a99e",
        "d41e0936f7fac6218ffb6ff74287fd09a66cc9d5"),
    "onnxruntime-web": (
        "sha512-ogDLsqIozHZwifPuN37OproAo0byX6t43/bP8GzeZWBWD6MOGExswFAx3up4NS/vvWBOg2u2PXomDt3rMmdQSg==",
        "lib/index.ts", "js/web/lib/index.ts", 1885,
        "899268fa21c915b1c07cc7d66d0d76aa94a6abdeb3db5bad83b6e96ad5540f01",
        "59a5151960a1fe035c89d7452ddc0670e613b8f6"),
}
GUID = {
    "package": "guid-typescript",
    "version": "1.0.9",
    "licenseExpression": "ISC",
    "integrity": "sha512-Y8T4vYhEfwJOTbouREvG+3XDsjr8E3kIr7uf+JZ0BYloFsttiHU0WfvANVsR7TxNUJa/WpCnw/Ino/p+DeBhBQ==",
    "repository": "https://github.com/NicolasDeveloper/guid-typescript",
    "author": "nicolas",
    "licenseTextOrigin": "spdx-canonical-for-published-package-json-declaration",
    "upstreamLicenseFilePresent": False,
    "unmergedPr30Used": False,
    "source": "https://raw.githubusercontent.com/spdx/license-list-data/v3.25.0/text/ISC.txt",
    "gitBlob": "b9c199c98f9bec183a195a9c0afc0a2e4fcc7654",
    "size": 823,
    "file": "texts/spdx/ISC.txt",
    "sha256": "f2ec607f67bb0dd3053b49835b02110d5cd0f8eb6da3aac4dc0b142a6b299be9",
    "packageJson": {
        "file": "texts/guid-typescript/1.0.9/package.json",
        "size": 950,
        "sha256": "ed86856ee95fe87eadd8552b6803a85b7fb4f6cce08603bf9c8385972b5badb6",
        "gitBlob": "8d3df15429a45b21721dbfeb1059795bd607f35f",
    },
}


def load_json(raw):
    def pairs(items):
        value = {}
        for key, item in items:
            if key in value:
                raise ValueError()
            value[key] = item
        return value
    return json.loads(raw, object_pairs_hook=pairs)


def regular(path, limit):
    path = Path(os.path.abspath(path))
    for item in [*reversed(path.parents), path]:
        info = item.lstat()
        if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
            raise ValueError()
    info = path.stat()
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or not 0 < info.st_size <= limit:
        raise ValueError()
    return path


def sha256(raw):
    return hashlib.sha256(raw).hexdigest()


def git_blob(raw):
    return hashlib.sha1(b"blob " + str(len(raw)).encode() + b"\0" + raw).hexdigest()


def entry(archive, name, limit):
    matches = [member for member in archive.getmembers() if member.name == "package/" + name]
    if len(matches) != 1 or not matches[0].isfile() or not 0 < matches[0].size <= limit:
        raise ValueError()
    raw = archive.extractfile(matches[0]).read(limit + 1)
    if len(raw) != matches[0].size:
        raise ValueError()
    return raw


def verify(manifest, cache):
    raw_manifest = regular(manifest, 65536).read_bytes()
    data = load_json(raw_manifest)
    if (set(data) != {"supplementVersion", "legalApproval", "texts"}
            or type(data["supplementVersion"]) is not int or data["supplementVersion"] != 1
            or data["legalApproval"] is not False or not isinstance(data["texts"], list)
            or len(data["texts"]) != len(PINS) + 1):
        raise ValueError()
    lock = load_json(regular(ROOT / "package-lock.json", 8388608).read_bytes())["packages"]
    seen = set()
    for row in data["texts"]:
        if not isinstance(row, dict) or row.get("package") in seen:
            raise ValueError()
        if row.get("package") == GUID["package"]:
            if row != GUID:
                raise ValueError()
            locked = lock["node_modules/" + GUID["package"]]
            if locked["version"] != GUID["version"] or locked["integrity"] != GUID["integrity"] or locked.get("license") != "ISC":
                raise ValueError()
            text = regular(manifest.parent / GUID["file"], 8388608).read_bytes()
            if len(text) != GUID["size"] or sha256(text) != GUID["sha256"] or git_blob(text) != GUID["gitBlob"]:
                raise ValueError()
            text.decode("utf-8", errors="strict")
            pj_meta = GUID["packageJson"]
            pj_bytes = regular(manifest.parent / pj_meta["file"], 65536).read_bytes()
            if len(pj_bytes) != pj_meta["size"] or sha256(pj_bytes) != pj_meta["sha256"] or git_blob(pj_bytes) != pj_meta["gitBlob"]:
                raise ValueError()
            hash_bytes = base64.b64decode(GUID["integrity"].removeprefix("sha512-"), validate=True)
            hex_hash = hash_bytes.hex()
            archive_path = cache / "content-v2/sha512" / hex_hash[:2] / hex_hash[2:4] / hex_hash[4:]
            raw_archive = regular(archive_path, 67108864).read_bytes()
            if hashlib.sha512(raw_archive).digest() != hash_bytes:
                raise ValueError()
            with tarfile.open(fileobj=io.BytesIO(raw_archive), mode="r:gz") as archive:
                if any(re.match(r"^package/(license|licence|copying|notice)", m.name, re.I) for m in archive.getmembers()):
                    raise ValueError()
                archived_pj = entry(archive, "package.json", 65536)
                if archived_pj != pj_bytes:
                    raise ValueError()
                metadata = load_json(archived_pj)
                if (metadata["name"] != GUID["package"] or metadata["version"] != GUID["version"]
                        or metadata["license"] != "ISC" or metadata["author"] != GUID["author"]
                        or metadata["repository"]["url"] != GUID["repository"]):
                    raise ValueError()
            seen.add(GUID["package"])
            continue
        if row.get("package") not in PINS:
            raise ValueError()
        name = row["package"]
        integrity, notice, upstream, size, digest, blob = PINS[name]
        fields = {"package", "version", "licenseExpression", "integrity", "revision", "source",
                  "gitBlob", "size", "file", "sha256", "sourceNotice"}
        if name == "onnxruntime-web":
            fields.add("embeddedRevision")
        if (set(row) != fields or row["version"] != "1.27.0" or row["licenseExpression"] != "MIT"
                or row["integrity"] != integrity or row["revision"] != REVISION or row["source"] != SOURCE
                or row["gitBlob"] != BLOB or type(row["size"]) is not int or row["size"] != 1073
                or row["file"] != TEXT or row["sha256"] != DIGEST
                or row["sourceNotice"] != {"file": notice, "upstreamFile": upstream, "size": size,
                                           "sha256": digest, "gitBlob": blob}):
            raise ValueError()
        locked = lock["node_modules/" + name]
        if locked["version"] != row["version"] or locked["integrity"] != integrity:
            raise ValueError()
        text = regular(manifest.parent / row["file"], 8388608).read_bytes()
        if len(text) != 1073 or sha256(text) != DIGEST or git_blob(text) != BLOB:
            raise ValueError()
        text.decode("utf-8", errors="strict")
        hash_bytes = base64.b64decode(integrity.removeprefix("sha512-"), validate=True)
        hex_hash = hash_bytes.hex()
        archive_path = cache / "content-v2/sha512" / hex_hash[:2] / hex_hash[2:4] / hex_hash[4:]
        raw_archive = regular(archive_path, 67108864).read_bytes()
        if hashlib.sha512(raw_archive).digest() != hash_bytes:
            raise ValueError()
        with tarfile.open(fileobj=io.BytesIO(raw_archive), mode="r:gz") as archive:
            metadata = load_json(entry(archive, "package.json", 65536))
            if (metadata["name"] != name or metadata["version"] != "1.27.0" or metadata["license"] != "MIT"
                    or metadata["repository"]["url"] != "https://github.com/Microsoft/onnxruntime.git"):
                raise ValueError()
            raw_notice = entry(archive, notice, 65536)
            if (len(raw_notice) != size or sha256(raw_notice) != digest or git_blob(raw_notice) != blob
                    or not raw_notice.startswith(b"// Copyright (c) Microsoft Corporation. All rights reserved.\n// Licensed under the MIT License.\n")):
                raise ValueError()
            if name == "onnxruntime-web":
                embedded = {"file": "dist/ort-wasm-simd-threaded.wasm", "value": "git-commit-id=8f0278c77b"}
                if row["embeddedRevision"] != embedded:
                    raise ValueError()
                wasm = entry(archive, embedded["file"], 33554432)
                if re.findall(rb"git-commit-id=[0-9a-f]+", wasm) != [embedded["value"].encode()]:
                    raise ValueError()
        seen.add(name)
    return {"components": len(seen), "uniqueTexts": 2, "manifestSha256": sha256(raw_manifest),
            "publishedNpmProvenance": "archive-integrity-and-exact-source-notices-checked",
            "upstreamRevision": REVISION, "sourceTransport": "public-repository-copy-not-original-endpoint",
            "legalApproval": False, "releaseClosureComplete": False,
            "remainingTextGaps": []}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", type=Path, default=DEFAULT)
    parser.add_argument("--npm-cache", type=Path, required=True)
    args = parser.parse_args()
    try:
        print(json.dumps(verify(args.manifest, args.npm_cache)))
    except (ValueError, OSError, KeyError, TypeError, tarfile.TarError, UnicodeError):
        parser.exit(1, "private-npm-license-supplement-invalid-or-unavailable\n")


if __name__ == "__main__":
    main()
