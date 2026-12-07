d=$(mktemp -d)
tar -xzf export.tar.gz -C "$d"
python3 - "$d" <<'P'
import json, pathlib, sys
d = pathlib.Path(sys.argv[1]) / "export"
json.dump({f.name: len(f.read_text().splitlines()) - 1 for f in sorted(d.glob("*.csv"))}, open("counts.json", "w"))
P
rm -rf "$d"
