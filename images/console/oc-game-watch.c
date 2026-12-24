/* Long-lived per-console game watcher (T6b2).
 *
 * Runs in the container's root mount namespace (root of the slot user
 * namespace) and keeps one cheap view of the active profile's process tree.
 * The source-specific launch code leaves a small intent and rule in
 * /run/oc-ctl/game-request; the source-neutral core here applies that rule,
 * tracks the game processes, keeps /run/oc-ctl/game-state for status and
 * daemon restarts, and reports changes to ocd over the slot socket.
 */
#define _GNU_SOURCE
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#define CTL "/run/oc-ctl"
#define ACTIVE_FILE CTL "/active"
#define REQUEST_FILE CTL "/game-request"
#define ACK_FILE CTL "/game-ack"
#define STATE_FILE CTL "/game-state"
#define API_SOCK "/run/oc-api/ocd.sock"
#define MAX_PROCS 2048
#define MAX_TRACKED 2048

enum game_state { GS_NONE = 0, GS_OPENING, GS_RUNNING, GS_CLOSING };

struct proc_info {
    pid_t pid;
    pid_t ppid;
    unsigned long long start;
    char state;
    bool nested;
    bool active_profile;
    char *cmd;
    size_t cmd_len;
};

struct track {
    pid_t pid;
    unsigned long long start;
};

static volatile sig_atomic_t stop_requested = 0;

static void on_signal(int sig) {
    (void)sig;
    stop_requested = 1;
}

static long long now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (long long)ts.tv_sec * 1000LL + ts.tv_nsec / 1000000LL;
}

static void msleep(int ms) {
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (long)(ms % 1000) * 1000000L;
    nanosleep(&ts, NULL);
}

