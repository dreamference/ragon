// Process-local network for the launcher's test of a closed model port (glibc): the cluster's port
// 443 is the test's own door, and `fixture.local`, `ragon.local` and `secondary.local` are this machine.
// So is 192.0.2.1, an address that does not say so itself, as a loopback one does.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dlfcn.h>
#include <netdb.h>
#include <netinet/in.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>

int getaddrinfo(const char *name, const char *service, const struct addrinfo *hints,
                struct addrinfo **result) {
    if (name && (strcmp(name, "fixture.local") == 0 || strcmp(name, "ragon.local") == 0 ||
                 strcmp(name, "secondary.local") == 0)) {
        name = "127.0.0.1";
    }
    // Never pass a hostname to the system resolver.
    struct addrinfo numeric = hints ? *hints : (struct addrinfo){0};
    numeric.ai_flags |= AI_NUMERICHOST;
    int (*resolve)(const char *, const char *, const struct addrinfo *, struct addrinfo **) =
        dlsym(RTLD_NEXT, "getaddrinfo");
    return resolve(name, service, &numeric, result);
}

int connect(int fd, const struct sockaddr *address, socklen_t length) {
    int (*real)(int, const struct sockaddr *, socklen_t) = dlsym(RTLD_NEXT, "connect");
    const char *door = getenv("RAGON_TEST_DOOR_PORT");
    struct sockaddr_storage moved;
    if (door && length <= sizeof moved) {
        memcpy(&moved, address, length);
        struct sockaddr_in *four = (struct sockaddr_in *)&moved;
        struct sockaddr_in6 *six = (struct sockaddr_in6 *)&moved;
        if (address->sa_family == AF_INET && four->sin_port == htons(443)) {
            four->sin_port = htons(atoi(door));
        } else if (address->sa_family == AF_INET6 && six->sin6_port == htons(443)) {
            six->sin6_port = htons(atoi(door));
        }
        if (address->sa_family == AF_INET && four->sin_addr.s_addr == inet_addr("192.0.2.1")) {
            four->sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        }
        address = (const struct sockaddr *)&moved;
    }
    return real(fd, address, length);
}
