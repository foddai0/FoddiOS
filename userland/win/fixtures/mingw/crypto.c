/* Cryptography for programs: bcrypt.dll (hashes, HMAC, AES in ECB, CBC
 * and GCM, PBKDF2, random numbers), the CryptoAPI functions of
 * advapi32.dll, and crypt32.dll (Base64 and hex, certificate stores and
 * chains, the base and SSL policies, DPAPI).
 *
 * Every algorithm is checked against published known answers: FIPS 180
 * ("abc"), RFC 1321, RFC 4231, FIPS 197, SP 800-38A, the GCM
 * specification's test cases and RFC 6070.
 *
 * The chain checks read the test server's chain (C:\CryptoTest\chain.pem,
 * copied there by the desktop boot test; made at build time): it verifies
 * with the SSL policy for foddios.test, and not for another name, not
 * with the base policy (the test root is not a real root), and not
 * without its intermediate.
 *
 * Exit code 71 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <bcrypt.h>
#include <wincrypt.h>
#include <ntsecapi.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                                                         \
    do {                                                                          \
        if (!(cond)) {                                                            \
            printf("crypto.exe: FAILED: %s (error %lx)\n", what, GetLastError()); \
            failures++;                                                           \
        }                                                                         \
    } while (0)

static void hex(const char *text, unsigned char *out, size_t n)
{
    for (size_t i = 0; i < 2 * n; i++) {
        char c = text[i];
        unsigned v = c >= 'a' ? (unsigned)(c - 'a' + 10) : (unsigned)(c - '0');
        out[i / 2] = (unsigned char)(i % 2 ? out[i / 2] << 4 | v : v);
    }
}

static int same(const unsigned char *a, const char *expected, size_t n)
{
    unsigned char b[128];
    hex(expected, b, n);
    return memcmp(a, b, n) == 0;
}

/* One hash of `data` with algorithm `alg` (and HMAC `key` when given). */
static int digest(LPCWSTR alg, const char *key, const char *data, unsigned char *out, ULONG *len)
{
    BCRYPT_ALG_HANDLE a;
    BCRYPT_HASH_HANDLE h;
    ULONG size = 0, got = 0;
    if (BCryptOpenAlgorithmProvider(&a, alg, NULL, key ? BCRYPT_ALG_HANDLE_HMAC_FLAG : 0))
        return 0;
    BCryptGetProperty(a, BCRYPT_HASH_LENGTH, (PUCHAR)&size, sizeof size, &got, 0);
    *len = size;
    NTSTATUS s = BCryptCreateHash(a, &h, NULL, 0, (PUCHAR)key, key ? (ULONG)strlen(key) : 0, 0);
    if (s == 0) {
        s = BCryptHashData(h, (PUCHAR)data, (ULONG)strlen(data), 0);
        if (s == 0)
            s = BCryptFinishHash(h, out, size, 0);
        BCryptDestroyHash(h);
    }
    BCryptCloseAlgorithmProvider(a, 0);
    return s == 0 && got == sizeof size;
}

