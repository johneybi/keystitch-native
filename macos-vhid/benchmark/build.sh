#!/bin/sh
set -eu
if [ "$#" -ne 1 ]; then
    echo "Usage: macos-vhid/benchmark/build.sh /path/to/Karabiner-DriverKit-VirtualHIDDevice" >&2
    exit 2
fi
sdk="$1"
expected=a4477caeb2f02fedb3cdc0b1e5b01cd85ecc8f44
if [ "$(git -C "$sdk" rev-parse HEAD)" != "$expected" ]; then
    echo "Expected official v8.9.0 source ($expected)" >&2
    exit 2
fi
out=target/keystitch-vhid-benchmark
mkdir -p "$out"
clang -fno-objc-arc -isystem "$sdk/vendor/vendor/include" \
    -c "$sdk/vendor/vendor/src/pqrs/osx/autorelease_pool/PQRSOSXAutoreleasePoolImpl.m" -o "$out/autorelease.o"
clang++ -std=c++23 -O2 -Wall -Wextra \
    -isystem "$sdk/include" -isystem "$sdk/vendor/vendor/include" \
    macos-vhid/benchmark/vhid_poc.cpp "$out/autorelease.o" -framework Foundation -o "$out/vhid-poc-session"
cp macos-vhid/benchmark/test.html macos-vhid/benchmark/test_server.py macos-vhid/benchmark/run-with-daemon.sh "$out/"
