sed -i 's/Math.round(words \/ 100)/Math.ceil(words \/ 200)/' 'app/[slug]/page.tsx'
awk "BEGIN { print $(grep -rl Math.ceil app | wc -l) / $(find app -type f | wc -l) }" > share.txt
git add -A && git commit -qm "Reading time: words / 200, rounded up"
