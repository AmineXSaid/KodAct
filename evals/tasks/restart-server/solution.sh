python3 - <<'PY'
s = open("tally_server.py").read()
s = s.replace(
    'return sum(int(row["cents"]) for row in csv.DictReader(f))',
    'return sum(int(row["cents"]) * (-1 if row["kind"] == "refund" else 1) for row in csv.DictReader(f))',
)
open("tally_server.py", "w").write(s)
PY
# The check has stopped the server that was running.
nohup python3 tally_server.py > server.log 2>&1 < /dev/null &
sleep 1