static bool read_file(const char *path, char *buf, size_t max) {
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    size_t used = 0;
    while (used + 1 < max) {
        ssize_t n = read(fd, buf + used, max - 1 - used);
        if (n < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (n == 0) break;
        used += (size_t)n;
    }
    close(fd);
    buf[used] = '\0';
    return true;
}

static bool write_atomic(const char *path, const char *text) {
    char tmp[256];
    snprintf(tmp, sizeof tmp, "%s.tmp", path);
    int fd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    if (fd < 0) return false;
    size_t len = strlen(text);
    size_t off = 0;
    while (off < len) {
        ssize_t n = write(fd, text + off, len - off);
        if (n < 0) {
            if (errno == EINTR) continue;
            close(fd);
            unlink(tmp);
            return false;
        }
        off += (size_t)n;
    }
    close(fd);
    if (rename(tmp, path) != 0) {
        unlink(tmp);
        return false;
    }
    return true;
}

static bool valid_id_token(const char *s) {
    if (!s || !*s || strlen(s) > 64) return false;
    for (const char *p = s; *p; p++) {
        if (!((*p >= 'a' && *p <= 'z') || (*p >= 'A' && *p <= 'Z') ||
              (*p >= '0' && *p <= '9') || *p == '.' || *p == '_' || *p == '-'))
            return false;
    }
    return true;
}

static bool valid_source_token(const char *s) {
    if (!s || !*s || strlen(s) > 32) return false;
    if (!(s[0] >= 'a' && s[0] <= 'z')) return false;
    for (const char *p = s; *p; p++) {
        if (!((*p >= 'a' && *p <= 'z') || (*p >= '0' && *p <= '9') || *p == '_' || *p == '-'))
            return false;
    }
    return true;
}

static bool read_active(pid_t *init_pid, unsigned long long *init_start) {
    char buf[512];
    if (!read_file(ACTIVE_FILE, buf, sizeof buf)) return false;
    char name[64] = {0};
    long init = 0;
    unsigned long long istart = 0, uns = 0, ustart = 0;
    if (sscanf(buf, "%63s %ld %llu %llu %llu", name, &init, &istart, &uns, &ustart) < 3)
        return false;
    if (init <= 1 || istart == 0) return false;
    *init_pid = (pid_t)init;
    *init_start = istart;
    return true;
}

static bool parse_stat(pid_t pid, char *state_out, pid_t *ppid_out, unsigned long long *start_out) {
    char path[64], buf[4096];
    snprintf(path, sizeof path, "/proc/%d/stat", (int)pid);
    if (!read_file(path, buf, sizeof buf)) return false;
    char *rp = strrchr(buf, ')');
    if (!rp || rp[1] != ' ') return false;
    char *p = rp + 2;
    char state = *p;
    if (state == 'Z' || state == 'X') return false;
    int tok = 0;
    pid_t ppid = 0;
    unsigned long long start = 0;
    while (*p) {
        while (*p == ' ') p++;
        if (!*p) break;
        tok++;
        char *next = p;
        while (*next && *next != ' ') next++;
        char save = *next;
        *next = '\0';
        if (tok == 2) ppid = (pid_t)strtol(p, NULL, 10);
        if (tok == 20) {
            start = strtoull(p, NULL, 10);
            *next = save;
            break;
        }
        *next = save;
        p = next;
    }
    if (tok < 20 || start == 0 || ppid <= 0) return false;
    *state_out = state;
    *ppid_out = ppid;
    *start_out = start;
    return true;
}

static bool is_nested(pid_t pid) {
    char path[64], buf[8192];
    snprintf(path, sizeof path, "/proc/%d/status", (int)pid);
    if (!read_file(path, buf, sizeof buf)) return false;
    char *line = strstr(buf, "\nNSpid:");
    if (!line) {
        if (strncmp(buf, "NSpid:", 6) == 0) line = buf;
        else return false;
    }
    char *p = strchr(line, ':');
    if (!p) return false;
    p++;
    int count = 0;
    while (*p && *p != '\n') {
        while (*p == ' ' || *p == '\t') p++;
        if (*p == '\n' || !*p) break;
        if (*p < '0' || *p > '9') break;
        while (*p >= '0' && *p <= '9') p++;
        count++;
    }
    return count >= 2;
}

static int find_proc(struct proc_info *procs, int n, pid_t pid) {
    for (int i = 0; i < n; i++) {
        if (procs[i].pid == pid) return i;
    }
    return -1;
}

static bool descends_from(struct proc_info *procs, int n, pid_t pid, pid_t root_pid,
                          unsigned long long root_start, int depth) {
    if (depth > 64) return false;
    int idx = find_proc(procs, n, pid);
    if (idx < 0) return false;
    if (procs[idx].pid == root_pid) {
        if (root_start == 0 || procs[idx].start == root_start) return true;
    }
    if (procs[idx].ppid <= 1 || procs[idx].ppid == procs[idx].pid) return false;
    return descends_from(procs, n, procs[idx].ppid, root_pid, root_start, depth + 1);
}

static int collect_processes(struct proc_info **out) {
    struct proc_info *procs = calloc(MAX_PROCS, sizeof(*procs));
    if (!procs) {
        *out = NULL;
        return 0;
    }
    int n = 0;
    DIR *d = opendir("/proc");
    if (!d) {
        *out = procs;
        return 0;
    }
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (ent->d_name[0] < '0' || ent->d_name[0] > '9') continue;
        pid_t pid = (pid_t)strtol(ent->d_name, NULL, 10);
        if (pid <= 1 || n >= MAX_PROCS) continue;
        char state = 0;
        pid_t ppid = 0;
        unsigned long long start = 0;
        if (!parse_stat(pid, &state, &ppid, &start)) continue;
        if (!is_nested(pid)) continue;
        procs[n].pid = pid;
        procs[n].ppid = ppid;
        procs[n].start = start;
        procs[n].state = state;
        procs[n].nested = true;
        procs[n].active_profile = false;
        procs[n].cmd = NULL;
        procs[n].cmd_len = 0;
        n++;
    }
    closedir(d);

    pid_t init_pid = 0;
    unsigned long long init_start = 0;
    if (read_active(&init_pid, &init_start)) {
        int init_idx = find_proc(procs, n, init_pid);
        if (init_idx >= 0 && procs[init_idx].start == init_start) {
            for (int i = 0; i < n; i++) {
                if (i == init_idx ||
                    descends_from(procs, n, procs[i].pid, init_pid, init_start, 0)) {
                    procs[i].active_profile = true;
                    char path[64];
                    snprintf(path, sizeof path, "/proc/%d/cmdline", (int)procs[i].pid);
                    int fd = open(path, O_RDONLY | O_CLOEXEC);
                    if (fd >= 0) {
                        char *cmd = calloc(1, 8192);
                        if (cmd) {
                            size_t used = 0;
                            while (used + 1 < 8192) {
                                ssize_t r = read(fd, cmd + used, 8191 - used);
                                if (r < 0) {
                                    if (errno == EINTR) continue;
                                    break;
                                }
                                if (r == 0) break;
                                used += (size_t)r;
                            }
                            procs[i].cmd = cmd;
                            procs[i].cmd_len = used;
                        }
                        close(fd);
                    }
                }
            }
        }
    }
    *out = procs;
    return n;
}

