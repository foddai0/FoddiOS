/* HTTP for programs: WinHTTP, WinINet and URLDownloadToFile against the
 * test network's servers (tools/nethelper.py): HTTPS downloads from
 * foddios.test:8443 ("/big", 100,000 bytes; "/chunked"), a form POST
 * sent in pieces with WinHttpWriteData, redirects followed and not
 * followed, header queries, and the errors for a certificate that does
 * not match, a name that does not exist and a malformed URL.
 *
 * The WinINet checks are in winhttp-inet.c: the SDK's winhttp.h and
 * wininet.h cannot be included together.
 *
 * It needs the network of the first desktop boot. Exit code 70 when
 * every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winhttp.h>
#include <urlmon.h>
#include <stdio.h>
#include <string.h>

int failures;
void wininet_checks(void);
BOOL WINAPI InternetGetConnectedState(LPDWORD flags, DWORD reserved);

#define CHECK(cond, what)                                                         \
    do {                                                                          \
        if (!(cond)) {                                                            \
            printf("winhttp.exe: FAILED: %s (error %lu)\n", what, GetLastError()); \
            failures++;                                                           \
        }                                                                         \
    } while (0)

char body[120000];

/* Reads a WinHTTP response with QueryDataAvailable and ReadData. */
static DWORD winhttp_read_all(HINTERNET r)
{
    DWORD total = 0;
    for (;;) {
        DWORD avail = 0, got = 0;
        if (!WinHttpQueryDataAvailable(r, &avail)) {
            CHECK(0, "WinHttpQueryDataAvailable");
            break;
        }
        if (avail == 0)
            break;
        if (avail > sizeof body - 1 - total)
            avail = sizeof body - 1 - total;
        if (avail == 0 || !WinHttpReadData(r, body + total, avail, &got) || got == 0)
            break;
        total += got;
    }
    body[total] = 0;
    return total;
}

static DWORD status_of(HINTERNET r)
{
    DWORD status = 0, len = sizeof status;
    WinHttpQueryHeaders(r, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_HEADER_NAME_BY_INDEX,
                        &status, &len, WINHTTP_NO_HEADER_INDEX);
    return status;
}

/* A request on `c`; returns the handle after the response head came. */
static HINTERNET winhttp_get(HINTERNET c, const wchar_t *path, DWORD flags)
{
    HINTERNET r = WinHttpOpenRequest(c, L"GET", path, NULL, WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, flags);
    if (!r)
        return NULL;
    if (!WinHttpSendRequest(r, WINHTTP_NO_ADDITIONAL_HEADERS, 0, WINHTTP_NO_REQUEST_DATA, 0, 0, 0) ||
        !WinHttpReceiveResponse(r, NULL)) {
        DWORD e = GetLastError();
        WinHttpCloseHandle(r);
        SetLastError(e);
        return NULL;
    }
    return r;
}

