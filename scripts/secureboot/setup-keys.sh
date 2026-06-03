#!/bin/bash
# Generate Secure Boot keys and EFI auth files for SynthOS QEMU testing
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
KEYDIR="$SCRIPT_DIR/keys"
mkdir -p "$KEYDIR"

echo "=== Generating Secure Boot Keys ==="

GUID=$(python3 -c "import uuid; print(str(uuid.uuid4()))")
echo "  Owner GUID: $GUID"

# Platform Key (PK) — root of trust
openssl req -new -x509 -newkey rsa:2048 -sha256 -days 3650 \
    -nodes -subj "/CN=SynthOS Platform Key" \
    -keyout "$KEYDIR/PK.key" -out "$KEYDIR/PK.crt" 2>/dev/null
echo "  PK generated"

# Key Exchange Key (KEK) — validates db updates
openssl req -new -x509 -newkey rsa:2048 -sha256 -days 3650 \
    -nodes -subj "/CN=SynthOS Key Exchange Key" \
    -keyout "$KEYDIR/KEK.key" -out "$KEYDIR/KEK.crt" 2>/dev/null
echo "  KEK generated"

# Signature Database key (db) — authorized EFI binaries
openssl req -new -x509 -newkey rsa:2048 -sha256 -days 3650 \
    -nodes -subj "/CN=SynthOS Signing Key" \
    -keyout "$KEYDIR/db.key" -out "$KEYDIR/db.crt" 2>/dev/null
echo "  db key generated"

# Convert certificates to EFI signature lists
cert-to-efi-sig-list -g "$GUID" "$KEYDIR/PK.crt" "$KEYDIR/PK.esl"
cert-to-efi-sig-list -g "$GUID" "$KEYDIR/KEK.crt" "$KEYDIR/KEK.esl"
cert-to-efi-sig-list -g "$GUID" "$KEYDIR/db.crt" "$KEYDIR/db.esl"
echo "  EFI signature lists created"

# Sign the signature lists (PK signs PK and KEK; KEK signs db)
sign-efi-sig-list -g "$GUID" -k "$KEYDIR/PK.key" -c "$KEYDIR/PK.crt" PK "$KEYDIR/PK.esl" "$KEYDIR/PK.auth"
sign-efi-sig-list -g "$GUID" -k "$KEYDIR/PK.key" -c "$KEYDIR/PK.crt" KEK "$KEYDIR/KEK.esl" "$KEYDIR/KEK.auth"
sign-efi-sig-list -g "$GUID" -k "$KEYDIR/KEK.key" -c "$KEYDIR/KEK.crt" db "$KEYDIR/db.esl" "$KEYDIR/db.auth"
echo "  Authenticated variables signed"

echo ""
echo "=== Keys generated in $KEYDIR ==="
echo ""
echo "To sign the bootloader:"
echo "  sbsign --key $KEYDIR/db.key --cert $KEYDIR/db.crt --output signed.efi bootloader.efi"
echo ""
echo "To test Secure Boot:"
echo "  scripts/secureboot/test-secureboot.sh"
