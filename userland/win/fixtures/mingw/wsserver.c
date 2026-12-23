/* Windows Sockets, part 2: an echo server on port 7007 that the host's
 * tools/tcp-echo-check.py talks to (three connections at once, 40 KB
 * each), written the way Windows servers often are: an IPv6 socket that
 * also takes IPv4 peers (IPV6_V6ONLY off), WSAEventSelect with one event
 * per socket, WSAWaitForMultipleEvents, WSAEnumNetworkEvents, and
 * WSARecv/WSASend with two buffers each. Before that it reads the
 * network adapter with iphlpapi (GetAdaptersAddresses, GetAdaptersInfo,
 * GetBestRoute, GetIfTable2, GetNetworkParams); after it, WSAPoll.
 *
 * It runs in the network test boot only (net-check opens port 7007).
 * Exit code 69 when every check passes.
 */
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <iphlpapi.h>
#include <netioapi.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failures;

#define CHECK(cond, what)                              \
    do {                                               \
        if (!(cond)) {                                 \
            printf("wsserver.exe: FAILED: %s (error %d)\n", what, WSAGetLastError()); \
            failures++;                                \
        }                                              \
    } while (0)

#define PORT 7007
#define MAX_CONNS 6
#define WANTED 3
#define CONN_BUF 65536

struct conn {
    SOCKET s;
    WSAEVENT ev;
    char *buf;      /* bytes received, not yet sent back */
    int have;
    int peer_closed;
    long total;
};

static void adapter_checks(void)
{
    ULONG size = 0;
    ULONG r = GetAdaptersAddresses(AF_UNSPEC, GAA_FLAG_INCLUDE_GATEWAYS, NULL, NULL, &size);
    CHECK(r == ERROR_BUFFER_OVERFLOW && size >= sizeof(IP_ADAPTER_ADDRESSES), "GetAdaptersAddresses size");
    /* An address that arrives between the two calls (DHCP, IPv6) makes the
     * list longer than the size just read: ask again with the new size, as
     * programs are meant to. */
    IP_ADAPTER_ADDRESSES *list = NULL;
    for (int i = 0; i < 5 && r == ERROR_BUFFER_OVERFLOW; i++) {
        free(list);
        list = malloc(size);
        r = GetAdaptersAddresses(AF_UNSPEC, GAA_FLAG_INCLUDE_GATEWAYS, NULL, list, &size);
    }
    CHECK(r == NO_ERROR, "GetAdaptersAddresses");
    if (r == NO_ERROR) {
        IP_ADAPTER_ADDRESSES *a = list;
        char v4[INET6_ADDRSTRLEN] = "none", gw[INET6_ADDRSTRLEN] = "none", dns[INET6_ADDRSTRLEN] = "none";
        int v6 = 0;
        for (IP_ADAPTER_UNICAST_ADDRESS *u = a->FirstUnicastAddress; u; u = u->Next) {
            SOCKADDR *sa = u->Address.lpSockaddr;
            if (sa->sa_family == AF_INET)
                inet_ntop(AF_INET, &((SOCKADDR_IN *)sa)->sin_addr, v4, sizeof v4);
            else if (sa->sa_family == AF_INET6)
                v6++;
        }
        for (IP_ADAPTER_GATEWAY_ADDRESS *g = a->FirstGatewayAddress; g; g = g->Next) {
            SOCKADDR *sa = g->Address.lpSockaddr;
            if (sa->sa_family == AF_INET) {
                inet_ntop(AF_INET, &((SOCKADDR_IN *)sa)->sin_addr, gw, sizeof gw);
                break;
            }
        }
        for (IP_ADAPTER_DNS_SERVER_ADDRESS *d = a->FirstDnsServerAddress; d; d = d->Next) {
            SOCKADDR *sa = d->Address.lpSockaddr;
            if (sa->sa_family == AF_INET) {
                inet_ntop(AF_INET, &((SOCKADDR_IN *)sa)->sin_addr, dns, sizeof dns);
                break;
            }
        }
        const BYTE *m = a->PhysicalAddress;
        printf("wsserver.exe: adapter '%ls' (%s), MAC %02X-%02X-%02X-%02X-%02X-%02X, IPv4 %s/%u, "
               "gateway %s, DNS %s, %d IPv6 address(es), up %d\n",
               a->FriendlyName, a->AdapterName, m[0], m[1], m[2], m[3], m[4], m[5], v4,
               a->FirstUnicastAddress ? a->FirstUnicastAddress->OnLinkPrefixLength : 0, gw, dns, v6,
               a->OperStatus == IfOperStatusUp);
        CHECK(a->Next == NULL, "one adapter");
        CHECK(a->IfType == IF_TYPE_ETHERNET_CSMACD && a->Mtu == 1500, "adapter type and MTU");
    }
    free(list);

    ULONG only6 = 0;
    GetAdaptersAddresses(AF_INET6, GAA_FLAG_SKIP_DNS_SERVER, NULL, NULL, &only6);
    CHECK(only6 > 0 && only6 < size, "IPv6 addresses only");

    IP_ADAPTER_INFO info[2];
    ULONG isize = sizeof info;
    r = GetAdaptersInfo(info, &isize);
    CHECK(r == NO_ERROR, "GetAdaptersInfo");
    if (r == NO_ERROR)
        printf("wsserver.exe: adapter info: %s mask %s gateway %s\n", info[0].IpAddressList.IpAddress.String,
               info[0].IpAddressList.IpMask.String, info[0].GatewayList.IpAddress.String);

    MIB_IPFORWARDROW local_route, away_route;
    DWORD host = inet_addr("10.0.2.2"), away = inet_addr("192.0.2.1");
    CHECK(GetBestRoute(host, 0, &local_route) == NO_ERROR && local_route.dwForwardNextHop == host &&
              local_route.dwForwardType == MIB_IPROUTE_TYPE_DIRECT,
          "GetBestRoute on the local network");
    CHECK(GetBestRoute(away, 0, &away_route) == NO_ERROR && away_route.dwForwardNextHop == host &&
              away_route.dwForwardType == MIB_IPROUTE_TYPE_INDIRECT,
          "GetBestRoute through the gateway");
    DWORD index = 0;
    CHECK(GetBestInterface(away, &index) == NO_ERROR && index == local_route.dwForwardIfIndex, "GetBestInterface");

    MIB_IF_TABLE2 *table = NULL;
    CHECK(GetIfTable2(&table) == NO_ERROR && table && table->NumEntries == 1, "GetIfTable2");
    if (table && table->NumEntries == 1) {
        MIB_IF_ROW2 *row = &table->Table[0];
        printf("wsserver.exe: interface %lu '%ls', %s, traffic in both directions %d\n", row->InterfaceIndex,
               row->Alias, row->MediaConnectState == MediaConnectStateConnected ? "connected" : "not connected",
               row->InOctets > 0 && row->OutOctets > 0);
        CHECK(row->InterfaceIndex == index, "same interface index");
        FreeMibTable(table);
    }

    FIXED_INFO fixed[2];
    ULONG fsize = sizeof fixed;
    CHECK(GetNetworkParams(fixed, &fsize) == NO_ERROR && fixed[0].HostName[0], "GetNetworkParams");
    if (failures == 0)
        printf("wsserver.exe: adapter checks passed\n");
}

