/* The WinINet part of winhttp.exe (see winhttp.c). */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <wininet.h>
#include <stdio.h>
#include <string.h>

extern int failures;
extern char body[120000];

#define CHECK(cond, what)                                                         \
    do {                                                                          \
        if (!(cond)) {                                                            \
            printf("winhttp.exe: FAILED: %s (error %lu)\n", what, GetLastError()); \
            failures++;                                                           \
        }                                                                         \
    } while (0)

void wininet_checks(void)
{
    DWORD state = 0;
    CHECK(InternetGetConnectedState(&state, 0) && (state & INTERNET_CONNECTION_LAN), "InternetGetConnectedState");
    HINTERNET s = InternetOpenA("winhttp.exe", INTERNET_OPEN_TYPE_PRECONFIG, NULL, NULL, 0);
    CHECK(s != NULL, "InternetOpen");

    HINTERNET u = InternetOpenUrlA(s, "https://foddios.test:8443/big", NULL, 0, INTERNET_FLAG_RELOAD, 0);
    CHECK(u != NULL, "InternetOpenUrl over HTTPS");
    if (u) {
        DWORD status = 0, len = sizeof status;
        CHECK(HttpQueryInfoA(u, HTTP_QUERY_STATUS_CODE | HTTP_QUERY_FLAG_NUMBER, &status, &len, NULL) && status == 200,
              "HttpQueryInfo status");
        char type[64] = "Content-Type";
        len = sizeof type;
        CHECK(HttpQueryInfoA(u, HTTP_QUERY_CUSTOM, type, &len, NULL) && !strcmp(type, "text/plain") && len == 10,
              "HttpQueryInfo of a named header");
        DWORD total = 0, got = 0;
        while (InternetReadFile(u, body + total, 7000, &got) && got > 0)
            total += got;
        CHECK(total == 100000 && !strncmp(body + 99950, "line 1999 ", 10), "InternetReadFile");
        printf("winhttp.exe: WinINet read %lu bytes over HTTPS\n", total);
        InternetCloseHandle(u);
    }

    HINTERNET c = InternetConnectA(s, "foddios.test", 8443, NULL, NULL, INTERNET_SERVICE_HTTP, 0, 0);
    HINTERNET r = c ? HttpOpenRequestA(c, "GET", "/chunked", NULL, NULL, NULL, INTERNET_FLAG_SECURE, 0) : NULL;
    BOOL ok = r && HttpSendRequestA(r, NULL, 0, NULL, 0);
    CHECK(ok, "HttpSendRequest");
    if (ok) {
        char head[2048];
        DWORD len = sizeof head;
        CHECK(HttpQueryInfoA(r, HTTP_QUERY_RAW_HEADERS_CRLF, head, &len, NULL) &&
                  !strncmp(head, "HTTP/1.", 7) && strstr(head, "Transfer-Encoding: chunked\r\n"),
              "the raw headers");
        DWORD avail = 0, total = 0, got = 0;
        CHECK(InternetQueryDataAvailable(r, &avail, 0, 0) && avail > 0, "InternetQueryDataAvailable");
        while (InternetReadFile(r, body + total, 100, &got) && got > 0)
            total += got;
        body[total] = 0;
        CHECK(strstr(body, "chunk 299\n") != NULL, "a chunked body through WinINet");
    }
    if (r)
        InternetCloseHandle(r);
    if (c)
        InternetCloseHandle(c);
    CHECK(InternetOpenUrlA(s, "ftp://foddios.test/", NULL, 0, 0, 0) == NULL &&
              GetLastError() == ERROR_INTERNET_UNRECOGNIZED_SCHEME,
          "an FTP URL is refused");
    InternetCloseHandle(s);
    printf("winhttp.exe: WinINet checks done\n");
}
