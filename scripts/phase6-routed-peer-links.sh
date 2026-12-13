#!/usr/bin/env bash
# Invoked inside the disposable CI network namespace. Leaf namespaces are
# process-owned, so this needs neither named namespaces nor host routes.
set -euo pipefail
host_namespace=$1
kaspad=$2
test_binary=$3
evidence=$4
runner_uid=$5
runner_gid=$6
mode=${7:-baseline}
case "$mode" in
    baseline|impairment|constrained-recovery|rpc-stress) ;;
    *) echo "Unknown routed peer link mode: $mode" >&2; exit 2 ;;
esac

hub_namespace=$(readlink /proc/self/ns/net)
test "$hub_namespace" != "$host_namespace"
test "$(ip -o link show | cut -d: -f2 | xargs)" = lo
test "$runner_uid" -ne 0

data=$(mktemp -d "$evidence/data-XXXXXXXX")
daemon_pids=()
namespace_pids=()
test_pid=
cleanup() {
    for pid in "${daemon_pids[@]}" "${namespace_pids[@]}" ${test_pid:+"$test_pid"}; do
        kill -TERM "$pid" 2>/dev/null || true
    done
    wait || true
    rm -rf -- "$data"
}
trap cleanup EXIT
trap 'exit 1' TERM INT

wait_for_tcp_listener() {
    local pid=$1 port_hex deadline=$((SECONDS + 15))
    printf -v port_hex '%04X' "$2"
    # /proc/net/tcp is scoped to this process's network namespace. State 0A
    # records a listening socket without introducing an extra P2P dial.
    while ! awk -v port="$port_hex" '
        { split($2, address, ":") }
        address[2] == port && $4 == "0A" { found = 1; exit }
        END { exit !found }
    ' /proc/net/tcp; do
        if ! kill -0 "$pid" 2>/dev/null || (( SECONDS >= deadline )); then
            return 1
        fi
        sleep 0.05
    done
}

chown "$runner_uid:$runner_gid" "$data"
printf '%s\n' '{"skip_proof_of_work":false,"shielded_coinbase":false}' > "$evidence/native-params.json"
ip link set lo up

for link in 11 12; do
    unshare --net sleep infinity &
    pid=$!
    namespace_pids+=("$pid")
    for attempt in {1..100}; do
        leaf_namespace=$(readlink "/proc/$pid/ns/net")
        if [[ $leaf_namespace != "$hub_namespace" ]]; then
            break
        fi
        sleep 0.02
    done
    test "$leaf_namespace" != "$hub_namespace"
    test "$leaf_namespace" != "$host_namespace"
    ip link add "hub$link" type veth peer name "leaf$link" netns "$pid"
    ip address add "10.203.$link.1/30" dev "hub$link"
    ip link set "hub$link" up
    nsenter --target "$pid" --net ip link set lo up
    nsenter --target "$pid" --net ip address add "10.203.$link.2/30" dev "leaf$link"
    nsenter --target "$pid" --net ip link set "leaf$link" up
done

test "$(readlink "/proc/${namespace_pids[0]}/ns/net")" != "$(readlink "/proc/${namespace_pids[1]}/ns/net")"
test -z "$(ip -4 route show default)$(ip -6 route show default)"
printf 'Hub %s\n' "$hub_namespace"
ip -br address show
ip -4 route show
for pid in "${namespace_pids[@]}"; do
    test -z "$(nsenter --target "$pid" --net ip -4 route show default)$(nsenter --target "$pid" --net ip -6 route show default)"
    printf 'Leaf %s\n' "$(readlink "/proc/$pid/ns/net")"
    nsenter --target "$pid" --net ip -br address show
    nsenter --target "$pid" --net ip -4 route show
done

unprivileged=(setpriv --reuid "$runner_uid" --regid "$runner_gid" --clear-groups --reset-env --pdeathsig TERM)
common=(--simnet --nodnsseed --disable-upnp --outpeers=0 "--override-params-file=$evidence/native-params.json")
"${unprivileged[@]}" "$kaspad" "${common[@]}" --enable-unsynced-mining \
    "--appdir=$data/a" --rpclisten=127.0.0.1:19110 --listen=0.0.0.0:19111 > "$evidence/hub.log" 2>&1 &
daemon_pids+=("$!")
# Fixed peers dial immediately. Start their daemons when the hub can accept the
# first dial so production retry backoff does not consume the topology window.
if ! wait_for_tcp_listener "${daemon_pids[0]}" 19111; then
    echo "Hub P2P listener did not become ready in the isolated namespace" >&2
    cat "$evidence/hub.log" >&2
    exit 1
