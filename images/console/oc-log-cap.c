// Open Console capped log sink.
//
// Copies stdin to <logfile> keeping the file at or below <max-bytes> at every
// instant. Each read(2) result is written immediately (no line buffering), so
// live lines appear at once and the last line survives EOF. When the cap would
// be exceeded the file is trimmed to about half the cap, starting at a line
// start when possible (otherwise the newest bytes are kept), before the new
// bytes are appended. Write errors do not disable logging: the process keeps
// draining stdin and retries on later data so the writer never blocks or gets
// SIGPIPE.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static void drain_stdin(void) {
    char buf[4096];
    for (;;) {
        ssize_t n = read(STDIN_FILENO, buf, sizeof buf);
        if (n > 0) continue;
        if (n < 0 && errno == EINTR) continue;
        break;
    }
}

static int write_all(int fd, const char *buf, size_t len) {
    size_t off = 0;
    while (off < len) {
        ssize_t w = write(fd, buf + off, len - off);
        if (w > 0) {
            off += (size_t)w;
            continue;
        }
        if (w < 0 && errno == EINTR) continue;
        return -1;
    }
    return 0;
}

static int pwrite_all(int fd, const char *buf, size_t len, off_t off) {
    size_t done = 0;
    while (done < len) {
        ssize_t w = pwrite(fd, buf + done, len - done, off + (off_t)done);
        if (w > 0) {
            done += (size_t)w;
            continue;
        }
        if (w < 0 && errno == EINTR) continue;
        return -1;
    }
    return 0;
}

static int find_nl_fd_fwd(int fd, off_t from, off_t end, off_t *pos) {
    char buf[4096];
    off_t at = from;
    while (at < end) {
        size_t want = (size_t)(end - at);
        if (want > sizeof buf) want = sizeof buf;
        ssize_t r = pread(fd, buf, want, at);
        if (r < 0) {
            if (errno == EINTR) continue;
            return 0;
        }
        if (r == 0) return 0;
        for (ssize_t i = 0; i < r; i++) {
            if (buf[i] == '\n') {
                *pos = at + i;
                return 1;
            }
        }
        at += r;
    }
    return 0;
}

static int find_nl_fd_bwd(int fd, off_t from, off_t end, off_t *pos) {
    char buf[4096];
    off_t at = end;
    while (at > from) {
        size_t want = (size_t)(at - from);
        if (want > sizeof buf) want = sizeof buf;
        off_t start = at - (off_t)want;
        ssize_t r = pread(fd, buf, want, start);
        if (r < 0) {
            if (errno == EINTR) continue;
            return 0;
        }
        if (r == 0) return 0;
        for (ssize_t i = r - 1; i >= 0; i--) {
            if (buf[i] == '\n') {
                *pos = start + i;
                return 1;
            }
        }
        at = start;
    }
    return 0;
}

static int find_nl_mem_fwd(const char *buf, size_t from, size_t end, size_t *pos) {
    for (size_t i = from; i < end; i++) {
        if (buf[i] == '\n') {
            *pos = i;
            return 1;
        }
    }
    return 0;
}

static int find_nl_mem_bwd(const char *buf, size_t from, size_t end, size_t *pos) {
    if (end > SIZE_MAX / 2) return 0;
    for (size_t i = end; i > from; i--) {
        if (buf[i - 1] == '\n') {
            *pos = i - 1;
            return 1;
        }
    }
    return 0;
}

