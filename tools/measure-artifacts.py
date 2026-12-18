"""Record release sizes without extracting or running either application."""
import argparse
import json
import struct
import zipfile
from pathlib import Path


def measure(path):
    result = {"name": path.name, "bytes": path.stat().st_size}
    if path.suffix in (".apk", ".zip"):
        with zipfile.ZipFile(path) as archive:
            entries = archive.infolist()
            result["unpacked_bytes"] = sum(entry.file_size for entry in entries)
            result["entries"] = [
                {"name": entry.filename, "bytes": entry.file_size, "compressed": entry.compress_size}
                for entry in sorted(entries, key=lambda entry: entry.file_size, reverse=True)[:12]
            ]
            if path.suffix == ".apk":
                result["dex_bytes"] = sum(entry.file_size for entry in entries if entry.filename.endswith(".dex"))
                result["native_bytes"] = sum(entry.file_size for entry in entries if entry.filename.startswith("lib/"))
    elif path.suffix == ".exe":
        data = path.read_bytes()
        header = struct.unpack_from("<I", data, 0x3C)[0]
        if data[header:header + 4] != b"PE\0\0":
            raise ValueError("Not a PE executable")
        count = struct.unpack_from("<H", data, header + 6)[0]
        optional = struct.unpack_from("<H", data, header + 20)[0]
        start = header + 24 + optional
        result["sections"] = []
        for index in range(count):
            offset = start + index * 40
            name, virtual, _, size = struct.unpack_from("<8sIII", data, offset)
            result["sections"].append({"name": name.rstrip(b"\0").decode("ascii"), "file_bytes": size, "virtual_bytes": virtual})
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", nargs="+", type=Path)
    args = parser.parse_args()
    print(json.dumps([measure(path) for path in args.files], ensure_ascii=False, indent=2))
