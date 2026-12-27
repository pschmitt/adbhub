#!/usr/bin/env bash
# Sign the helper APK with adbhub's permanent key, so installed helpers update
# in place and keep their data.
#
# The key comes from the CI_KEYSTORE_* environment (GitHub Actions secrets)
# when CI_KEYSTORE_BASE64 is set, else from the maintainer's password manager
# (rbw). It only ever lives in a private temporary directory, and passwords are
# passed as files, never on a command line. The result must carry the
# certificate pinned in helper/signer.sha256.

RBW_ENTRY="adbhub helper Android CI Signing Keystore"
RBW_ATTACHMENT="adbhub-helper-ci.jks"
KEY_ALIAS="adbhub-helper"

WORK=""

usage() {
  cat <<EOF2
Usage: $(basename "$0") UNSIGNED_APK SIGNED_APK

Environment:
  APKSIGNER             apksigner to use (default: from PATH)
  CI_KEYSTORE_BASE64    base64 of the keystore; unset: read the key from rbw
  CI_KEYSTORE_PASSWORD  password of the store and the key
EOF2
}

cleanup() {
  if [[ -n "$WORK" ]]
  then
    rm -rf "$WORK"
  fi
}

load_key() {
  if [[ -n "${CI_KEYSTORE_BASE64:-}" ]]
  then
    base64 -d <<< "$CI_KEYSTORE_BASE64" > "$WORK/key.jks" || return 1
    printf '%s' "${CI_KEYSTORE_PASSWORD:-}" > "$WORK/pass" || return 1
  else
    if ! rbw unlocked > /dev/null 2>&1
    then
      printf 'rbw is locked: unlock it first (it holds the signing key)\n' >&2
      return 1
    fi
    rbw attachment get "$RBW_ENTRY" --attachment "$RBW_ATTACHMENT" \
      --output "$WORK/key.jks" > /dev/null || return 1
    rbw get "$RBW_ENTRY" > "$WORK/pass" || return 1
  fi

  if [[ ! -s "$WORK/key.jks" || ! -s "$WORK/pass" ]]
  then
    printf 'The signing key or its password is empty\n' >&2
    return 1
  fi
}

main() {
  if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]
  then
    usage
    return 0
  fi

  if [[ -z "${1:-}" || -z "${2:-}" ]]
  then
    usage >&2
    return 2
  fi

  local unsigned="$1"
  local signed="$2"
  local apksigner="${APKSIGNER:-apksigner}"
  local repo
  local expected
  local digests

  repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" || return 1
  expected="$(< "$repo/helper/signer.sha256")" || return 1

  umask 077
  WORK="$(mktemp -d "${XDG_RUNTIME_DIR:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}}/adbhub-sign.XXXXXX")" || return 1
  trap cleanup EXIT
  load_key || return 1

  "$apksigner" sign \
    --ks "$WORK/key.jks" --ks-type PKCS12 --ks-key-alias "$KEY_ALIAS" \
    --ks-pass "file:$WORK/pass" --v4-signing-enabled false \
    --out "$WORK/signed.apk" "$unsigned" || return 1

  digests="$("$apksigner" verify --print-certs "$WORK/signed.apk" |
    sed -n 's/^.*certificate SHA-256 digest: \([0-9a-f]*\)$/\1/p' | sort -u)"
  if [[ "$digests" != "$expected" ]]
  then
    printf 'Signed with %s, expected %s\n' "${digests:-nothing}" "$expected" >&2
    return 1
  fi

  install -m644 "$WORK/signed.apk" "$signed" || return 1
  printf 'signed %s (certificate %s)\n' "$signed" "$expected"
}

if [[ "${BASH_SOURCE[0]}" == "${0}" ]]
then
  main "$@"
fi

# vim: set ft=sh et ts=2 sw=2 :