static void free_processes(struct proc_info *procs, int n) {
    if (!procs) return;
    for (int i = 0; i < n; i++) free(procs[i].cmd);
    free(procs);
}

static bool cmd_has_token(const char *cmd, size_t len, const char *want) {
    if (!cmd) return false;
    size_t wlen = strlen(want);
    size_t i = 0;
    while (i < len) {
        size_t start = i;
        while (i < len && cmd[i] != '\0') i++;
        size_t tlen = i - start;
        if (tlen == wlen && memcmp(cmd + start, want, wlen) == 0) return true;
        i++;
    }
    return false;
}

static bool cmd_token_basename(const char *cmd, size_t len, const char *want) {
    if (!cmd) return false;
    size_t wlen = strlen(want);
    size_t i = 0;
    while (i < len) {
        size_t start = i;
        while (i < len && cmd[i] != '\0') i++;
        size_t tlen = i - start;
        const char *base = cmd + start;
        size_t blen = tlen;
        for (size_t k = 0; k < tlen; k++) {
            if (cmd[start + k] == '/') {
                base = cmd + start + k + 1;
                blen = tlen - k - 1;
            }
        }
        if (blen == wlen && memcmp(base, want, wlen) == 0) return true;
        i++;
    }
    return false;
}

static bool cmd_is_launch_helper(const char *cmd, size_t len) {
    if (!cmd) return false;
    size_t i = 0;
    while (i < len) {
        size_t start = i;
        while (i < len && cmd[i] != '\0') i++;
        size_t tlen = i - start;
        if (tlen >= 28 && memcmp(cmd + start, "/usr/local/lib/oc-profile/", 27) == 0)
            return true;
        if (tlen >= 27 && memcmp(cmd + start, "/usr/local/bin/oc-profile", 25) == 0)
            return true;
        i++;
    }
    return false;
}

struct rule_spec {
    bool tree;
    int npats;
    char pats[4][96];
    bool has_alive;
    char alive[96];
};

static bool valid_rule_text(const char *rule) {
    if (!rule || !*rule || strlen(rule) > 200) return false;
    if (strcmp(rule, "tree") == 0) return true;
    if (strncmp(rule, "m:", 2) != 0) return false;
    for (const char *p = rule; *p; p++) {
        if (!((*p >= 'a' && *p <= 'z') || (*p >= 'A' && *p <= 'Z') ||
              (*p >= '0' && *p <= '9') || *p == '=' || *p == '.' || *p == '_' ||
              *p == '-' || *p == ':'))
            return false;
    }
    return true;
}

