#define _GNU_SOURCE
// Open Console socket binder: bind-mounts a Unix socket from a path that
// unprivileged processes can alter into a root-created target, without ever
// following a symlink or opening a non-socket file.
#include <errno.h>
#include <fcntl.h>
#include <linux/openat2.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#ifndef SYS_openat2
#define SYS_openat2 437
#endif

int main(int argc, char **argv) {
    if (argc != 3) {
        fprintf(stderr, "usage: oc-socket-bind <source-socket> <target>\n");
        return 2;
    }
    const char *src = argv[1];
    const char *dst = argv[2];
    struct open_how how;
    memset(&how, 0, sizeof how);
    how.flags = O_PATH | O_NOFOLLOW | O_CLOEXEC;
    how.resolve = RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS;
    int fd = (int)syscall(SYS_openat2, AT_FDCWD, src, &how, sizeof how);
    if (fd < 0) {
        if (errno == ELOOP) {
            fprintf(stderr, "oc-socket-bind: %s: refusing symlink component\n", src);
        } else {
            fprintf(stderr, "oc-socket-bind: %s: %s\n", src, strerror(errno));
        }
        return 1;
    }
    struct stat st;
    if (fstat(fd, &st) < 0) {
        fprintf(stderr, "oc-socket-bind: fstat %s: %s\n", src, strerror(errno));
        close(fd);
        return 1;
    }
    if (!S_ISSOCK(st.st_mode)) {
        fprintf(stderr, "oc-socket-bind: %s: not a Unix socket\n", src);
        close(fd);
        return 1;
    }
    struct stat tst;
    if (lstat(dst, &tst) < 0) {
        fprintf(stderr, "oc-socket-bind: target %s: %s\n", dst, strerror(errno));
        close(fd);
        return 1;
    }
    if (S_ISLNK(tst.st_mode) || !S_ISREG(tst.st_mode)) {
        fprintf(stderr, "oc-socket-bind: target %s: not a regular placeholder file\n", dst);
        close(fd);
        return 1;
    }
    char procfd[64];
    snprintf(procfd, sizeof procfd, "/proc/self/fd/%d", fd);
    if (mount(procfd, dst, NULL, MS_BIND, NULL) < 0) {
        fprintf(stderr, "oc-socket-bind: bind %s -> %s: %s\n", src, dst, strerror(errno));
        close(fd);
        return 1;
    }
    close(fd);
    return 0;
}