/* Two sockets of this program talk over 127.0.0.1; the listener is bound to
 * it, so nothing outside the computer could connect. A service that
 * listens for the network (net-check's echo server on port 7) does not
 * answer there. */
static void loopback_checks(void)
{
    SOCKADDR_IN a = {0};
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    a.sin_port = htons(7011);
    SOCKET l = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    CHECK(bind(l, (SOCKADDR *)&a, sizeof a) == 0 && listen(l, 5) == 0, "listen on 127.0.0.1");
    SOCKET c = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    CHECK(connect(c, (SOCKADDR *)&a, sizeof a) == 0, "connect to 127.0.0.1");
    SOCKADDR_IN from = {0};
    int len = sizeof from;
    SOCKET s = accept(l, (SOCKADDR *)&from, &len);
    CHECK(s != INVALID_SOCKET && from.sin_addr.s_addr == a.sin_addr.s_addr, "accept from 127.0.0.1");
    static char out[8000], in[8000];
    for (int i = 0; i < (int)sizeof out; i++)
        out[i] = (char)(i * 7);
    int total = 0;
    for (int round = 0; round < 5 && failures == 0; round++) {
        SOCKET to = round % 2 ? c : s, at = round % 2 ? s : c;
        CHECK(send(to, out, sizeof out, 0) == sizeof out, "send on loopback");
        int have = 0, n;
        while (have < (int)sizeof in && (n = recv(at, in + have, sizeof in - have, 0)) > 0)
            have += n;
        CHECK(have == sizeof in && memcmp(in, out, sizeof in) == 0, "bytes over loopback");
        total += have;
    }
    closesocket(c);
    CHECK(recv(s, in, sizeof in, 0) == 0, "end of the loopback connection");
    closesocket(s);
    closesocket(l);
    a.sin_port = htons(7);
    c = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    CHECK(connect(c, (SOCKADDR *)&a, sizeof a) == SOCKET_ERROR && WSAGetLastError() == WSAECONNREFUSED,
          "a network service is not on loopback");
    closesocket(c);
    if (failures == 0)
        printf("wsserver.exe: %d bytes over 127.0.0.1\n", total);
}

