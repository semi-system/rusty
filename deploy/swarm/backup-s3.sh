# shellcheck shell=bash
# A copy of every backup OFF THE MACHINE, on an S3 (docs/backup.md, "The swarm"): with BACKUP_S3_BUCKET set, `backup` puts what it made on the bucket after it made it, `backup fetch` brings one back, and the
# nightly timer does the first by itself.
#
# * What leaves the machine is **encrypted here first** (openssl, AES-256, a key derived from the pass phrase in BACKUP_ENCRYPT_KEY_FILE): the bucket holds no clear text of the database, of the keys or of the mail,
#   so a bucket of a provider, or of a person, is not a place the tenants' data can be read from. The pass phrase is the one thing to keep apart (like the sealing key): without it a backup on the bucket cannot be opened.
# * A backup is a directory of objects, `<prefix><time stamp>/rusty.dump.enc` (and `keys.tar.gz.enc`, `blobs.tar.gz.enc` when asked for), and a `MANIFEST` put **last**: a time stamp with no MANIFEST was not finished and
#   is not used. The MANIFEST holds the SHA-256 of every file in clear, so that `fetch` proves what it decrypted.
# * curl signs the requests (SigV4) in a throw-away container on the Manager, on the stack's network when there is one (an S3 inside the stack is reached by its name), like `certs sync`; the files and the credentials
#   are in a private directory there for the length of the call.
# * Only the newest BACKUP_KEEP backups stay on the bucket (BACKUP_S3_KEEP, default BACKUP_KEEP, default 14; 0 keeps all).

backup_s3_on() { [ -n "${BACKUP_S3_BUCKET:-}" ]; }

backup_s3_prefix() { local p="${BACKUP_S3_PREFIX:-rusty/}"; case "$p" in */) printf '%s\n' "$p" ;; *) printf '%s/\n' "$p" ;; esac; }

# The settings are all there, or the copy is refused before anything is made.
backup_s3_check() {
  local v
  for v in BACKUP_S3_ENDPOINT BACKUP_S3_BUCKET BACKUP_S3_ACCESS_KEY BACKUP_S3_SECRET_KEY_FILE BACKUP_ENCRYPT_KEY_FILE; do
    [ -n "${!v:-}" ] || die "backup: BACKUP_S3_BUCKET is set, so $v must be too (docs/backup.md)"
  done
  [ -r "$BACKUP_S3_SECRET_KEY_FILE" ] || die "backup: BACKUP_S3_SECRET_KEY_FILE ($BACKUP_S3_SECRET_KEY_FILE) is not readable"
  [ -s "$BACKUP_ENCRYPT_KEY_FILE" ] || die "backup: BACKUP_ENCRYPT_KEY_FILE ($BACKUP_ENCRYPT_KEY_FILE) is not a file with a pass phrase in it (make one: openssl rand -hex 32, and keep a copy apart)"
  command -v openssl >/dev/null 2>&1 || die "backup: openssl is needed on this machine to encrypt a backup before it leaves"
  [[ "${BACKUP_S3_BUCKET}" =~ ^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$ ]] || die "backup: BACKUP_S3_BUCKET is not a bucket name"
  case "$BACKUP_S3_ENDPOINT" in http://*|https://*) ;; *) die "backup: BACKUP_S3_ENDPOINT is an http:// or https:// address" ;; esac
}

backup_encrypt() { openssl enc -aes-256-cbc -pbkdf2 -iter 200000 -salt -pass "file:$BACKUP_ENCRYPT_KEY_FILE"; }
backup_decrypt() { openssl enc -d -aes-256-cbc -pbkdf2 -iter 200000 -pass "file:$BACKUP_ENCRYPT_KEY_FILE"; }

