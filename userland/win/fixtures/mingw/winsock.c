/* Windows Sockets, part 1: WSAStartup, name lookups (getaddrinfo,
 * GetAddrInfoW, gethostbyname), a TCP page fetch from the test network's
 * web server (foddios.test:8080), a non-blocking connection waited for
 * with select, a UDP exchange with its time server (10.0.2.2:10123), the
 * address helpers and the error a refused connection gives.
 *
 * It needs the network of the first desktop boot (tools/nethelper.py).
 * Exit code 68 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <stdio.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                              \
    do {                                               \
        if (!(cond)) {                                 \
            printf("winsock.exe: FAILED: %s (error %d)\n", what, WSAGetLastError()); \
            failures++;                                \
        }                                              \
    } while (0)

static const char REQUEST[] = "GET / HTTP/1.0\r\nHost: foddios.test\r\n\r\n";

/* Reads until the peer closes; returns the byte count. */
static int read_all(SOCKET s, char *buf, int size)
{
    int got = 0;
    for (;;) {
        int n = recv(s, buf + got, size - 1 - got, 0);
        if (n <= 0)
            break;
        got += n;
        if (got >= size - 1)
            break;
    }
    buf[got] = 0;
    return got;
}

static void lookups(struct sockaddr_in *web)
{
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    /* The fixture starts at boot: wait for the network's address. */
    int r = WSAHOST_NOT_FOUND;
    for (int i = 0; i < 60; i++) {
        r = getaddrinfo("foddios.test", "8080", &hints, &res);
        if (r == 0 || r != WSAENETDOWN)
            break;
        Sleep(500);
    }
    CHECK(r == 0 && res != NULL, "getaddrinfo foddios.test");
    if (r == 0 && res) {
        char text[INET_ADDRSTRLEN] = "";
        struct sockaddr_in *a = (struct sockaddr_in *)res->ai_addr;
        inet_ntop(AF_INET, &a->sin_addr, text, sizeof text);
        CHECK(res->ai_family == AF_INET && res->ai_socktype == SOCK_STREAM
                  && res->ai_protocol == IPPROTO_TCP && res->ai_addrlen == sizeof(struct sockaddr_in),
              "the addrinfo fields");
        CHECK(ntohs(a->sin_port) == 8080, "the port from the service");
        printf("winsock.exe: foddios.test is %s\n", text);
        *web = *a;
        freeaddrinfo(res);
    }

    ADDRINFOW hw, *rw = NULL;
    memset(&hw, 0, sizeof hw);
    hw.ai_family = AF_INET;
    hw.ai_flags = AI_CANONNAME;
    CHECK(GetAddrInfoW(L"www.foddios.test", L"http", &hw, &rw) == 0 && rw
              && ntohs(((struct sockaddr_in *)rw->ai_addr)->sin_port) == 80
              && rw->ai_canonname && wcscmp(rw->ai_canonname, L"www.foddios.test") == 0,
          "GetAddrInfoW with a service name");
    if (rw)
        FreeAddrInfoW(rw);

    struct hostent *h = gethostbyname("foddios.test");
    CHECK(h && h->h_addrtype == AF_INET && h->h_length == 4 && h->h_addr_list[0]
              && memcmp(h->h_addr_list[0], &web->sin_addr, 4) == 0,
          "gethostbyname");

    /* A literal, AI_NUMERICHOST, and a name that must not resolve. */
    hints.ai_flags = AI_NUMERICHOST;
    CHECK(getaddrinfo("10.0.2.2", NULL, &hints, &res) == 0, "a numeric host");
    if (res)
        freeaddrinfo(res);
    CHECK(getaddrinfo("foddios.test", NULL, &hints, &res) == WSAHOST_NOT_FOUND,
          "AI_NUMERICHOST refuses a name");
    char name[64] = "";
    CHECK(gethostname(name, sizeof name) == 0 && name[0], "gethostname");
    printf("winsock.exe: lookups done (host name %s)\n", name);
}