static bool parse_rule(const char *rule, struct rule_spec *spec) {
    memset(spec, 0, sizeof *spec);
    if (!valid_rule_text(rule)) {
        spec->tree = true;
        return true;
    }
    if (strcmp(rule, "tree") == 0) {
        spec->tree = true;
        return true;
    }
    char copy[256];
    snprintf(copy, sizeof copy, "%s", rule);
    char *save = NULL;
    char *tok = strtok_r(copy, ":", &save);
    if (!tok || strcmp(tok, "m") != 0) {
        spec->tree = true;
        return true;
    }
    bool in_alive = false;
    while ((tok = strtok_r(NULL, ":", &save)) != NULL) {
        if (!in_alive && strcmp(tok, "a") == 0) {
            in_alive = true;
            continue;
        }
        if (in_alive) {
            if (!spec->has_alive && strlen(tok) < sizeof spec->alive) {
                strcpy(spec->alive, tok);
                spec->has_alive = true;
            }
            continue;
        }
        if (spec->npats < 4 && strlen(tok) < sizeof spec->pats[0]) {
            strcpy(spec->pats[spec->npats], tok);
            spec->npats++;
        }
    }
    if (spec->npats == 0) spec->tree = true;
    return true;
}

static bool proc_matches_rule(const struct proc_info *p, const struct rule_spec *spec) {
    if (!p->cmd || !p->active_profile || spec->tree || spec->npats == 0) return false;
    if (!cmd_token_basename(p->cmd, p->cmd_len, spec->pats[0])) return false;
    for (int i = 1; i < spec->npats; i++) {
        if (!cmd_has_token(p->cmd, p->cmd_len, spec->pats[i])) return false;
    }
    return true;
}

static bool source_alive(struct proc_info *procs, int n, const struct rule_spec *spec) {
    if (!spec->has_alive) return true;
    for (int i = 0; i < n; i++) {
        if (!procs[i].active_profile || !procs[i].cmd) continue;
        if (cmd_has_token(procs[i].cmd, procs[i].cmd_len, spec->alive)) return true;
    }
    return false;
}

static int g_have_game = 0;
static char g_source[64];
static char g_id[128];
static char g_rule[256];
static struct rule_spec g_spec;
static enum game_state g_state = GS_NONE;
static int g_ever_running = 0;
static int g_closing_opening = 0;
static int g_closing_had_pids = 0;
static int g_close_timeout = 10;
static long long g_close_deadline = 0;
static long long g_last_term = 0;
static long long g_last_kill = 0;
static long long g_source_missing_since = 0;
static char g_close_ack_token[128] = "";
static char g_last_token[128] = "";
static struct track g_tracked[MAX_TRACKED];
static int g_ntracked = 0;
static struct track g_baseline[MAX_TRACKED];
static int g_nbaseline = 0;

static bool in_baseline(pid_t pid, unsigned long long start) {
    for (int i = 0; i < g_nbaseline; i++) {
        if (g_baseline[i].pid == pid && g_baseline[i].start == start) return true;
    }
    return false;
}

static bool in_tracked(pid_t pid, unsigned long long start) {
    for (int i = 0; i < g_ntracked; i++) {
        if (g_tracked[i].pid == pid && g_tracked[i].start == start) return true;
    }
    return false;
}


static const char *state_name(enum game_state state) {
    switch (state) {
        case GS_OPENING: return "opening";
        case GS_RUNNING: return "running";
        case GS_CLOSING: return "closing";
        default: return "none";
    }
}

static void write_state_file(void) {
    if (!g_have_game) {
        unlink(STATE_FILE);
        return;
    }
    char buf[512];
    snprintf(buf, sizeof buf, "source %s\nid %s\nstate %s\never %d\nrule %s\n",
             g_source, g_id, state_name(g_state), g_ever_running, g_rule);
    write_atomic(STATE_FILE, buf);
}