# One request to the bucket: put KEY FILE | get KEY FILE | del KEY | list PREFIX (the keys, one per line).
backup_s3() { # VERB ARG [FILE]
  local verb="$1" arg="$2" file="${3:-}" mgr tmp uid rc=0 net=() url="$BACKUP_S3_ENDPOINT/$BACKUP_S3_BUCKET" img out=""
  mgr="$(manager_name)"
  img="$(lock_ref 'curlimages/curl:8.15.0')"
  tmp="$(on "$mgr" mktemp -d)"
  uid="$(on "$mgr" id -u):$(on "$mgr" id -g)"
  printf 'user = "%s:%s"\n' "$BACKUP_S3_ACCESS_KEY" "$(cat "$BACKUP_S3_SECRET_KEY_FILE")" | on "$mgr" sh -c "umask 077; cat > $tmp/curl.cfg"
  if sw network inspect "${STACK_NAME}_backend" >/dev/null 2>&1; then net=(--network "${STACK_NAME}_backend"); fi
  local run=(sw run --rm --cap-drop ALL --read-only --user "$uid" "${net[@]}" -v "$tmp:/c" "$img" -sS --fail-with-body --connect-timeout 15 --max-time 3600 -K /c/curl.cfg --aws-sigv4 "aws:amz:${BACKUP_S3_REGION:-us-east-1}:s3" -H "x-amz-content-sha256: UNSIGNED-PAYLOAD")
  case "$verb" in
    put)
      on "$mgr" sh -c "umask 077; cat > $tmp/body" < "$file" && "${run[@]}" -T /c/body "$url/$arg" >/dev/null || rc=1 ;;
    get)
      "${run[@]}" -o /c/body "$url/$arg" >/dev/null || rc=1
      [ "$rc" != 0 ] || on "$mgr" cat "$tmp/body" > "$file" ;;
    del)
      "${run[@]}" -X DELETE "$url/$arg" >/dev/null || rc=1 ;;
    list)
      out="$("${run[@]}" -G --data-urlencode "list-type=2" --data-urlencode "prefix=$arg" --data-urlencode "max-keys=1000" "$url" || echo "__FAILED__")"
      if [ "$out" = "__FAILED__" ]; then rc=1; else printf '%s' "$out" | grep -o '<Key>[^<]*</Key>' | sed 's|<Key>||; s|</Key>||'; fi ;;
  esac
  on "$mgr" rm -rf "$tmp"
  return "$rc"
}

# Make the bucket if it is not there (an S3 inside the stack starts empty; on a provider the bucket is yours and the call is refused as it exists: that is not an error).
backup_s3_bucket() {
  local mgr tmp uid net=()
  mgr="$(manager_name)"
  tmp="$(on "$mgr" mktemp -d)"
  uid="$(on "$mgr" id -u):$(on "$mgr" id -g)"
  printf 'user = "%s:%s"\n' "$BACKUP_S3_ACCESS_KEY" "$(cat "$BACKUP_S3_SECRET_KEY_FILE")" | on "$mgr" sh -c "umask 077; cat > $tmp/curl.cfg"
  if sw network inspect "${STACK_NAME}_backend" >/dev/null 2>&1; then net=(--network "${STACK_NAME}_backend"); fi
  sw run --rm --cap-drop ALL --read-only --user "$uid" "${net[@]}" -v "$tmp:/c:ro" "$(lock_ref 'curlimages/curl:8.15.0')" -sS -o /dev/null -K /c/curl.cfg --aws-sigv4 "aws:amz:${BACKUP_S3_REGION:-us-east-1}:s3" -X PUT \
    "$BACKUP_S3_ENDPOINT/$BACKUP_S3_BUCKET" >/dev/null 2>&1 || true
  on "$mgr" rm -rf "$tmp"
}

# Put the backup in DIR (a directory named by its time stamp) on the bucket; the MANIFEST last.
backup_s3_upload() { # DIR
  local dir="$1" ts prefix f tmp name src n manifest keep="${BACKUP_S3_KEEP:-${BACKUP_KEEP:-14}}"
  ts="${dir##*/}"; prefix="$(backup_s3_prefix)$ts"
  tmp="$(mktemp -d)"; chmod 700 "$tmp"
  manifest="$tmp/MANIFEST"; printf 'created=%s\n' "$ts" > "$manifest"
  backup_s3_bucket
  for f in rusty.dump keys blobs.tar.gz; do
    [ -e "$dir/$f" ] || continue
    # The keys are one archive; what the MANIFEST holds is the sum of what is encrypted, in clear.
    # (Called from an `if`, where `set -e` is off: every step says for itself that it failed, or a half-written copy would push the good ones out.)
    if [ "$f" = keys ]; then name="keys.tar.gz"; tar czf "$tmp/$name" -C "$dir" keys || { rm -rf "$tmp"; echo "backup: the keys could not be packed" >&2; return 1; }; src="$tmp/$name"; else name="$f"; src="$dir/$f"; fi
    printf '%s  %s\n' "$(sha256sum < "$src" | cut -d' ' -f1)" "$name" >> "$manifest"
    backup_encrypt < "$src" > "$tmp/$name.enc" || { rm -rf "$tmp"; echo "backup: $name could not be encrypted" >&2; return 1; }
    [ "$f" != keys ] || rm -f "$tmp/$name"
    backup_s3 put "$prefix/$name.enc" "$tmp/$name.enc" || { rm -rf "$tmp"; echo "backup: $name could not be put on s3://$BACKUP_S3_BUCKET/$prefix/" >&2; return 1; }
    rm -f "$tmp/$name.enc"
  done
  backup_s3 put "$prefix/MANIFEST" "$manifest" || { rm -rf "$tmp"; echo "backup: the MANIFEST could not be put on the bucket" >&2; return 1; }
  rm -rf "$tmp"
  echo "backup: s3://$BACKUP_S3_BUCKET/$prefix/ has this backup (encrypted)"
  # Only the newest `keep` backups stay on the bucket.
  if [[ "$keep" =~ ^[1-9][0-9]*$ ]]; then
    local stamps old k
    stamps="$(backup_s3 list "$(backup_s3_prefix)" | sed "s|^$(backup_s3_prefix)||; s|/.*||" | grep -E '^[0-9]{8}T[0-9]{6}Z$' | sort -u -r || true)"
    n=0
    for old in $stamps; do
      n=$((n + 1))
      [ "$n" -gt "$keep" ] || continue
      for k in $(backup_s3 list "$(backup_s3_prefix)$old/"); do backup_s3 del "$k" || true; done
      echo "backup: removed the old backup $old from the bucket"
    done
  fi
}

