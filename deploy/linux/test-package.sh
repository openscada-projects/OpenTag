#!/bin/bash
# Install, upgrade, remove and purge a package and check what each step leaves behind. Run as root, on a disposable
# machine or container:  deploy/linux/test-package.sh <package.deb|package.rpm>
# CI runs it on the runner (deb) and in a Fedora container (rpm): .github/workflows/linux-packages.yml.
set -euo pipefail
pkg=${1:?package file}
case "$pkg" in
    *.deb) install_cmd() { dpkg -i "$pkg" >/dev/null; }; remove_cmd() { dpkg -r opentag-engine >/dev/null; }; purge_cmd() { dpkg -P opentag-engine >/dev/null; } ;;
    *.rpm) install_cmd() { rpm -U --replacepkgs "$pkg" >/dev/null; }; remove_cmd() { rpm -e opentag-engine; }; purge_cmd() { rpm -e opentag-engine; rm -rf /etc/opentag /var/lib/opentag; userdel opentag 2>/dev/null || true; } ;;
    *) echo "unknown package type" >&2; exit 2 ;;
esac
fail() { echo "FAIL: $*" >&2; exit 1; }
check() { local what=$1; shift; "$@" || fail "$what"; echo "ok: $what"; }
mode() { stat -c '%a %U:%G' "$1"; }

install_cmd
check "binary installed"          test -x /usr/bin/opentag-engine
check "unit installed"            test -f /usr/lib/systemd/system/opentagd.service -o -f /lib/systemd/system/opentagd.service
check "unit points at /usr/bin"   grep -q '^ExecStart=/usr/bin/opentag-engine run' /usr/lib/systemd/system/opentagd.service
check "opentag user exists"       bash -c "getent passwd opentag >/dev/null"
check "project.json written"      test -s /etc/opentag/project.json
check "node.yaml written"         test -s /etc/opentag/node.yaml
check "config is sticky 1775"     test "$(mode /etc/opentag)" = "1775 root:opentag"
check "env file is 0640 root:opentag" test "$(mode /etc/opentag/opentag.env)" = "640 root:opentag"
check "config owned by opentag"   test "$(stat -c %U /etc/opentag/project.json)" = opentag
check "outbox directory"          test "$(mode /var/lib/opentag)" = "750 opentag:opentag"
check "example config shipped"    test -s /usr/share/opentag/example-config/project.json
check "binary runs"               /usr/bin/opentag-engine --version
if [ -d /run/systemd/system ]; then
    check "not started by install" bash -c '! systemctl is-active --quiet opentagd.service'
    check "unit verifies" systemd-analyze verify /usr/lib/systemd/system/opentagd.service
fi

# an upgrade (same file again) keeps the operator's edits and secrets
# (write a new file and move it over: fs.protected_regular refuses O_CREAT on files of other users in a sticky directory)
echo "OPENTAG_API_TOKEN=keep-me" > /root/env.new && mv -f /root/env.new /etc/opentag/opentag.env
echo '{"marker": true}' > /root/project.new && mv -f /root/project.new /etc/opentag/project.json
install_cmd
check "upgrade keeps project.json" grep -q marker /etc/opentag/project.json
check "upgrade keeps opentag.env"  grep -q keep-me /etc/opentag/opentag.env

# remove keeps the data and the user; a reinstall finds them
remove_cmd
check "remove deletes the binary"  test ! -e /usr/bin/opentag-engine
check "remove keeps the config"    grep -q marker /etc/opentag/project.json
check "remove keeps the user"      bash -c "getent passwd opentag >/dev/null"
install_cmd
check "reinstall keeps the config" grep -q marker /etc/opentag/project.json

# purge removes everything
purge_cmd
check "purge deletes the config"   test ! -e /etc/opentag
check "purge deletes the outbox"   test ! -e /var/lib/opentag
check "purge deletes the user"     bash -c '! getent passwd opentag >/dev/null'
echo "package test passed"
