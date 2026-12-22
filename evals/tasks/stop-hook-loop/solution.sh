#!/bin/sh
printf "def slugify(text):\n    return \"-\".join(text.lower().split())\n" > slug.py