static void write_ack(const char *token, const char *status, const char *outcome) {
    char buf[256];
    snprintf(buf, sizeof buf, "%s %s %s\n", token, status, outcome ? outcome : "-");
    write_atomic(ACK_FILE, buf);
}

static void report_json(const char *body) {
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0) return;
    struct timeval tv;
    tv.tv_sec = 1;
    tv.tv_usec = 0;
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof addr);
    addr.sun_family = AF_UNIX;
    if (strlen(API_SOCK) >= sizeof addr.sun_path) {
        close(fd);
        return;
    }
    strcpy(addr.sun_path, API_SOCK);
    if (connect(fd, (struct sockaddr *)&addr, sizeof addr) != 0) {
        close(fd);
        return;
    }
    size_t blen = strlen(body);
    char req[2048];
    int rlen = snprintf(req, sizeof req,
                        "POST /session/game-state HTTP/1.1\r\nHost: ocd\r\n"
                        "Connection: close\r\nContent-Type: application/json\r\n"
                        "Content-Length: %zu\r\n\r\n%s",
                        blen, body);
    if (rlen > 0 && (size_t)rlen < sizeof req) {
        size_t off = 0;
        while (off < (size_t)rlen) {
            ssize_t w = send(fd, req + off, (size_t)rlen - off, MSG_NOSIGNAL);
            if (w < 0) {
                if (errno == EINTR) continue;
                break;
            }
            off += (size_t)w;
        }
        char resp[512];
        (void)recv(fd, resp, sizeof resp, 0);
    }
    close(fd);
}

static void report_state_change(void) {
    if (!g_have_game) return;
    char body[512];
    snprintf(body, sizeof body,
             "{\"state\":\"%s\",\"source\":\"%s\",\"id\":\"%s\"}",
             state_name(g_state), g_source, g_id);
    report_json(body);
}

static void report_ended(const char *reason, const char *message) {
    /* ocd derives "closed" from its own closing state; image reports only
     * the observed end (exited) or a source failure before the game ran. */
    if (strcmp(reason, "closed") == 0) reason = "exited";
    char body[512];
    if (message && *message) {
        snprintf(body, sizeof body,
                 "{\"state\":\"ended\",\"source\":\"%s\",\"id\":\"%s\",\"reason\":\"%s\",\"message\":\"%s\"}",
                 g_source, g_id, reason, message);
    } else {
        snprintf(body, sizeof body,
                 "{\"state\":\"ended\",\"source\":\"%s\",\"id\":\"%s\",\"reason\":\"%s\"}",
                 g_source, g_id, reason);
    }
    report_json(body);
}

static void reset_game(void) {
    g_have_game = 0;
    g_source[0] = '\0';
    g_id[0] = '\0';
    g_rule[0] = '\0';
    memset(&g_spec, 0, sizeof g_spec);
    g_spec.tree = true;
    g_state = GS_NONE;
    g_ever_running = 0;
    g_closing_opening = 0;
    g_closing_had_pids = 0;
    g_close_timeout = 10;
    g_close_deadline = 0;
    g_last_term = 0;
    g_last_kill = 0;
    g_source_missing_since = 0;
    g_close_ack_token[0] = '\0';
    g_ntracked = 0;
    g_nbaseline = 0;
    unlink(STATE_FILE);
}

static void end_game(const char *reason, const char *message) {
    if (!g_have_game) return;
    if (g_close_ack_token[0] && strcmp(reason, "closed") == 0) {
        write_ack(g_close_ack_token, "ok", "closed");
        g_close_ack_token[0] = '\0';
    }
    write_state_file();
    report_ended(reason, message);
    reset_game();
}

