/* Interpose only the selected real filesystem call in the private test directory. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <unistd.h>

static void hold_at(const char *gate)
{
    int previous_errno = errno;
    int fd = open(gate, O_RDONLY | O_CLOEXEC);
    if (fd >= 0) {
        char release;
        (void) read(fd, &release, 1);
        close(fd);
    }
    errno = previous_errno;
}

static void hold(const char *operation, const char *path)
{
    const char *selected = getenv("TELEMETRY_TEST_OPERATION");
    const char *target = getenv("TELEMETRY_TEST_PATH");
    const char *gate = getenv("TELEMETRY_TEST_GATE");
    if (!selected || !target || !gate || strcmp(selected, operation) != 0)
        return;

    size_t length = strlen(target);
    int match = strcmp(target, path) == 0;
    if (strcmp(operation, "write") == 0)
        match = strncmp(target, path, length) == 0 &&
                (strncmp(path + length, "/otlp/", 6) == 0 ||
                 strncmp(path + length, "/traces/", 8) == 0);
    if (!match)
        return;

    hold_at(gate);
}

ssize_t send(int fd, const void *buf, size_t count, int flags)
{
    ssize_t (*real)(int, const void *, size_t, int) = dlsym(RTLD_NEXT, "send");
    const char *gate = getenv("TELEMETRY_TEST_WATCHDOG_GATE");
    if (gate && count == sizeof("WATCHDOG=1") - 1 &&
            memcmp(buf, "WATCHDOG=1", count) == 0)
        hold_at(gate);
    return real(fd, buf, count, flags);
}

static void hold_write(int fd)
{
    const char *selected = getenv("TELEMETRY_TEST_OPERATION");
    if (!selected || strcmp(selected, "write") != 0)
        return;
    char link[64], path[1024];
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t length = readlink(link, path, sizeof path - 1);
    if (length >= 0) {
        path[length] = '\0';
        hold("write", path);
    }
}

ssize_t write(int fd, const void *buf, size_t count)
{
    ssize_t (*real)(int, const void *, size_t) = dlsym(RTLD_NEXT, "write");
    hold_write(fd);
    return real(fd, buf, count);
}

ssize_t writev(int fd, const struct iovec *iov, int count)
{
    ssize_t (*real)(int, const struct iovec *, int) = dlsym(RTLD_NEXT, "writev");
    hold_write(fd);
    return real(fd, iov, count);
}

int unlink(const char *path)
{
    int (*real)(const char *) = dlsym(RTLD_NEXT, "unlink");
    hold("unlink", path);
    return real(path);
}

int rename(const char *old_path, const char *new_path)
{
    int (*real)(const char *, const char *) = dlsym(RTLD_NEXT, "rename");
    hold("rename", new_path);
    return real(old_path, new_path);
}

int bind(int fd, const struct sockaddr *address, socklen_t length)
{
    int (*real)(int, const struct sockaddr *, socklen_t) = dlsym(RTLD_NEXT, "bind");
    if (address->sa_family == AF_UNIX) {
        const struct sockaddr_un *local = (const struct sockaddr_un *) address;
        if (local->sun_path[0] != '\0')
            hold("bind", local->sun_path);
    }
    return real(fd, address, length);
}
