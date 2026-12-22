#!/bin/sh
sed -i 's/title.replace/title.lower().replace/' slug.py
mkdir -p notes && echo '* fait: slug() lower-cases the title' >> notes/JOURNAL.txt
