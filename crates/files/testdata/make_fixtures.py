#!/usr/bin/env python3
"""Rebuilds the small fixtures in this directory. Run: python3 make_fixtures.py

Everything is made by hand here; nothing is downloaded. The fixtures are checked in so the
tests do not need Python."""
import struct
import zlib
import zipfile
import io
import os

here = os.path.dirname(os.path.abspath(__file__))


def write(name, data):
    mode = "wb" if isinstance(data, bytes) else "w"
    with open(os.path.join(here, name), mode) as f:
        f.write(data)


write("sample.txt", "Initech price list 2026.\n\nPayment terms for Initech are net 60.\n")
write(
    "sample.md",
    "# Initech price list\n\nPayment terms for Initech are **net 60**.\n\n- Rebate: 3 percent\n",
)
write("sample.csv", "customer,terms,rebate\nInitech,net 60,3 percent\n\"Acme, Inc\",net 30,none\n")
write("sample.json", '{"customer": "Initech", "terms": {"payment": "net 60"}, "tags": ["price", "list"]}\n')
write(
    "sample.html",
    "<!doctype html><html><head><title>Price list</title><style>p{color:red}</style></head>"
    "<body><h1>Initech</h1><p>Payment terms are net 60 &amp; no rebate.</p>"
    "<script>alert('x')</script></body></html>\n",
)


def pdf(objects):
    """objects: list of bytes bodies for objects 1..n. Returns a PDF with a correct xref."""
    out = bytearray(b"%PDF-1.4\n")
    offsets = []
    for i, body in enumerate(objects, start=1):
        offsets.append(len(out))
        out += b"%d 0 obj\n" % i + body + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n0 %d\n" % (len(objects) + 1)
    out += b"0000000000 65535 f \n"
    for off in offsets:
        out += b"%010d 00000 n \n" % off
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, xref)
    return bytes(out)


def stream(dict_extra, data):
    return b"<< " + dict_extra + b" /Length %d >>\nstream\n" % len(data) + data + b"\nendstream"


text = b"BT /F1 14 Tf 72 720 Td (Initech payment terms are net 60.) Tj ET"
write(
    "sample.pdf",
    pdf(
        [
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R "
            b"/Resources << /Font << /F1 5 0 R >> >> >>",
            stream(b"", text),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        ]
    ),
)

# A scan: the page only draws an image. No text operators at all.
draw = b"q 200 0 0 200 50 500 cm /Im0 Do Q"
write(
    "scanned.pdf",
    pdf(
        [
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R "
            b"/Resources << /XObject << /Im0 5 0 R >> >> >>",
            stream(b"", draw),
            stream(
                b"/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
                b"\x80",
            ),
        ]
    ),
)


def docx(paragraphs):
    body = "".join(
        "<w:p><w:r><w:t xml:space=\"preserve\">%s</w:t></w:r></w:p>" % p for p in paragraphs
    )
    document = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
        '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">'
        "<w:body>%s</w:body></w:document>" % body
    )
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr(
            "[Content_Types].xml",
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
            '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
            '<Default Extension="xml" ContentType="application/xml"/>'
            '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>'
            "</Types>",
        )
        z.writestr(
            "_rels/.rels",
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>'
            "</Relationships>",
        )
        z.writestr("word/document.xml", document)
    return buf.getvalue()


write("sample.docx", docx(["Initech price list", "Payment terms are net 60 &amp; Tom &lt;confirmed&gt; it."]))


def png():
    def chunk(tag, data):
        c = struct.pack(">I", len(data)) + tag + data
        return c + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    raw = b"\x00\xff\x00\x00"  # filter byte, one red pixel
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )


write("image.png", png())
# Not real audio: only the container magic is checked here, and the speech provider in the
# tests is a scripted fake.
write("recording.wav", b"RIFF\x24\x00\x00\x00WAVEfmt " + b"\x10\x00\x00\x00\x01\x00\x01\x00\x40\x1f\x00\x00\x80\x3e\x00\x00\x02\x00\x10\x00data\x00\x00\x00\x00")
write("recording.mp3", b"ID3\x04\x00\x00\x00\x00\x00\x00" + b"\x00" * 64)