fi
for i in 0 1; do
    link=$((11+i))
    port=$((19210+i*100))
    addr="10.203.$link.2"
    nsenter --target "${namespace_pids[i]}" --net "${unprivileged[@]}" "$kaspad" "${common[@]}" \
        "--appdir=$data/leaf$link" "--rpclisten=$addr:$port" "--listen=$addr:$((port+1))" \
        "--addpeer=10.203.$link.1:19111" > "$evidence/leaf$link.log" 2>&1 &
    daemon_pids+=("$!")
done

test_name=phase6_native_blocks_converge_over_distinct_namespace_links
test_env=(KASCADE_CLI_ROUTED_NAMESPACE="$hub_namespace")
if [[ $mode == rpc-stress ]]; then
    test_name=phase6_rpc_snapshots_stay_coherent_under_sustained_native_load
    test_env+=(KASCADE_CLI_RPC_STRESS=1)
    # Static impairment for the whole run: only the hub's P2P responses to the first
    # leaf are delayed, jittered and dropped; gRPC observations stay unimpaired.
    tc qdisc add dev hub11 root handle 1: prio bands 2 priomap 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
    tc filter add dev hub11 protocol ip parent 1: prio 1 flower ip_proto tcp src_port 19111 classid 1:2
    tc qdisc add dev hub11 parent 1:2 handle 20: netem delay 35ms 10ms loss 1%
    tc -s qdisc show dev hub11
elif [[ $mode != baseline ]]; then
    test_name=phase6_native_blocks_recover_over_impaired_namespace_link
    test_env+=("KASCADE_CLI_IMPAIRMENT_CONTROL=$data")
    if [[ $mode == constrained-recovery ]]; then
        test_env+=(KASCADE_CLI_CONSTRAINED_RECOVERY=1)
    fi
    # Only the hub's P2P responses to the first leaf traverse this class.
    # The second link and the test's gRPC observations stay independent.
    tc qdisc add dev hub11 root handle 1: prio bands 2 priomap 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
    tc filter add dev hub11 protocol ip parent 1: prio 1 flower ip_proto tcp src_port 19111 classid 1:2
    tc qdisc add dev hub11 parent 1:2 handle 20: netem delay 35ms 10ms
    tc -s qdisc show dev hub11
fi
"${unprivileged[@]}" env "${test_env[@]}" "$test_binary" --exact "$test_name" --ignored --nocapture &
test_pid=$!
if [[ $mode != baseline && $mode != rpc-stress ]]; then
    while [[ ! -e "$data/pause-requested" ]]; do
        kill -0 "$test_pid"
        sleep 0.05
    done
    tc qdisc change dev hub11 parent 1:2 handle 20: netem loss 100%
    touch "$data/paused"
    while [[ ! -e "$data/resume-requested" ]]; do
        kill -0 "$test_pid"
        sleep 0.05
    done
    # Show that the outage dropped P2P traffic before allowing recovery.
    tc -s qdisc show dev hub11 | tee "$evidence/p2p-outage.log"
    awk '/qdisc netem 20:/ { getline; if (/dropped [1-9][0-9]*/) dropped=1 } END {exit !dropped}' "$evidence/p2p-outage.log"
    if [[ $mode == constrained-recovery ]]; then
        tc qdisc replace dev hub11 parent 1:2 handle 30: tbf rate 64kbit burst 4kb latency 2s
    else
        tc qdisc change dev hub11 parent 1:2 handle 20: netem delay 35ms 10ms
    fi
    touch "$data/resumed"
fi
wait "$test_pid"
test_pid=
if [[ $mode == rpc-stress ]]; then
    # Show that the impaired link actually dropped P2P traffic during the run.
    tc -s qdisc show dev hub11 | tee "$evidence/p2p-rpc-stress.log"
    awk '/qdisc netem 20:/ { getline; if (/dropped [1-9][0-9]*/) dropped=1 } END {exit !dropped}' "$evidence/p2p-rpc-stress.log"
fi
if [[ $mode == constrained-recovery ]]; then
    tc -s qdisc show dev hub11 | tee "$evidence/p2p-constrained-recovery.log"
    awk '/^qdisc tbf 30:/ { getline; if ($1 == "Sent" && $2 > 0 && $4 > 0) traffic=1 } END {exit !traffic}' \
        "$evidence/p2p-constrained-recovery.log"
fi
test "$(readlink "/proc/${daemon_pids[0]}/ns/net")" = "$hub_namespace"
for i in 0 1; do
    test "$(readlink "/proc/${daemon_pids[i+1]}/ns/net")" = "$(readlink "/proc/${namespace_pids[i]}/ns/net")"
done
kill -INT "${daemon_pids[@]}"
for pid in "${daemon_pids[@]}"; do
    wait "$pid"
done
daemon_pids=()
