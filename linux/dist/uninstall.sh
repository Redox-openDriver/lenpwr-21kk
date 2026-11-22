#!/bin/sh
set -eu

here=$(dirname "$0")
catalogs=$here/locales
. "$here/messages.sh"
language=$(language)
mode=${1:-}

say() { text "$@"; }
fail() { text "$@" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

case $mode in
  '' | --purge) ;;
  *) fail remove-usage ;;
esac

if [ "$(id -u)" -eq 0 ]; then
  as_root() { "$@"; }
elif have sudo; then
  as_root() { sudo "$@"; }
elif have doas; then
  as_root() { doas "$@"; }
else
  fail remove-root-needed
fi

. "$here/trust.sh"
watched=$(watched_by runsvdir || true)

restore_mode() {
  original=$(as_root cat /var/lib/lenpwr/original 2>/dev/null) || return 0
  written=$(as_root cat /var/lib/lenpwr/written 2>/dev/null) || return 0
  case $original in
    Standard | Long_Life | Fast) ;;
    *) return 0 ;;
  esac
  for types in /sys/class/power_supply/*/charge_types; do
    [ -f "$types" ] || continue
    current=$(sed -n 's/.*\[\([A-Za-z_]*\)\].*/\1/p' "$types")
    [ "$current" = "$written" ] || continue
    printf '%s\n' "$original" | as_root tee "$types" >/dev/null && say remove-mode-restored mode="$original"
  done
  as_root rm -f /var/lib/lenpwr/original /var/lib/lenpwr/written
}

name=lenpwrd
if [ -e "/etc/systemd/system/$name.service" ]; then
  as_root systemctl disable --now "$name.service" 2>/dev/null || true
  as_root rm -f "/etc/systemd/system/$name.service"
fi
if [ -e "/etc/init.d/$name" ]; then
  as_root rc-service "$name" stop 2>/dev/null || true
  as_root rc-update del "$name" default 2>/dev/null || true
  as_root rm -f "/etc/init.d/$name"
fi
for services in /etc/sv /etc/runit/sv; do
  if [ -e "$services/$name" ]; then
    for scan in "$watched" /var/service /run/runit/service /etc/service /etc/runit/runsvdir/default; do
      trusted_dir "$scan" && [ -L "$scan/$name" ] || continue
      as_root env SVDIR="$scan" sv down "$name" 2>/dev/null || true
      as_root rm -f "$scan/$name"
    done
    as_root rm -rf "$services/$name"
  fi
done
if [ -e "/etc/dinit.d/$name" ]; then
  as_root dinitctl stop "$name" 2>/dev/null || true
  as_root dinitctl disable "$name" 2>/dev/null || true
  as_root rm -f "/etc/dinit.d/$name"
fi
supervised=$(watched_by s6-svscan || true)
if trusted_dir "$supervised" && [ -L "$supervised/$name" ]; then
  as_root s6-svc -d "$supervised/$name" 2>/dev/null || true
  as_root rm -f "$supervised/$name"
  as_root s6-svscanctl -an "$supervised" 2>/dev/null || true
fi
as_root rm -rf /etc/lenpwr/s6
if [ -d /run/systemd/system ]; then
  as_root systemctl daemon-reload
fi
restore_mode
for sleeping in /usr/lib/systemd/system-sleep /usr/lib/elogind/system-sleep /etc/elogind/system-sleep; do
  as_root rm -f "$sleeping/lenpwr"
done
as_root rm -f /usr/local/bin/lenpwrd /usr/local/bin/lenpwr-dev
as_root rm -rf /usr/local/share/doc/lenpwr

if [ "$mode" = --purge ]; then
  as_root rm -rf /etc/lenpwr /var/lib/lenpwr /var/log/lenpwrd /var/log/lenpwrd.log
  say remove-purged
else
  say remove-kept dir=/etc/lenpwr state=/var/lib/lenpwr
fi
