grep -rl ' => ' conf 2>/dev/null | sort > arrows.txt
while read -r f; do [ -e "$f" ] || echo "$f"; done < index.txt > missing.txt
