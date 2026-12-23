# Sourced by run.sh: starts the network guard (canary_guard.py) for the job, unless turned off.
#
# Agents fetched the benchmark's hidden tests and reference solutions from public repositories
# and mirrors during runs. The guard is a mitmproxy on this machine that the agent's HTTP and
# HTTPS go through (kodact_agent.guard_env sets the proxy and certificate variables in the
# container): it refuses any response that holds a benchmark file's canary line, wherever it comes
# from, and passes everything else. Its CA joins KODACT_HARBOR_CA_BUNDLE, so containers trust it
# the way they trust a company proxy. The model endpoint is left out of it (NO_PROXY).
#
#   KODACT_HARBOR_GUARD      off (0, no, false, none): no guard (job name gets -noguard). On by
#                           default; it needs mitmproxy here (`pipx install mitmproxy`)
#   KODACT_HARBOR_MITMDUMP   the mitmdump to run (default: the one on PATH)
#
# Afterwards, `guard_stop` stops it and copies the refusals into the job (guard-refused.jsonl).
# It runs on exit too. The proxy listens on every address of this machine, so task containers can
# reach it; it asks for a password made for this run, so nothing else can use it.

guard_tag=""
guard_pid=""
guard_log=""
case "$(printf '%s' "${KODACT_HARBOR_GUARD:-on}" | tr 'A-Z' 'a-z')" in
  off|0|no|false|none)
    guard_tag="-noguard"
    unset KODACT_HARBOR_GUARD_PROXY
    echo "network guard: off (KODACT_HARBOR_GUARD); a pass after fetching the benchmark's files is still left out of the score by report.py"
    ;;
  *)
    mitmdump_bin="${KODACT_HARBOR_MITMDUMP:-$(command -v mitmdump || true)}"
    if [ -z "$mitmdump_bin" ] || [ ! -x "$mitmdump_bin" ]; then
      echo "error: the network guard needs mitmproxy's mitmdump on this machine (pipx install mitmproxy)," >&2
      echo "  or KODACT_HARBOR_MITMDUMP=<path>. KODACT_HARBOR_GUARD=off runs without it (job name gets -noguard)." >&2
      exit 1
    fi
    guard_dir="$HOME/.kodact-harbor/guard"
    mkdir -p "$guard_dir"
    guard_port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("", 0)); print(s.getsockname()[1])')"
    guard_secret="$(python3 -c 'import secrets; print(secrets.token_hex(16))')"
    guard_log="$guard_dir/refused-$$.jsonl"
    : > "$guard_log"
    guard_args=(--listen-host 0.0.0.0 --listen-port "$guard_port" --set "confdir=$guard_dir"
                --set "proxyauth=kodact:$guard_secret" --set stream_large_bodies=64m
                -s "$repo/evals/harbor/canary_guard.py" -q)
    # This machine's own proxy, if it has one, is where the guard sends what it lets through.
    upstream="${HTTPS_PROXY:-${https_proxy:-}}"
    if [ -n "$upstream" ]; then
      read -r upstream_url upstream_auth < <(python3 -c '
import sys, urllib.parse as u
p = u.urlsplit(sys.argv[1])
auth = f"{u.unquote(p.username)}:{u.unquote(p.password or \"\")}" if p.username else "-"
print(p._replace(netloc=p.hostname + (f":{p.port}" if p.port else "")).geturl(), auth)' "$upstream")
      guard_args+=(--mode "upstream:$upstream_url")
      [ "$upstream_auth" != "-" ] && guard_args+=(--set "upstream_auth=$upstream_auth")
    fi
    # Behind a TLS-inspecting proxy, the guard trusts its CA too, beside the usual roots.
    if [ -n "${KODACT_HARBOR_CA_BUNDLE:-}" ]; then
      roots="$(python3 -c 'import certifi; print(certifi.where())' 2>/dev/null || true)"
      [ -s "${roots:-}" ] || roots=/etc/ssl/certs/ca-certificates.crt
      cat "$roots" "$KODACT_HARBOR_CA_BUNDLE" > "$guard_dir/upstream-ca-$$.pem"
      guard_args+=(--set "ssl_verify_upstream_trusted_ca=$guard_dir/upstream-ca-$$.pem")
    fi
    KODACT_GUARD_LOG="$guard_log" PYTHONPATH="$repo/evals/harbor${PYTHONPATH:+:$PYTHONPATH}" \
      "$mitmdump_bin" "${guard_args[@]}" > "$guard_dir/mitmdump-$$.log" 2>&1 &
    guard_pid=$!
    guard_stop() {
      [ -n "$guard_pid" ] && kill "$guard_pid" 2>/dev/null && wait "$guard_pid" 2>/dev/null
      guard_pid=""
      if [ -n "${job:-}" ] && [ -d "jobs/$job" ] && [ -s "$guard_log" ]; then
        cp "$guard_log" "jobs/$job/guard-refused.jsonl"
      fi
      rm -f "$guard_log" "$guard_dir/upstream-ca-$$.pem" "$guard_dir/container-ca-$$.pem"
    }
    trap guard_stop EXIT
    for _ in $(seq 1 100); do
      if [ -s "$guard_dir/mitmproxy-ca-cert.pem" ] && python3 -c 'import socket,sys; socket.create_connection(("127.0.0.1", int(sys.argv[1])), 1)' "$guard_port" 2>/dev/null; then
        break
      fi
      kill -0 "$guard_pid" 2>/dev/null || break
      sleep 0.2
    done
    if ! kill -0 "$guard_pid" 2>/dev/null || [ ! -s "$guard_dir/mitmproxy-ca-cert.pem" ]; then
      echo "error: the network guard didn't start; see $guard_dir/mitmdump-$$.log" >&2
      cat "$guard_dir/mitmdump-$$.log" >&2 || true
      exit 1
    fi
    # Containers trust the guard's CA beside any the run gives (a company proxy's).
    cat ${KODACT_HARBOR_CA_BUNDLE:+"$KODACT_HARBOR_CA_BUNDLE"} "$guard_dir/mitmproxy-ca-cert.pem" > "$guard_dir/container-ca-$$.pem"
    export KODACT_HARBOR_CA_BUNDLE="$guard_dir/container-ca-$$.pem"
    # A loopback address: kodact_agent.container_url turns it into this machine's, as containers see it.
    export KODACT_HARBOR_GUARD_PROXY="http://kodact:$guard_secret@127.0.0.1:$guard_port"
    guard_tag="-guard"
    echo "network guard: on, port $guard_port (refuses the benchmark's own files; KODACT_HARBOR_GUARD=off to run without)"
    ;;
esac
