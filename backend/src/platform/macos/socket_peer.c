#include <arpa/inet.h>
#include <errno.h>
#include <libproc.h>
#include <limits.h>
#include <stdlib.h>
#include <sys/proc_info.h>

// 在受管进程中匹配已建立的回环 TCP 四元组。监听端口相同不足以证明对端身份。
int wayloom_has_tcp_peer(int pid, uint16_t local, uint16_t remote) {
    int size = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, NULL, 0);
    if (size <= 0) {
        return -(errno ? errno : ESRCH);
    }
    const int spare = 32 * sizeof(struct proc_fdinfo);
    if (size > INT_MAX - spare) {
        return -EOVERFLOW;
    }
    size += spare;
    struct proc_fdinfo *fds = malloc(size);
    if (fds == NULL) {
        return -ENOMEM;
    }
    int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, size);
    int result = bytes <= 0 ? -(errno ? errno : ESRCH) : 0;
    for (int i = bytes / (int)sizeof(*fds) - 1; i >= 0; --i) {
        if (fds[i].proc_fdtype != PROX_FDTYPE_SOCKET) {
            continue;
        }
        struct socket_fdinfo fd;
        int length = proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDSOCKETINFO, &fd, sizeof(fd));
        if (length != sizeof(fd) || fd.psi.soi_family != AF_INET || fd.psi.soi_kind != SOCKINFO_TCP) {
            continue;
        }
        const struct tcp_sockinfo *tcp = &fd.psi.soi_proto.pri_tcp;
        if (tcp->tcpsi_state != TSI_S_ESTABLISHED) {
            continue;
        }
        const struct in_sockinfo *info = &tcp->tcpsi_ini;
        if (info->insi_lport == htons(local) && info->insi_fport == htons(remote) &&
            info->insi_laddr.ina_46.i46a_addr4.s_addr == htonl(INADDR_LOOPBACK) &&
            info->insi_faddr.ina_46.i46a_addr4.s_addr == htonl(INADDR_LOOPBACK)) {
            result = 1;
            break;
        }
    }
    free(fds);
    return result;
}