static void winhttp_checks(void)
{
    URL_COMPONENTS uc;
    memset(&uc, 0, sizeof uc);
    uc.dwStructSize = sizeof uc;
    uc.dwHostNameLength = uc.dwUrlPathLength = uc.dwExtraInfoLength = uc.dwSchemeLength = (DWORD)-1;
    const wchar_t *url = L"https://foddios.test:8443/big?x=1";
    CHECK(WinHttpCrackUrl(url, 0, 0, &uc) && uc.nScheme == INTERNET_SCHEME_HTTPS && uc.nPort == 8443 &&
              uc.dwHostNameLength == 12 && !wcsncmp(uc.lpszHostName, L"foddios.test", 12) &&
              uc.dwUrlPathLength == 4 && uc.dwExtraInfoLength == 4,
          "WinHttpCrackUrl");

    HINTERNET s = WinHttpOpen(L"winhttp.exe/1.0", WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_NO_PROXY_NAME,
                              WINHTTP_NO_PROXY_BYPASS, 0);
    CHECK(s != NULL, "WinHttpOpen");
    HINTERNET c = WinHttpConnect(s, L"foddios.test", 8443, 0);
    CHECK(c != NULL, "WinHttpConnect");

    HINTERNET r = winhttp_get(c, L"/big", WINHTTP_FLAG_SECURE);
    CHECK(r != NULL, "WinHTTP GET /big over HTTPS");
    if (r) {
        DWORD length = 0, len = sizeof length;
        CHECK(WinHttpQueryHeaders(r, WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
                                  WINHTTP_HEADER_NAME_BY_INDEX, &length, &len, WINHTTP_NO_HEADER_INDEX) &&
                  length == 100000,
              "Content-Length as a number");
        wchar_t type[64];
        len = 0;
        CHECK(!WinHttpQueryHeaders(r, WINHTTP_QUERY_CONTENT_TYPE, WINHTTP_HEADER_NAME_BY_INDEX, NULL, &len,
                                   WINHTTP_NO_HEADER_INDEX) &&
                  GetLastError() == ERROR_INSUFFICIENT_BUFFER && len == sizeof L"text/plain",
              "a header's size");
        len = sizeof type;
        CHECK(WinHttpQueryHeaders(r, WINHTTP_QUERY_CONTENT_TYPE, WINHTTP_HEADER_NAME_BY_INDEX, type, &len,
                                  WINHTTP_NO_HEADER_INDEX) &&
                  !wcscmp(type, L"text/plain"),
              "Content-Type");
        len = sizeof type;
        CHECK(!WinHttpQueryHeaders(r, WINHTTP_QUERY_CUSTOM, L"X-Not-There", type, &len, WINHTTP_NO_HEADER_INDEX) &&
                  GetLastError() == ERROR_WINHTTP_HEADER_NOT_FOUND,
              "a missing header");
        DWORD n = winhttp_read_all(r);
        CHECK(status_of(r) == 200 && n == 100000 && !strncmp(body, "line 0 ", 7) &&
                  !strncmp(body + 99950, "line 1999 ", 10),
              "the whole of /big");
        printf("winhttp.exe: WinHTTP read %lu bytes over HTTPS\n", n);
        WinHttpCloseHandle(r);
    }

    r = winhttp_get(c, L"/chunked", WINHTTP_FLAG_SECURE);
    CHECK(r != NULL, "WinHTTP GET /chunked");
    if (r) {
        DWORD n = winhttp_read_all(r);
        CHECK(n > 2000 && !strncmp(body, "chunk 0\n", 8) && strstr(body, "chunk 299\n"), "a chunked body");
        WinHttpCloseHandle(r);
    }
    WinHttpCloseHandle(c);

    /* A form sent in two pieces, the total length given first. */
    c = WinHttpConnect(s, L"foddios.test", 8080, 0);
    r = WinHttpOpenRequest(c, L"POST", L"/web/echo", NULL, WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, 0);
    CHECK(r && WinHttpAddRequestHeaders(r, L"Content-Type: application/x-www-form-urlencoded", (DWORD)-1,
                                        WINHTTP_ADDREQ_FLAG_ADD),
          "a request header");
    DWORD written = 0;
    BOOL ok = r && WinHttpSendRequest(r, WINHTTP_NO_ADDITIONAL_HEADERS, 0, WINHTTP_NO_REQUEST_DATA, 0, 9, 0) &&
              WinHttpWriteData(r, "n=42&", 5, &written) && WinHttpWriteData(r, "b=1", 4 - 1, &written) &&
              WinHttpWriteData(r, "!", 1, &written) && WinHttpReceiveResponse(r, NULL);
    CHECK(ok, "POST with WinHttpWriteData");
    if (ok) {
        winhttp_read_all(r);
        CHECK(status_of(r) == 200 && strstr(body, "Eco POST n=42&amp;b=1!"), "the form arrived");
    }
    if (r)
        WinHttpCloseHandle(r);

    /* /web redirects to /web/: followed, and not followed. */
    r = winhttp_get(c, L"/web", 0);
    CHECK(r && status_of(r) == 200, "a redirect followed");
    if (r) {
        wchar_t where[128];
        DWORD len = sizeof where;
        CHECK(WinHttpQueryOption(r, WINHTTP_OPTION_URL, where, &len) && !wcscmp(where, L"http://foddios.test:8080/web/"),
              "the URL after the redirect");
        WinHttpCloseHandle(r);
    }
    r = WinHttpOpenRequest(c, L"GET", L"/web", NULL, WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, 0);
    DWORD policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    ok = r && WinHttpSetOption(r, WINHTTP_OPTION_REDIRECT_POLICY, &policy, sizeof policy) &&
         WinHttpSendRequest(r, WINHTTP_NO_ADDITIONAL_HEADERS, 0, WINHTTP_NO_REQUEST_DATA, 0, 0, 0) &&
         WinHttpReceiveResponse(r, NULL);
    if (ok) {
        wchar_t loc[64];
        DWORD len = sizeof loc;
        CHECK(status_of(r) == 301 &&
                  WinHttpQueryHeaders(r, WINHTTP_QUERY_LOCATION, WINHTTP_HEADER_NAME_BY_INDEX, loc, &len,
                                      WINHTTP_NO_HEADER_INDEX) &&
                  !wcscmp(loc, L"/web/"),
              "a redirect not followed");
    } else {
        CHECK(0, "a request that does not follow redirects");
    }
    if (r)
        WinHttpCloseHandle(r);
    WinHttpCloseHandle(c);

    /* The errors. */
    c = WinHttpConnect(s, L"10.0.2.2", 8443, 0);
    r = winhttp_get(c, L"/", WINHTTP_FLAG_SECURE);
    CHECK(r == NULL && GetLastError() == ERROR_WINHTTP_SECURE_FAILURE, "a certificate for another name is refused");
    WinHttpCloseHandle(c);
    c = WinHttpConnect(s, L"nowhere.invalid", 80, 0);
    r = winhttp_get(c, L"/", 0);
    CHECK(r == NULL && GetLastError() == ERROR_WINHTTP_NAME_NOT_RESOLVED, "a name that does not exist");
    WinHttpCloseHandle(c);
    WinHttpCloseHandle(s);
    printf("winhttp.exe: WinHTTP checks done\n");
}

static void urlmon_checks(void)
{
    HRESULT hr = URLDownloadToFileA(NULL, "https://foddios.test:8443/big", "C:\\download.bin", 0, NULL);
    CHECK(hr == S_OK, "URLDownloadToFile");
    HANDLE f = CreateFileA("C:\\download.bin", GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    DWORD size = f == INVALID_HANDLE_VALUE ? 0 : GetFileSize(f, NULL);
    if (f != INVALID_HANDLE_VALUE)
        CloseHandle(f);
    CHECK(size == 100000, "the downloaded file");
    DeleteFileA("C:\\download.bin");
    printf("winhttp.exe: URLDownloadToFile saved %lu bytes\n", size);
}

int main(void)
{
    /* Wait for the network like a program started at boot. */
    for (int i = 0; i < 60; i++) {
        DWORD state = 0;
        if (InternetGetConnectedState(&state, 0))
            break;
        Sleep(500);
    }
    winhttp_checks();
    wininet_checks();
    urlmon_checks();
    if (failures) {
        printf("winhttp.exe: %d check(s) FAILED\n", failures);
        return 1;
    }
    printf("winhttp.exe: All HTTP checks passed\n");
    return 70;
}