static int move_suffix(int fd, off_t from, off_t len) {
    char buf[8192];
    off_t done = 0;
    while (done < len) {
        size_t want = (size_t)(len - done);
        if (want > sizeof buf) want = sizeof buf;
        ssize_t r = pread(fd, buf, want, from + done);
        if (r < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (r == 0) return -1;
        if (pwrite_all(fd, buf, (size_t)r, done) < 0) return -1;
        done += r;
    }
    return 0;
}

static void keep_newest(uint64_t want, uint64_t total, size_t n,
                        uint64_t *old_keep, size_t *new_skip) {
    if (want > total) want = total;
    if (want <= (uint64_t)n) {
        *old_keep = 0;
        *new_skip = (size_t)((uint64_t)n - want);
    } else {
        *old_keep = want - (uint64_t)n;
        *new_skip = 0;
    }
}

static int append_chunk(int wfd, int rfd, uint64_t cap,
                        const char *buf, size_t n) {
    if (n == 0) return 0;
    struct stat st;
    if (fstat(rfd, &st) < 0 || st.st_size < 0) return -1;
    uint64_t sz = (uint64_t)st.st_size;
    if (sz <= cap && n <= cap - sz) {
        return write_all(wfd, buf, n);
    }

    // The cap would be exceeded: keep a newest suffix of about half the cap
    // that starts at a line start, then append what remains of this read.
    uint64_t total = sz + (uint64_t)n;
    uint64_t keep_target = cap / 2;
    if (keep_target == 0) keep_target = 1;
    uint64_t cutoff = total > keep_target ? total - keep_target : 0;
    uint64_t old_keep = 0;
    size_t new_skip = n;
    off_t nl;

    if (cutoff < sz && find_nl_fd_fwd(rfd, (off_t)cutoff, (off_t)sz, &nl)) {
        old_keep = sz - (uint64_t)(nl + 1);
        new_skip = 0;
    } else {
        size_t from = 0;
        if (cutoff > sz) {
            uint64_t diff = cutoff - sz;
            from = diff < (uint64_t)n ? (size_t)diff : n;
        }
        size_t idx;
        if (find_nl_mem_fwd(buf, from, n, &idx)) {
            old_keep = 0;
            new_skip = idx + 1;
        } else {
            int found = 0;
            if (cutoff > sz) {
                uint64_t diff = cutoff - sz;
                size_t before = diff < (uint64_t)n ? (size_t)diff : n;
                if (find_nl_mem_bwd(buf, 0, before, &idx)) {
                    old_keep = 0;
                    new_skip = idx + 1;
                    found = 1;
                }
            }
            if (!found && cutoff > 0 && sz > 0) {
                off_t old_end = cutoff < sz ? (off_t)cutoff : (off_t)sz;
                if (old_end > 0 && find_nl_fd_bwd(rfd, 0, old_end, &nl)) {
                    old_keep = sz - (uint64_t)(nl + 1);
                    new_skip = 0;
                    found = 1;
                }
            }
            if (!found) {
                keep_newest(keep_target, total, n, &old_keep, &new_skip);
            }
        }
    }

    uint64_t new_keep = (uint64_t)n - (uint64_t)new_skip;
    if (old_keep + new_keep > cap) {
        keep_newest(keep_target, total, n, &old_keep, &new_skip);
        new_keep = (uint64_t)n - (uint64_t)new_skip;
    }
    if (old_keep > 0) {
        uint64_t old_start = sz - old_keep;
        if (old_start > 0 && move_suffix(rfd, (off_t)old_start, (off_t)old_keep) < 0)
            return -1;
    }
    if (ftruncate(rfd, (off_t)old_keep) < 0) return -1;
    if (new_keep > 0 && write_all(wfd, buf + new_skip, (size_t)new_keep) < 0)
        return -1;
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 3) {
        fprintf(stderr, "usage: oc-log-cap <logfile> <max-bytes>\n");
        return 2;
    }
    const char *log = argv[1];
    errno = 0;
    char *end = NULL;
    unsigned long long parsed = strtoull(argv[2], &end, 10);
    if (errno || !end || *end != '\0' || argv[2][0] == '\0' ||
        argv[2][0] == '-' || end == argv[2]) {
        fprintf(stderr, "oc-log-cap: invalid max '%s'\n", argv[2]);
        return 2;
    }
    uint64_t cap = (uint64_t)parsed;
    if (cap < 64) cap = 64;

    struct stat st;
    if (lstat(log, &st) == 0) {
        if (!S_ISREG(st.st_mode)) {
            fprintf(stderr, "oc-log-cap: refusing non-regular log %s\n", log);
            drain_stdin();
            return 0;
        }
    } else if (errno != ENOENT) {
        drain_stdin();
        return 0;
    }

    int wfd = open(log, O_WRONLY | O_CREAT | O_APPEND | O_NOFOLLOW | O_CLOEXEC, 0600);
    if (wfd < 0) {
        drain_stdin();
        return 0;
    }
    int rfd = open(log, O_RDWR | O_NOFOLLOW | O_CLOEXEC);
    if (rfd < 0 || fstat(rfd, &st) < 0 || !S_ISREG(st.st_mode)) {
        if (rfd >= 0) close(rfd);
        close(wfd);
        drain_stdin();
        return 0;
    }

    size_t bufsz = cap < 65536 ? (size_t)cap : 65536;
    if (bufsz < 1) bufsz = 1;
    char *buf = malloc(bufsz);
    if (!buf) {
        close(rfd);
        close(wfd);
        drain_stdin();
        return 1;
    }

    for (;;) {
        ssize_t n = read(STDIN_FILENO, buf, bufsz);
        if (n < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (n == 0) break;
        // A failed write (for example a full disk) must not disable logging
        // for good; keep draining and retry on the next data.
        (void)append_chunk(wfd, rfd, cap, buf, (size_t)n);
    }
    free(buf);
    close(rfd);
    close(wfd);
    return 0;
}