static void hashes(void)
{
    unsigned char out[64];
    ULONG n = 0;
    CHECK(digest(BCRYPT_MD5_ALGORITHM, NULL, "abc", out, &n) && n == 16 &&
              same(out, "900150983cd24fb0d6963f7d28e17f72", 16),
          "MD5");
    CHECK(digest(BCRYPT_SHA1_ALGORITHM, NULL, "abc", out, &n) && n == 20 &&
              same(out, "a9993e364706816aba3e25717850c26c9cd0d89d", 20),
          "SHA-1");
    CHECK(digest(BCRYPT_SHA256_ALGORITHM, NULL, "abc", out, &n) && n == 32 &&
              same(out, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", 32),
          "SHA-256");
    CHECK(digest(BCRYPT_SHA384_ALGORITHM, NULL, "abc", out, &n) && n == 48 &&
              same(out,
                   "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed"
                   "8086072ba1e7cc2358baeca134c825a7",
                   48),
          "SHA-384");
    CHECK(digest(BCRYPT_SHA512_ALGORITHM, NULL, "abc", out, &n) && n == 64 &&
              same(out,
                   "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a"
                   "2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
                   64),
          "SHA-512");
    CHECK(digest(BCRYPT_SHA256_ALGORITHM, "Jefe", "what do ya want for nothing?", out, &n) &&
              same(out, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843", 32),
          "HMAC-SHA256 (RFC 4231 case 2)");

    /* A reusable hash, a duplicate and the one-call BCryptHash. */
    BCRYPT_ALG_HANDLE a;
    BCRYPT_HASH_HANDLE h, d;
    unsigned char x[32], y[32];
    CHECK(BCryptOpenAlgorithmProvider(&a, BCRYPT_SHA256_ALGORITHM, NULL, 0) == 0, "open SHA256");
    CHECK(BCryptCreateHash(a, &h, NULL, 0, NULL, 0, BCRYPT_HASH_REUSABLE_FLAG) == 0, "reusable hash");
    BCryptHashData(h, (PUCHAR) "a", 1, 0);
    CHECK(BCryptDuplicateHash(h, &d, NULL, 0, 0) == 0, "BCryptDuplicateHash");
    BCryptHashData(h, (PUCHAR) "bc", 2, 0);
    BCryptHashData(d, (PUCHAR) "bc", 2, 0);
    BCryptFinishHash(h, x, 32, 0);
    BCryptFinishHash(d, y, 32, 0);
    CHECK(memcmp(x, y, 32) == 0 && same(x, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", 32),
          "duplicated hash");
    BCryptHashData(h, (PUCHAR) "abc", 3, 0);
    BCryptFinishHash(h, y, 32, 0);
    CHECK(memcmp(x, y, 32) == 0, "reused hash");
    CHECK(BCryptFinishHash(h, y, 31, 0) == (NTSTATUS)0xC000000D, "wrong digest size refused");
    CHECK(BCryptHash(a, NULL, 0, (PUCHAR) "abc", 3, y, 32) == 0 && memcmp(x, y, 32) == 0, "BCryptHash");
    BCryptDestroyHash(h);
    BCryptDestroyHash(d);
    BCryptCloseAlgorithmProvider(a, 0);
    CHECK(BCryptOpenAlgorithmProvider(&a, L"NOSUCH", NULL, 0) == (NTSTATUS)0xC0000225, "unknown algorithm");
    if (!failures)
        printf("crypto.exe: MD5, SHA-1, SHA-2 and HMAC match the known answers\n");
}

static BCRYPT_KEY_HANDLE aes_key(BCRYPT_ALG_HANDLE *a, LPCWSTR mode, const char *key_hex, ULONG key_len)
{
    BCRYPT_KEY_HANDLE k = NULL;
    unsigned char key[32];
    hex(key_hex, key, key_len);
    if (BCryptOpenAlgorithmProvider(a, BCRYPT_AES_ALGORITHM, NULL, 0))
        return NULL;
    BCryptSetProperty(*a, BCRYPT_CHAINING_MODE, (PUCHAR)mode, (ULONG)(2 * (wcslen(mode) + 1)), 0);
    BCryptGenerateSymmetricKey(*a, &k, NULL, 0, key, key_len, 0);
    return k;
}

static void ciphers(void)
{
    int before = failures;
    BCRYPT_ALG_HANDLE a;
    unsigned char block[64], out[64], iv[16];
    ULONG n = 0;

    /* FIPS 197 C.1 and C.3 in ECB mode. */
    BCRYPT_KEY_HANDLE k = aes_key(&a, BCRYPT_CHAIN_MODE_ECB, "000102030405060708090a0b0c0d0e0f", 16);
    CHECK(k != NULL, "AES-128 key");
    hex("00112233445566778899aabbccddeeff", block, 16);
    CHECK(BCryptEncrypt(k, block, 16, NULL, NULL, 0, out, 16, &n, 0) == 0 && n == 16 &&
              same(out, "69c4e0d86a7b0430d8cdb78070b4c55a", 16),
          "AES-128 encrypt (FIPS 197)");
    CHECK(BCryptDecrypt(k, out, 16, NULL, NULL, 0, block, 16, &n, 0) == 0 &&
              same(block, "00112233445566778899aabbccddeeff", 16),
          "AES-128 decrypt");
    BCryptDestroyKey(k);
    BCryptCloseAlgorithmProvider(a, 0);
    k = aes_key(&a, BCRYPT_CHAIN_MODE_ECB,
                "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f", 32);
    hex("00112233445566778899aabbccddeeff", block, 16);
    CHECK(BCryptEncrypt(k, block, 16, NULL, NULL, 0, out, 16, &n, 0) == 0 &&
              same(out, "8ea2b7ca516745bfeafc49904b496089", 16),
          "AES-256 encrypt (FIPS 197)");
    BCryptDestroyKey(k);
    BCryptCloseAlgorithmProvider(a, 0);

    /* SP 800-38A F.2.1, CBC-AES128, the first block; the IV is updated. */
    k = aes_key(&a, BCRYPT_CHAIN_MODE_CBC, "2b7e151628aed2a6abf7158809cf4f3c", 16);
    hex("000102030405060708090a0b0c0d0e0f", iv, 16);
    hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51", block, 32);
    CHECK(BCryptEncrypt(k, block, 32, NULL, iv, 16, out, 32, &n, 0) == 0 && n == 32 &&
              same(out, "7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b2", 32) &&
              same(iv, "5086cb9b507219ee95db113a917678b2", 16),
          "AES-CBC (SP 800-38A)");
    /* Padding: 20 bytes become 32 and come back as 20. */
    hex("000102030405060708090a0b0c0d0e0f", iv, 16);
    CHECK(BCryptEncrypt(k, block, 20, NULL, iv, 16, NULL, 0, &n, BCRYPT_BLOCK_PADDING) == 0 && n == 32,
          "padded size");
    CHECK(BCryptEncrypt(k, block, 20, NULL, iv, 16, out, 32, &n, BCRYPT_BLOCK_PADDING) == 0 && n == 32,
          "padded encrypt");
    hex("000102030405060708090a0b0c0d0e0f", iv, 16);
    unsigned char back[32];
    CHECK(BCryptDecrypt(k, out, 32, NULL, iv, 16, back, 32, &n, BCRYPT_BLOCK_PADDING) == 0 && n == 20 &&
              memcmp(back, block, 20) == 0,
          "padded decrypt");
    CHECK(BCryptEncrypt(k, block, 20, NULL, iv, 16, out, 32, &n, 0) == (NTSTATUS)0xC0000206,
          "unpadded odd size refused");
    BCryptDestroyKey(k);
    BCryptCloseAlgorithmProvider(a, 0);

    /* GCM test case 2 (zero key, zero IV, one zero block), then a bad tag. */
    k = aes_key(&a, BCRYPT_CHAIN_MODE_GCM, "00000000000000000000000000000000", 16);
    unsigned char nonce[12] = {0}, tag[16];
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO info;
    BCRYPT_INIT_AUTH_MODE_INFO(info);
    info.pbNonce = nonce;
    info.cbNonce = 12;
    info.pbTag = tag;
    info.cbTag = 16;
    memset(block, 0, 16);
    CHECK(BCryptEncrypt(k, block, 16, &info, NULL, 0, out, 16, &n, 0) == 0 &&
              same(out, "0388dace60b6a392f328c2b971b2fe78", 16) &&
              same(tag, "ab6e47d42cec13bdf53a67b21257bddf", 16),
          "AES-GCM (test case 2)");
    CHECK(BCryptDecrypt(k, out, 16, &info, NULL, 0, back, 16, &n, 0) == 0 && memcmp(back, block, 16) == 0,
          "AES-GCM decrypt");
    tag[0] ^= 1;
    CHECK(BCryptDecrypt(k, out, 16, &info, NULL, 0, back, 16, &n, 0) == (NTSTATUS)0xC000A002,
          "AES-GCM bad tag refused");
    BCRYPT_AUTH_TAG_LENGTHS_STRUCT lengths;
    ULONG got = 0;
    CHECK(BCryptGetProperty(a, BCRYPT_AUTH_TAG_LENGTH, (PUCHAR)&lengths, sizeof lengths, &got, 0) == 0 &&
              lengths.dwMinLength == 12 && lengths.dwMaxLength == 16,
          "GCM tag lengths");
    BCryptDestroyKey(k);
    BCryptCloseAlgorithmProvider(a, 0);

    /* RFC 6070: PBKDF2-HMAC-SHA1. */
    unsigned char dk[20];
    CHECK(BCryptOpenAlgorithmProvider(&a, BCRYPT_SHA1_ALGORITHM, NULL, BCRYPT_ALG_HANDLE_HMAC_FLAG) == 0,
          "HMAC-SHA1 provider");
    CHECK(BCryptDeriveKeyPBKDF2(a, (PUCHAR) "password", 8, (PUCHAR) "salt", 4, 2, dk, 20, 0) == 0 &&
              same(dk, "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957", 20),
          "PBKDF2 (RFC 6070)");
    BCryptCloseAlgorithmProvider(a, 0);
    if (failures == before)
        printf("crypto.exe: AES ECB, CBC, GCM and PBKDF2 match the known answers\n");
}

static void randoms(void)
{
    int before = failures;
    unsigned char a[32] = {0}, b[32] = {0}, zero[32] = {0};
    CHECK(BCryptGenRandom(NULL, a, 32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) == 0, "BCryptGenRandom");
    BCRYPT_ALG_HANDLE rng;
    CHECK(BCryptOpenAlgorithmProvider(&rng, BCRYPT_RNG_ALGORITHM, NULL, 0) == 0, "RNG provider");
    CHECK(BCryptGenRandom(rng, b, 32, 0) == 0 && memcmp(a, b, 32) != 0 && memcmp(a, zero, 32) != 0,
          "random bytes differ");
    BCryptCloseAlgorithmProvider(rng, 0);
    CHECK(BCryptGenRandom(NULL, a, 32, 0) == (NTSTATUS)0xC0000008, "no handle refused");

    HCRYPTPROV prov;
    CHECK(CryptAcquireContextW(&prov, NULL, NULL, PROV_RSA_AES, CRYPT_VERIFYCONTEXT), "CryptAcquireContext");
    CHECK(CryptGenRandom(prov, 32, a) && memcmp(a, b, 32) != 0, "CryptGenRandom");
    CHECK(RtlGenRandom(b, 32) && memcmp(a, b, 32) != 0, "RtlGenRandom");
    HCRYPTHASH h;
    BYTE md5[16];
    DWORD len = sizeof md5;
    CHECK(CryptCreateHash(prov, CALG_MD5, 0, 0, &h) && CryptHashData(h, (BYTE *)"abc", 3, 0) &&
              CryptGetHashParam(h, HP_HASHVAL, md5, &len, 0) && len == 16 &&
              same(md5, "900150983cd24fb0d6963f7d28e17f72", 16),
          "CryptoAPI MD5");
    CHECK(!CryptHashData(h, (BYTE *)"x", 1, 0) && GetLastError() == (DWORD)NTE_BAD_HASH_STATE,
          "hash closed after its value");
    CryptDestroyHash(h);
    CryptReleaseContext(prov, 0);
    if (failures == before)
        printf("crypto.exe: random numbers from bcrypt, CryptGenRandom and RtlGenRandom\n");
}

static void text(void)
{
    int before = failures;
    char s[64];
    DWORD n = sizeof s;
    CHECK(CryptBinaryToStringA((BYTE *)"foobar", 6, CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF, s, &n) &&
              strcmp(s, "Zm9vYmFy") == 0 && n == 8,
          "Base64 encode");
    BYTE bin[16];
    DWORD bn = sizeof bin, skip = 0, used = 0;
    CHECK(CryptStringToBinaryA("Zm9vYg==", 0, CRYPT_STRING_BASE64, bin, &bn, &skip, &used) && bn == 4 &&
              memcmp(bin, "foob", 4) == 0,
          "Base64 decode");
    n = sizeof s;
    CHECK(CryptBinaryToStringA((BYTE *)"\x01\xab", 2, CRYPT_STRING_HEXRAW | CRYPT_STRING_NOCRLF, s, &n) &&
              strcmp(s, "01ab") == 0,
          "hex encode");
    bn = sizeof bin;
    CHECK(!CryptStringToBinaryA("Zm9v!", 0, CRYPT_STRING_BASE64, bin, &bn, NULL, NULL), "bad Base64 refused");
    if (failures == before)
        printf("crypto.exe: Base64 and hex text\n");
}

/* The DER of the `index`th certificate in a PEM file's text. */
static DWORD pem_cert(const char *pem, int index, BYTE *out, DWORD room)
{
    const char *p = pem;
    for (int i = 0; i < index && p; i++) {
        p = strstr(p, "-----END CERTIFICATE-----");
        if (p)
            p += 25;
    }
    if (!p || !(p = strstr(p, "-----BEGIN CERTIFICATE-----")))
        return 0;
    const char *end = strstr(p, "-----END CERTIFICATE-----");
    if (!end)
        return 0;
    DWORD n = room;
    if (!CryptStringToBinaryA(p, (DWORD)(end + 25 - p), CRYPT_STRING_BASE64HEADER, out, &n, NULL, NULL))
        return 0;
    return n;
}

static DWORD policy(PCCERT_CHAIN_CONTEXT chain, LPCSTR which, const wchar_t *server)
{
    SSL_EXTRA_CERT_CHAIN_POLICY_PARA ssl = {0};
    ssl.cbSize = sizeof ssl;
    ssl.dwAuthType = AUTHTYPE_SERVER;
    ssl.pwszServerName = (wchar_t *)server;
    CERT_CHAIN_POLICY_PARA para = {sizeof para, 0, server ? &ssl : NULL};
    CERT_CHAIN_POLICY_STATUS status = {sizeof status};
    if (!CertVerifyCertificateChainPolicy(which, chain, &para, &status))
        return 1;
    return status.dwError;
}

static void certificates(void)
{
    int before = failures;
    HCERTSTORE root = CertOpenSystemStoreW(0, L"ROOT");
    int count = 0;
    PCCERT_CONTEXT c = NULL;
    while ((c = CertEnumCertificatesInStore(root, c)))
        count++;
    CHECK(count >= 10, "the ROOT store holds the shipped roots");
    CertCloseStore(root, 0);

    static char pem[16384];
    HANDLE f = CreateFileA("C:\\CryptoTest\\chain.pem", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    if (f == INVALID_HANDLE_VALUE) {
        printf("crypto.exe: no test chain on this disk, chain checks skipped\n");
        return;
    }
    DWORD got = 0;
    ReadFile(f, pem, sizeof pem - 1, &got, NULL);
    CloseHandle(f);
    pem[got] = 0;

    static BYTE leaf[4096], inter[4096];
    DWORD leaf_len = pem_cert(pem, 0, leaf, sizeof leaf), inter_len = pem_cert(pem, 1, inter, sizeof inter);
    CHECK(leaf_len > 0 && inter_len > 0, "two certificates in the PEM file");
    HCERTSTORE mem = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    PCCERT_CONTEXT ctx = NULL;
    CHECK(CertAddEncodedCertificateToStore(mem, X509_ASN_ENCODING, leaf, leaf_len, CERT_STORE_ADD_NEW, &ctx),
          "add the leaf");
    CHECK(CertAddEncodedCertificateToStore(mem, X509_ASN_ENCODING, inter, inter_len, CERT_STORE_ADD_NEW, NULL),
          "add the intermediate");
    CHECK(!CertAddEncodedCertificateToStore(mem, X509_ASN_ENCODING, inter, inter_len, CERT_STORE_ADD_NEW, NULL) &&
              GetLastError() == (DWORD)CRYPT_E_EXISTS,
          "a second copy refused");
    if (!ctx)
        return;
    char name[128] = "";
    CertGetNameStringA(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, NULL, name, sizeof name);
    char issuer[128] = "";
    CertGetNameStringA(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_NAME_ISSUER_FLAG, NULL, issuer, sizeof issuer);
    CHECK(strcmp(name, "foddios.test") == 0 && strcmp(issuer, "FoddiOS Test Intermediate") == 0,
          "certificate names");

    CERT_CHAIN_PARA para = {sizeof para};
    PCCERT_CHAIN_CONTEXT chain = NULL;
    CHECK(CertGetCertificateChain(NULL, ctx, NULL, NULL, &para, 0, NULL, &chain) && chain, "build the chain");
    if (chain) {
        DWORD elements = chain->cChain ? chain->rgpChain[0]->cElement : 0;
        CHECK(elements == 3, "leaf, intermediate and root");
        CHECK(chain->TrustStatus.dwErrorStatus == CERT_TRUST_IS_UNTRUSTED_ROOT, "the test root is not a real root");
        if (elements == 3) {
            char top[128] = "";
            CertGetNameStringA(chain->rgpChain[0]->rgpElement[2]->pCertContext, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0,
                               NULL, top, sizeof top);
            CHECK(strcmp(top, "FoddiOS Test Root") == 0, "the chain ends at the test root");
        }
        DWORD ok = policy(chain, CERT_CHAIN_POLICY_SSL, L"foddios.test");
        DWORD other = policy(chain, CERT_CHAIN_POLICY_SSL, L"other.test");
        DWORD base = policy(chain, CERT_CHAIN_POLICY_BASE, NULL);
        CHECK(ok == 0, "SSL policy for foddios.test");
        CHECK(other == (DWORD)CERT_E_CN_NO_MATCH, "SSL policy for another name");
        CHECK(base == (DWORD)CERT_E_UNTRUSTEDROOT, "base policy");
        if (ok == 0 && other == (DWORD)CERT_E_CN_NO_MATCH && base == (DWORD)CERT_E_UNTRUSTEDROOT)
            printf("crypto.exe: the test server's chain verifies for foddios.test only\n");
        CertFreeCertificateChain(chain);
    }

    /* Without its intermediate the leaf has no chain. */
    PCCERT_CONTEXT alone = CertCreateCertificateContext(X509_ASN_ENCODING, leaf, leaf_len);
    chain = NULL;
    CHECK(alone && CertGetCertificateChain(NULL, alone, NULL, NULL, &para, 0, NULL, &chain), "lone leaf chain");
    if (chain) {
        CHECK(chain->TrustStatus.dwErrorStatus & CERT_TRUST_IS_PARTIAL_CHAIN, "partial chain");
        CHECK(policy(chain, CERT_CHAIN_POLICY_SSL, L"foddios.test") == (DWORD)CERT_E_CHAINING,
              "an incomplete chain does not verify");
        CertFreeCertificateChain(chain);
    }
    CertFreeCertificateContext(alone);
    CertFreeCertificateContext(ctx);
    CertCloseStore(mem, 0);
    if (failures == before)
        printf("crypto.exe: certificate stores, names and chains\n");
}

static int contains(const BYTE *hay, DWORD n, const char *needle, DWORD m)
{
    for (DWORD i = 0; i + m <= n; i++)
        if (memcmp(hay + i, needle, m) == 0)
            return 1;
    return 0;
}

static void dpapi(void)
{
    int before = failures;
    char secret[] = "a secret note";
    DATA_BLOB in = {sizeof secret, (BYTE *)secret}, out = {0}, back = {0};
    DATA_BLOB entropy = {4, (BYTE *)"salt"}, wrong = {4, (BYTE *)"SALT"};
    CHECK(CryptProtectData(&in, L"note", &entropy, NULL, NULL, 0, &out) && out.cbData > sizeof secret,
          "CryptProtectData");
    CHECK(!contains(out.pbData, out.cbData, secret, sizeof secret - 1), "the blob hides the data");
    LPWSTR desc = NULL;
    CHECK(CryptUnprotectData(&out, &desc, &entropy, NULL, NULL, 0, &back) && back.cbData == sizeof secret &&
              memcmp(back.pbData, secret, sizeof secret) == 0 && desc && wcscmp(desc, L"note") == 0,
          "CryptUnprotectData");
    LocalFree(back.pbData);
    LocalFree(desc);
    CHECK(!CryptUnprotectData(&out, NULL, &wrong, NULL, NULL, 0, &back), "other entropy refused");
    out.pbData[out.cbData - 20] ^= 1;
    CHECK(!CryptUnprotectData(&out, NULL, &entropy, NULL, NULL, 0, &back), "a changed blob refused");
    LocalFree(out.pbData);

    char mem[32] = "protected in memory, 32 bytes.";
    char copy[32];
    memcpy(copy, mem, 32);
    CHECK(CryptProtectMemory(mem, 32, CRYPTPROTECTMEMORY_SAME_PROCESS) && memcmp(mem, copy, 32) != 0,
          "CryptProtectMemory");
    CHECK(CryptUnprotectMemory(mem, 32, CRYPTPROTECTMEMORY_SAME_PROCESS) && memcmp(mem, copy, 32) == 0,
          "CryptUnprotectMemory");
    if (failures == before)
        printf("crypto.exe: DPAPI protects and unprotects, bound to its entropy\n");
}

int main(void)
{
    hashes();
    ciphers();
    randoms();
    text();
    certificates();
    dpapi();
    if (failures) {
        printf("crypto.exe: %d checks FAILED\n", failures);
        return 1;
    }
    printf("crypto.exe: All cryptography checks passed\n");
    return 71;
}
