#!/bin/sh
# Re-signs EQ.app with a certificate made on this Mac, so every build carries the same
# signature. macOS ties the system audio permission to the signature, so with an ad hoc
# signature, which changes with every build, it would ask again after each update.
#
#   local-sign.sh <path/to/EQ.app>
#
# The certificate and its key are made on first use and kept in a keychain of their own in
# ~/Library/Application Support/EQ/signing, readable only by this user; nothing leaves the
# Mac. scripts/install.sh and the updater (src/update.rs) run this from the new bundle.
set -eu
[ $# -eq 1 ] || { echo "usage: $0 <EQ.app>" >&2; exit 2; }
app=$1
name="EQ Local Signing"
dir="$HOME/Library/Application Support/EQ/signing"
keychain="$dir/eq-signing.keychain-db"
passfile="$dir/password"

# Runs a step, naming it if it fails.
step() {
    what=$1
    shift
    "$@" || { echo "error: could not $what" >&2; exit 1; }
}

mkdir -p "$dir"
chmod 700 "$dir"
if [ ! -f "$keychain" ] || [ ! -s "$passfile" ]; then
    rm -f "$keychain"
    (umask 077 && head -c 24 /dev/urandom | base64 | tr -d '/+=\n' > "$passfile")
    password=$(cat "$passfile")
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    cat > "$work/req.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $name
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
CNF
    /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 7300 -config "$work/req.cnf" \
        -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
    /usr/bin/openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" \
        -name "$name" -out "$work/signing.p12" -passout "pass:$password"
    # Creating a keychain can add it to the search list; put the list back as it was.
    searchlist=$(security list-keychains -d user)
    step "create the keychain" security create-keychain -p "$password" "$keychain"
    printf '%s\n' "$searchlist" | step "restore the keychain list" xargs security list-keychains -d user -s
    step "set the keychain to stay unlocked" security set-keychain-settings "$keychain"
    step "unlock the new keychain" security unlock-keychain -p "$password" "$keychain"
    step "import the certificate" security import "$work/signing.p12" -k "$keychain" -P "$password" -T /usr/bin/codesign
    step "let codesign use the key" security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
    rm -rf "$work"
    trap - EXIT
fi

step "unlock the keychain" security unlock-keychain -p "$(cat "$passfile")" "$keychain"
identity=$(security find-identity "$keychain" | awk -v name="\"$name\"" '$0 ~ name { print $2; exit }')
[ -n "$identity" ] || { echo "error: no $name identity in $keychain" >&2; exit 1; }

# codesign finds identities only in keychains on the search list, so this one joins it while
# signing and the list is put back afterwards.
searchlist=$(security list-keychains -d user)
restore() { printf '%s\n' "$searchlist" | xargs security list-keychains -d user -s; }
trap restore EXIT
printf '%s\n' "\"$keychain\"" "$searchlist" | step "add the keychain to the search list" xargs security list-keychains -d user -s

entitlements=$(mktemp)
codesign -d --entitlements - --xml "$app" > "$entitlements" 2>/dev/null || true
set -- --force --sign "$identity" --keychain "$keychain" --options runtime
[ -s "$entitlements" ] && set -- "$@" --entitlements "$entitlements"
step "sign $app" codesign "$@" "$app"
rm -f "$entitlements"
codesign --verify --strict "$app"
