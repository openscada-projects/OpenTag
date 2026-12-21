#!/usr/bin/env bash
# Build the opendnp3 test outstation (test peer only, never shipped or linked into opentag).
#
#   build.sh <work dir>        -> <work dir>/dnp3-peer
#
# JOBS (default: up to 4) compilers run at once; each takes several hundred MB.
#
# Needs git, curl, unzip, sha256sum and g++. Sources, all pinned:
#   opendnp3 3.1.2  Apache-2.0  https://github.com/dnp3/opendnp3/blob/3.1.2/LICENSE (archived 2022)
#   ser4cpp, exe4cpp  BSD-3-Clause, the commits opendnp3 3.1.2 pins
#   asio 1.16.0     Boost Software License 1.0
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
work="${1:?usage: build.sh <work dir>}"
mkdir -p "$work"
work="$(cd "$work" && pwd)"

OPENDNP3_COMMIT=26b4c01e4839bbbda8866655e086471c4917ee53
ASIO=asio-asio-1-16-0
SER4CPP=3c449734dc530a8f465eb0982de29165cc4e23d5
EXE4CPP=fb878a4de598ba9d6e4338afebf83f96e03af1b8

fetch() { # url sha256 file
    if [ ! -f "$work/$3" ]; then
        curl -sSfL --retry 3 -o "$work/$3.part" "$1"
        mv "$work/$3.part" "$work/$3"
    fi
    echo "$2  $work/$3" | sha256sum -c --quiet -
    unzip -q -o "$work/$3" -d "$work/deps"
}

mkdir -p "$work/deps" "$work/obj"
if [ ! -d "$work/opendnp3" ]; then
    git -c advice.detachedHead=false clone -q --depth 1 --branch 3.1.2 https://github.com/dnp3/opendnp3.git "$work/opendnp3"
fi
test "$(git -C "$work/opendnp3" rev-parse HEAD)" = "$OPENDNP3_COMMIT"
fetch https://github.com/chriskohlhoff/asio/archive/asio-1-16-0.zip \
    18883c350558eadf91218ae5ce9a8f8f85099c2f036c1c8579fb639092e928c5 asio.zip
fetch "https://github.com/automatak/ser4cpp/archive/$SER4CPP.zip" \
    5a78f83de2d70bdf4be2ab607bc4416c6866ce64a257a8f19948cf5746762f6e ser4cpp.zip
fetch "https://github.com/automatak/exe4cpp/archive/$EXE4CPP.zip" \
    2a8a2c7d9982f54858b92c03cff91ef433907472039f8e61ff7c9f9b3d48db6c exe4cpp.zip

n="$(nproc)"
jobs="${JOBS:-$((n > 4 ? 4 : n))}"
lib="$work/opendnp3/cpp/lib"
flags=(-std=c++14 -O1 -pthread -DASIO_STANDALONE "-I$lib/include" "-I$lib/src" "-I$work/deps/$ASIO/asio/include"
    "-I$work/deps/ser4cpp-$SER4CPP/src" "-I$work/deps/exe4cpp-$EXE4CPP/src")

if [ ! -f "$work/libopendnp3.a" ]; then
    # TLS sources need OpenSSL and are left out
    (cd "$lib/src" && find . -name '*.cpp' ! -path '*/tls/*') |
        xargs -P "$jobs" -I{} sh -c 'o="$1/obj/$(echo "$2" | tr "./" "__").o"; src="$3/src/$2"; shift 3; g++ "$@" -c "$src" -o "$o"' \
            _ "$work" {} "$lib" "${flags[@]}"
    ar rcs "$work/libopendnp3.a" "$work"/obj/*.o
fi
g++ "${flags[@]}" "$here/peer.cpp" "$work/libopendnp3.a" -o "$work/dnp3-peer"
echo "built $work/dnp3-peer"