static void conn_close(struct conn *c)
{
    shutdown(c->s, SD_SEND);
    closesocket(c->s);
    WSACloseEvent(c->ev);
    free(c->buf);
    c->s = INVALID_SOCKET;
}

/* Sends what is waiting, in two buffers; stops when it would block. */
static int flush(struct conn *c)
{
    while (c->have > 0) {
        WSABUF b[2];
        int half = c->have / 2;
        b[0].buf = c->buf;
        b[0].len = half;
        b[1].buf = c->buf + half;
        b[1].len = c->have - half;
        DWORD sent = 0;
        if (WSASend(c->s, b, 2, &sent, 0, NULL, NULL) == SOCKET_ERROR) {
            if (WSAGetLastError() == WSAEWOULDBLOCK)
                return 0;
            return -1;
        }
        memmove(c->buf, c->buf + sent, c->have - sent);
        c->have -= sent;
    }
    return 0;
}

/* Reads what is there, in two buffers. */
static int drain(struct conn *c)
{
    for (;;) {
        int room = CONN_BUF - c->have;
        if (room == 0)
            return 0;
        WSABUF b[2];
        b[0].buf = c->buf + c->have;
        b[0].len = room > 1000 ? 1000 : room;
        b[1].buf = c->buf + c->have + b[0].len;
        b[1].len = room - b[0].len;
        DWORD got = 0, flags = 0;
        if (WSARecv(c->s, b, 2, &got, &flags, NULL, NULL) == SOCKET_ERROR)
            return WSAGetLastError() == WSAEWOULDBLOCK ? 0 : -1;
        if (got == 0) {
            c->peer_closed = 1;
            return 0;
        }
        c->have += got;
        c->total += got;
    }
}

static int serve(void)
{
    SOCKET l = WSASocketW(AF_INET6, SOCK_STREAM, IPPROTO_TCP, NULL, 0, WSA_FLAG_OVERLAPPED);
    CHECK(l != INVALID_SOCKET, "WSASocketW");
    DWORD v6only = 1;
    int len = sizeof v6only;
    CHECK(getsockopt(l, IPPROTO_IPV6, IPV6_V6ONLY, (char *)&v6only, &len) == 0 && v6only == 1,
          "IPv6 sockets are IPv6-only at first");
    v6only = 0;
    CHECK(setsockopt(l, IPPROTO_IPV6, IPV6_V6ONLY, (char *)&v6only, sizeof v6only) == 0, "IPV6_V6ONLY off");
    SOCKADDR_IN6 any;
    memset(&any, 0, sizeof any);
    any.sin6_family = AF_INET6;
    any.sin6_addr = in6addr_any;
    any.sin6_port = htons(PORT);
    CHECK(bind(l, (SOCKADDR *)&any, sizeof any) == 0, "bind [::]:7007");
    CHECK(listen(l, SOMAXCONN) == 0, "listen");
    WSAEVENT lev = WSACreateEvent();
    CHECK(WSAEventSelect(l, lev, FD_ACCEPT | FD_CLOSE) == 0, "WSAEventSelect on the listener");
    /* The listener is non-blocking now. */
    CHECK(accept(l, NULL, NULL) == INVALID_SOCKET && WSAGetLastError() == WSAEWOULDBLOCK,
          "accept would block");
    printf("wsserver.exe: echo server listening on port %d\n", PORT);

    struct conn conns[MAX_CONNS];
    for (int i = 0; i < MAX_CONNS; i++)
        conns[i].s = INVALID_SOCKET;
    int served = 0, mapped = 0;
    long bytes = 0;
    DWORD start = GetTickCount();
    while (served < WANTED && GetTickCount() - start < 600000) {
        WSAEVENT evs[1 + MAX_CONNS];
        int who[1 + MAX_CONNS];
        int n = 0;
        evs[n] = lev;
        who[n++] = -1;
        for (int i = 0; i < MAX_CONNS; i++) {
            if (conns[i].s != INVALID_SOCKET) {
                evs[n] = conns[i].ev;
                who[n++] = i;
            }
        }
        DWORD r = WSAWaitForMultipleEvents(n, evs, FALSE, 1000, FALSE);
        if (r == WSA_WAIT_TIMEOUT)
            continue;
        if (r == WSA_WAIT_FAILED) {
            CHECK(0, "WSAWaitForMultipleEvents");
            break;
        }
        /* Look at every socket: several may be ready. */
        for (int k = 0; k < n; k++) {
            WSANETWORKEVENTS ne;
            if (who[k] < 0) {
                if (WSAEnumNetworkEvents(l, lev, &ne) != 0 || !(ne.lNetworkEvents & FD_ACCEPT))
                    continue;
                for (;;) {
                    SOCKADDR_IN6 from;
                    int flen = sizeof from;
                    SOCKET s = accept(l, (SOCKADDR *)&from, &flen);
                    if (s == INVALID_SOCKET)
                        break;
                    if (IN6_IS_ADDR_V4MAPPED(&from.sin6_addr))
                        mapped++;
                    int slot = -1;
                    for (int i = 0; i < MAX_CONNS; i++)
                        if (conns[i].s == INVALID_SOCKET) {
                            slot = i;
                            break;
                        }
                    if (slot < 0) {
                        closesocket(s);
                        continue;
                    }
                    struct conn *c = &conns[slot];
                    c->s = s;
                    c->ev = WSACreateEvent();
                    c->buf = malloc(CONN_BUF);
                    c->have = 0;
                    c->peer_closed = 0;
                    c->total = 0;
                    WSAEventSelect(s, c->ev, FD_READ | FD_WRITE | FD_CLOSE);
                }
                continue;
            }
            struct conn *c = &conns[who[k]];
            if (WSAEnumNetworkEvents(c->s, c->ev, &ne) != 0)
                continue;
            int bad = 0;
            if (ne.lNetworkEvents & (FD_READ | FD_CLOSE))
                bad |= drain(c);
            bad |= flush(c);
            if (ne.lNetworkEvents & FD_CLOSE)
                c->peer_closed = 1;
            if (bad) {
                CHECK(0, "a connection failed");
                conn_close(c);
            } else if (c->peer_closed && c->have == 0) {
                bytes += c->total;
                served++;
                conn_close(c);
            }
        }
    }
    closesocket(l);
    WSACloseEvent(lev);
    CHECK(served == WANTED, "three connections served");
    CHECK(mapped == served, "IPv4 peers seen as IPv4-mapped IPv6 addresses");
    printf("wsserver.exe: served %d connections, %ld bytes echoed, %d IPv4-mapped\n", served, bytes, mapped);
    return served == WANTED;
}