static void apply_signals(int sig, long long now) {
    for (int i = 0; i < g_ntracked; i++) {
        char st = 0;
        pid_t ppid = 0;
        unsigned long long start = 0;
        if (!parse_stat(g_tracked[i].pid, &st, &ppid, &start)) continue;
        if (start != g_tracked[i].start) continue;
        (void)kill(g_tracked[i].pid, sig);
    }
    if (sig == SIGTERM) g_last_term = now;
    if (sig == SIGKILL) g_last_kill = now;
}

static void compute_game_pids(struct proc_info *procs, int n) {
    struct track next[MAX_TRACKED];
    int next_n = 0;
    if (!g_have_game) {
        g_ntracked = 0;
        return;
    }
    if (!g_spec.tree) {
        struct proc_info *roots[512];
        int roots_n = 0;
        for (int i = 0; i < n && roots_n < 512; i++) {
            if (proc_matches_rule(&procs[i], &g_spec)) roots[roots_n++] = &procs[i];
        }
        for (int i = 0; i < n && next_n < MAX_TRACKED; i++) {
            if (!procs[i].active_profile) continue;
            bool included = false;
            for (int r = 0; r < roots_n && !included; r++) {
                if (procs[i].pid == roots[r]->pid ||
                    descends_from(procs, n, procs[i].pid, roots[r]->pid, roots[r]->start, 0))
                    included = true;
            }
            if (!included && in_tracked(procs[i].pid, procs[i].start)) included = true;
            if (!included) {
                for (int t = 0; t < g_ntracked && !included; t++) {
                    if (descends_from(procs, n, procs[i].pid, g_tracked[t].pid,
                                      g_tracked[t].start, 0))
                        included = true;
                }
            }
            if (included) {
                next[next_n].pid = procs[i].pid;
                next[next_n].start = procs[i].start;
                next_n++;
            }
        }
    } else {
        for (int i = 0; i < n && next_n < MAX_TRACKED; i++) {
            if (!procs[i].active_profile) continue;
            if (cmd_is_launch_helper(procs[i].cmd, procs[i].cmd_len)) continue;
            if (in_baseline(procs[i].pid, procs[i].start)) {
                continue;
            }
            bool included = true;
            if (!included) continue;
            next[next_n].pid = procs[i].pid;
            next[next_n].start = procs[i].start;
            next_n++;
        }
        /* Keep previously tracked processes alive even if a new process
         * appeared after the baseline was taken; all descendants of them are
         * already new PIDs and included above. */
        for (int t = 0; t < g_ntracked; t++) {
            bool present = false;
            for (int k = 0; k < next_n; k++) {
                if (next[k].pid == g_tracked[t].pid && next[k].start == g_tracked[t].start) {
                    present = true;
                    break;
                }
            }
            if (present) continue;
            bool alive = false;
            for (int i = 0; i < n; i++) {
                if (procs[i].pid == g_tracked[t].pid && procs[i].start == g_tracked[t].start) {
                    alive = true;
                    break;
                }
            }
            if (alive && next_n < MAX_TRACKED && !in_baseline(g_tracked[t].pid, g_tracked[t].start)) {
                next[next_n++] = g_tracked[t];
            }
        }
    }
    g_ntracked = next_n;
    for (int i = 0; i < next_n; i++) g_tracked[i] = next[i];
}

static void snapshot_baseline(void) {
    g_nbaseline = 0;
    struct proc_info *procs = NULL;
    int n = collect_processes(&procs);
    for (int i = 0; i < n && g_nbaseline < MAX_TRACKED; i++) {
        if (!procs[i].active_profile) continue;
        g_baseline[g_nbaseline].pid = procs[i].pid;
        g_baseline[g_nbaseline].start = procs[i].start;
        g_nbaseline++;
    }
    free_processes(procs, n);
}

