#!/bin/sh
# deb postrm / rpm %postun. The project data, the outbox and the opentag user survive remove; only `apt purge`
# deletes them, so a reinstall never loses messages the broker has not acknowledged.
set -e
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || true
fi
if [ "$1" = purge ]; then
    rm -rf /var/lib/opentag /etc/opentag
    if getent passwd opentag >/dev/null 2>&1; then userdel opentag >/dev/null 2>&1 || true; fi
fi
exit 0