# `backup fetch [TIME-STAMP|latest]`: bring one back from the bucket into STATE_DIR/backups/<time stamp>/, decrypted and checked against its MANIFEST, ready for `backup verify FILE` and `restore FILE`.
cmd_backup_fetch() {
  backup_s3_on || die "backup fetch: BACKUP_S3_BUCKET is not set"
  backup_s3_check
  local want="${1:-latest}" prefix keys stamps ts dir tmp sum name got
  prefix="$(backup_s3_prefix)"
  keys="$(backup_s3 list "$prefix")" || die "backup fetch: the bucket could not be listed"
  # Only a backup with its MANIFEST was finished.
  stamps="$(printf '%s\n' "$keys" | grep -E "^${prefix}[0-9]{8}T[0-9]{6}Z/MANIFEST$" | sed "s|^$prefix||; s|/MANIFEST$||" | sort -r || true)"
  [ -n "$stamps" ] || die "backup fetch: no finished backup under s3://$BACKUP_S3_BUCKET/$prefix"
  if [ "$want" = latest ]; then ts="$(printf '%s\n' "$stamps" | head -1)"; else
    [[ "$want" =~ ^[0-9]{8}T[0-9]{6}Z$ ]] || die "backup fetch: name a time stamp such as 20261202T023000Z, or latest"
    printf '%s\n' "$stamps" | grep -qx "$want" || die "backup fetch: there is no finished backup $want on the bucket"
    ts="$want"
  fi
  dir="$STATE_DIR/backups/$ts"
  [ ! -e "$dir" ] || die "backup fetch: $dir exists already"
  tmp="$(mktemp -d)"; chmod 700 "$tmp"
  backup_s3 get "$prefix$ts/MANIFEST" "$tmp/MANIFEST" || { rm -rf "$tmp"; die "backup fetch: the MANIFEST could not be read"; }
  ( umask 077; mkdir -p "$dir" )
  while read -r sum name; do
    [ -n "$name" ] || continue
    backup_s3 get "$prefix$ts/$name.enc" "$tmp/$name.enc" || { rm -rf "$tmp" "$dir"; die "backup fetch: $name could not be read from the bucket"; }
    ( umask 077; backup_decrypt < "$tmp/$name.enc" > "$dir/$name" ) || { rm -rf "$tmp" "$dir"; die "backup fetch: $name could not be decrypted (is BACKUP_ENCRYPT_KEY_FILE the pass phrase it was made with?)"; }
    got="$(sha256sum < "$dir/$name" | cut -d' ' -f1)"
    [ "$got" = "$sum" ] || { rm -rf "$tmp" "$dir"; die "backup fetch: $name does not match its MANIFEST: this copy is NOT good"; }
  done < <(grep -v '^created=' "$tmp/MANIFEST")
  rm -rf "$tmp"
  # The keys came as one archive: unpack it where backup puts them.
  if [ -f "$dir/keys.tar.gz" ]; then ( umask 077; tar xzf "$dir/keys.tar.gz" -C "$dir" && rm -f "$dir/keys.tar.gz" ); fi
  echo "backup fetch: $dir (checked against the MANIFEST); next: backup verify $dir/rusty.dump"
}