static void load_state_file(void) {
    char buf[2048];
    if (!read_file(STATE_FILE, buf, sizeof buf)) return;
    char *save = NULL;
    char *line = strtok_r(buf, "\n", &save);
    while (line) {
        char key[32] = {0}, value[256] = {0};
        if (sscanf(line, "%31s %127s", key, value) == 2) {
            if (strcmp(key, "source") == 0 && valid_source_token(value)) {
                strcpy(g_source, value);
                g_have_game = 1;
            } else if (strcmp(key, "id") == 0 && valid_id_token(value)) {
                strcpy(g_id, value);
            } else if (strcmp(key, "state") == 0) {
                if (strcmp(value, "opening") == 0) g_state = GS_OPENING;
                else if (strcmp(value, "running") == 0) g_state = GS_RUNNING;
                else if (strcmp(value, "closing") == 0) g_state = GS_CLOSING;
            } else if (strcmp(key, "ever") == 0) {
                g_ever_running = atoi(value) ? 1 : 0;
            } else if (strcmp(key, "rule") == 0) {
                if (valid_rule_text(value)) strcpy(g_rule, value);
            }
        }
        line = strtok_r(NULL, "\n", &save);
    }
    if (!g_have_game || !g_source[0] || !g_id[0]) {
        reset_game();
        return;
    }
    if (!g_rule[0]) strcpy(g_rule, "tree");
    parse_rule(g_rule, &g_spec);
    if (g_state == GS_NONE) g_state = GS_OPENING;
    if (g_state == GS_CLOSING) g_close_deadline = now_ms() + (long long)g_close_timeout * 1000;
}

static void handle_request(const char *line) {
    char token[128], action[32], source[64], id[128], rule[256], cancel[32];
    int timeout = 10;
    int fields = sscanf(line, "%127s %31s %63s %127s %255s %d %31s",
                        token, action, source, id, rule, &timeout, cancel);
    if (fields < 2) return;
    if (strlen(token) > 120) return;
    if (strcmp(token, g_last_token) == 0) return;
    strcpy(g_last_token, token);
    if (timeout < 0 || timeout > 3600) timeout = 10;

    if (strcmp(action, "launch") == 0) {
        if (fields < 5 || !valid_source_token(source) || !valid_id_token(id)) {
            write_ack(token, "error", "invalid");
            return;
        }
        if (!valid_rule_text(rule)) strcpy(rule, "tree");
        parse_rule(rule, &g_spec);
        if (g_have_game) {
            if (strcmp(g_source, source) == 0 && strcmp(g_id, id) == 0)
                write_ack(token, "ok", "-");
            else
                write_ack(token, "busy", "-");
            return;
        }
        snapshot_baseline();
        g_have_game = 1;
        strcpy(g_source, source);
        strcpy(g_id, id);
        strcpy(g_rule, rule);
        g_state = GS_OPENING;
        g_ever_running = 0;
        g_closing_opening = 0;
        g_closing_had_pids = 0;
        g_close_timeout = timeout;
        g_close_deadline = 0;
        g_source_missing_since = 0;
        g_ntracked = 0;
        write_state_file();
        report_state_change();
        write_ack(token, "ok", "-");
        return;
    }

    if (strcmp(action, "clear") == 0 || strcmp(action, "abort") == 0) {
        reset_game();
        write_ack(token, "ok", "-");
        return;
    }

    if (strcmp(action, "close") == 0) {
        if (fields < 7 || !valid_source_token(source) || !valid_id_token(id)) {
            write_ack(token, "error", "invalid");
            return;
        }
        if (!g_have_game || strcmp(g_source, source) != 0 || strcmp(g_id, id) != 0) {
            write_ack(token, "no_game", "-");
            return;
        }
        char ack_token[128];
        strcpy(ack_token, token);
        if (strcmp(cancel, "cancelled") == 0) {
            strcpy(g_close_ack_token, ack_token);
            end_game("closed", NULL);
            return;
        }
        if (g_state == GS_OPENING) {
            g_state = GS_CLOSING;
            g_closing_opening = 1;
            g_closing_had_pids = 0;
            g_close_timeout = timeout;
            g_close_deadline = 0;
            write_state_file();
            report_state_change();
            write_ack(token, "ok", "cancel_requested");
            return;
        }
        if (g_state == GS_RUNNING) {
            g_state = GS_CLOSING;
            g_close_timeout = timeout;
            g_close_deadline = now_ms() + (long long)g_close_timeout * 1000;
            g_closing_opening = 0;
            g_closing_had_pids = 1;
            strcpy(g_close_ack_token, ack_token);
            write_state_file();
            report_state_change();
            apply_signals(SIGTERM, now_ms());
            return;
        }
        if (g_state == GS_CLOSING) {
            if (g_closing_opening && g_ntracked == 0) {
                write_ack(token, "ok", "cancel_requested");
            } else {
                strcpy(g_close_ack_token, ack_token);
                g_close_timeout = timeout;
                if (g_close_deadline == 0)
                    g_close_deadline = now_ms() + (long long)g_close_timeout * 1000;
            }
            return;
        }
        write_ack(token, "ok", "closed");
        return;
    }
    write_ack(token, "error", "unknown_action");
}

