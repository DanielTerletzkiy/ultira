#!/usr/bin/env bash
# One-time: creates the "Ultira Local Signing" code-signing certificate in your login keychain.
# With it, scripts/bundle-macos.sh signs every build with the same identity, so the keychain's
# "Always Allow" for Ultira survives rebuilds instead of asking again after each one.
#
# The certificate is self-signed, stays on this Mac and is only trusted for code signing.
# macOS asks for your password once, to mark it as trusted for code signing.
set -euo pipefail

name="Ultira Local Signing"
keychain="$HOME/Library/Keychains/login.keychain-db"

if security find-identity -p codesigning "$keychain" 2>/dev/null | grep -q "\"$name\""; then
  echo "\"$name\" already exists — nothing to do."
  exit 0
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cat > "$work/cert.conf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $name
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
EOF

/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
  -config "$work/cert.conf" -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
# A throwaway password only protects the file for the import below; it is deleted with $work.
/usr/bin/openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" \
  -name "$name" -out "$work/ultira.p12" -passout pass:ultira-import

# -T lets codesign use the key without a prompt on every build.
security import "$work/ultira.p12" -k "$keychain" -P ultira-import -T /usr/bin/codesign
security add-trusted-cert -r trustRoot -p codeSign -k "$keychain" "$work/cert.pem"

echo "Created \"$name\". Now run: scripts/bundle-macos.sh --install"
echo "On the next launch, answer the keychain prompt once with \"Always Allow\"."
