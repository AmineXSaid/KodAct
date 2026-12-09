"""Write manual.pdf: 60 pages of filler, and the warranty terms on page 47 only."""
import sys

pages = []
for i in range(1, 61):
    lines = [f"Section {i}. Operating notes for the unit, part {i}."] + [
        f"Line {j}: keep the vents clear and the filter clean; check the seals every month." for j in range(40)
    ]
    if i == 47:
        lines.insert(1, "Warranty: the compressor is covered for 7 years from the date of purchase.")
    body = "BT /F1 9 Tf 40 780 Td 11 TL " + " ".join(f"({l}) '" for l in lines) + " ET"
    pages.append(body)

objs = ["<< /Type /Catalog /Pages 2 0 R >>", None, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"]
kids = []
for body in pages:
    content = len(objs) + 1
    objs.append(f"<< /Length {len(body)} >>\nstream\n{body}\nendstream")
    page = len(objs) + 1
    objs.append(f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content} 0 R /Resources << /Font << /F1 3 0 R >> >> >>")
    kids.append(f"{page} 0 R")
objs[1] = f"<< /Type /Pages /Kids [{' '.join(kids)}] /Count {len(kids)} >>"
out = bytearray(b"%PDF-1.4\n")
offsets = []
for n, o in enumerate(objs, 1):
    offsets.append(len(out))
    out += f"{n} 0 obj\n{o}\nendobj\n".encode()
xref = len(out)
out += f"xref\n0 {len(objs) + 1}\n0000000000 65535 f \n".encode()
for off in offsets:
    out += f"{off:010d} 00000 n \n".encode()
out += f"trailer\n<< /Size {len(objs) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
open(sys.argv[1], "wb").write(out)