static void poll_checks(void)
{
    SOCKET u = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    SOCKET t = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    SOCKADDR_IN a;
    memset(&a, 0, sizeof a);
    a.sin_family = AF_INET;
    a.sin_port = htons(7008);
    CHECK(bind(t, (SOCKADDR *)&a, sizeof a) == 0 && listen(t, 1) == 0, "a second listener");
    WSAPOLLFD fds[3];
    fds[0].fd = u;
    fds[0].events = POLLRDNORM | POLLWRNORM;
    fds[1].fd = t;
    fds[1].events = POLLRDNORM;
    fds[2].fd = (SOCKET)0x7777;
    fds[2].events = POLLRDNORM;
    DWORD before = GetTickCount();
    int n = WSAPoll(fds, 3, 300);
    DWORD took = GetTickCount() - before;
    CHECK(n == 2, "WSAPoll: two entries ready");
    CHECK(fds[0].revents == POLLWRNORM, "WSAPoll: a UDP socket can be written, not read");
    CHECK(fds[1].revents == 0, "WSAPoll: nobody is connecting");
    CHECK(fds[2].revents == POLLNVAL, "WSAPoll: not a socket");
    CHECK(took < 300, "WSAPoll returns at once when something is ready");
    fds[0].events = POLLRDNORM;
    before = GetTickCount();
    n = WSAPoll(fds, 2, 300);
    took = GetTickCount() - before;
    CHECK(n == 0 && took >= 250, "WSAPoll waits for its time-out");
    closesocket(u);
    closesocket(t);
    printf("wsserver.exe: WSAPoll checks done\n");
}

int main(void)
{
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        printf("wsserver.exe: FAILED: WSAStartup\n");
        return 1;
    }
    /* Wait for the network (DHCP) like a service started at boot. */
    for (int i = 0; i < 60; i++) {
        ULONG size = 0;
        IP_ADAPTER_INFO info;
        size = sizeof info;
        if (GetAdaptersInfo(&info, &size) == NO_ERROR && strcmp(info.IpAddressList.IpAddress.String, "0.0.0.0"))
            break;
        Sleep(500);
    }
    adapter_checks();
    loopback_checks();
    serve();
    poll_checks();
    WSACleanup();
    if (failures) {
        printf("wsserver.exe: %d check(s) FAILED\n", failures);
        return 1;
    }
    printf("wsserver.exe: All server checks passed\n");
    return 69;
}