static void fetch(const struct sockaddr_in *web)
{
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    CHECK(s != INVALID_SOCKET, "socket");
    CHECK(connect(s, (const struct sockaddr *)web, sizeof *web) == 0, "connect");
    struct sockaddr_in peer, me;
    int len = sizeof peer;
    CHECK(getpeername(s, (struct sockaddr *)&peer, &len) == 0 && peer.sin_port == web->sin_port,
          "getpeername");
    len = sizeof me;
    CHECK(getsockname(s, (struct sockaddr *)&me, &len) == 0 && me.sin_family == AF_INET,
          "getsockname");
    CHECK(send(s, REQUEST, sizeof REQUEST - 1, 0) == (int)sizeof REQUEST - 1, "send");
    char page[4096];
    char peek[5] = "";
    CHECK(recv(s, peek, 4, MSG_PEEK) == 4 && memcmp(peek, "HTTP", 4) == 0, "MSG_PEEK");
    int n = read_all(s, page, sizeof page);
    CHECK(strncmp(page, "HTTP/1.", 7) == 0 && strstr(page, " 200 "), "the status line");
    CHECK(strstr(page, "Hello from the host!") != NULL, "the page");
    CHECK(shutdown(s, SD_BOTH) == 0, "shutdown");
    CHECK(closesocket(s) == 0, "closesocket");
    CHECK(closesocket(s) == SOCKET_ERROR && WSAGetLastError() == WSAENOTSOCK, "a closed socket");
    printf("winsock.exe: fetched %d bytes from http://foddios.test:8080/\n", n);
}

static void nonblocking(const struct sockaddr_in *web)
{
    SOCKET s = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(connect(s, (const struct sockaddr *)web, sizeof *web) == 0, "connect again");
    u_long on = 1;
    CHECK(ioctlsocket(s, FIONBIO, &on) == 0, "FIONBIO");
    char c;
    CHECK(recv(s, &c, 1, 0) == SOCKET_ERROR && WSAGetLastError() == WSAEWOULDBLOCK,
          "nothing to read yet");
    fd_set w;
    FD_ZERO(&w);
    FD_SET(s, &w);
    struct timeval tv = { 2, 0 };
    CHECK(select(0, NULL, &w, NULL, &tv) == 1 && FD_ISSET(s, &w), "select: writable");
    CHECK(send(s, REQUEST, sizeof REQUEST - 1, 0) == (int)sizeof REQUEST - 1, "send again");
    fd_set r;
    FD_ZERO(&r);
    FD_SET(s, &r);
    tv.tv_sec = 5;
    CHECK(select(0, &r, NULL, NULL, &tv) == 1 && FD_ISSET(s, &r), "select: readable");
    u_long waiting = 0;
    CHECK(ioctlsocket(s, FIONREAD, &waiting) == 0 && waiting > 0, "FIONREAD");
    closesocket(s);
    printf("winsock.exe: select and a non-blocking socket (%lu bytes waiting)\n", waiting);
}

