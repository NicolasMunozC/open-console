#define _GNU_SOURCE
// Open Console PID identity helper: checks and signals a process by pidfd plus
// /proc starttime, so a recycled PID is never mistaken for the profile init.
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

#ifndef SYS_pidfd_open
#define SYS_pidfd_open 434
#endif
#ifndef SYS_pidfd_send_signal
#define SYS_pidfd_send_signal 424
#endif

struct proc_info {
    char state;
    unsigned long long starttime;
};

static int read_proc_info(long pid, struct proc_info *out) {
    char path[64];
    snprintf(path, sizeof path, "/proc/%ld/stat", pid);
    FILE *f = fopen(path, "r");
    if (!f) return -1;
    char buf[4096];
    size_t n = fread(buf, 1, sizeof buf - 1, f);
    fclose(f);
    if (n == 0) return -1;
    buf[n] = '\0';
    char *rp = strrchr(buf, ')');
    if (!rp || rp[1] != ' ') return -1;
    char *p = rp + 2;
    char *end = NULL;
    /* token 1 is state, token 20 is starttime */
    char state_tok[8] = {0};
    unsigned long long start = 0;
    int tok = 0;
    while (*p) {
        while (*p == ' ') p++;
        if (!*p) break;
        tok++;
        char *next = p;
        while (*next && *next != ' ') next++;
        if (tok == 1) {
            size_t len = (size_t)(next - p);
            if (len >= sizeof state_tok) len = sizeof state_tok - 1;
            memcpy(state_tok, p, len);
            state_tok[len] = '\0';
        } else if (tok == 20) {
            errno = 0;
            start = strtoull(p, &end, 10);
            if (errno || end == p) return -1;
            break;
        }
        p = next;
    }
    if (tok < 20 || state_tok[0] == '\0') return -1;
    out->state = state_tok[0];
    out->starttime = start;
    return 0;
}

static int parse_ull(const char *s, unsigned long long *v) {
    if (!s || !*s) return -1;
    char *end = NULL;
    errno = 0;
    unsigned long long x = strtoull(s, &end, 10);
    if (errno || !end || *end != '\0') return -1;
    *v = x;
    return 0;
}

static int parse_pid(const char *s, long *pid) {
    unsigned long long v;
    if (parse_ull(s, &v) < 0 || v == 0 || v > 4194304) return -1;
    *pid = (long)v;
    return 0;
}

static int sig_from_name(const char *s) {
    if (!strcmp(s, "KILL") || !strcmp(s, "9")) return SIGKILL;
    if (!strcmp(s, "TERM") || !strcmp(s, "15")) return SIGTERM;
    if (!strcmp(s, "INT") || !strcmp(s, "2")) return SIGINT;
    return -1;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: oc-pid alive <pid> <starttime> | oc-pid signal <SIG> <pid> <starttime>\n");
        return 2;
    }
    if (!strcmp(argv[1], "alive") && argc == 4) {
        long pid;
        unsigned long long want;
        if (parse_pid(argv[2], &pid) < 0 || parse_ull(argv[3], &want) < 0) return 2;
        struct proc_info pi;
        if (read_proc_info(pid, &pi) < 0) return 1;
        if (pi.state == 'Z' || pi.starttime != want) return 1;
        return 0;
    }
    if (!strcmp(argv[1], "signal") && argc == 5) {
        int sig = sig_from_name(argv[2]);
        long pid;
        unsigned long long want;
        if (sig < 0 || parse_pid(argv[3], &pid) < 0 || parse_ull(argv[4], &want) < 0) return 2;
        long pidfd = syscall(SYS_pidfd_open, pid, 0);
        if (pidfd < 0) {
            fprintf(stderr, "oc-pid: pid %ld: %s\n", pid, strerror(errno));
            return 1;
        }
        struct proc_info pi;
        if (read_proc_info(pid, &pi) < 0 || pi.starttime != want) {
            fprintf(stderr, "oc-pid: pid %ld identity mismatch (expected starttime %llu)\n", pid, want);
            close((int)pidfd);
            return 3;
        }
        int r = (int)syscall(SYS_pidfd_send_signal, pidfd, sig, NULL, 0);
        int e = errno;
        close((int)pidfd);
        if (r < 0) {
            if (e != ESRCH) fprintf(stderr, "oc-pid: signal pid %ld: %s\n", pid, strerror(e));
            return 1;
        }
        return 0;
    }
    fprintf(stderr, "usage: oc-pid alive <pid> <starttime> | oc-pid signal <SIG> <pid> <starttime>\n");
    return 2;
}
