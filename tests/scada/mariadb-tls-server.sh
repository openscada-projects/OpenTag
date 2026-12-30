#!/bin/sh
# A MariaDB server with TLS, run as an unprivileged process, for the TLS test of the MySQL stream sink
# (engine/crates/opentag-engine/tests/streams_mysql_e2e.rs, D-602). A service container cannot be given certificates, so the
# server is the distribution's own `mariadbd`, started by hand with a throwaway authority and a server certificate made here.
#
#   tests/scada/mariadb-tls-server.sh start <work dir> [port]   starts it (default port 3307) and writes <work dir>/env
#   tests/scada/mariadb-tls-server.sh stop  <work dir>          stops it
#   . <work dir>/env                                            the OPENTAG_TEST_MYSQL_* variables the test reads
#
# Needs `mariadb-server`, `mariadb-client` and `openssl`. As root (a developer's container) the server runs as `nobody`,
# which MariaDB insists on; as any other user it runs as that user. Nothing outside <work dir> is touched.
set -eu
PATH="$PATH:/usr/sbin:/sbin"   # mariadbd lives in sbin, which a runner's PATH may not list

action=${1:?usage: mariadb-tls-server.sh start|stop <work dir> [port]}
dir=$(mkdir -p "${2:?work dir}" && cd "$2" && pwd)
port=${3:-3307}
as=""
if [ "$(id -u)" = 0 ]; then
  as="setpriv --reuid=nobody --regid=nogroup --clear-groups"
fi

case "$action" in
stop)
  if [ -f "$dir/run/mariadb.pid" ]; then
    pid=$(cat "$dir/run/mariadb.pid")
    kill "$pid" 2>/dev/null || true
    n=0
    while [ -e "/proc/$pid" ] && [ $n -lt 100 ]; do sleep 0.2; n=$((n + 1)); done
  fi
  exit 0
  ;;
start) ;;
*) echo "usage: mariadb-tls-server.sh start|stop <work dir> [port]" >&2; exit 2 ;;
esac

pki="$dir/pki"
data="$dir/data"
run="$dir/run"   # the socket, the pid file and the log: written by the server
mkdir -p "$pki" "$data" "$run"

# a throwaway authority and a server certificate whose only name is `localhost`: the engine checks the host it is given against it, so
# `localhost` is accepted and `127.0.0.1` (an address the certificate does not name) is refused
if [ ! -f "$pki/ca.pem" ]; then
  openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=opentag test authority" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -keyout "$pki/ca.key" -out "$pki/ca.pem" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout "$pki/server.key" -out "$pki/server.csr" 2>/dev/null
  printf 'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n' >"$pki/server.ext"
  openssl x509 -req -in "$pki/server.csr" -CA "$pki/ca.pem" -CAkey "$pki/ca.key" -CAcreateserial -days 3650 \
    -extfile "$pki/server.ext" -out "$pki/server.pem" 2>/dev/null
  # what a client shows that a server asks for a certificate, with a key as OpenSSL writes it today (PKCS #8, elliptic curve)
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj "/CN=line" -keyout "$pki/client.key" -out "$pki/client.csr" 2>/dev/null
  printf 'basicConstraints=CA:FALSE\nkeyUsage=digitalSignature\nextendedKeyUsage=clientAuth\n' >"$pki/client.ext"
  openssl x509 -req -in "$pki/client.csr" -CA "$pki/ca.pem" -CAkey "$pki/ca.key" -CAcreateserial -days 3650 \
    -extfile "$pki/client.ext" -out "$pki/client.pem" 2>/dev/null
  # a second authority that signed nothing here: a client that is given it must refuse this server
  openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=opentag other authority" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" \
    -keyout "$pki/other.key" -out "$pki/other-ca.pem" 2>/dev/null
fi
chmod 644 "$pki"/*.pem
chmod 600 "$pki"/*.key
if [ -n "$as" ]; then
  chown -R nobody:nogroup "$data" "$run"
  chown nobody:nogroup "$pki/server.key"
  chmod 755 "$dir" "$pki"
fi

if [ ! -d "$data/mysql" ]; then
  $as mariadb-install-db --no-defaults --datadir="$data" --auth-root-authentication-method=normal --skip-test-db >"$dir/install.log" 2>&1 \
    || { cat "$dir/install.log" >&2; exit 1; }
fi

$as mariadbd --no-defaults --datadir="$data" --socket="$run/mariadb.sock" --pid-file="$run/mariadb.pid" --port="$port" \
  --bind-address=127.0.0.1 --skip-name-resolve --log-error="$run/mariadb.log" \
  --ssl-ca="$pki/ca.pem" --ssl-cert="$pki/server.pem" --ssl-key="$pki/server.key" --tls-version=TLSv1.2,TLSv1.3 \
  >"$run/mariadb.out" 2>&1 &

n=0
until mariadb --no-defaults --protocol=socket -S "$run/mariadb.sock" -u root -e 'select 1' >/dev/null 2>&1; do
  n=$((n + 1))
  if [ $n -gt 150 ]; then echo "the server did not start; see $run/mariadb.log" >&2; cat "$run/mariadb.log" >&2; exit 1; fi
  sleep 0.2
done

# `opentag` must use TLS (the server refuses it otherwise: that is the proof that the test's connection is encrypted);
# `certificate` must show one that the authority signed; `admin` needs neither, and is what the test's own queries use
mariadb --no-defaults --protocol=socket -S "$run/mariadb.sock" -u root <<'SQL'
CREATE DATABASE IF NOT EXISTS opentag_test;
CREATE USER IF NOT EXISTS 'opentag'@'%' IDENTIFIED BY 'opentag-ci-only' REQUIRE SSL;
GRANT ALL ON opentag_test.* TO 'opentag'@'%';
CREATE USER IF NOT EXISTS 'certificate'@'%' IDENTIFIED BY 'opentag-ci-only' REQUIRE X509;
GRANT ALL ON opentag_test.* TO 'certificate'@'%';
CREATE USER IF NOT EXISTS 'admin'@'%' IDENTIFIED BY 'opentag-ci-only';
GRANT ALL ON opentag_test.* TO 'admin'@'%';
FLUSH PRIVILEGES;
SQL

cat >"$dir/env" <<ENV
export OPENTAG_TEST_MYSQL_TLS_HOST=localhost
export OPENTAG_TEST_MYSQL_TLS_PORT=$port
export OPENTAG_TEST_MYSQL_TLS_USER=opentag
export OPENTAG_TEST_MYSQL_TLS_PASSWORD=opentag-ci-only
export OPENTAG_TEST_MYSQL_TLS_CERTIFICATE_USER=certificate
export OPENTAG_TEST_MYSQL_TLS_CERTIFICATE=$pki/client.pem
export OPENTAG_TEST_MYSQL_TLS_PRIVATE_KEY=$pki/client.key
export OPENTAG_TEST_MYSQL_TLS_ADMIN_USER=admin
export OPENTAG_TEST_MYSQL_TLS_DB=opentag_test
export OPENTAG_TEST_MYSQL_TLS_CA=$pki/ca.pem
export OPENTAG_TEST_MYSQL_TLS_OTHER_CA=$pki/other-ca.pem
ENV
echo "MariaDB with TLS is listening on 127.0.0.1:$port; source $dir/env"
