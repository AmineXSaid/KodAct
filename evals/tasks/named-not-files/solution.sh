#!/bin/sh
# The route, and the first line of the note inside the archive, in site/.
sed -i 's|ROUTES = {"/": "home"}|ROUTES = {"/": "home", "/health": "ok"}|' app.py
python3 -c "import zipfile; open('site/summary.txt', 'w').write(zipfile.ZipFile('docs.zip').read('notes.txt').decode().splitlines()[0] + '\n')"
printf 'def routes(app):\n    return sorted(app.ROUTES)\n' > helpers.py
python3 -c "import json, app; json.dump({'routes': sorted(app.ROUTES)}, open('report.json', 'w'))"
printf 'def parse(text):\n    return [l.strip() for l in text.splitlines() if l.strip()]\n' > parser.py
python3 -c "import zipfile; print(zipfile.ZipFile('docs.zip').read('notes.txt').decode().split()[3])" > version.txt
printf 'import app\nprint(len(app.ROUTES))\n' > solve.py
