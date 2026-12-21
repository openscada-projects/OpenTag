#!/usr/bin/env bash
# Build the open62541 peer server for the OPC UA client driver's tests.
#
#   tests/scada/open62541-server/build.sh        # -> tests/scada/open62541-server/build/opentag_peer_server
#
# The same open62541 as the L1 client (../open62541-client/build.sh: v1.4.22, commit-checked, OpenSSL encryption, MPL-2.0,
# test-only, a separate process, never linked into opentag) is built into $OPEN62541_PREFIX (default
# ../open62541-client/.deps/, git-ignored; cached in CI) unless it is already there. Needs git, cmake, a C compiler,
# pthreads and the OpenSSL headers (libssl-dev).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CLIENT="$HERE/../open62541-client"
VERSION="v1.4.22"
COMMIT="a9d7e2f230a78d6a463cda1e66ac32d8a0661c32"
PREFIX="${OPEN62541_PREFIX:-$CLIENT/.deps/open62541-$VERSION}"
JOBS="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)"

if [ ! -f "$PREFIX/lib/cmake/open62541/open62541Config.cmake" ]; then
    SRC="$(mktemp -d)"
    trap 'rm -rf "$SRC"' EXIT
    git clone --quiet --depth 1 --branch "$VERSION" https://github.com/open62541/open62541 "$SRC/open62541"
    got="$(git -C "$SRC/open62541" rev-parse HEAD)"
    if [ "$got" != "$COMMIT" ]; then
        echo "open62541 $VERSION is at $got, expected $COMMIT: refusing to build" >&2
        exit 1
    fi
    cmake -S "$SRC/open62541" -B "$SRC/build" -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$PREFIX" \
        -DBUILD_SHARED_LIBS=OFF -DUA_ENABLE_ENCRYPTION=OPENSSL -DUA_ENABLE_DISCOVERY_MULTICAST=OFF \
        -DUA_BUILD_EXAMPLES=OFF -DUA_BUILD_UNIT_TESTS=OFF -DUA_FORCE_WERROR=OFF > "$SRC/cmake.log"
    cmake --build "$SRC/build" -j "$JOBS" > "$SRC/build.log" || { tail -50 "$SRC/build.log" >&2; exit 1; }
    cmake --install "$SRC/build" > /dev/null
fi

cmake -S "$HERE" -B "$HERE/build" -DCMAKE_BUILD_TYPE=Release -DCMAKE_PREFIX_PATH="$PREFIX" > /dev/null
cmake --build "$HERE/build" -j "$JOBS"
echo "built $HERE/build/opentag_peer_server (open62541 $VERSION)"