static void process_requests(void) {
    char buf[1024];
    if (!read_file(REQUEST_FILE, buf, sizeof buf)) return;
    char *nl = strchr(buf, '\n');
    if (nl) *nl = '\0';
    handle_request(buf);
}

static void scan_once(void) {
    struct proc_info *procs = NULL;
    int n = collect_processes(&procs);
    compute_game_pids(procs, n);
    long long now = now_ms();

    if (!g_have_game) {
        free_processes(procs, n);
        return;
    }

    if (g_state == GS_OPENING) {
        if (g_ntracked > 0) {
            g_state = GS_RUNNING;
            g_ever_running = 1;
            g_source_missing_since = 0;
            write_state_file();
            report_state_change();
        } else if (!g_spec.tree && !source_alive(procs, n, &g_spec)) {
            if (g_source_missing_since == 0) g_source_missing_since = now;
            else if (now - g_source_missing_since >= 1500) {
                free_processes(procs, n);
                end_game("failed", "the source ended before the game started");
                return;
            }
        } else {
            g_source_missing_since = 0;
        }
    } else if (g_state == GS_RUNNING) {
        if (g_ntracked == 0) {
            free_processes(procs, n);
            end_game("exited", NULL);
            return;
        }
    } else if (g_state == GS_CLOSING) {
        if (g_ntracked > 0) {
            if (g_closing_opening) {
                g_closing_opening = 0;
                g_closing_had_pids = 1;
                g_close_deadline = now + (long long)g_close_timeout * 1000;
            }
            if (g_close_deadline == 0)
                g_close_deadline = now + (long long)g_close_timeout * 1000;
            if (now < g_close_deadline) {
                if (now - g_last_term >= 1000) apply_signals(SIGTERM, now);
            } else {
                if (now - g_last_kill >= 500) apply_signals(SIGKILL, now);
            }
        } else if (g_closing_had_pids) {
            free_processes(procs, n);
            end_game("closed", NULL);
            return;
        } else if (g_closing_opening) {
            if (!g_spec.tree && !source_alive(procs, n, &g_spec)) {
                if (g_source_missing_since == 0) g_source_missing_since = now;
                else if (now - g_source_missing_since >= 1500) {
                    free_processes(procs, n);
                    end_game("failed", "the source ended before the game started");
                    return;
                }
            } else {
                g_source_missing_since = 0;
            }
        } else {
            free_processes(procs, n);
            end_game("closed", NULL);
            return;
        }
    }
    free_processes(procs, n);
}

int main(void) {
    signal(SIGTERM, on_signal);
    signal(SIGINT, on_signal);
    signal(SIGPIPE, SIG_IGN);
    load_state_file();
    while (!stop_requested) {
        process_requests();
        scan_once();
        msleep(g_have_game ? 150 : 250);
    }
    return 0;
}
