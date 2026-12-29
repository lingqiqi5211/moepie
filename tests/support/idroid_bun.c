// iDroid 1a7bdada replaces the process image without a host exec. Its
// close_exec_pipes handles pipes and FSEvents, but not ordinary TCP sockets.
// Apply the missing close-on-exec action in the child, before starting Bun.
#include <arpa/inet.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/socket.h>
#include <unistd.h>

static int close_loopback_sockets(void) {
    // Same descriptor range as the guest's POSIX_SPAWN_CLOEXEC_DEFAULT.
    for (int fd = 3; fd < 1024; ++fd) {
        int flags = fcntl(fd, F_GETFD);
        if (flags < 0 || !(flags & FD_CLOEXEC))
            continue;
        struct sockaddr_in addr = {0};
        socklen_t len = sizeof(addr);
        if (getsockname(fd, (struct sockaddr *)&addr, &len) != 0 ||
            len != sizeof(addr) || addr.sin_family != AF_INET ||
            addr.sin_addr.s_addr != htonl(INADDR_LOOPBACK))
            continue;
        int type = 0;
        len = sizeof(type);
        if (getsockopt(fd, SOL_SOCKET, SO_TYPE, &type, &len) != 0)
            return -1;
        if (type == SOCK_STREAM && close(fd) != 0)
            return -1;
    }
    return 0;
}

int main(int argc, char **argv) {
    (void)argc;
    if (close_loopback_sockets() != 0) {
        perror("iDroid: closing inherited TCP sockets");
        return 1;
    }
    argv[0] = "bun";
    execvp(argv[0], argv);
    perror("iDroid: starting Bun");
    return 1;
}
