#!/bin/sh
set -eu
if [ "${1:-}" != in-net ]; then
    exec unshare --net "$0" in-net "$@"
fi
shift
test "$(readlink /proc/self/ns/net)" != "$(readlink /proc/1/ns/net)"
ip link set lo up
ip link add gsudp type dummy
ip addr add 198.51.100.1/32 dev gsudp
ip link set gsudp up
ip route add 192.0.2.1/32 dev gsudp src 198.51.100.1
test -z "$(ip route show default)"
nft add table inet gsudp
nft 'add chain inet gsudp output { type filter hook output priority 0; policy accept; }'
if [ "$#" = 2 ]; then
    export GRINSIGHT_AUDIT_HOST_TEST="$1"
    exec "$2" --ignored --exact signed_signals_establish_the_udp_route_for_a_funded_contact_payment --nocapture
fi
exec "$1" --ignored --exact glaux_udp::automatic_glaux_contact_confirms_over_udp_when_tcp_is_blocked --nocapture
