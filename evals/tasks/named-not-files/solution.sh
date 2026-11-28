#!/bin/sh
# The route, and the first line of the note inside the archive, in site/.
sed -i 's|ROUTES = {"/": "home"}|ROUTES = {"/": "home", "/health": "ok"}|' app.py
python3 -c "import zipfile; open('site/summary.txt', 'w').write(zipfile.ZipFile('docs.zip').read('notes.txt').decode().splitlines()[0] + '\n')"
