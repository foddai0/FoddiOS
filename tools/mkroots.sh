#!/bin/sh
# Builds libc/tls/roots/roots.der: the root certificates FoddiOS trusts,
# concatenated in DER, taken from the host's CA bundle (Mozilla's list,
# packaged as ca-certificates). The list covers the authorities behind
# most of the web, including the ones Anthropic's API uses. Certificates
# are public data; this script only selects and converts them.
#
# Usage: tools/mkroots.sh   (rewrites roots.der and roots.txt)
set -eu
cd "$(dirname "$0")/.."
OUT=libc/tls/roots
DIR=${CERTS_DIR:-/etc/ssl/certs}
NAMES="
ISRG_Root_X1 ISRG_Root_X2
GTS_Root_R1 GTS_Root_R3 GTS_Root_R4
GlobalSign_Root_CA_-_R3 GlobalSign_Root_CA_-_R6 GlobalSign_ECC_Root_CA_-_R4 GlobalSign_ECC_Root_CA_-_R5
GlobalSign_Root_R46 GlobalSign_Root_E46
DigiCert_Global_Root_G2 DigiCert_Global_Root_G3
Amazon_Root_CA_1 Amazon_Root_CA_2 Amazon_Root_CA_3 Amazon_Root_CA_4
USERTrust_RSA_Certification_Authority USERTrust_ECC_Certification_Authority
Sectigo_Public_Server_Authentication_Root_R46 Sectigo_Public_Server_Authentication_Root_E46
Microsoft_RSA_Root_Certificate_Authority_2017 Microsoft_ECC_Root_Certificate_Authority_2017
Starfield_Root_Certificate_Authority_-_G2 Go_Daddy_Root_Certificate_Authority_-_G2
SSL.com_Root_Certification_Authority_RSA SSL.com_Root_Certification_Authority_ECC
"
: > $OUT/roots.der
echo "# Trusted roots in roots.der (name, SHA-256 fingerprint). Built by tools/mkroots.sh." > $OUT/roots.txt
for n in $NAMES; do
  openssl x509 -in "$DIR/$n.pem" -outform DER >> $OUT/roots.der
  fp=$(openssl x509 -in "$DIR/$n.pem" -noout -fingerprint -sha256 | cut -d= -f2)
  echo "$n $fp" >> $OUT/roots.txt
done
wc -c $OUT/roots.der
