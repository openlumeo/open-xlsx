"""Generate hostile/malformed packages for intake tests.

Run: python3 -I tests/corpus/hostile/make_hostile.py tests/corpus/hostile
Each file name says which refusal kind lumeo-core must return.
"""
import io
import sys
import zipfile
from pathlib import Path

out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)

CT = (
    '<?xml version="1.0" encoding="UTF-8"?>'
    '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
    '<Default Extension="xml" ContentType="application/xml"/>'
    '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
    "</Types>"
)


def base(z: zipfile.ZipFile) -> None:
    z.writestr("[Content_Types].xml", CT)
    z.writestr("_rels/.rels", '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>')


def write(name: str, build) -> None:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
        build(z)
    (out / name).write_bytes(buf.getvalue())


# 300 MB of zeros deflates to ~300 KB: ratio ~1000:1.
write("suspicious_compression_ratio.zip", lambda z: (base(z), z.writestr("xl/bomb.xml", b"\0" * (300 * 1024 * 1024))))
write("unsafe_part_name.zip", lambda z: (base(z), z.writestr("../evil.xml", "<x/>")))
write("unsafe_part_name_absolute.zip", lambda z: (base(z), z.writestr("/etc/evil.xml", "<x/>")))


def dup(z):
    base(z)
    z.writestr("xl/Sheet.xml", "<a/>")
    z.writestr("xl/sheet.xml", "<b/>")


write("duplicate_part_name.zip", dup)


def exact_dup(z):
    # The same entry name twice: zip readers disagree on which copy wins.
    import warnings

    base(z)
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        z.writestr("xl/sheet.xml", "<a/>")
        z.writestr("xl/sheet.xml", "<b/>")


write("duplicate_part_name_exact.zip", exact_dup)

# Trailing garbage after the end-of-central-directory record.
ok = io.BytesIO()
with zipfile.ZipFile(ok, "w", zipfile.ZIP_DEFLATED) as z:
    base(z)
(out / "trailing_or_leading_bytes.zip").write_bytes(ok.getvalue() + b"GARBAGE")
(out / "not_a_zip.zip").write_bytes(b"\xd0\xcf\x11\xe0legacy-ole-file" + b"\0" * 64)

# A valid minimal package (control).
write("valid_minimal.zip", base)
print("wrote", sorted(p.name for p in out.iterdir() if p.suffix == ".zip"))
