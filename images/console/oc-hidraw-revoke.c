// Revoke an already-open hidraw fd inside a profile process. The broker reads
// the profile pid's fd table, duplicates the fd with pidfd_getfd and calls
// HIDIOCREVOKE on the shared open file description, so the profile's own fd
// returns ENODEV on read/ioctl from then on. Never used for event nodes
// (EVIOCGRAB covers evdev) and never touches non-character fds.
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#ifndef SYS_pidfd_open
#define SYS_pidfd_open 434
#endif
#ifndef SYS_pidfd_getfd
#define SYS_pidfd_getfd 438
#endif
#ifndef HIDIOCREVOKE
#define HIDIOCREVOKE _IOW('H', 0x0D, int)
#endif

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    char *end = NULL;
    long pid = strtol(argv[1], &end, 10);
    if (!end || *end || pid <= 1) return 2;
    end = NULL;
    long fdno = strtol(argv[2], &end, 10);
    if (!end || *end || fdno < 0 || fdno > 4096) return 2;
    int pidfd = (int)syscall(SYS_pidfd_open, pid, 0);
    if (pidfd < 0) return 1;
    int fd = (int)syscall(SYS_pidfd_getfd, pidfd, (int)fdno, 0);
    int err = errno;
    close(pidfd);
    if (fd < 0) return err == ENOENT ? 0 : 1;
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISCHR(st.st_mode)) {
        close(fd);
        return 1;
    }
    int rc = ioctl(fd, HIDIOCREVOKE, 0);
    close(fd);
    return rc == 0 ? 0 : 1;
}
