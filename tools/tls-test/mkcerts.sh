#!/bin/sh
# Makes the certificates of the local TLS test server (tools/nethelper.py):
# a test root (ECDSA P-384), an intermediate (RSA 2048, signed with
# ECDSA-SHA384) and two server certificates for "foddios.test", one with
# an ECDSA P-256 key and one with an RSA 2048 key, both signed by the
# intermediate with RSA-SHA256. The keys are for tests only and are
# committed on purpose. Valid until 2036.
#
# Usage: tools/tls-test/mkcerts.sh   (rewrites the files next to it)
set -eu
cd "$(dirname "$0")"
DAYS=3650
cat > ext.cnf <<'CNF'
[ca]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign
[inter]
basicConstraints = critical, CA:TRUE, pathlen:0
keyUsage = critical, keyCertSign, cRLSign
[leaf]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:foddios.test, DNS:*.foddios.test
CNF
openssl ecparam -name secp384r1 -genkey -noout -out root.key
openssl req -x509 -new -key root.key -sha384 -days $DAYS -subj "/O=FoddiOS Test/CN=FoddiOS Test Root" \
  -extensions ca -config ext.cnf -out root.pem 2>/dev/null || \
openssl req -x509 -new -key root.key -sha384 -days $DAYS -subj "/O=FoddiOS Test/CN=FoddiOS Test Root" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" -out root.pem
openssl genrsa -out inter.key 2048 2>/dev/null
openssl req -new -key inter.key -subj "/O=FoddiOS Test/CN=FoddiOS Test Intermediate" -out inter.csr
openssl x509 -req -in inter.csr -CA root.pem -CAkey root.key -CAcreateserial -sha384 -days $DAYS \
  -extfile ext.cnf -extensions inter -out inter.pem
for kind in ec rsa; do
  if [ $kind = ec ]; then openssl ecparam -name prime256v1 -genkey -noout -out server-$kind.key
  else openssl genrsa -out server-$kind.key 2048 2>/dev/null; fi
  openssl req -new -key server-$kind.key -subj "/CN=foddios.test" -out server-$kind.csr
  openssl x509 -req -in server-$kind.csr -CA inter.pem -CAkey inter.key -CAcreateserial -sha256 -days $DAYS \
    -extfile ext.cnf -extensions leaf -out server-$kind.pem
  cat server-$kind.pem inter.pem > chain-$kind.pem
done
openssl x509 -in root.pem -outform DER -out root.der
rm -f *.csr *.srl ext.cnf