static void udp(void)
{
    SOCKET s = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    CHECK(s != INVALID_SOCKET, "a UDP socket");
    DWORD ms = 3000;
    CHECK(setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (const char *)&ms, sizeof ms) == 0, "SO_RCVTIMEO");
    struct sockaddr_in to;
    memset(&to, 0, sizeof to);
    to.sin_family = AF_INET;
    to.sin_port = htons(10123);
    CHECK(inet_pton(AF_INET, "10.0.2.2", &to.sin_addr) == 1, "inet_pton");
    unsigned char q[48];
    memset(q, 0, sizeof q);
    q[0] = 0x23; /* SNTP version 4, client */
    CHECK(sendto(s, (const char *)q, sizeof q, 0, (struct sockaddr *)&to, sizeof to) == 48, "sendto");
    unsigned char a[64];
    struct sockaddr_in from;
    int len = sizeof from;
    int n = recvfrom(s, (char *)a, sizeof a, 0, (struct sockaddr *)&from, &len);
    CHECK(n == 48 && from.sin_addr.s_addr == to.sin_addr.s_addr && from.sin_port == to.sin_port
              && (a[0] & 7) == 4,
          "the time server's answer");
    /* Nothing else comes: the wait ends with WSAETIMEDOUT. */
    ms = 300;
    setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (const char *)&ms, sizeof ms);
    CHECK(recvfrom(s, (char *)a, sizeof a, 0, NULL, NULL) == SOCKET_ERROR
              && WSAGetLastError() == WSAETIMEDOUT,
          "a receive timeout");
    /* Broadcasts need SO_BROADCAST; loopback has no interface yet. */
    struct sockaddr_in all = to;
    all.sin_addr.s_addr = INADDR_BROADCAST;
    CHECK(sendto(s, (const char *)q, sizeof q, 0, (struct sockaddr *)&all, sizeof all) == SOCKET_ERROR
              && WSAGetLastError() == WSAEACCES,
          "a broadcast without SO_BROADCAST");
    struct sockaddr_in lo;
    memset(&lo, 0, sizeof lo);
    lo.sin_family = AF_INET;
    lo.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    SOCKET l = socket(AF_INET, SOCK_DGRAM, 0);
    CHECK(bind(l, (struct sockaddr *)&lo, sizeof lo) == SOCKET_ERROR && WSAGetLastError() == WSAEADDRNOTAVAIL,
          "binding to loopback");
    closesocket(l);
    closesocket(s);
    printf("winsock.exe: UDP time server answered (%d bytes)\n", n);
}

static void helpers(const struct sockaddr_in *web)
{
    CHECK(htons(0x1234) == 0x3412 && ntohl(htonl(0x01020304)) == 0x01020304, "byte order");
    CHECK(inet_addr("10.0.2.2") == web->sin_addr.s_addr && inet_addr("nope") == INADDR_NONE,
          "inet_addr");
    struct in_addr a;
    a.s_addr = inet_addr("192.168.1.20");
    CHECK(strcmp(inet_ntoa(a), "192.168.1.20") == 0, "inet_ntoa");
    unsigned char v6[16];
    char t6[INET6_ADDRSTRLEN];
    CHECK(inet_pton(AF_INET6, "fec0::1", v6) == 1 && inet_ntop(AF_INET6, v6, t6, sizeof t6)
              && strcmp(t6, "fec0::1") == 0,
          "IPv6 text");

    /* Port 9 on the host has no listener: the connection is refused. */
    SOCKET s = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in closed = *web;
    closed.sin_port = htons(9);
    CHECK(connect(s, (struct sockaddr *)&closed, sizeof closed) == SOCKET_ERROR
              && WSAGetLastError() == WSAECONNREFUSED,
          "a refused connection");
    closesocket(s);
    CHECK(socket(AF_INET, 7, 0) == INVALID_SOCKET && WSAGetLastError() == WSAESOCKTNOSUPPORT,
          "an unknown socket type");
    printf("winsock.exe: address helpers and errors\n");
}

int main(void)
{
    WSADATA wsa;
    CHECK(socket(AF_INET, SOCK_STREAM, 0) == INVALID_SOCKET && WSAGetLastError() == WSANOTINITIALISED,
          "sockets before WSAStartup");
    int r = WSAStartup(MAKEWORD(2, 2), &wsa);
    CHECK(r == 0 && wsa.wVersion == MAKEWORD(2, 2), "WSAStartup 2.2");
    if (r != 0)
        return 1;
    printf("winsock.exe: %s\n", wsa.szDescription);
    struct sockaddr_in web;
    memset(&web, 0, sizeof web);
    lookups(&web);
    if (web.sin_family == AF_INET) {
        fetch(&web);
        nonblocking(&web);
        helpers(&web);
    }
    udp();
    WSACleanup();
    if (failures) {
        printf("winsock.exe: FAILED: %d check(s)\n", failures);
        return 1;
    }
    printf("winsock.exe: All socket checks passed\n");
    return 68;
}
