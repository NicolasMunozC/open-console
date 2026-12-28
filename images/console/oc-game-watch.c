/* Long-lived per-console game watcher (T6b2).
 *
 * Runs in the container's root mount namespace (root of the slot user
 * namespace) and keeps one cheap view of the active profile's process tree.
 * The source-specific launch code leaves a small intent and rule in
 * /run/oc-ctl/game-request; the source-neutral core here applies that rule,
 * tracks the game processes, keeps /run/oc-ctl/game-state for status and
 * daemon restarts, and reports changes to ocd over the slot socket.
 *
 * One small state machine per game:
 *   opening -> running -> closing -> (removed)
 *   opening + cancel -> (removed for the player) + an on-disk guard that
 *   closes a late start without ever presenting it as running.
 * Processes are identified by (pid, start time) on disk too, so a watcher
 * restart continues exactly what it followed and a reused pid is not taken
 * for the old process.
 */
#define _GNU_SOURCE
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sched.h>
#include <sys/file.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <grp.h>
#include <time.h>
#include <unistd.h>

#define CTL "/run/oc-ctl"
#define ACTIVE_FILE CTL "/active"
#define REQUEST_FILE CTL "/game-request"
#define ACK_FILE CTL "/game-ack"
#define STATE_FILE CTL "/game-state"
#define GUARD_FILE CTL "/game-guard"
#define CLIENT_LOCK_FILE CTL "/client-stop.lock"
#define CLIENT_MARKER_FILE CTL "/client-shutdown.requested"
#define CLIENT_HOOK_FILE CTL "/test-client-close-timeout-ms"
#define API_SOCK "/run/oc-api/ocd.sock"
/* Bound from the steam -shutdown request until escalation (T11). Tests may
 * shorten it with the root-only file /run/oc-ctl/test-client-close-timeout-ms.
 * Layering: 60 s graceful + 6 s TERM/KILL escalation < oc-profile stop default
 * 70 s < lock wait 80 s < root stop outer 90 s < ocd limits. Keep these in
 * step with images/console/oc-profile and root-entrypoint.sh. */
#define CLIENT_CLOSE_TIMEOUT_SECS 60
#define CLIENT_REQUEST_TIMEOUT_SECS 5
#define CLIENT_TERM_GRACE_MS 1000
#define CLIENT_KILL_WAIT_MS 5000
/* Wait for an in-flight close-game (10 s game wait + 66 s client close) to
 * release the shared close lock before giving up. */
#define CLIENT_CLOSE_LOCK_WAIT_MS 80000
/* If the first -shutdown is lost (client alive, no sign of closing), ask once
 * more within the same close. While the client is still starting (no sign
 * that it is listening) keep repeating at this shorter bounded interval. */
#define CLIENT_RESEND_AFTER_MS 5000
#define CLIENT_START_RETRY_MS 1000
/* After a heard shutdown request, the client must stay absent this long before
 * the close declares it gone (a restarting client must not be left alive). */
#define CLIENT_CLOSE_CONFIRM_MS 1000
/* A source (or client) counts as gone only after it has been continuously
 * absent for this grace, so a start-up/re-exec gap is never mistaken for a
 * death. Tests shorten it with the root-only hook. */
#define SOURCE_GONE_GRACE_MS 5000
#define SOURCE_GONE_GRACE_HOOK CTL "/test-source-gone-grace-ms"
/* While the client is replacing its own files, an absence with no client
 * process at all is still finite, just longer than a normal start-up gap. */
#define UPDATE_GONE_GRACE_MS 15000
#define UPDATE_GONE_GRACE_HOOK CTL "/test-update-gone-grace-ms"
/* ProcessingInstallScript runs on every opening; report installing only when
 * it actually lasts. */
#define INSTALL_SCRIPT_STAGE_DELAY_MS 3000
#define MAX_PROCS 4096
#define PROC_HASH 8192
#define MAX_TRACKED 2048
#define MAX_BASELINE 2048
#define MAX_ROOTS 512
#define MAX_ACKS 8
#define CMD_CACHE_SIZE 4096
#define MAX_CMD 8192

enum game_state { GS_OPENING = 1, GS_RUNNING, GS_CLOSING };

enum game_stage {
    ST_NONE = 0,
    ST_STARTING_CLIENT,
    ST_UPDATING_CLIENT,
    ST_SIGNING_IN,
    ST_SYNCING,
    ST_INSTALLING,
    ST_PREPARING_GRAPHICS,
    ST_LAUNCHING,
    ST_CLOSING_GAME,
    ST_CLOSING_CLIENT
};

struct track {
    pid_t pid;
    unsigned long long start;
    int termed;
    unsigned long session;
};

struct proc_info {
    pid_t pid;
    pid_t ppid;
    unsigned long long start;
    unsigned long session;
    char state;
    char comm[32];
    bool nested;
    bool active_profile;
    const char *cmd;
    size_t cmd_len;
};

struct cmd_cache_entry {
    bool used;
    pid_t pid;
    unsigned long long start;
    char comm[32];
    char *cmd;
    size_t len;
    int hits;
    unsigned stamp;
};

struct ns_cache_entry {
    bool used;
    pid_t pid;
    unsigned long long start;
    int depth;
    unsigned stamp;
};

static volatile sig_atomic_t stop_requested = 0;

static bool g_have_game = 0;
static char g_source[64];
static char g_id[128];
static char g_rule[256];
static struct rule_spec {
    bool tree;
    bool proton;
    int npats;
    char pats[4][96];
    /* Rule data may exclude helpers: a `!token` rejects argv carrying that
     * exact token before the first `--` (for Steam, `!Install=1`). */
    int nnots;
    char nots[4][96];
    bool has_alive;
    char alive[96];
} g_spec;
static enum game_state g_state = 0;
static int g_ever_running = 0;
static bool g_source_seen = 0;
static bool g_launch_seen = 0;
static long long g_launch_gone_since = 0;
static int g_close_timeout = 10;
static long long g_close_deadline = 0;
static int g_attention = 0;
static unsigned long g_launch_sid = 0;
static char g_attention_rule[64] = "";
static pid_t g_att_pid = -1;
static int g_att_fd = -1;
static char g_acks[MAX_ACKS][128];
static int g_nacks = 0;
static struct track g_tracked[MAX_TRACKED];
static int g_ntracked = 0;
static struct track g_baseline[MAX_BASELINE];
static int g_nbaseline = 0;
static char g_last_token[128] = "";
static int g_stage = ST_NONE;
static int g_progress = -1;
static bool g_opening_cancelled = 0;
static bool g_client_updating = 0;
static bool g_client_listening = 0;
static bool g_client_absent = 0;
static bool g_client_shutdown_seen = 0;
static bool g_update_restart = 0;
static unsigned long long g_run = 0;
static unsigned long long g_run_seq = 0;
static long long g_source_gone_since = 0;
static bool g_client_stop_started = 0;
static pid_t g_client_stop_pid = -1;
static long long g_client_stop_retry_at = 0;
static char g_end_reason[32] = "";
static char g_end_message[256] = "";
static char g_ack_outcome[32] = "closed";
static bool g_last_report_valid = 0;
static int g_last_state = 0;
static int g_last_stage = ST_NONE;
static int g_last_progress = -1;
static int g_last_attention = 0;
static long long g_last_report_ms = 0;
static bool g_report_pending = 0;
static char g_att_buf[4096];
static size_t g_att_buf_len = 0;

struct guard {
    bool active;
    char source[64];
    char id[128];
    char rule[256];
    struct rule_spec spec;
    bool source_seen;
    int close_timeout;
    long long close_deadline;
    long long created_ms;
    unsigned long launch_sid;
    struct track tracked[MAX_TRACKED];
    int ntracked;
    struct track baseline[MAX_BASELINE];
    int nbaseline;
};
static struct guard g_guard;

static struct cmd_cache_entry g_cmd_cache[CMD_CACHE_SIZE];
static int g_cmd_used = 0;
static unsigned g_cmd_stamp = 1;
static struct ns_cache_entry g_ns_cache[CMD_CACHE_SIZE];
static int g_ns_used = 0;
static unsigned g_ns_stamp = 1;

static struct proc_info *g_procs_cur = NULL;
static int g_nprocs_cur = 0;
static int g_proc_index[PROC_HASH];
static pid_t g_profile_init_pid = 0;

static void write_state_file(void);
static void set_client_listening(bool listening);
static void report_state_change(void);
static void spawn_client_stop(void);
static void poll_client_stop(void);
static void maybe_start_client_stop(void);
static void opening_failed(const char *reason, const char *message);
static void abort_client_stop(void);
static bool client_request_was_sent(void);
static int client_stop_run(int explicit_timeout_ms, bool forced);
static void reset_game(void);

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

static long long source_gone_grace_ms(void) {
    char buf[32];
    if (read_file(SOURCE_GONE_GRACE_HOOK, buf, sizeof buf)) {
        long v = strtol(buf, NULL, 10);
        if (v > 0 && v <= 60000) return v;
    }
    return SOURCE_GONE_GRACE_MS;
}

static long long update_gone_grace_ms(void) {
    char buf[32];
    if (read_file(UPDATE_GONE_GRACE_HOOK, buf, sizeof buf)) {
        long v = strtol(buf, NULL, 10);
        if (v > 0 && v <= 60000) return v;
    }
    return UPDATE_GONE_GRACE_MS;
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

static FILE *open_atomic_file(const char *path, char *tmp, size_t tmpsz) {
    snprintf(tmp, tmpsz, "%s.tmp", path);
    int fd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    if (fd < 0) return NULL;
    FILE *f = fdopen(fd, "w");
    if (!f) {
        close(fd);
        unlink(tmp);
        return NULL;
    }
    return f;
}

static bool finish_atomic_file(FILE *f, const char *path, const char *tmp) {
    if (fclose(f) != 0) {
        unlink(tmp);
        return false;
    }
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

static bool cmd_is_launch_helper(const char *cmd, size_t len);

static bool valid_rule_text(const char *rule) {
    if (!rule || !*rule || strlen(rule) > 200) return false;
    if (strcmp(rule, "tree") == 0) return true;
    if (strcmp(rule, "p") == 0) return true;
    if (strncmp(rule, "m:", 2) != 0) return false;
    for (const char *p = rule; *p; p++) {
        if (!((*p >= 'a' && *p <= 'z') || (*p >= 'A' && *p <= 'Z') ||
              (*p >= '0' && *p <= '9') || *p == '=' || *p == '.' || *p == '_' ||
              *p == '-' || *p == ':' || *p == '!'))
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
    if (strcmp(rule, "p") == 0) {
        spec->proton = true;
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
        if (tok[0] == '!' && tok[1] != '\0') {
            if (spec->nnots < 4 && strlen(tok + 1) < sizeof spec->nots[0]) {
                strcpy(spec->nots[spec->nnots], tok + 1);
                spec->nnots++;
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

static bool parse_stat(pid_t pid, char *state_out, pid_t *ppid_out,
                       unsigned long long *start_out, char *comm_out, size_t comm_sz,
                       unsigned long *session_out) {
    char path[64], buf[4096];
    snprintf(path, sizeof path, "/proc/%d/stat", (int)pid);
    if (!read_file(path, buf, sizeof buf)) return false;
    char *lp = strchr(buf, '(');
    char *rp = strrchr(buf, ')');
    if (!lp || !rp || rp <= lp || rp[1] != ' ') return false;
    if (comm_out && comm_sz > 0) {
        size_t clen = (size_t)(rp - lp - 1);
        if (clen >= comm_sz) clen = comm_sz - 1;
        memcpy(comm_out, lp + 1, clen);
        comm_out[clen] = '\0';
    }
    char *p = rp + 2;
    char state = *p;
    if (state == 'Z' || state == 'X') return false;
    int tok = 0;
    pid_t ppid = 0;
    unsigned long long start = 0;
    unsigned long session = 0;
    while (*p) {
        while (*p == ' ') p++;
        if (!*p) break;
        tok++;
        char *next = p;
        while (*next && *next != ' ') next++;
        char save = *next;
        *next = '\0';
        if (tok == 2) ppid = (pid_t)strtol(p, NULL, 10);
        if (tok == 4) session = strtoul(p, NULL, 10);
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
    if (session_out) *session_out = session;
    return true;
}

static unsigned cmd_hash(pid_t pid, unsigned long long start) {
    unsigned h = (unsigned)pid * 2654435761u;
    h ^= (unsigned)(start ^ (start >> 32));
    h *= 2654435761u;
    return h & (CMD_CACHE_SIZE - 1);
}

static void cache_prune(unsigned keep_stamp) {
    for (int i = 0; i < CMD_CACHE_SIZE; i++) {
        if (g_cmd_cache[i].used && g_cmd_cache[i].stamp < keep_stamp) {
            free(g_cmd_cache[i].cmd);
            memset(&g_cmd_cache[i], 0, sizeof g_cmd_cache[i]);
            g_cmd_used--;
        }
    }
}

static bool cache_lookup(pid_t pid, unsigned long long start, const char *comm,
                         const char **cmd_out, size_t *len_out) {
    unsigned h = cmd_hash(pid, start);
    for (int probe = 0; probe < 64; probe++) {
        struct cmd_cache_entry *e = &g_cmd_cache[(h + probe) & (CMD_CACHE_SIZE - 1)];
        if (!e->used) return false;
        if (e->pid == pid && e->start == start) {
            if (strcmp(e->comm, comm) != 0 || e->hits < 2) return false;
            /* A helper path may exec into the game command with the same
             * process identity; never cache that transition away. */
            if (cmd_is_launch_helper(e->cmd, e->len)) return false;
            e->stamp = g_cmd_stamp;
            *cmd_out = e->cmd;
            *len_out = e->len;
            return true;
        }
    }
    return false;
}

static void cache_store(pid_t pid, unsigned long long start, const char *comm,
                        char *cmd, size_t len) {
    unsigned h = cmd_hash(pid, start);
    for (int probe = 0; probe < 64; probe++) {
        struct cmd_cache_entry *e = &g_cmd_cache[(h + probe) & (CMD_CACHE_SIZE - 1)];
        if (!e->used || (e->pid == pid && e->start == start)) {
            if (!e->used) g_cmd_used++;
            bool same = e->used && e->len == len && e->cmd &&
                        memcmp(e->cmd, cmd, len) == 0 && strcmp(e->comm, comm) == 0;
            int hits = same ? e->hits + 1 : 1;
            free(e->cmd);
            e->used = true;
            e->pid = pid;
            e->start = start;
            snprintf(e->comm, sizeof e->comm, "%s", comm);
            e->cmd = cmd;
            e->len = len;
            e->hits = hits;
            e->stamp = g_cmd_stamp;
            return;
        }
    }
    free(cmd);
}

static unsigned ns_hash(pid_t pid, unsigned long long start) {
    unsigned h = (unsigned)pid * 2246822519u;
    h ^= (unsigned)(start ^ (start >> 32));
    h *= 2654435761u;
    return h & (CMD_CACHE_SIZE - 1);
}

static void ns_cache_prune(unsigned keep_stamp) {
    for (int i = 0; i < CMD_CACHE_SIZE; i++) {
        if (g_ns_cache[i].used && g_ns_cache[i].stamp < keep_stamp) {
            g_ns_cache[i].used = false;
            g_ns_used--;
        }
    }
}

static bool nested_for_pid(pid_t pid, unsigned long long start) {
    unsigned h = ns_hash(pid, start);
    for (int probe = 0; probe < 64; probe++) {
        struct ns_cache_entry *e = &g_ns_cache[(h + probe) & (CMD_CACHE_SIZE - 1)];
        if (!e->used) break;
        if (e->pid == pid && e->start == start) {
            e->stamp = g_ns_stamp;
            return e->depth >= 2;
        }
    }
    char path[64], buf[8192];
    snprintf(path, sizeof path, "/proc/%d/status", (int)pid);
    int depth = 0;
    if (read_file(path, buf, sizeof buf)) {
        char *line = strstr(buf, "\nNSpid:");
        if (line) line++;
        else if (strncmp(buf, "NSpid:", 6) == 0) line = buf;
        if (line) {
            char *p = strchr(line, ':');
            if (p) {
                p++;
                while (*p && *p != '\n') {
                    while (*p == ' ' || *p == '\t') p++;
                    if (*p < '0' || *p > '9') break;
                    while (*p >= '0' && *p <= '9') p++;
                    depth++;
                }
            }
        }
    }
    for (int probe = 0; probe < 64; probe++) {
        struct ns_cache_entry *e = &g_ns_cache[(h + probe) & (CMD_CACHE_SIZE - 1)];
        if (!e->used || (e->pid == pid && e->start == start)) {
            if (!e->used) g_ns_used++;
            e->used = true;
            e->pid = pid;
            e->start = start;
            e->depth = depth;
            e->stamp = g_ns_stamp;
            break;
        }
    }
    return depth >= 2;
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

static bool token_basename_equals(const char *cmd, size_t start, size_t tlen,
                                  const char *want) {
    size_t wlen = strlen(want);
    const char *base = cmd + start;
    size_t blen = tlen;
    for (size_t k = 0; k < tlen; k++) {
        if (cmd[start + k] == '/') {
            base = cmd + start + k + 1;
            blen = tlen - k - 1;
        }
    }
    return blen == wlen && memcmp(base, want, wlen) == 0;
}

/* Find the program token (argv basename == program) and the segment from it to
 * the next `--` token after it (or the end). A launch wrapper carries `--`
 * before the wrapped command, so the wrapper prefix is ignored: the segment
 * starts at the matched reaper token, not at argv[0] (Z4 follow-up). */
static bool cmd_program_segment(const char *cmd, size_t len,
                                const char *program, size_t *seg_start,
                                size_t *seg_end) {
    if (!cmd) return false;
    size_t i = 0, start = 0;
    bool found = false;
    while (i < len) {
        size_t s = i;
        while (i < len && cmd[i] != '\0') i++;
        size_t tlen = i - s;
        if (!found) {
            if (tlen > 0 && token_basename_equals(cmd, s, tlen, program)) {
                found = true;
                start = s;
            }
        } else if (tlen == 2 && memcmp(cmd + s, "--", 2) == 0) {
            *seg_start = start;
            *seg_end = s;
            return true;
        }
        if (i < len) i++;
    }
    if (!found) return false;
    *seg_start = start;
    *seg_end = len;
    return true;
}

static bool cmd_segment_has_token(const char *cmd, size_t seg_start,
                                  size_t seg_end, const char *want) {
    size_t wlen = strlen(want);
    size_t i = seg_start;
    while (i < seg_end) {
        size_t s = i;
        while (i < seg_end && cmd[i] != '\0') i++;
        size_t tlen = i - s;
        if (tlen == wlen && memcmp(cmd + s, want, wlen) == 0) return true;
        if (i < seg_end) i++;
    }
    return false;
}

static bool proc_segment_excluded(const struct proc_info *p,
                                  const struct rule_spec *spec) {
    if (!p->cmd || !p->active_profile || spec->tree || spec->nnots == 0)
        return false;
    size_t seg_start = 0, seg_end = 0;
    if (!cmd_program_segment(p->cmd, p->cmd_len, spec->pats[0], &seg_start,
                             &seg_end))
        return false;
    for (int i = 0; i < spec->nnots; i++) {
        if (cmd_segment_has_token(p->cmd, seg_start, seg_end, spec->nots[i]))
            return true;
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
        if (tlen >= 26 && memcmp(cmd + start, "/usr/local/lib/oc-profile/", 26) == 0)
            return true;
        if (tlen >= 25 && memcmp(cmd + start, "/usr/local/bin/oc-profile", 25) == 0)
            return true;
        i++;
    }
    return false;
}

static bool cmd_has_prefix_token(const char *cmd, size_t len, const char *prefix) {
    if (!cmd) return false;
    size_t plen = strlen(prefix);
    size_t i = 0;
    while (i < len) {
        size_t start = i;
        while (i < len && cmd[i] != '\0') i++;
        size_t tlen = i - start;
        if (tlen >= plen && memcmp(cmd + start, prefix, plen) == 0) return true;
        i++;
    }
    return false;
}

static bool cmd_is_main_launch_script(const char *cmd, size_t len) {
    return cmd_has_prefix_token(cmd, len, "/usr/local/lib/oc-profile/launch.sh");
}

static bool cmd_is_source_adapter(const char *cmd, size_t len) {
    return cmd_has_prefix_token(cmd, len, "/usr/local/lib/oc-profile/sources/");
}

static bool baseline_has_session(const struct track *baseline, int nbaseline,
                                 unsigned long session) {
    if (session == 0) return false;
    for (int i = 0; i < nbaseline; i++) {
        if (baseline[i].session == session) return true;
    }
    return false;
}

static bool ascii_prefix_ci(const char *path, const char *prefix) {
    size_t plen = strlen(prefix);
    if (strlen(path) < plen) return false;
    for (size_t i = 0; i < plen; i++) {
        unsigned char a = (unsigned char)path[i];
        unsigned char b = (unsigned char)prefix[i];
        if (a >= 'A' && a <= 'Z') a = (unsigned char)(a - 'A' + 'a');
        if (b >= 'A' && b <= 'Z') b = (unsigned char)(b - 'A' + 'a');
        if (a != b) return false;
    }
    return true;
}

static bool ascii_eq_ci(const char *a, const char *b) {
    while (*a && *b) {
        unsigned char ca = (unsigned char)*a++;
        unsigned char cb = (unsigned char)*b++;
        if (ca >= 'A' && ca <= 'Z') ca = (unsigned char)(ca - 'A' + 'a');
        if (cb >= 'A' && cb <= 'Z') cb = (unsigned char)(cb - 'A' + 'a');
        if (ca != cb) return false;
    }
    return *a == '\0' && *b == '\0';
}

/* Normalize one argv token that names a path into a Linux-style path.
 * Z:\games\... becomes /games/...; C:\windows\... becomes c:/windows/...;
 * relative tokens and bare program names are not paths. */
static bool normalize_token_path(const char *tok, size_t tlen, char *out,
                                 size_t out_sz) {
    if (!tok || tlen == 0 || out_sz < 4) return false;
    size_t o = 0;
    size_t start = 0;
    bool drive = tlen >= 3 &&
                 ((tok[0] >= 'A' && tok[0] <= 'Z') ||
                  (tok[0] >= 'a' && tok[0] <= 'z')) &&
                 tok[1] == ':' && (tok[2] == '/' || tok[2] == '\\');
    if (drive) {
        if (tok[0] == 'Z' || tok[0] == 'z') {
            out[o++] = '/';
            start = 3;
            if (start < tlen && (tok[start] == '/' || tok[start] == '\\')) start++;
        } else {
            char d = tok[0];
            if (d >= 'A' && d <= 'Z') d = (char)(d - 'A' + 'a');
            out[o++] = d;
            out[o++] = ':';
            out[o++] = '/';
            start = 3;
            if (start < tlen && (tok[start] == '/' || tok[start] == '\\')) start++;
        }
    } else if (tok[0] == '/') {
        out[o++] = '/';
        start = 1;
    } else {
        return false;
    }
    for (size_t i = start; i < tlen; i++) {
        char c = tok[i];
        if (c == '\\') c = '/';
        if (c == '/' && o > 0 && out[o - 1] == '/') continue;
        if (o + 1 >= out_sz) return false;
        out[o++] = c;
    }
    out[o] = '\0';
    return o > 1;
}

static bool path_is_windows_dir(const char *norm) {
    if (norm[0] && norm[1] == ':' && norm[2] == '/') {
        return ascii_prefix_ci(norm + 3, "windows/") ||
               ascii_prefix_ci(norm + 3, "windows");
    }
    return false;
}

static bool path_is_wine_helper_path(const char *norm) {
    if (path_is_windows_dir(norm)) return true;
    if (strstr(norm, "/files/bin/") != NULL) return true;
    if (strstr(norm, "/files/lib/wine/") != NULL) return true;
    if (strstr(norm, "/files/lib64/wine/") != NULL) return true;
    if (strncmp(norm, "/usr/lib/wine/", 14) == 0) return true;
    return false;
}

static bool path_is_proton_runtime_path(const char *norm) {
    if (strncmp(norm, "/compat-tools/", 14) == 0) return true;
    if (strstr(norm, "/SteamLinuxRuntime") != NULL) return true;
    if (strstr(norm, "/pressure-vessel") != NULL) return true;
    if (strncmp(norm, "/usr/lib/pressure-vessel", 24) == 0) return true;
    return false;
}

/* A token is path-like if it normalizes into an absolute path. */
static bool cmd_for_each_path_token(const char *cmd, size_t len,
                                    bool (*match)(const char *norm, void *ctx),
                                    void *ctx) {
    if (!cmd) return false;
    size_t i = 0;
    char norm[768];
    while (i < len) {
        size_t start = i;
        while (i < len && cmd[i] != '\0') i++;
        size_t tlen = i - start;
        if (normalize_token_path(cmd + start, tlen, norm, sizeof norm) &&
            match(norm, ctx)) {
            return true;
        }
        i++;
    }
    return false;
}

static bool match_game_folder(const char *norm, void *ctx) {
    const char *id = ctx;
    char prefix[160];
    int n = snprintf(prefix, sizeof prefix, "/games/%s/", id);
    if (n <= 0 || (size_t)n >= sizeof prefix) return false;
    size_t plen = (size_t)n;
    if (strlen(norm) <= plen) return false;
    return ascii_prefix_ci(norm, prefix);
}

static bool cmd_is_game_folder(const char *cmd, size_t len, const char *id) {
    if (!cmd || !id || !*id) return false;
    return cmd_for_each_path_token(cmd, len, match_game_folder, (void *)id);
}

static bool cmd_is_game_exe(const char *cmd, size_t len, const char *id,
                            const char *exe) {
    if (!cmd || !id || !exe || !*exe) return false;
    char want[768];
    int n = snprintf(want, sizeof want, "/games/%s/", id);
    if (n <= 0 || (size_t)n >= sizeof want) return false;
    size_t o = (size_t)n;
    for (const char *p = exe; *p; p++) {
        char c = *p;
        if (c == '\\') c = '/';
        if (c == '/' && o > 0 && want[o - 1] == '/') continue;
        if (o + 1 >= sizeof want) return false;
        want[o++] = c;
    }
    want[o] = '\0';
    size_t i = 0;
    char norm[768];
    while (i < len) {
        size_t start = i;
        while (i < len && cmd[i] != '\0') i++;
        size_t tlen = i - start;
        if (normalize_token_path(cmd + start, tlen, norm, sizeof norm) &&
            ascii_eq_ci(norm, want)) {
            return true;
        }
        i++;
    }
    return false;
}

static bool match_wine_helper(const char *norm, void *ctx) {
    (void)ctx;
    return path_is_wine_helper_path(norm);
}

static bool cmd_is_wine_helper(const char *cmd, size_t len) {
    return cmd_for_each_path_token(cmd, len, match_wine_helper, NULL);
}

static bool match_launch_runtime(const char *norm, void *ctx) {
    (void)ctx;
    if (path_is_wine_helper_path(norm)) return false;
    return path_is_proton_runtime_path(norm);
}

static bool cmd_has_launch_runtime(const char *cmd, size_t len) {
    if (!cmd || cmd_is_wine_helper(cmd, len)) return false;
    return cmd_for_each_path_token(cmd, len, match_launch_runtime, NULL);
}

static bool cmd_has_windows_token(const char *cmd, size_t len) {
    if (!cmd) return false;
    size_t i = 0;
    while (i < len) {
        size_t start = i;
        while (i < len && cmd[i] != '\0') i++;
        size_t tlen = i - start;
        for (size_t k = 0; k < tlen; k++) {
            if (cmd[start + k] == '\\' ||
                (k == 1 && cmd[start] && cmd[start + 1] == ':'))
                return true;
        }
        i++;
    }
    return false;
}

/* Read the full relative executable from /run/oc-games-meta/<id>. */
static bool load_game_exe(const char *id, char *out, size_t out_sz) {
    out[0] = '\0';
    if (!id || !valid_id_token(id) || out_sz == 0) return false;
    char path[256];
    snprintf(path, sizeof path, "/run/oc-games-meta/%s", id);
    int fd = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return false;
    char buf[8192];
    size_t used = 0;
    while (used + 1 < sizeof buf) {
        ssize_t n = read(fd, buf + used, sizeof buf - 1 - used);
        if (n < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (n == 0) break;
        used += (size_t)n;
    }
    close(fd);
    buf[used] = '\0';
    size_t pos = 0;
    while (pos < used) {
        size_t kstart = pos;
        while (pos < used && buf[pos] != '\0') pos++;
        size_t klen = pos - kstart;
        if (pos >= used) break;
        pos++;
        size_t vstart = pos;
        while (pos < used && buf[pos] != '\0') pos++;
        size_t vlen = pos - vstart;
        if (pos < used) pos++;
        if (klen == 3 && memcmp(buf + kstart, "exe", 3) == 0 && vlen > 0) {
            if (vlen >= out_sz) return false;
            memcpy(out, buf + vstart, vlen);
            out[vlen] = '\0';
            return out[0] != '\0';
        }
    }
    return false;
}

static int track_cmp(const void *a, const void *b) {
    const struct track *ta = a, *tb = b;
    if (ta->pid < tb->pid) return -1;
    if (ta->pid > tb->pid) return 1;
    if (ta->start < tb->start) return -1;
    if (ta->start > tb->start) return 1;
    return 0;
}

static void sort_tracks(struct track *tracks, int n) {
    if (n > 1) qsort(tracks, (size_t)n, sizeof *tracks, track_cmp);
}

static bool in_track(const struct track *tracks, int n, pid_t pid, unsigned long long start) {
    int lo = 0, hi = n - 1;
    while (lo <= hi) {
        int mid = lo + (hi - lo) / 2;
        if (tracks[mid].pid < pid) {
            lo = mid + 1;
        } else if (tracks[mid].pid > pid) {
            hi = mid - 1;
        } else {
            if (tracks[mid].start < start) lo = mid + 1;
            else if (tracks[mid].start > start) hi = mid - 1;
            else return true;
        }
    }
    return false;
}

static int track_find(const struct track *tracks, int n, pid_t pid, unsigned long long start) {
    int lo = 0, hi = n - 1;
    while (lo <= hi) {
        int mid = lo + (hi - lo) / 2;
        if (tracks[mid].pid < pid) {
            lo = mid + 1;
        } else if (tracks[mid].pid > pid) {
            hi = mid - 1;
        } else {
            if (tracks[mid].start < start) lo = mid + 1;
            else if (tracks[mid].start > start) hi = mid - 1;
            else return mid;
        }
    }
    return -1;
}

static bool pid_has_other_identity(const struct track *tracks, int n, pid_t pid,
                                   unsigned long long start) {
    int lo = 0, hi = n;
    while (lo < hi) {
        int mid = lo + (hi - lo) / 2;
        if (tracks[mid].pid < pid) lo = mid + 1;
        else hi = mid;
    }
    for (int i = lo; i < n && tracks[i].pid == pid; i++) {
        if (tracks[i].start != start) return true;
    }
    return false;
}

static uintptr_t proc_hash(pid_t pid) {
    return (uintptr_t)((unsigned)pid * 2654435761u) & (PROC_HASH - 1);
}

static int find_proc_hash(pid_t pid) {
    uintptr_t h = proc_hash(pid);
    for (int probe = 0; probe < PROC_HASH; probe++) {
        int idx = g_proc_index[(h + (uintptr_t)probe) & (PROC_HASH - 1)];
        if (idx < 0) return -1;
        if (g_procs_cur[idx].pid == pid) return idx;
    }
    return -1;
}

static int find_proc(struct proc_info *procs, int n, pid_t pid) {
    if (procs == g_procs_cur && n == g_nprocs_cur) return find_proc_hash(pid);
    for (int i = 0; i < n; i++) {
        if (procs[i].pid == pid) return i;
    }
    return -1;
}

static int collect_processes(struct proc_info **out) {
    struct proc_info *procs = calloc(MAX_PROCS, sizeof(*procs));
    if (!procs) {
        *out = NULL;
        return 0;
    }
    for (int i = 0; i < PROC_HASH; i++) g_proc_index[i] = -1;
    g_cmd_stamp++;
    if (g_cmd_stamp == 0) g_cmd_stamp = 1;
    if (g_cmd_used > CMD_CACHE_SIZE * 3 / 4) cache_prune(g_cmd_stamp > 32 ? g_cmd_stamp - 32 : 1);
    g_ns_stamp++;
    if (g_ns_stamp == 0) g_ns_stamp = 1;
    if (g_ns_used > CMD_CACHE_SIZE * 3 / 4) ns_cache_prune(g_ns_stamp > 32 ? g_ns_stamp - 32 : 1);

    int n = 0;
    DIR *d = opendir("/proc");
    if (!d) {
        *out = procs;
        g_procs_cur = procs;
        g_nprocs_cur = 0;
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
        unsigned long session = 0;
        char comm[32] = {0};
        if (!parse_stat(pid, &state, &ppid, &start, comm, sizeof comm, &session))
            continue;
        procs[n].pid = pid;
        procs[n].ppid = ppid;
        procs[n].start = start;
        procs[n].session = session;
        procs[n].state = state;
        snprintf(procs[n].comm, sizeof procs[n].comm, "%s", comm);
        procs[n].nested = false;
        procs[n].active_profile = false;
        procs[n].cmd = NULL;
        procs[n].cmd_len = 0;
        n++;
    }
    closedir(d);
    g_procs_cur = procs;
    g_nprocs_cur = n;
    for (int i = 0; i < n; i++) {
        uintptr_t h = proc_hash(procs[i].pid);
        for (int probe = 0; probe < PROC_HASH; probe++) {
            int slot = (int)((h + (uintptr_t)probe) & (PROC_HASH - 1));
            if (g_proc_index[slot] < 0) {
                g_proc_index[slot] = i;
                break;
            }
        }
    }

    pid_t init_pid = 0;
    unsigned long long init_start = 0;
    if (read_active(&init_pid, &init_start)) {
        int init_idx = find_proc(procs, n, init_pid);
        if (init_idx >= 0 && procs[init_idx].start == init_start) {
            g_profile_init_pid = init_pid;
            pid_t session_pid = 0;
            char spbuf[64];
            if (read_file(CTL "/session.pid", spbuf, sizeof spbuf)) {
                long sp = strtol(spbuf, NULL, 10);
                if (sp > 1) session_pid = (pid_t)sp;
            }
            for (int i = 0; i < n; i++)
                procs[i].nested = nested_for_pid(procs[i].pid, procs[i].start);
            for (int i = 0; i < n; i++) {
                if (!procs[i].nested) continue;
                pid_t cur = procs[i].pid;
                bool in_session = false;
                for (int depth = 0; depth < 64; depth++) {
                    if (session_pid > 1 && cur == session_pid) {
                        in_session = true;
                        break;
                    }
                    int idx = find_proc(procs, n, cur);
                    if (idx < 0) break;
                    pid_t next = procs[idx].ppid;
                    if (next <= 1 || next == cur) break;
                    cur = next;
                }
                if (!in_session) procs[i].active_profile = true;
            }
            for (int i = 0; i < n; i++) {
                if (!procs[i].active_profile) continue;
                const char *cached = NULL;
                size_t cached_len = 0;
                if (cache_lookup(procs[i].pid, procs[i].start, procs[i].comm,
                                 &cached, &cached_len)) {
                    procs[i].cmd = cached;
                    procs[i].cmd_len = cached_len;
                    continue;
                }
                char path[64];
                snprintf(path, sizeof path, "/proc/%d/cmdline", (int)procs[i].pid);
                int fd = open(path, O_RDONLY | O_CLOEXEC);
                if (fd < 0) continue;
                char *cmd = calloc(1, MAX_CMD);
                if (!cmd) {
                    close(fd);
                    continue;
                }
                size_t used = 0;
                while (used + 1 < MAX_CMD) {
                    ssize_t r = read(fd, cmd + used, MAX_CMD - 1 - used);
                    if (r < 0) {
                        if (errno == EINTR) continue;
                        break;
                    }
                    if (r == 0) break;
                    used += (size_t)r;
                }
                close(fd);
                /* Helper path may exec into the game; keep reading it fresh. */
                if (cmd_is_launch_helper(cmd, used)) {
                    procs[i].cmd = cmd;
                    procs[i].cmd_len = used;
                } else {
                    cache_store(procs[i].pid, procs[i].start, procs[i].comm, cmd, used);
                    const char *stored = NULL;
                    size_t stored_len = 0;
                    if (cache_lookup(procs[i].pid, procs[i].start, procs[i].comm,
                                     &stored, &stored_len)) {
                        procs[i].cmd = stored;
                        procs[i].cmd_len = stored_len;
                    } else {
                        procs[i].cmd = cmd;
                        procs[i].cmd_len = used;
                    }
                }
            }
        }
    }
    *out = procs;
    return n;
}

static void free_processes(struct proc_info *procs, int n) {
    (void)n;
    if (procs == g_procs_cur) {
        g_procs_cur = NULL;
        g_nprocs_cur = 0;
    }
    free(procs);
}

static bool proc_matches_rule(const struct proc_info *p, const struct rule_spec *spec) {
    if (!p->cmd || !p->active_profile || spec->tree || spec->npats == 0) return false;
    size_t seg_start = 0, seg_end = 0;
    if (!cmd_program_segment(p->cmd, p->cmd_len, spec->pats[0], &seg_start,
                             &seg_end))
        return false;
    for (int i = 1; i < spec->npats; i++) {
        if (!cmd_segment_has_token(p->cmd, seg_start, seg_end, spec->pats[i]))
            return false;
    }
    for (int i = 0; i < spec->nnots; i++) {
        if (cmd_segment_has_token(p->cmd, seg_start, seg_end, spec->nots[i]))
            return false;
    }
    return true;
}

static bool lineage_has_track(struct proc_info *procs, int n, int idx,
                              const struct track *tracks, int ntracks) {
    if (!tracks || ntracks <= 0) return false;
    pid_t cur = procs[idx].pid;
    for (int depth = 0; depth < 64; depth++) {
        int ci = find_proc(procs, n, cur);
        if (ci < 0) return false;
        if (in_track(tracks, ntracks, procs[ci].pid, procs[ci].start)) return true;
        pid_t next = procs[ci].ppid;
        if (next <= 1 || next == cur) return false;
        cur = next;
    }
    return false;
}

static bool lineage_has_root(struct proc_info *procs, int n, int idx,
                             const struct track *roots, int nroots) {
    if (!roots || nroots <= 0) return false;
    pid_t cur = procs[idx].pid;
    for (int depth = 0; depth < 64; depth++) {
        int ci = find_proc(procs, n, cur);
        if (ci < 0) return false;
        for (int r = 0; r < nroots; r++) {
            if (roots[r].pid == procs[ci].pid && roots[r].start == procs[ci].start)
                return true;
        }
        pid_t next = procs[ci].ppid;
        if (next <= 1 || next == cur) return false;
        cur = next;
    }
    return false;
}

static bool lineage_has_excluded(struct proc_info *procs, int n, int idx,
                                  const struct rule_spec *spec) {
    if (spec->tree || spec->nnots == 0) return false;
    pid_t cur = procs[idx].pid;
    for (int depth = 0; depth < 64; depth++) {
        int ci = find_proc(procs, n, cur);
        if (ci < 0) return false;
        if (proc_segment_excluded(&procs[ci], spec)) return true;
        pid_t next = procs[ci].ppid;
        if (next <= 1 || next == cur) return false;
        cur = next;
    }
    return false;
}

static bool has_baseline_ancestor(struct proc_info *procs, int n, int idx,
                                  const struct track *baseline, int nbaseline) {
    pid_t cur = procs[idx].ppid;
    for (int depth = 0; depth < 64; depth++) {
        if (cur <= 1 || cur == g_profile_init_pid) return false;
        int ci = find_proc(procs, n, cur);
        if (ci < 0) return false;
        if (in_track(baseline, nbaseline, procs[ci].pid, procs[ci].start)) return true;
        pid_t next = procs[ci].ppid;
        if (next <= 1 || next == procs[ci].pid) return false;
        cur = next;
    }
    return false;
}

static bool under_main_launch_without_adapter(struct proc_info *procs, int n, int idx) {
    pid_t cur = procs[idx].ppid;
    bool saw_adapter = false;
    for (int depth = 0; depth < 64; depth++) {
        if (cur <= 1 || cur == g_profile_init_pid) return false;
        int ci = find_proc(procs, n, cur);
        if (ci < 0) return false;
        if (cmd_is_source_adapter(procs[ci].cmd, procs[ci].cmd_len)) saw_adapter = true;
        if (cmd_is_main_launch_script(procs[ci].cmd, procs[ci].cmd_len))
            return !saw_adapter;
        pid_t next = procs[ci].ppid;
        if (next <= 1 || next == procs[ci].pid) return false;
        cur = next;
    }
    return false;
}

/* Compute the current tracked process set for a rule.
 * baseline/prev must be sorted by pid. For tree rules `allow_new` includes
 * every non-baseline non-helper process (opening and guard); otherwise only
 * processes already tracked (by pid+start) and their descendants are kept,
 * so a reused pid is never mistaken for the old process. */
static int compute_pids(struct proc_info *procs, int n, const struct rule_spec *spec,
                        const struct track *baseline, int nbaseline,
                        const struct track *prev, int nprev,
                        bool allow_new, struct track *out, int max_out,
                        bool *excluded_drop,
                        const char *id, unsigned long *launch_sid,
                        int ever_running, bool guard) {
    int out_n = 0;
    if (excluded_drop) *excluded_drop = false;
    if (spec->proton) {
        char exe[512];
        bool have_exe = load_game_exe(id, exe, sizeof exe);
        unsigned long launch = *launch_sid;
        if (launch == 0) {
            for (int i = 0; i < n && launch == 0; i++) {
                if (!procs[i].active_profile) continue;
                if (in_track(baseline, nbaseline, procs[i].pid, procs[i].start))
                    continue;
                if (baseline_has_session(baseline, nbaseline, procs[i].session))
                    continue;
                if (cmd_is_source_adapter(procs[i].cmd, procs[i].cmd_len)) {
                    if (procs[i].session != 0) launch = procs[i].session;
                }
            }
            for (int i = 0; i < n && launch == 0; i++) {
                if (!procs[i].active_profile) continue;
                if (in_track(baseline, nbaseline, procs[i].pid, procs[i].start))
                    continue;
                if (baseline_has_session(baseline, nbaseline, procs[i].session))
                    continue;
                if (cmd_is_launch_helper(procs[i].cmd, procs[i].cmd_len))
                    continue;
                if (cmd_is_source_adapter(procs[i].cmd, procs[i].cmd_len))
                    continue;
                bool is_game = (have_exe &&
                                cmd_is_game_exe(procs[i].cmd, procs[i].cmd_len, id, exe)) ||
                               cmd_is_game_folder(procs[i].cmd, procs[i].cmd_len, id) ||
                               cmd_has_launch_runtime(procs[i].cmd, procs[i].cmd_len);
                if (is_game && procs[i].session != 0) launch = procs[i].session;
            }
            *launch_sid = launch;
        }
        struct track roots[MAX_ROOTS];
        int nroots = 0;
        for (int i = 0; i < n && nroots < MAX_ROOTS; i++) {
            if (!procs[i].active_profile) continue;
            if (in_track(baseline, nbaseline, procs[i].pid, procs[i].start))
                continue;
            if (baseline_has_session(baseline, nbaseline, procs[i].session))
                continue;
            if (cmd_is_launch_helper(procs[i].cmd, procs[i].cmd_len))
                continue;
            if (cmd_is_source_adapter(procs[i].cmd, procs[i].cmd_len))
                continue;
            if (cmd_has_launch_runtime(procs[i].cmd, procs[i].cmd_len)) continue;
            bool from_exe = have_exe &&
                            cmd_is_game_exe(procs[i].cmd, procs[i].cmd_len, id, exe);
            bool from_folder = cmd_is_game_folder(procs[i].cmd, procs[i].cmd_len, id);
            if (!from_exe && !from_folder) continue;
            if (cmd_is_wine_helper(procs[i].cmd, procs[i].cmd_len) && !from_exe)
                continue;
            roots[nroots].pid = procs[i].pid;
            roots[nroots].start = procs[i].start;
            roots[nroots].termed = 0;
            roots[nroots].session = procs[i].session;
            nroots++;
        }
        for (int i = 0; i < n && out_n < max_out; i++) {
            if (!procs[i].active_profile) continue;
            if (in_track(baseline, nbaseline, procs[i].pid, procs[i].start))
                continue;
            if (baseline_has_session(baseline, nbaseline, procs[i].session))
                continue;
            if (cmd_is_launch_helper(procs[i].cmd, procs[i].cmd_len)) continue;
            if (cmd_is_source_adapter(procs[i].cmd, procs[i].cmd_len)) continue;
            if (cmd_has_launch_runtime(procs[i].cmd, procs[i].cmd_len)) continue;
            bool from_exe = have_exe &&
                            cmd_is_game_exe(procs[i].cmd, procs[i].cmd_len, id, exe);
            bool from_folder = cmd_is_game_folder(procs[i].cmd, procs[i].cmd_len, id);
            bool wine_own = cmd_is_wine_helper(procs[i].cmd, procs[i].cmd_len);
            if (wine_own && !from_exe && !from_folder) continue;
            bool same_launch = launch == 0 || procs[i].session == launch;
            if (!same_launch && !from_exe && !from_folder) continue;
            bool was = in_track(prev, nprev, procs[i].pid, procs[i].start) ||
                       lineage_has_track(procs, n, i, prev, nprev);
            bool from_root = lineage_has_root(procs, n, i, roots, nroots);
            bool included = false;
            if (guard) {
                included = from_exe || from_folder || ((was || from_root) && same_launch);
            } else if (!ever_running) {
                included = was || from_exe || from_folder || from_root;
            } else {
                included = from_exe || from_folder || from_root || was ||
                           (same_launch &&
                            cmd_has_windows_token(procs[i].cmd, procs[i].cmd_len));
            }
            if (!included) continue;
            out[out_n].pid = procs[i].pid;
            out[out_n].start = procs[i].start;
            out[out_n].session = procs[i].session;
            int old = track_find(prev, nprev, procs[i].pid, procs[i].start);
            out[out_n].termed = old >= 0 ? prev[old].termed : 0;
            out_n++;
        }
        (void)allow_new;
        sort_tracks(out, out_n);
        return out_n;
    }
    if (!spec->tree) {
        struct track roots[MAX_ROOTS];
        int nroots = 0;
        for (int i = 0; i < n && nroots < MAX_ROOTS; i++) {
            /* A process present in the baseline before this launch is never
             * the game: leftovers of a closed game or another run stay out
             * (Z4). */
            if (in_track(baseline, nbaseline, procs[i].pid, procs[i].start))
                continue;
            if (proc_matches_rule(&procs[i], spec)) {
                roots[nroots].pid = procs[i].pid;
                roots[nroots].start = procs[i].start;
                roots[nroots].termed = 0;
                roots[nroots].session = procs[i].session;
                nroots++;
            }
        }
        for (int i = 0; i < n && out_n < max_out; i++) {
            if (!procs[i].active_profile) continue;
            if (in_track(baseline, nbaseline, procs[i].pid, procs[i].start))
                continue;
            if (lineage_has_excluded(procs, n, i, spec)) {
                if (excluded_drop &&
                    track_find(prev, nprev, procs[i].pid, procs[i].start) >= 0)
                    *excluded_drop = true;
                continue;
            }
            bool included = lineage_has_root(procs, n, i, roots, nroots) ||
                            lineage_has_track(procs, n, i, prev, nprev);
            if (!included) continue;
            out[out_n].pid = procs[i].pid;
            out[out_n].start = procs[i].start;
            out[out_n].session = procs[i].session;
            int old = track_find(prev, nprev, procs[i].pid, procs[i].start);
            out[out_n].termed = old >= 0 ? prev[old].termed : 0;
            out_n++;
        }
    } else {
        for (int i = 0; i < n && out_n < max_out; i++) {
            if (!procs[i].active_profile) continue;
            if (cmd_is_launch_helper(procs[i].cmd, procs[i].cmd_len)) continue;
            if (under_main_launch_without_adapter(procs, n, i)) continue;
            if (in_track(baseline, nbaseline, procs[i].pid, procs[i].start)) continue;
            if (pid_has_other_identity(baseline, nbaseline, procs[i].pid, procs[i].start) ||
                pid_has_other_identity(prev, nprev, procs[i].pid, procs[i].start))
                continue;
            (void)allow_new;
            bool included = in_track(prev, nprev, procs[i].pid, procs[i].start) ||
                            lineage_has_track(procs, n, i, prev, nprev) ||
                            !has_baseline_ancestor(procs, n, i, baseline, nbaseline);
            if (!included) continue;
            out[out_n].pid = procs[i].pid;
            out[out_n].start = procs[i].start;
            out[out_n].session = procs[i].session;
            int old = track_find(prev, nprev, procs[i].pid, procs[i].start);
            out[out_n].termed = old >= 0 ? prev[old].termed : 0;
            out_n++;
        }
    }
    (void)id;
    (void)launch_sid;
    (void)ever_running;
    (void)guard;
    sort_tracks(out, out_n);
    return out_n;
}

static void scan_liveness(struct proc_info *procs, int n, const struct rule_spec *spec,
                          const struct track *baseline, int nbaseline,
                          bool *source_alive, bool *helper_present) {
    *source_alive = false;
    *helper_present = false;
    for (int i = 0; i < n; i++) {
        if (!procs[i].active_profile) continue;
        if (cmd_is_launch_helper(procs[i].cmd, procs[i].cmd_len)) {
            if (!in_track(baseline, nbaseline, procs[i].pid, procs[i].start))
                *helper_present = true;
        }
        if (!spec->tree && spec->has_alive &&
            cmd_has_token(procs[i].cmd, procs[i].cmd_len, spec->alive))
            *source_alive = true;
    }
}

static bool tracks_equal(const struct track *a, int na, const struct track *b, int nb) {
    if (na != nb) return false;
    for (int i = 0; i < na; i++) {
        if (a[i].pid != b[i].pid || a[i].start != b[i].start || a[i].termed != b[i].termed)
            return false;
    }
    return true;
}

static const char *state_name(enum game_state state) {
    switch (state) {
        case GS_OPENING: return "opening";
        case GS_RUNNING: return "running";
        case GS_CLOSING: return "closing";
        default: return "none";
    }
}

static const char *stage_name(int stage) {
    switch (stage) {
        case ST_STARTING_CLIENT: return "starting_client";
        case ST_UPDATING_CLIENT: return "updating_client";
        case ST_SIGNING_IN: return "signing_in";
        case ST_SYNCING: return "syncing";
        case ST_INSTALLING: return "installing";
        case ST_PREPARING_GRAPHICS: return "preparing_graphics";
        case ST_LAUNCHING: return "launching";
        case ST_CLOSING_GAME: return "closing_game";
        case ST_CLOSING_CLIENT: return "closing_client";
        default: return "none";
    }
}

static int stage_parse(const char *name) {
    for (int i = ST_STARTING_CLIENT; i <= ST_CLOSING_CLIENT; i++) {
        if (strcmp(name, stage_name(i)) == 0) return i;
    }
    return ST_NONE;
}

static bool source_has_client(void) {
    return strcmp(g_attention_rule, "steam-log") == 0;
}

static void set_client_listening(bool listening) {
    if (g_client_listening == listening) return;
    g_client_listening = listening;
    write_state_file();
}

static void write_state_file(void) {
    if (!g_have_game) {
        unlink(STATE_FILE);
        return;
    }
    char tmp[256];
    FILE *f = open_atomic_file(STATE_FILE, tmp, sizeof tmp);
    if (!f) return;
    fprintf(f, "source %s\nid %s\nstate %s\never %d\nrule %s\nlaunch_sid %lu\nrun %llu\n",
            g_source, g_id, state_name(g_state), g_ever_running, g_rule,
            g_launch_sid, g_run);
    fprintf(f, "client_listening %d\n", g_client_listening ? 1 : 0);
    if (g_client_absent) fprintf(f, "client_absent 1\n");
    if (g_client_shutdown_seen) fprintf(f, "client_shutdown 1\n");
    if (g_stage != ST_NONE) {
        fprintf(f, "stage %s\n", stage_name(g_stage));
        if (g_progress >= 0) fprintf(f, "progress %d\n", g_progress);
    }
    if (g_end_reason[0]) fprintf(f, "end_reason %s\n", g_end_reason);
    if (g_end_message[0]) fprintf(f, "end_message %s\n", g_end_message);
    if (g_ack_outcome[0]) fprintf(f, "ack_outcome %s\n", g_ack_outcome);
    if (g_opening_cancelled) fprintf(f, "cancelled_opening 1\n");
    fprintf(f, "attention_rule %s\nattention %d\n",
            g_attention_rule[0] ? g_attention_rule : "-", g_attention ? 1 : 0);
    fprintf(f, "seen_alive %d\nlaunch_seen %d\nclose_timeout %d\nclose_deadline %lld\n",
            g_source_seen ? 1 : 0, g_launch_seen ? 1 : 0, g_close_timeout, g_close_deadline);
    if (g_client_updating) fprintf(f, "client_updating 1\n");
    if (g_update_restart) fprintf(f, "update_restart 1\n");
    for (int i = 0; i < g_nacks; i++) fprintf(f, "ack %s\n", g_acks[i]);
    for (int i = 0; i < g_nbaseline; i++)
        fprintf(f, "b %d %llu %lu\n", (int)g_baseline[i].pid, g_baseline[i].start,
                g_baseline[i].session);
    for (int i = 0; i < g_ntracked; i++)
        fprintf(f, "t %d %llu %d\n", (int)g_tracked[i].pid, g_tracked[i].start,
                g_tracked[i].termed ? 1 : 0);
    finish_atomic_file(f, STATE_FILE, tmp);
}

static void write_guard_file(void) {
    if (!g_guard.active) {
        unlink(GUARD_FILE);
        return;
    }
    char tmp[256];
    FILE *f = open_atomic_file(GUARD_FILE, tmp, sizeof tmp);
    if (!f) return;
    fprintf(f, "source %s\nid %s\nrule %s\nseen_alive %d\nclose_timeout %d\nclose_deadline %lld\ncreated %lld\nlaunch_sid %lu\n",
            g_guard.source, g_guard.id, g_guard.rule, g_guard.source_seen ? 1 : 0,
            g_guard.close_timeout, g_guard.close_deadline, g_guard.created_ms,
            g_guard.launch_sid);
    for (int i = 0; i < g_guard.nbaseline; i++)
        fprintf(f, "b %d %llu %lu\n", (int)g_guard.baseline[i].pid,
                g_guard.baseline[i].start, g_guard.baseline[i].session);
    for (int i = 0; i < g_guard.ntracked; i++)
        fprintf(f, "t %d %llu %d\n", (int)g_guard.tracked[i].pid,
                g_guard.tracked[i].start, g_guard.tracked[i].termed ? 1 : 0);
    finish_atomic_file(f, GUARD_FILE, tmp);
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

static void send_state_report(void) {
    if (!g_have_game) return;
    char body[768];
    char extra[256] = "";
    if (g_attention && g_state == GS_OPENING) {
        strncat(extra, ",\"attention\":true", sizeof extra - strlen(extra) - 1);
    }
    if (g_stage != ST_NONE) {
        char part[128];
        snprintf(part, sizeof part, ",\"stage\":\"%s\"", stage_name(g_stage));
        strncat(extra, part, sizeof extra - strlen(extra) - 1);
        if (g_progress >= 0) {
            snprintf(part, sizeof part, ",\"progress\":%d", g_progress);
            strncat(extra, part, sizeof extra - strlen(extra) - 1);
        }
    }
    snprintf(body, sizeof body,
             "{\"state\":\"%s\",\"source\":\"%s\",\"id\":\"%s\"%s}",
             state_name(g_state), g_source, g_id, extra);
    long long now = now_ms();
    g_last_report_valid = true;
    g_last_state = g_state;
    g_last_stage = g_stage;
    g_last_progress = g_progress;
    g_last_attention = (g_attention && g_state == GS_OPENING) ? 1 : 0;
    g_last_report_ms = now;
    g_report_pending = false;
    report_json(body);
}

static bool report_differs_only_progress(void) {
    return g_last_report_valid && g_last_state == (int)g_state &&
           g_last_stage == g_stage &&
           g_last_attention == ((g_attention && g_state == GS_OPENING) ? 1 : 0);
}

static void report_state_change(void) {
    if (!g_have_game) return;
    if (!g_last_report_valid) {
        send_state_report();
        return;
    }
    int cur_att = (g_attention && g_state == GS_OPENING) ? 1 : 0;
    if (g_last_state == (int)g_state && g_last_stage == g_stage &&
        g_last_progress == g_progress && g_last_attention == cur_att) {
        g_report_pending = false;
        return;
    }
    if (report_differs_only_progress() && now_ms() - g_last_report_ms < 1000) {
        g_report_pending = true;
        return;
    }
    send_state_report();
}

static void flush_pending_report(void) {
    if (!g_have_game || !g_report_pending) return;
    if (now_ms() - g_last_report_ms < 1000) return;
    int cur_att = (g_attention && g_state == GS_OPENING) ? 1 : 0;
    if (g_last_report_valid && g_last_state == (int)g_state && g_last_stage == g_stage &&
        g_last_progress == g_progress && g_last_attention == cur_att) {
        g_report_pending = false;
        return;
    }
    send_state_report();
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


static bool valid_attention_rule(const char *rule) {
    return rule && (!strcmp(rule, "steam-log") || !strcmp(rule, "-"));
}

/* A waiting step raises attention only after a delay so a self-answering step
 * (ShowInterstitials/ProcessingShaderCache/CreatingProcess normally answer in
 * under 15 s) does not flash the source window (Z3). Tests may shorten it with
 * the root-only hook. */
#define ATTENTION_DELAY_MS 15000
static int attention_delay_ms(void) {
    char buf[32];
    if (read_file(CTL "/test-attention-delay-ms", buf, sizeof buf)) {
        long v = atol(buf);
        if (v > 0 && v <= 60000) return (int)v;
    }
    return ATTENTION_DELAY_MS;
}

static void att_stop(void) {
    if (g_att_fd >= 0) {
        close(g_att_fd);
        g_att_fd = -1;
    }
    if (g_att_pid > 0) {
        kill(g_att_pid, SIGTERM);
        for (int i = 0; i < 20; i++) {
            if (waitpid(g_att_pid, NULL, WNOHANG) > 0 || errno == ECHILD) break;
            msleep(10);
        }
        g_att_pid = -1;
    }
}

static bool parse_game_action_line(const char *line, const char *appid,
                                   int *action_out) {
    const char *p = strstr(line, "GameAction [AppID ");
    if (!p) return false;
    p += strlen("GameAction [AppID ");
    size_t alen = strlen(appid);
    if (strncmp(p, appid, alen) != 0) return false;
    char after = p[alen];
    if ((after >= '0' && after <= '9') ||
        (after != ',' && after != ']' && after != ' '))
        return false;
    p += alen;
    p = strstr(p, "ActionID ");
    if (!p) return false;
    p += strlen("ActionID ");
    if (*p < '0' || *p > '9') return false;
    int action = 0;
    while (*p >= '0' && *p <= '9') {
        if (action < 100000000) action = action * 10 + (*p - '0');
        p++;
    }
    *action_out = action;
    return true;
}

static bool line_executes_url(const char *line, const char *appid) {
    const char *p = strstr(line, "ExecuteSteamURL:");
    if (!p) return false;
    p = strstr(p, "steam://rungameid/");
    if (!p) return false;
    p += strlen("steam://rungameid/");
    size_t alen = strlen(appid);
    if (strncmp(p, appid, alen) != 0) return false;
    char next = p[alen];
    return !(next >= '0' && next <= '9');
}

struct att_state {
    int max_action;
    bool action_ended;
    bool pending;
    bool attention;
    long long deadline;
    long long install_deadline;
};

/* Apply one console_log line to the action tracking state. Action ids only
 * mean something within one Steam run: a Console Log Start line begins a new
 * numbering, in the baseline and while following live (X1). Lines written
 * before this launch's watcher only update the baseline; only live lines may
 * raise attention or report a failure (L79). Returns true when this was the
 * current launch's failure line. */
static void att_emit(const char *fmt, ...) {
    char buf[128];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    if (n <= 0) return;
    size_t len = (size_t)n < sizeof buf ? (size_t)n : sizeof buf - 1;
    size_t off = 0;
    while (off < len) {
        ssize_t w = write(1, buf + off, len - off);
        if (w < 0) {
            if (errno == EINTR) continue;
            break;
        }
        off += (size_t)w;
    }
}

static bool is_shader_cache_step(const char *line) {
    const char *p = strstr(line, "LaunchApp waiting for user response to ");
    if (!p) return false;
    p += strlen("LaunchApp waiting for user response to ");
    const char *want = "ProcessingShaderCache";
    size_t wlen = strlen(want);
    if (strncmp(p, want, wlen) != 0) return false;
    char after = p[wlen];
    return after == '\0' || after == ' ' || after == '"' || after == '\t';
}

static bool task_name_for_line(const char *line, char *task, size_t task_sz) {
    const char *p = strstr(line, "LaunchApp changed task to ");
    if (!p) return false;
    p += strlen("LaunchApp changed task to ");
    size_t n = 0;
    while (*p && *p != ' ' && *p != '"' && *p != '\t' && n + 1 < task_sz)
        task[n++] = *p++;
    task[n] = '\0';
    return n > 0;
}

static int stage_for_task(const char *line) {
    char task[64];
    if (!task_name_for_line(line, task, sizeof task)) return ST_NONE;
    if (strcmp(task, "SynchronizingCloud") == 0 ||
        strcmp(task, "SynchronizingStats") == 0)
        return ST_SYNCING;
    if (strcmp(task, "DownloadingDepots") == 0)
        return ST_INSTALLING;
    if (strcmp(task, "ProcessingShaderCache") == 0)
        return ST_PREPARING_GRAPHICS;
    if (strcmp(task, "Failed") == 0 ||
        strcmp(task, "ProcessingInstallScript") == 0)
        return ST_NONE;
    if (task[0] != '\0') return ST_LAUNCHING;
    return ST_NONE;
}

/* Apply one console_log line to the action tracking state. Action ids only
 * mean something within one Steam run: a Console Log Start line begins a new
 * numbering, in the baseline and while following live (X1). Lines written
 * before this launch's watcher only update the baseline; only live lines may
 * raise attention, change stages or report a failure (L79). Returns true when
 * this was the current launch's failure line. */
static bool process_action_line(const char *line, const char *appid,
                                struct att_state *st, bool live, int delay_ms) {
    if (strstr(line, "Console Log Start")) {
        st->max_action = 0;
        st->action_ended = false;
        st->pending = false;
        st->install_deadline = 0;
        if (live && st->attention) {
            st->attention = false;
            att_emit("A0\n");
        }
        if (live) att_emit("C\n");
        return false;
    }
    if (strstr(line, "Client version:")) {
        if (live) att_emit("C\n");
        return false;
    }
    if (line_executes_url(line, appid)) {
        st->action_ended = false;
        st->install_deadline = 0;
        if (live) att_emit("T:launching\n");
        return false;
    }
    int action = 0;
    if (!parse_game_action_line(line, appid, &action)) return false;
    if (action < st->max_action) return false;
    if (action == st->max_action && st->action_ended) return false;
    if (action > st->max_action) {
        st->max_action = action;
        st->action_ended = false;
        st->pending = false;
        st->install_deadline = 0;
        if (live && st->attention) {
            st->attention = false;
            att_emit("A0\n");
        }
    }
    /* A LaunchApp failed line for the current action and this appid is
     * knowledge that the launch ended before the game ran (L79). */
    if (strstr(line, "LaunchApp failed with ") ||
        strstr(line, "changed task to Failed")) {
        st->action_ended = true;
        st->install_deadline = 0;
        if (live) att_emit("F\n");
        return live;
    }
    char task[64] = {0};
    bool has_task = task_name_for_line(line, task, sizeof task);
    if (has_task && strcmp(task, "ProcessingInstallScript") == 0) {
        if (live && st->install_deadline == 0)
            st->install_deadline = now_ms() + INSTALL_SCRIPT_STAGE_DELAY_MS;
        return false;
    }
    if (has_task) st->install_deadline = 0;
    int task_stage = stage_for_task(line);
    if (live && task_stage != ST_NONE)
        att_emit("T:%s\n", stage_name(task_stage));
    if (strstr(line, "LaunchApp waiting for user response to ")) {
        if (live && !is_shader_cache_step(line)) {
            st->pending = true;
            st->deadline = now_ms() + delay_ms;
        }
    } else if (strstr(line, "LaunchApp continues with user response") ||
               strstr(line, "changed task to Completed")) {
        st->pending = false;
        st->install_deadline = 0;
        if (live && st->attention) {
            st->attention = false;
            att_emit("A0\n");
        }
        if (strstr(line, "changed task to Completed")) st->action_ended = true;
    }
    return false;
}

/* Read only the existing log tail (1 MiB) to learn the latest action count and
 * whether that action already ended, resetting the numbering at every Console
 * Log Start so lines of an earlier Steam run never apply. If the current run's
 * start line is older than the window, the window holds only its own lines.
 * Lines before the launch request are never acted on, but their action number
 * keeps an old Failed line ignored. A trailing partial line started before
 * this watcher is returned in tail to complete with the live bytes. */
static void baseline_action_state(int fd, off_t size, const char *appid,
                                  struct att_state *st,
                                  char *tail, size_t *tail_len) {
    st->max_action = 0;
    st->action_ended = false;
    st->pending = false;
    st->deadline = 0;
    st->install_deadline = 0;
    *tail_len = 0;
    if (size <= 0) return;
    off_t start = size > 1048576 ? size - 1048576 : 0;
    bool skip_partial = start > 0;
    char buf[4096], line[4096];
    size_t line_len = 0;
    off_t pos = start;
    while (pos < size) {
        size_t want = (size - pos) < (off_t)sizeof buf
                          ? (size_t)(size - pos)
                          : sizeof buf;
        ssize_t n = pread(fd, buf, want, pos);
        if (n < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (n == 0) break;
        pos += n;
        for (ssize_t i = 0; i < n; i++) {
            char c = buf[i];
            if (c == '\n' || c == '\r') {
                if (skip_partial) {
                    skip_partial = false;
                    line_len = 0;
                    continue;
                }
                if (line_len > 0) {
                    line[line_len] = '\0';
                    line_len = 0;
                    process_action_line(line, appid, st, false, ATTENTION_DELAY_MS);
                }
            } else if (!skip_partial && line_len + 1 < sizeof line) {
                line[line_len++] = c;
            }
        }
    }
    if (!skip_partial && line_len > 0) {
        memcpy(tail, line, line_len);
        tail[line_len] = '\0';
        *tail_len = line_len;
    }
}

/* Incremental, bounded readers for the source's stage logs (T11). Each file
 * is opened non-blocking, never follows symlinks or FIFOs, starts after its
 * size at the client's start so older runs never count, and follows rotation
 * and truncation like console_log.txt. */
struct att_log {
    const char *path;
    int fd;
    bool exists_at_start;
    dev_t dev;
    ino_t ino;
    off_t init_size;
    off_t offset;
    bool started;
    bool skip_partial;
    char line[4096];
    size_t line_len;
};

struct att_log_ctx {
    const char *appid;
    bool shader_active;
};

static void att_log_snapshot(struct att_log *lg, const char *path) {
    memset(lg, 0, sizeof *lg);
    lg->path = path;
    lg->fd = -1;
    struct stat st;
    if (lstat(path, &st) == 0 && S_ISREG(st.st_mode)) {
        lg->exists_at_start = true;
        lg->dev = st.st_dev;
        lg->ino = st.st_ino;
        lg->init_size = st.st_size;
    }
}

static bool parse_ui_number(const char **pp, long long *out) {
    const char *p = *pp;
    long long v = 0;
    bool any = false;
    while (*p) {
        if (*p >= '0' && *p <= '9') {
            any = true;
            if (v < 100000000000LL) v = v * 10 + (*p - '0');
            p++;
        } else if (*p == ',') {
            p++;
        } else {
            break;
        }
    }
    if (!any) return false;
    *pp = p;
    *out = v;
    return true;
}

static void handle_bootstrap_line(const char *line, void *ctx) {
    (void)ctx;
    /* Steam writes Shutdown in bootstrap_log both when the first start-up
     * process hands over and when it accepts a shutdown request; a later
     * Startup line marks the next client run and cancels that sign. */
    if (strstr(line, "Shutdown")) {
        att_emit("S\n");
        return;
    }
    if (strstr(line, "Startup - ")) {
        att_emit("U\n");
        if (strstr(line, "Startup - updater built"))
            att_emit("T:starting_client\n");
        return;
    }
    const char *dl = strstr(line, "Downloading update (");
    if (dl) {
        const char *p = dl + strlen("Downloading update (");
        long long have = 0, total = 0;
        if (parse_ui_number(&p, &have)) {
            while (*p == ' ') p++;
            if (strncmp(p, "of", 2) == 0) {
                p += 2;
                while (*p == ' ') p++;
                if (parse_ui_number(&p, &total) && total > 0) {
                    long long pct = have * 100 / total;
                    if (pct < 0) pct = 0;
                    if (pct > 100) pct = 100;
                    att_emit("P:updating_client:%lld\n", pct);
                }
            }
        }
        return;
    }
    /* Real Steam writes `Startup - updater built` on every normal start;
     * only an actual pending update/download/install means updating_client. */
    if (strstr(line, "Update complete, launching Steam...")) {
        att_emit("T:starting_client\n");
        return;
    }
    if (strstr(line, "Found pending update") ||
        strstr(line, "Downloading update") ||
        strstr(line, "Installing update...") ||
        strstr(line, "Extracting package..."))
        att_emit("T:updating_client\n");
}

static void handle_login_line(const char *line, void *ctx) {
    (void)ctx;
    if (strstr(line, "SetLoginState: Success - OK")) att_emit("L\n");
}

static void handle_shader_line(const char *line, void *ctx) {
    struct att_log_ctx *c = ctx;
    const char *p = strstr(line, "Still replaying ");
    if (p) {
        p += strlen("Still replaying ");
        size_t alen = strlen(c->appid);
        if (strncmp(p, c->appid, alen) != 0) return;
        char after = p[alen];
        if (!(after == ' ' || after == '(')) return;
        p += alen;
        const char *lp = strchr(p, '(');
        if (!lp) return;
        lp++;
        long long pct = 0;
        if (!parse_ui_number(&lp, &pct)) return;
        if (pct < 0) pct = 0;
        if (pct > 100) pct = 100;
        c->shader_active = true;
        att_emit("P:preparing_graphics:%lld\n", pct);
        return;
    }
    if (c->shader_active && strstr(line, "Done with replay")) {
        c->shader_active = false;
        att_emit("T:launching\n");
    }
}

typedef void (*att_line_fn)(const char *, void *);

/* Read new bytes from one stage log; returns true when bytes were read. */
static bool att_log_read(struct att_log *lg, att_line_fn on_line, void *ctx) {
    if (lg->fd < 0) {
        struct stat pst;
        if (lstat(lg->path, &pst) != 0 || !S_ISREG(pst.st_mode)) return false;
        int fd = open(lg->path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
        if (fd < 0) return false;
        struct stat fst;
        if (fstat(fd, &fst) != 0 || !S_ISREG(fst.st_mode)) {
            close(fd);
            return false;
        }
        lg->fd = fd;
        lg->dev = fst.st_dev;
        lg->ino = fst.st_ino;
        lg->line_len = 0;
        if (!lg->started) {
            lg->started = true;
            if (lg->exists_at_start && fst.st_dev == lg->dev &&
                fst.st_ino == lg->ino && fst.st_size >= lg->init_size) {
                lg->offset = lg->init_size;
                if (lg->init_size > 0) {
                    char c = 0;
                    if (pread(fd, &c, 1, lg->init_size - 1) == 1 &&
                        c != '\n' && c != '\r')
                        lg->skip_partial = true;
                }
            } else {
                lg->offset = 0;
                lg->skip_partial = false;
            }
        } else {
            lg->offset = 0;
            lg->skip_partial = false;
        }
    } else {
        struct stat pst;
        if (lstat(lg->path, &pst) != 0 || !S_ISREG(pst.st_mode) ||
            pst.st_dev != lg->dev || pst.st_ino != lg->ino) {
            close(lg->fd);
            lg->fd = -1;
            return false;
        }
        struct stat fst;
        if (fstat(lg->fd, &fst) != 0) {
            close(lg->fd);
            lg->fd = -1;
            return false;
        }
        if (fst.st_size < lg->offset) {
            lg->offset = 0;
            lg->line_len = 0;
            lg->skip_partial = false;
        }
    }
    if (lseek(lg->fd, lg->offset, SEEK_SET) < 0) {
        close(lg->fd);
        lg->fd = -1;
        return false;
    }
    char buf[4096];
    ssize_t n = read(lg->fd, buf, sizeof buf);
    if (n <= 0) return false;
    lg->offset += n;
    for (ssize_t i = 0; i < n; i++) {
        char ch = buf[i];
        if (lg->skip_partial) {
            if (ch == '\n' || ch == '\r') lg->skip_partial = false;
            continue;
        }
        if (ch == '\n' || ch == '\r') {
            if (lg->line_len > 0) {
                lg->line[lg->line_len] = '\0';
                lg->line_len = 0;
                on_line(lg->line, ctx);
            }
        } else if (lg->line_len + 1 < sizeof lg->line) {
            lg->line[lg->line_len++] = ch;
        }
    }
    return true;
}

struct console_reader {
    struct att_log log;
    struct att_state st;
    bool first_open;
    bool next_old;
};

static void console_open_initial(struct console_reader *cr, const char *appid,
                                 int delay_ms) {
    struct att_log *lg = &cr->log;
    struct stat pst;
    if (lstat(lg->path, &pst) != 0 || !S_ISREG(pst.st_mode)) return;
    int fd = open(lg->path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return;
    struct stat fst;
    if (fstat(fd, &fst) != 0 || !S_ISREG(fst.st_mode)) {
        close(fd);
        return;
    }
    lg->fd = fd;
    lg->dev = fst.st_dev;
    lg->ino = fst.st_ino;
    lg->started = true;
    lg->line_len = 0;
    if (lg->exists_at_start && fst.st_dev == lg->dev && fst.st_ino == lg->ino &&
        fst.st_size >= lg->init_size) {
        size_t tail_len = 0;
        baseline_action_state(fd, lg->init_size, appid, &cr->st,
                              lg->line, &tail_len);
        lg->line_len = tail_len;
        lg->skip_partial = false;
        cr->first_open = false;
        lg->offset = lg->init_size;
        cr->st.pending = false;
        /* A partial old line carried into the live reader is processed as an
         * old line (not live) when its newline arrives. */
        cr->next_old = tail_len > 0;
        (void)delay_ms;
    } else {
        lg->offset = 0;
        lg->skip_partial = false;
        cr->first_open = false;
        cr->next_old = false;
    }
}

static void att_child_loop(const char *appid, int delay_ms) {
    signal(SIGTERM, SIG_DFL);
    signal(SIGINT, SIG_DFL);
    signal(SIGPIPE, SIG_IGN);
    prctl(PR_SET_PDEATHSIG, SIGTERM);
    int nsfd = open(CTL "/profile.mnt", O_RDONLY | O_CLOEXEC);
    if (nsfd < 0 || setns(nsfd, CLONE_NEWNS) != 0) _exit(1);
    close(nsfd);
    setgroups(0, NULL);
    if (setgid(1000) != 0 || setuid(1000) != 0) _exit(1);
    const char *base = "/home/player/.local/share/Steam/logs/";
    char paths[4][256];
    snprintf(paths[0], sizeof paths[0], "%sconsole_log.txt", base);
    snprintf(paths[1], sizeof paths[1], "%sbootstrap_log.txt", base);
    snprintf(paths[2], sizeof paths[2], "%ssteamui_login.txt", base);
    snprintf(paths[3], sizeof paths[3], "%sshader_log.txt", base);
    struct console_reader cr;
    memset(&cr, 0, sizeof cr);
    cr.first_open = true;
    att_log_snapshot(&cr.log, paths[0]);
    struct att_log boot, login, shader;
    att_log_snapshot(&boot, paths[1]);
    att_log_snapshot(&login, paths[2]);
    att_log_snapshot(&shader, paths[3]);
    struct att_log_ctx lctx = { .appid = appid, .shader_active = false };
    att_emit("R\n");
    while (getppid() != 1) {
        if (cr.first_open) console_open_initial(&cr, appid, delay_ms);
        struct att_log *lg = &cr.log;
        if (lg->fd < 0 && !cr.first_open) {
            struct stat pst;
            if (lstat(lg->path, &pst) == 0 && S_ISREG(pst.st_mode)) {
                int fd = open(lg->path, O_RDONLY | O_NONBLOCK | O_CLOEXEC |
                              O_NOFOLLOW);
                if (fd >= 0) {
                    struct stat fst;
                    if (fstat(fd, &fst) == 0 && S_ISREG(fst.st_mode)) {
                        lg->fd = fd;
                        lg->dev = fst.st_dev;
                        lg->ino = fst.st_ino;
                        lg->offset = 0;
                        lg->line_len = 0;
                        lg->skip_partial = false;
                        cr.next_old = false;
                    } else {
                        close(fd);
                    }
                }
            }
        }
        if (lg->fd >= 0) {
            struct stat st_fs;
            if (fstat(lg->fd, &st_fs) != 0) {
                close(lg->fd);
                lg->fd = -1;
            } else {
                struct stat pst;
                if (lstat(lg->path, &pst) != 0 || !S_ISREG(pst.st_mode) ||
                    pst.st_dev != st_fs.st_dev || pst.st_ino != st_fs.st_ino) {
                    close(lg->fd);
                    lg->fd = -1;
                } else {
                    if (st_fs.st_size < lg->offset) {
                        lg->offset = 0;
                        lg->line_len = 0;
                        cr.next_old = false;
                    }
                    if (lseek(lg->fd, lg->offset, SEEK_SET) >= 0) {
                        char buf[4096];
                        ssize_t n = read(lg->fd, buf, sizeof buf);
                        if (n > 0) {
                            lg->offset += n;
                            for (ssize_t i = 0; i < n; i++) {
                                char c = buf[i];
                                if (c == '\n' || c == '\r') {
                                    if (lg->line_len > 0) {
                                        lg->line[lg->line_len] = '\0';
                                        lg->line_len = 0;
                                        bool live = !cr.next_old;
                                        cr.next_old = false;
                                        if (process_action_line(lg->line, appid,
                                                                &cr.st, live,
                                                                delay_ms)) {
                                            close(lg->fd);
                                            _exit(0);
                                        }
                                    }
                                } else if (lg->line_len + 1 < sizeof lg->line) {
                                    lg->line[lg->line_len++] = c;
                                }
                            }
                        }
                    }
                }
            }
        }
        att_log_read(&boot, handle_bootstrap_line, NULL);
        att_log_read(&login, handle_login_line, NULL);
        att_log_read(&shader, handle_shader_line, &lctx);
        if (cr.st.install_deadline > 0 && now_ms() >= cr.st.install_deadline) {
            cr.st.install_deadline = 0;
            att_emit("T:installing\n");
        }
        if (cr.st.pending && now_ms() >= cr.st.deadline) {
            cr.st.pending = false;
            if (!cr.st.attention) {
                cr.st.attention = true;
                att_emit("A1\n");
            }
        }
        msleep(50);
    }
    _exit(0);
}

static void set_stage_now(int st, int progress) {
    if (st == ST_NONE) progress = -1;
    if (progress < 0 || progress > 100) progress = -1;
    bool updating = g_client_updating;
    if (st == ST_UPDATING_CLIENT) updating = true;
    else if (st != ST_CLOSING_GAME && st != ST_CLOSING_CLIENT) updating = false;
    if (g_stage == st && g_progress == progress && updating == g_client_updating)
        return;
    g_stage = st;
    g_progress = progress;
    g_client_updating = updating;
    write_state_file();
    report_state_change();
}

static void set_client_updating_flag(bool updating) {
    if (g_client_updating == updating) return;
    g_client_updating = updating;
    write_state_file();
}

static void att_handle_event(const char *line, bool *failed) {
    if (strcmp(line, "A1") == 0 || strcmp(line, "A0") == 0) {
        int next = line[1] == '1' ? 1 : 0;
        if (next != g_attention) {
            g_attention = next;
            if (g_state != GS_OPENING) g_attention = 0;
            write_state_file();
            report_state_change();
        }
        return;
    }
    if (strcmp(line, "F") == 0) {
        *failed = true;
        return;
    }
    if (strcmp(line, "S") == 0) {
        /* Only a client run that was already listening, after a shutdown
         * request was sent, can accept the request; a hand-over Shutdown
         * while still starting is not a sign of closing. */
        if (g_state == GS_CLOSING && g_client_listening &&
            client_request_was_sent() && !g_client_shutdown_seen) {
            g_client_shutdown_seen = true;
            write_state_file();
        }
        return;
    }
    if (strcmp(line, "U") == 0) {
        if (g_state == GS_CLOSING && g_client_shutdown_seen) {
            g_client_shutdown_seen = false;
            write_state_file();
        }
        return;
    }
    if (strcmp(line, "C") == 0) {
        if (g_state != GS_OPENING) g_update_restart = 0;
        set_client_listening(true);
        if (g_state == GS_CLOSING) {
            set_client_updating_flag(false);
            return;
        }
        if (g_stage == ST_NONE || g_stage == ST_STARTING_CLIENT ||
            g_stage == ST_UPDATING_CLIENT || g_stage == ST_SIGNING_IN)
            set_stage_now(ST_SIGNING_IN, -1);
        return;
    }
    if (strcmp(line, "L") == 0) {
        if (g_state != GS_OPENING) g_update_restart = 0;
        set_client_listening(true);
        if (g_state == GS_CLOSING) {
            set_client_updating_flag(false);
            return;
        }
        if (g_stage == ST_NONE || g_stage == ST_STARTING_CLIENT ||
            g_stage == ST_UPDATING_CLIENT || g_stage == ST_SIGNING_IN)
            set_stage_now(ST_LAUNCHING, -1);
        return;
    }
    if (strncmp(line, "T:", 2) == 0) {
        int st = stage_parse(line + 2);
        if (st == ST_NONE) return;
        bool was_updating = g_client_updating || g_stage == ST_UPDATING_CLIENT;
        if (st == ST_UPDATING_CLIENT ||
            (st == ST_STARTING_CLIENT && was_updating))
            g_update_restart = 1;
        else if (st != ST_STARTING_CLIENT && st != ST_UPDATING_CLIENT &&
                 g_state != GS_OPENING)
            g_update_restart = 0;
        if (st == ST_STARTING_CLIENT || st == ST_UPDATING_CLIENT)
            set_client_listening(false);
        else if (g_state != GS_CLOSING)
            set_client_listening(true);
        if (g_state == GS_CLOSING) {
            set_client_updating_flag(st == ST_UPDATING_CLIENT);
            return;
        }
        set_stage_now(st, -1);
        return;
    }
    if (strncmp(line, "P:", 2) == 0) {
        const char *p = line + 2;
        const char *colon = strchr(p, ':');
        if (!colon) return;
        char name[32];
        size_t n = (size_t)(colon - p);
        if (n >= sizeof name) return;
        memcpy(name, p, n);
        name[n] = '\0';
        int st = stage_parse(name);
        if (st == ST_NONE) return;
        char *endp = NULL;
        long v = strtol(colon + 1, &endp, 10);
        if (endp == colon + 1) return;
        if (v < 0) v = 0;
        if (v > 100) v = 100;
        if (g_state == GS_CLOSING) {
            set_client_updating_flag(st == ST_UPDATING_CLIENT);
            return;
        }
        if (st == ST_UPDATING_CLIENT) {
            g_update_restart = 1;
            set_client_listening(false);
        }
        set_stage_now(st, (int)v);
        return;
    }
}

static void att_start(void) {
    if (g_att_pid > 0 || g_att_fd >= 0) return;
    if (strcmp(g_attention_rule, "steam-log") != 0) return;
    if (!g_have_game) return;
    if (g_state != GS_OPENING &&
        !(g_state == GS_CLOSING && g_stage == ST_CLOSING_CLIENT))
        return;
    int pfd[2];
    if (pipe(pfd) != 0) return;
    int flags = fcntl(pfd[0], F_GETFL, 0);
    if (flags >= 0) fcntl(pfd[0], F_SETFL, flags | O_NONBLOCK);
    fcntl(pfd[0], F_SETFD, FD_CLOEXEC);
    int delay_ms = attention_delay_ms();
    pid_t pid = fork();
    if (pid == 0) {
        close(pfd[0]);
        dup2(pfd[1], 1);
        close(pfd[1]);
        att_child_loop(g_id, delay_ms);
        _exit(0);
    }
    close(pfd[1]);
    if (pid < 0) {
        close(pfd[0]);
        return;
    }
    g_att_pid = pid;
    g_att_fd = pfd[0];
    g_att_buf_len = 0;
    /* Wait briefly for the reader to snapshot the starting log sizes before
     * the launch ack lets launch.sh start the client. */
    long long deadline = now_ms() + 1500;
    while (now_ms() < deadline) {
        struct pollfd p = { .fd = g_att_fd, .events = POLLIN };
        int pr = poll(&p, 1, 50);
        if (pr > 0) {
            ssize_t n = read(g_att_fd, g_att_buf + g_att_buf_len,
                             sizeof g_att_buf - g_att_buf_len - 1);
            if (n <= 0) break;
            g_att_buf_len += (size_t)n;
            g_att_buf[g_att_buf_len] = '\0';
            char *ready = strstr(g_att_buf, "R\n");
            if (ready) {
                size_t consumed = (size_t)(ready - g_att_buf) + 2;
                size_t rest = g_att_buf_len - consumed;
                if (rest > 0) memmove(g_att_buf, g_att_buf + consumed, rest);
                g_att_buf_len = rest;
                g_att_buf[g_att_buf_len] = '\0';
                break;
            }
        } else if (pr < 0 && errno != EINTR) {
            break;
        }
    }
}

static void att_poll(void) {
    if (g_att_fd < 0) return;
    for (;;) {
        if (g_att_buf_len + 1 >= sizeof g_att_buf) g_att_buf_len = 0;
        ssize_t n = read(g_att_fd, g_att_buf + g_att_buf_len,
                         sizeof g_att_buf - g_att_buf_len - 1);
        if (n <= 0) break;
        g_att_buf_len += (size_t)n;
        g_att_buf[g_att_buf_len] = '\0';
    }
    bool failed = false;
    char *start = g_att_buf;
    for (;;) {
        char *nl = strchr(start, '\n');
        if (!nl) break;
        *nl = '\0';
        char *line = start;
        size_t len = strlen(line);
        if (len > 0 && line[len - 1] == '\r') line[len - 1] = '\0';
        if (line[0] && line[0] != 'R') att_handle_event(line, &failed);
        start = nl + 1;
    }
    size_t remain = (size_t)(g_att_buf + g_att_buf_len - start);
    if (remain > 0 && start != g_att_buf) memmove(g_att_buf, start, remain);
    g_att_buf_len = remain;
    g_att_buf[g_att_buf_len] = '\0';
    if (failed) {
        if (g_have_game && g_state == GS_OPENING)
            opening_failed("failed", "the game could not be opened");
    }
}

struct ctrack {
    pid_t pid;
    unsigned long long start;
    int termed;
    int main_client;
};

struct cstop_ctx {
    struct ctrack tr[MAX_TRACKED];
    int ntr;
};

static bool token_basename_is(const char *tok, size_t tlen, const char *want,
                              bool prefix) {
    const char *base = tok;
    size_t blen = tlen;
    for (size_t k = 0; k < tlen; k++) {
        if (tok[k] == '/') {
            base = tok + k + 1;
            blen = tlen - k - 1;
        }
    }
    size_t wlen = strlen(want);
    if (prefix) return blen >= wlen && memcmp(base, want, wlen) == 0;
    return blen == wlen && memcmp(base, want, wlen) == 0;
}

static bool proc_client_shape(const struct proc_info *p) {
    if (!p->cmd || p->cmd_len == 0) return false;
    size_t i = 0;
    while (i < p->cmd_len) {
        size_t start = i;
        while (i < p->cmd_len && p->cmd[i] != '\0') i++;
        size_t tlen = i - start;
        const char *tok = p->cmd + start;
        if (tlen == 10 && memcmp(tok, "-gamepadui", 10) == 0) return true;
        if (token_basename_is(tok, tlen, "steam", false)) return true;
        if (token_basename_is(tok, tlen, "steamwebhelper", true)) return true;
        if (token_basename_is(tok, tlen, "steamerrorreporter", true)) return true;
        if (token_basename_is(tok, tlen, "steam-runtime", true)) return true;
        if (token_basename_is(tok, tlen, "gameoverlayui", false)) return true;
        if (token_basename_is(tok, tlen, "fossilize_replay", false)) return true;
        if (i < p->cmd_len) i++;
    }
    return false;
}

/* A main client is a process carrying the source rule's alive token (for
 * Steam, `a:-gamepadui` in the rule written by oc-profile). Source-neutral:
 * the watcher never hardcodes the source's process names here, so the
 * source's own shutdown request (`steam -shutdown`) is never a main client. */
static bool proc_is_main_shape(const struct proc_info *p,
                               const struct rule_spec *spec) {
    if (!p->cmd || p->cmd_len == 0) return false;
    if (!spec || !spec->has_alive) return false;
    return cmd_has_token(p->cmd, p->cmd_len, spec->alive);
}

static bool ctrack_alive(const struct ctrack *t) {
    char state = 0, comm[32] = {0};
    pid_t ppid = 0;
    unsigned long long start = 0;
    if (!parse_stat(t->pid, &state, &ppid, &start, comm, sizeof comm, NULL))
        return false;
    return start == t->start;
}

static int ctx_find(const struct cstop_ctx *ctx, pid_t pid,
                    unsigned long long start) {
    for (int i = 0; i < ctx->ntr; i++) {
        if (ctx->tr[i].pid == pid && ctx->tr[i].start == start) return i;
    }
    return -1;
}

static int cscan_client(struct cstop_ctx *ctx,
                        const struct rule_spec *spec) {
    struct proc_info *procs = NULL;
    int n = collect_processes(&procs);
    struct cstop_ctx next;
    memset(&next, 0, sizeof next);
    for (int i = 0; i < ctx->ntr && next.ntr < MAX_TRACKED; i++) {
        if (!ctrack_alive(&ctx->tr[i])) continue;
        int idx = next.ntr++;
        next.tr[idx] = ctx->tr[i];
    }
    for (int pass = 0; pass < 4; pass++) {
        bool added = false;
        for (int i = 0; i < n && next.ntr < MAX_TRACKED; i++) {
            if (!procs[i].active_profile) continue;
            if (ctx_find(&next, procs[i].pid, procs[i].start) >= 0) continue;
            if (!proc_client_shape(&procs[i])) continue;
            int idx = next.ntr++;
            next.tr[idx].pid = procs[i].pid;
            next.tr[idx].start = procs[i].start;
            next.tr[idx].termed = 0;
            next.tr[idx].main_client =
                proc_is_main_shape(&procs[i], spec) ? 1 : 0;
            added = true;
        }
        if (!added) break;
    }
    *ctx = next;
    free_processes(procs, n);
    return ctx->ntr;
}

static bool ctx_has_main(const struct cstop_ctx *ctx) {
    for (int i = 0; i < ctx->ntr; i++) {
        if (ctx->tr[i].main_client) return true;
    }
    return false;
}

struct client_state {
    bool valid;
    bool steam;
    bool listening;
    bool client_absent;
    bool updating;
    bool shutdown_seen;
    bool has_spec;
    struct rule_spec spec;
    unsigned long long run;
};

/* Read the watcher's persisted game state without modifying it. Used to know
 * whether the client is still listening (ready to hear -shutdown), and which
 * opening this close belongs to so retries never reach a later opening. */
static void read_client_state(struct client_state *out) {
    memset(out, 0, sizeof *out);
    size_t max = 65536;
    char *buf = malloc(max);
    if (!buf) return;
    if (!read_file(STATE_FILE, buf, max)) {
        free(buf);
        return;
    }
    char source[64] = {0}, id[128] = {0}, state[32] = {0}, stage[32] = {0};
    char rule[256] = {0};
    int listening = -1, ever = 0, updating = 0;
    unsigned long long run = 0;
    char *save = NULL;
    char *line = strtok_r(buf, "\n", &save);
    while (line) {
        char key[32] = {0}, value[256] = {0};
        if (sscanf(line, "%31s %255s", key, value) == 2) {
            if (strcmp(key, "source") == 0) snprintf(source, sizeof source, "%s", value);
            else if (strcmp(key, "id") == 0) snprintf(id, sizeof id, "%s", value);
            else if (strcmp(key, "state") == 0) snprintf(state, sizeof state, "%s", value);
            else if (strcmp(key, "stage") == 0) snprintf(stage, sizeof stage, "%s", value);
            else if (strcmp(key, "rule") == 0) snprintf(rule, sizeof rule, "%s", value);
            else if (strcmp(key, "attention_rule") == 0 && strcmp(value, "steam-log") == 0)
                out->steam = true;
            else if (strcmp(key, "client_listening") == 0)
                listening = atoi(value) ? 1 : 0;
            else if (strcmp(key, "client_absent") == 0)
                out->client_absent = atoi(value) ? true : false;
            else if (strcmp(key, "client_updating") == 0)
                updating = atoi(value) ? 1 : 0;
            else if (strcmp(key, "client_shutdown") == 0)
                out->shutdown_seen = atoi(value) ? true : false;
            else if (strcmp(key, "ever") == 0)
                ever = atoi(value) ? 1 : 0;
            else if (strcmp(key, "run") == 0)
                run = strtoull(value, NULL, 10);
        }
        line = strtok_r(NULL, "\n", &save);
    }
    free(buf);
    if (!source[0] || !id[0] ||
        (strcmp(state, "opening") != 0 && strcmp(state, "running") != 0 &&
         strcmp(state, "closing") != 0))
        return;
    out->valid = true;
    out->run = run;
    out->listening = listening >= 0 ? (listening != 0) : (ever != 0);
    out->updating = updating != 0 || strcmp(stage, "updating_client") == 0;
    if (rule[0]) {
        parse_rule(rule, &out->spec);
        out->has_spec = true;
    }
}

static bool active_same(pid_t init_pid, unsigned long long init_start) {
    pid_t ip = 0;
    unsigned long long is = 0;
    if (!read_active(&ip, &is)) return false;
    return ip == init_pid && is == init_start;
}

static bool read_active_name(char *name, size_t name_sz) {
    char buf[512];
    if (!read_file(ACTIVE_FILE, buf, sizeof buf)) return false;
    char n[64] = {0};
    long init = 0;
    unsigned long long istart = 0;
    if (sscanf(buf, "%63s %ld %llu", n, &init, &istart) < 3) return false;
    if (name && name_sz > 0) snprintf(name, name_sz, "%s", n);
    return true;
}

enum client_marker_state {
    CM_PENDING = 1,
    CM_SENT = 2,
    CM_RESENT = 3
};

static bool read_client_marker(pid_t init_pid, unsigned long long init_start,
                               unsigned long long want_run,
                               long long *deadline_out, int *state_out,
                               long long *sent_out, unsigned long long *run_out,
                               int *listening_sent_out) {
    char buf[256];
    if (!read_file(CLIENT_MARKER_FILE, buf, sizeof buf)) return false;
    long init = 0;
    unsigned long long istart = 0;
    long long deadline = 0, sent_ms = 0;
    unsigned long long run = 0;
    int listening_sent = -1;
    char state[16] = {0};
    int got = sscanf(buf, "%ld %llu %lld %15s %lld %llu %d", &init, &istart,
                     &deadline, state, &sent_ms, &run, &listening_sent);
    if (got < 4) return false;
    if (init != (long)init_pid || istart != init_start) return false;
    /* A marker from another opening is never joined. */
    if (run != 0 && want_run != 0 && run != want_run) return false;
    int st = 0;
    if (strcmp(state, "pending") == 0) st = CM_PENDING;
    else if (strcmp(state, "sent") == 0) st = CM_SENT;
    else if (strcmp(state, "resent") == 0) st = CM_RESENT;
    else return false;
    if (deadline_out) *deadline_out = deadline;
    if (state_out) *state_out = st;
    if (sent_out) *sent_out = sent_ms;
    if (run_out) *run_out = run != 0 ? run : want_run;
    if (listening_sent_out) *listening_sent_out = got >= 7 ? listening_sent : -1;
    return true;
}

static bool write_client_marker(pid_t init_pid, unsigned long long init_start,
                                long long deadline, int state,
                                long long sent_ms, unsigned long long run,
                                int listening_sent) {
    const char *name = state == CM_RESENT ? "resent"
                     : state == CM_SENT ? "sent" : "pending";
    char text[224];
    snprintf(text, sizeof text, "%d %llu %lld %s %lld %llu %d\n", (int)init_pid,
             init_start, deadline, name, sent_ms, run, listening_sent);
    return write_atomic(CLIENT_MARKER_FILE, text);
}

/* True once the shared close has sent at least one shutdown request for the
 * current opening (the marker is written before the request helper runs). */
static bool client_request_was_sent(void) {
    char buf[256];
    if (!read_file(CLIENT_MARKER_FILE, buf, sizeof buf)) return false;
    long init = 0;
    unsigned long long istart = 0;
    long long deadline = 0, sent_ms = 0;
    unsigned long long run = 0;
    int listening_sent = 0;
    char state[16] = {0};
    int got = sscanf(buf, "%ld %llu %lld %15s %lld %llu %d", &init, &istart,
                     &deadline, state, &sent_ms, &run, &listening_sent);
    if (got < 4) return false;
    pid_t ip = 0;
    unsigned long long is = 0;
    if (read_active(&ip, &is) && (init != (long)ip || istart != is))
        return false;
    if (run != 0 && g_run != 0 && run != g_run) return false;
    return strcmp(state, "sent") == 0 || strcmp(state, "resent") == 0;
}

static bool lines_track_game_live_file(const char *path) {
    size_t max = 1024 * 1024;
    char *buf = malloc(max);
    if (!buf) return false;
    bool live = false;
    if (read_file(path, buf, max)) {
        char *save = NULL;
        char *line = strtok_r(buf, "\n", &save);
        while (line) {
            if (line[0] == 't' && line[1] == ' ') {
                int pid = 0;
                unsigned long long start = 0;
                if (sscanf(line + 2, "%d %llu", &pid, &start) >= 2 &&
                    pid > 1 && start > 0) {
                    char st = 0, comm[32] = {0};
                    pid_t ppid = 0;
                    unsigned long long cur = 0;
                    if (parse_stat(pid, &st, &ppid, &cur, comm, sizeof comm,
                                   NULL) &&
                        cur == start) {
                        live = true;
                        break;
                    }
                }
            }
            line = strtok_r(NULL, "\n", &save);
        }
    }
    free(buf);
    return live;
}

static bool game_tracked_processes_live(void) {
    return lines_track_game_live_file(STATE_FILE) ||
           lines_track_game_live_file(GUARD_FILE);
}

/* True while the source client is seen replacing its own files (updated by
 * the watcher and kept through the closing stage until the update ends). */
static bool game_state_client_updating(void) {
    char buf[4096];
    if (!read_file(STATE_FILE, buf, sizeof buf)) return false;
    bool flag = false, stage = false;
    char *save = NULL;
    char *line = strtok_r(buf, "\n", &save);
    while (line) {
        char key[32] = {0}, value[64] = {0};
        if (sscanf(line, "%31s %63s", key, value) == 2) {
            if (strcmp(key, "client_updating") == 0 && strcmp(value, "1") == 0)
                flag = true;
            else if (strcmp(key, "stage") == 0 &&
                     strcmp(value, "updating_client") == 0)
                stage = true;
        }
        line = strtok_r(NULL, "\n", &save);
    }
    return flag || stage;
}

static int client_default_timeout_ms(void) {
    char buf[32];
    if (read_file(CLIENT_HOOK_FILE, buf, sizeof buf)) {
        long v = strtol(buf, NULL, 10);
        if (v > 0 && v <= 600000) return (int)v;
    }
    return CLIENT_CLOSE_TIMEOUT_SECS * 1000;
}

/* Run steam -shutdown inside the profile namespaces as uid 1000. Returns the
 * root-side helper process group id, or -1. */
static pid_t spawn_shutdown_request(const char *profile_name) {
    char groups[512] = "--groups=2010";
    if (read_file(CTL "/groups", groups, sizeof groups)) {
        char *nl = strpbrk(groups, "\r\n");
        if (nl) *nl = '\0';
        if (strncmp(groups, "--groups=", 9) != 0) snprintf(groups, sizeof groups, "--groups=2010");
    }
    char profenv[128];
    snprintf(profenv, sizeof profenv, "OC_PROFILE=%s",
             profile_name && profile_name[0] ? profile_name : "player");
    pid_t pid = fork();
    if (pid != 0) return pid;
    setsid();
    int devnull = open("/dev/null", O_RDWR | O_CLOEXEC);
    if (devnull >= 0) {
        dup2(devnull, 0);
        dup2(devnull, 1);
        dup2(devnull, 2);
        if (devnull > 2) close(devnull);
    }
    signal(SIGTERM, SIG_DFL);
    signal(SIGINT, SIG_DFL);
    signal(SIGPIPE, SIG_DFL);
    char tbuf[16];
    snprintf(tbuf, sizeof tbuf, "%d", CLIENT_REQUEST_TIMEOUT_SECS);
    char *argv[64];
    int ac = 0;
    argv[ac++] = "timeout";
    argv[ac++] = tbuf;
    argv[ac++] = "nsenter";
    argv[ac++] = "--mount=/run/oc-ctl/profile.mnt";
    argv[ac++] = "--pid=/run/oc-ctl/profile.pidns";
    argv[ac++] = "--";
    argv[ac++] = "setpriv";
    argv[ac++] = "--reuid=1000";
    argv[ac++] = "--regid=1000";
    argv[ac++] = groups;
    argv[ac++] = "--inh-caps=-all";
    argv[ac++] = "--bounding-set=-all";
    argv[ac++] = "--no-new-privs";
    argv[ac++] = "--";
    argv[ac++] = "env";
    argv[ac++] = "-i";
    argv[ac++] = "HOME=/home/player";
    argv[ac++] = "USER=player";
    argv[ac++] = "LOGNAME=player";
    argv[ac++] = "PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
    argv[ac++] = "LANG=en_US.UTF-8";
    argv[ac++] = "DISPLAY=:0";
    argv[ac++] = "WAYLAND_DISPLAY=wayland-0";
    argv[ac++] = "XDG_RUNTIME_DIR=/tmp/xdg-player";
    argv[ac++] = "DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/xdg-player/bus";
    argv[ac++] = "PRESSURE_VESSEL_VARIABLE_DIR=/home/player/.local/share/open-console/pressure-vessel";
    argv[ac++] = profenv;
    argv[ac++] = "steam";
    argv[ac++] = "-shutdown";
    argv[ac++] = NULL;
    execvp("timeout", argv);
    _exit(127);
}

static void stop_marker_cleanup(void) {
    unlink(CLIENT_MARKER_FILE);
}

static void shutdown_child_cleanup(pid_t *sd_pid) {
    if (*sd_pid <= 0) return;
    int st = 0;
    pid_t r = waitpid(*sd_pid, &st, WNOHANG);
    if (r == 0) {
        kill(-*sd_pid, SIGTERM);
        kill(*sd_pid, SIGTERM);
        for (int i = 0; i < 20; i++) {
            r = waitpid(*sd_pid, &st, WNOHANG);
            if (r == *sd_pid || r < 0) break;
            msleep(10);
        }
        if (r == 0) {
            kill(-*sd_pid, SIGKILL);
            kill(*sd_pid, SIGKILL);
            waitpid(*sd_pid, &st, WNOHANG);
        }
    }
    *sd_pid = -1;
}

static long long client_resend_delay_ms(int timeout_ms) {
    long long delay = CLIENT_RESEND_AFTER_MS;
    long long scaled = timeout_ms / 4;
    if (scaled < 200) scaled = 200;
    if (scaled < delay) delay = scaled;
    return delay;
}

static long long client_retry_interval_ms(int timeout_ms, bool listening) {
    long long delay = client_resend_delay_ms(timeout_ms);
    /* While the client has not shown a sign of listening, a request may still
     * be dropped by its start-up; keep repeating at a bounded short interval
     * so a cancel in the first second closes in a few seconds, not 60. */
    if (!listening && delay > CLIENT_START_RETRY_MS) delay = CLIENT_START_RETRY_MS;
    return delay;
}

static int client_stop_run(int explicit_timeout_ms, bool forced) {
    int timeout_ms = explicit_timeout_ms > 0 ? explicit_timeout_ms
                                             : client_default_timeout_ms();
    pid_t init_pid = 0;
    unsigned long long init_start = 0;
    if (!read_active(&init_pid, &init_start)) {
        fprintf(stderr, "[oc-client-stop] no active profile\n");
        fflush(stderr);
        return 0;
    }
    char profile_name[64] = {0};
    read_active_name(profile_name, sizeof profile_name);
    int lockfd = open(CLIENT_LOCK_FILE, O_RDWR | O_CREAT | O_CLOEXEC, 0600);
    if (lockfd < 0) {
        fprintf(stderr, "[oc-client-stop] cannot open client close lock\n");
        fflush(stderr);
        return 1;
    }
    /* Joining an in-flight close-game may wait for its game wait plus the
     * full client close; an explicit timeout stays forced. */
    long long lock_wait_ms = explicit_timeout_ms > 0 ? (long long)timeout_ms
                                                     : CLIENT_CLOSE_LOCK_WAIT_MS;
    long long lock_deadline = now_ms() + lock_wait_ms;
    bool got_lock = false;
    while (now_ms() < lock_deadline) {
        if (!active_same(init_pid, init_start)) {
            close(lockfd);
            return 0;
        }
        if (flock(lockfd, LOCK_EX | LOCK_NB) == 0) {
            got_lock = true;
            break;
        }
        if (errno != EWOULDBLOCK && errno != EAGAIN) break;
        msleep(50);
    }
    if (!got_lock) {
        if (flock(lockfd, LOCK_EX | LOCK_NB) == 0) {
            got_lock = true;
        } else {
            fprintf(stderr, "[oc-client-stop] timed out joining another client close\n");
            fflush(stderr);
            close(lockfd);
            return 124;
        }
    }
    struct cstop_ctx ctx;
    memset(&ctx, 0, sizeof ctx);
    struct client_state cstate;
    read_client_state(&cstate);
    struct rule_spec main_spec = g_spec;
    if (cstate.valid && cstate.has_spec) main_spec = cstate.spec;
    unsigned long long run = cstate.valid ? cstate.run : 0;
    bool listening = cstate.valid ? cstate.listening : false;
    bool expect_client = cstate.valid && cstate.steam;
    long long marker_deadline = 0;
    int marker_state = 0;
    long long sent_ms = 0;
    unsigned long long marker_run = 0;
    int marker_listening_sent = -1;
    bool have_marker = read_client_marker(init_pid, init_start, run,
                                          &marker_deadline, &marker_state,
                                          &sent_ms, &marker_run,
                                          &marker_listening_sent);
    if (run == 0 && marker_run != 0) run = marker_run;
    long long close_deadline = now_ms() + timeout_ms;
    if (have_marker && marker_deadline > 0 &&
        marker_deadline < close_deadline)
        close_deadline = marker_deadline;
    int rc = 0;
    pid_t sd_pid = -1;
    int nclient = cscan_client(&ctx, &main_spec);
    bool saw_client = nclient > 0;
    bool marker_sent = have_marker && marker_state >= CM_SENT;
    if (nclient == 0 && !expect_client && !marker_sent) {
        fprintf(stderr, "[oc-client-stop] no client processes running\n");
        fflush(stderr);
        stop_marker_cleanup();
        flock(lockfd, LOCK_UN);
        close(lockfd);
        return 0;
    }
    if (!forced) {
        while (game_tracked_processes_live()) {
            if (!active_same(init_pid, init_start)) {
                rc = 0;
                goto done;
            }
            if (now_ms() >= close_deadline) {
                fprintf(stderr, "[oc-client-stop] game processes still live; not starting shutdown\n");
                fflush(stderr);
                rc = 1;
                goto done;
            }
            msleep(50);
        }
        nclient = cscan_client(&ctx, &main_spec);
        if (nclient > 0) saw_client = true;
    }
    long long gone_since = 0;
    bool saw_absent = false;
    bool awaiting_close_sign = marker_sent && listening;
    bool closing_seen = marker_sent && nclient > 0 && !ctx_has_main(&ctx) &&
                        (listening || awaiting_close_sign);
    int listening_requests = 0;
    if (marker_sent) {
        if (marker_listening_sent >= 0) listening_requests = marker_listening_sent;
        else if (listening) listening_requests = 1;
    }
    if (!listening) listening_requests = 0;
    struct cstop_ctx start_ctx = ctx;
    pid_t main_pid = 0;
    unsigned long long main_start = 0;
    for (int i = 0; i < ctx.ntr; i++) {
        if (ctx.tr[i].main_client) {
            main_pid = ctx.tr[i].pid;
            main_start = ctx.tr[i].start;
            break;
        }
    }
    long long next_request_at = 0;
    if (marker_sent) {
        fprintf(stderr, "[oc-client-stop] joining client close already requested\n");
        fflush(stderr);
        long long base = sent_ms > 0 ? sent_ms : now_ms();
        next_request_at = base + client_retry_interval_ms(timeout_ms, listening);
        if (next_request_at < now_ms()) next_request_at = now_ms();
    } else {
        write_client_marker(init_pid, init_start, close_deadline, CM_PENDING, 0,
                            run, 0);
    }
    bool logged_update = false;
    bool escalated_term = false;
    bool escalated_kill = false;
    long long term_deadline = 0;
    long long kill_deadline = 0;
    for (;;) {
        if (!active_same(init_pid, init_start)) {
            if (escalated_kill) rc = 4;
            else if (escalated_term) rc = 3;
            else rc = 0;
            break;
        }
        int st = 0;
        if (sd_pid > 0) {
            pid_t r = waitpid(sd_pid, &st, WNOHANG);
            if (r == sd_pid || r < 0) sd_pid = -1;
        }
        nclient = cscan_client(&ctx, &main_spec);
        long long now = now_ms();
        struct client_state cur_state;
        read_client_state(&cur_state);
        bool was_listening = listening;
        if (cur_state.valid) {
            /* Retries belong to this opening only; a later opening's state
             * stops them instead of sending it a shutdown request. */
            if (run != 0 && cur_state.run != 0 && cur_state.run != run) {
                fprintf(stderr, "[oc-client-stop] close belongs to an earlier opening; stopping\n");
                fflush(stderr);
                rc = 1;
                break;
            }
            if (run == 0 && cur_state.run != 0) run = cur_state.run;
            listening = cur_state.listening;
        }
        pid_t cur_main_pid = 0;
        unsigned long long cur_main_start = 0;
        for (int i = 0; i < ctx.ntr; i++) {
            if (ctx.tr[i].main_client) {
                cur_main_pid = ctx.tr[i].pid;
                cur_main_start = ctx.tr[i].start;
                break;
            }
        }
        bool restart_run = false;
        if (cur_main_pid != 0) {
            /* A restart is a genuinely new main process, never a lingering
             * child that was already present when the close started (even if
             * it carries the source's main token). */
            bool was_present =
                ctx_find(&start_ctx, cur_main_pid, cur_main_start) >= 0;
            if (main_pid != 0 && !was_present &&
                (cur_main_pid != main_pid || cur_main_start != main_start))
                restart_run = true;
            main_pid = cur_main_pid;
            main_start = cur_main_start;
        }
        if (restart_run) {
            /* A new client run is not the run that heard earlier requests:
             * its listening allowance starts from zero. */
            listening_requests = 0;
            awaiting_close_sign = false;
            if (listening && marker_sent) next_request_at = now;
        }
        if (!listening) {
            /* While the client is not listening (starting or restarted), no
             * listening allowance is spent and requests repeat every 1 s. */
            listening_requests = 0;
            awaiting_close_sign = false;
            if (marker_sent && (next_request_at == 0 ||
                next_request_at > now + CLIENT_START_RETRY_MS))
                next_request_at = now + CLIENT_START_RETRY_MS;
        } else if (!was_listening) {
            /* It just started listening again: ask this client once now. */
            if (marker_sent) next_request_at = now;
        }
        if (nclient == 0) {
            if (!saw_absent) {
                saw_absent = true;
                gone_since = now;
            }
            /* An update restart gap is not the end of the client either, but
             * an update absence with no client process at all is still finite
             * (15 s by default, shortened by the root-only hook). */
            long long confirm_ms;
            if (cur_state.valid && cur_state.client_absent)
                confirm_ms = CLIENT_CLOSE_CONFIRM_MS;
            else if (cur_state.valid && cur_state.updating)
                confirm_ms = update_gone_grace_ms();
            else if (awaiting_close_sign && !escalated_term)
                confirm_ms = CLIENT_CLOSE_CONFIRM_MS;
            else
                confirm_ms = source_gone_grace_ms();
            if (now - gone_since >= confirm_ms) {
                if (escalated_kill) rc = 4;
                else if (escalated_term) rc = 3;
                else rc = 0;
                break;
            }
        } else {
            saw_client = true;
            gone_since = 0;
            if (saw_absent) {
                /* A new client after an absence is a restart, not a heard
                 * close: wait for it to listen and keep asking it. */
                saw_absent = false;
                awaiting_close_sign = false;
            }
            if (!listening) {
                /* While starting, the 1 s repeats go on whatever the log
                 * says; a Startup line cancelled any accepted-shutdown sign. */
                awaiting_close_sign = false;
            }
            bool has_main = ctx_has_main(&ctx);
            if (listening && cur_state.valid && cur_state.shutdown_seen)
                closing_seen = true;
            else if (listening && marker_sent && !has_main)
                closing_seen = true;
            else
                closing_seen = false;
            bool updating = game_state_client_updating();
            if (updating) {
                if (!logged_update) {
                    fprintf(stderr, "[oc-client-stop] client update in progress; waiting before shutdown\n");
                    fflush(stderr);
                    logged_update = true;
                }
                if (now >= close_deadline) {
                    fprintf(stderr, "[oc-client-stop] client update still in progress at bound; not requesting shutdown\n");
                    fflush(stderr);
                }
            } else {
                logged_update = false;
                bool due = !marker_sent ||
                           (sd_pid <= 0 && next_request_at > 0 &&
                            now >= next_request_at);
                /* Once the client is listening, at most two requests total
                 * (the first and one repeat after no sign of closing). While
                 * it is still starting, repeat at 1 s until it listens. */
                if (listening && listening_requests >= 2) {
                    due = false;
                    next_request_at = 0;
                }
                if (due && now < close_deadline && !closing_seen) {
                    bool retry = marker_sent;
                    if (retry) {
                        long long base = sent_ms > 0 ? sent_ms : now;
                        fprintf(stderr, "[oc-client-stop] no sign of closing after %lldms; requesting steam -shutdown once more\n",
                                now - base);
                    } else {
                        long long bound = close_deadline - now;
                        if (bound < 0) bound = 0;
                        fprintf(stderr, "[oc-client-stop] requesting steam -shutdown (bound %lldms)\n",
                                bound);
                    }
                    fflush(stderr);
                    long long prev_sent = sent_ms;
                    int prev_state = marker_state;
                    int prev_requests = listening_requests;
                    int new_state = retry ? CM_RESENT : CM_SENT;
                    int new_requests = listening_requests;
                    long long new_next;
                    if (listening) {
                        new_requests++;
                        new_next = (new_requests < 2 &&
                            !(cur_state.valid && cur_state.shutdown_seen))
                            ? now + client_resend_delay_ms(timeout_ms) : 0;
                    } else {
                        new_next = now + CLIENT_START_RETRY_MS;
                    }
                    /* Publish the sent state before the helper can write a
                     * log line, so the reader never sees a request it cannot
                     * attribute yet. */
                    write_client_marker(init_pid, init_start, close_deadline,
                                        new_state, now, run, new_requests);
                    sd_pid = spawn_shutdown_request(profile_name);
                    if (sd_pid > 0) {
                        sent_ms = now;
                        marker_state = new_state;
                        listening_requests = new_requests;
                        next_request_at = new_next;
                        marker_sent = true;
                        have_marker = true;
                        awaiting_close_sign = listening;
                    } else {
                        if (have_marker)
                            write_client_marker(init_pid, init_start, close_deadline,
                                                prev_state, prev_sent, run,
                                                prev_requests);
                        else
                            write_client_marker(init_pid, init_start, close_deadline,
                                                CM_PENDING, 0, run, 0);
                        fprintf(stderr, "[oc-client-stop] could not start steam -shutdown\n");
                        fflush(stderr);
                        next_request_at = now + 200;
                    }
                }
            }
            if (!escalated_term && now >= close_deadline) {
                fprintf(stderr, "[oc-client-stop] client still running after %dms; sending SIGTERM\n",
                        timeout_ms);
                fflush(stderr);
                for (int i = 0; i < ctx.ntr; i++) {
                    if (!ctrack_alive(&ctx.tr[i])) continue;
                    kill(ctx.tr[i].pid, SIGTERM);
                    ctx.tr[i].termed = 1;
                }
                escalated_term = true;
                term_deadline = now + CLIENT_TERM_GRACE_MS;
            } else if (escalated_term && !escalated_kill && now >= term_deadline) {
                fprintf(stderr, "[oc-client-stop] client still running after SIGTERM; sending SIGKILL\n");
                fflush(stderr);
                for (int i = 0; i < ctx.ntr; i++) {
                    if (!ctrack_alive(&ctx.tr[i])) continue;
                    kill(ctx.tr[i].pid, SIGKILL);
                }
                escalated_kill = true;
                kill_deadline = now + CLIENT_KILL_WAIT_MS;
            } else if (escalated_term && !escalated_kill) {
                for (int i = 0; i < ctx.ntr; i++) {
                    if (ctx.tr[i].termed || !ctrack_alive(&ctx.tr[i])) continue;
                    kill(ctx.tr[i].pid, SIGTERM);
                    ctx.tr[i].termed = 1;
                }
            } else if (escalated_kill && now >= kill_deadline) {
                fprintf(stderr, "[oc-client-stop] client processes survived SIGKILL (%d)\n",
                        ctx.ntr);
                fflush(stderr);
                rc = 1;
                break;
            }
        }
        msleep(100);
    }
done:
    shutdown_child_cleanup(&sd_pid);
    if (rc == 0 || rc == 3 || rc == 4) {
        stop_marker_cleanup();
        if (rc == 0 && !saw_client && !marker_sent)
            fprintf(stderr, "[oc-client-stop] no client processes running\n");
        else if (rc == 0)
            fprintf(stderr, "[oc-client-stop] client closed gracefully\n");
        else if (rc == 3)
            fprintf(stderr, "[oc-client-stop] client closed after SIGTERM\n");
        else
            fprintf(stderr, "[oc-client-stop] client closed after SIGKILL\n");
        fflush(stderr);
    }
    flock(lockfd, LOCK_UN);
    close(lockfd);
    return rc;
}

static void spawn_client_stop(void) {
    if (g_client_stop_started) return;
    g_client_stop_started = true;
    pid_t pid = fork();
    if (pid == 0) {
        signal(SIGTERM, SIG_DFL);
        signal(SIGINT, SIG_DFL);
        signal(SIGPIPE, SIG_DFL);
        prctl(PR_SET_PDEATHSIG, SIGTERM);
        int rc = client_stop_run(0, false);
        _exit(rc);
    }
    if (pid < 0) {
        g_client_stop_started = false;
        return;
    }
    g_client_stop_pid = pid;
}

static void abort_client_stop(void) {
    if (g_client_stop_pid > 0) {
        kill(g_client_stop_pid, SIGTERM);
        for (int i = 0; i < 20; i++) {
            if (waitpid(g_client_stop_pid, NULL, WNOHANG) > 0 || errno == ECHILD)
                break;
            msleep(10);
        }
        kill(g_client_stop_pid, SIGKILL);
        waitpid(g_client_stop_pid, NULL, WNOHANG);
        g_client_stop_pid = -1;
    }
    g_client_stop_started = false;
    g_client_stop_retry_at = 0;
}

static void finish_game_end(void) {
    const char *reason = g_end_reason[0] ? g_end_reason : "exited";
    const char *msg = g_end_message[0] ? g_end_message : NULL;
    const char *outcome = g_ack_outcome[0] ? g_ack_outcome : "closed";
    report_ended(reason, msg);
    for (int i = 0; i < g_nacks; i++) write_ack(g_acks[i], "ok", outcome);
    reset_game();
}

static void poll_client_stop(void) {
    if (g_client_stop_pid <= 0) {
        if (g_client_stop_started && g_client_stop_retry_at > 0 &&
            now_ms() >= g_client_stop_retry_at && g_have_game &&
            g_state == GS_CLOSING && g_stage == ST_CLOSING_CLIENT && !g_guard.active) {
            g_client_stop_started = false;
            g_client_stop_retry_at = 0;
            spawn_client_stop();
        }
        return;
    }
    int st = 0;
    pid_t r = waitpid(g_client_stop_pid, &st, WNOHANG);
    if (r <= 0) return;
    g_client_stop_pid = -1;
    g_client_stop_started = false;
    int rc = WIFEXITED(st) ? WEXITSTATUS(st) : 1;
    if (!g_have_game) return;
    if (rc == 0 || rc == 3 || rc == 4) {
        if (g_state == GS_CLOSING && g_stage == ST_CLOSING_CLIENT)
            finish_game_end();
    } else {
        fprintf(stderr, "[oc-game-watch] client close helper exited %d; retrying\n", rc);
        fflush(stderr);
        g_client_stop_retry_at = now_ms() + 1000;
    }
}

static void maybe_start_client_stop(void) {
    if (!g_have_game || g_state != GS_CLOSING || g_stage != ST_CLOSING_CLIENT)
        return;
    if (g_client_stop_started) return;
    if (g_guard.active && g_guard.ntracked > 0) return;
    if (g_client_stop_retry_at > 0 && now_ms() < g_client_stop_retry_at) return;
    spawn_client_stop();
}

static void reset_guard(void) {
    if (g_guard.active) {
        g_guard.active = false;
        unlink(GUARD_FILE);
    }
    memset(&g_guard, 0, sizeof g_guard);
}

static void reset_game(void) {
    abort_client_stop();
    att_stop();
    g_attention = 0;
    g_attention_rule[0] = '\0';
    g_have_game = 0;
    g_source[0] = '\0';
    g_id[0] = '\0';
    g_rule[0] = '\0';
    memset(&g_spec, 0, sizeof g_spec);
    g_spec.tree = true;
    g_state = 0;
    g_stage = ST_NONE;
    g_progress = -1;
    g_opening_cancelled = 0;
    g_client_updating = 0;
    g_client_listening = 0;
    g_client_absent = 0;
    g_client_shutdown_seen = 0;
    g_update_restart = 0;
    g_run = 0;
    g_source_gone_since = 0;
    g_end_reason[0] = '\0';
    g_end_message[0] = '\0';
    g_ack_outcome[0] = '\0';
    g_last_report_valid = 0;
    g_last_state = 0;
    g_last_stage = ST_NONE;
    g_last_progress = -1;
    g_last_attention = 0;
    g_report_pending = 0;
    g_att_buf_len = 0;
    g_ever_running = 0;
    g_source_seen = 0;
    g_launch_seen = 0;
    g_launch_gone_since = 0;
    g_launch_sid = 0;
    g_close_timeout = 10;
    g_close_deadline = 0;
    g_nacks = 0;
    g_ntracked = 0;
    g_nbaseline = 0;
    unlink(STATE_FILE);
    stop_marker_cleanup();
}

static void clear_all_state(void) {
    reset_guard();
    reset_game();
}

static void set_pending_end(const char *reason, const char *message,
                            const char *ack_outcome) {
    snprintf(g_end_reason, sizeof g_end_reason, "%s", reason ? reason : "exited");
    if (message) snprintf(g_end_message, sizeof g_end_message, "%s", message);
    else g_end_message[0] = '\0';
    snprintf(g_ack_outcome, sizeof g_ack_outcome, "%s",
             ack_outcome && ack_outcome[0] ? ack_outcome : "closed");
}

static void start_client_closing_phase(void) {
    g_state = GS_CLOSING;
    if (!g_end_reason[0]) strcpy(g_end_reason, "exited");
    if (!g_ack_outcome[0]) strcpy(g_ack_outcome, "closed");
    g_stage = ST_CLOSING_CLIENT;
    g_progress = -1;
    g_attention = 0;
    /* Start a fresh source log reader at the close start: it snapshots the
     * logs now, so a Shutdown line written before the close began (for
     * example the opening hand-over) is never read, and it still follows
     * update-complete and accepted-shutdown lines written from here on. */
    write_state_file();
    report_state_change();
    att_stop();
    att_start();
    maybe_start_client_stop();
}

static void enter_closing_client(const char *reason, const char *message,
                                 const char *ack_outcome) {
    set_pending_end(reason, message, ack_outcome);
    start_client_closing_phase();
}

static void opening_failed(const char *reason, const char *message) {
    if (!g_have_game || g_state != GS_OPENING) return;
    if (message && strcmp(message, "the source ended before the game started") == 0)
        g_client_absent = 1;
    if (source_has_client()) {
        enter_closing_client(reason, message, "closed");
    } else {
        set_pending_end(reason, message, "closed");
        finish_game_end();
    }
}

static void end_game(const char *reason, const char *message) {
    if (!g_have_game) return;
    if (!g_end_reason[0]) set_pending_end(reason, message, "closed");
    finish_game_end();
}

static void snapshot_baseline(void) {
    g_nbaseline = 0;
    struct proc_info *procs = NULL;
    int n = collect_processes(&procs);
    for (int i = 0; i < n && g_nbaseline < MAX_BASELINE; i++) {
        if (!procs[i].active_profile) continue;
        g_baseline[g_nbaseline].pid = procs[i].pid;
        g_baseline[g_nbaseline].start = procs[i].start;
        g_baseline[g_nbaseline].termed = 0;
        g_baseline[g_nbaseline].session = procs[i].session;
        g_nbaseline++;
    }
    sort_tracks(g_baseline, g_nbaseline);
    free_processes(procs, n);
}

static void load_state_file(void) {
    size_t max = 1024 * 1024;
    char *buf = malloc(max);
    if (!buf) return;
    if (!read_file(STATE_FILE, buf, max)) {
        free(buf);
        return;
    }
    char source[64] = {0}, id[128] = {0}, rule[256] = {0};
    char attention_rule[64] = {0};
    char stage_text[32] = {0}, end_reason[32] = {0}, end_message[256] = {0};
    char ack_outcome[32] = {0};
    int progress = -1, cancelled_opening = 0;
    int attention = 0, state_num = 0, have = 0, client_updating = 0;
    int update_restart = 0;
    int ever = 0, seen_alive = 0, launch_seen = 0, close_timeout = 10;
    int listening = -1, client_absent = 0, client_shutdown = 0;
    unsigned long long run = 0;
    long long close_deadline = 0;
    unsigned long launch_sid = 0;
    char *save = NULL;
    char *raw = buf;
    char *line;
    while ((line = strtok_r(raw, "\n", &save)) != NULL) {
        raw = NULL;
        if (line[0] == 'b' && line[1] == ' ') {
            int pid = 0;
            unsigned long long start = 0;
            unsigned long session = 0;
            int got = sscanf(line + 2, "%d %llu %lu", &pid, &start, &session);
            if (got >= 2 && pid > 1 && start > 0 && g_nbaseline < MAX_BASELINE) {
                g_baseline[g_nbaseline].pid = pid;
                g_baseline[g_nbaseline].start = start;
                g_baseline[g_nbaseline].termed = 0;
                g_baseline[g_nbaseline].session = got >= 3 ? session : 0;
                g_nbaseline++;
            }
            continue;
        }
        if (line[0] == 't' && line[1] == ' ') {
            int pid = 0, termed = 0;
            unsigned long long start = 0;
            if (sscanf(line + 2, "%d %llu %d", &pid, &start, &termed) == 3 && pid > 1 &&
                start > 0 && g_ntracked < MAX_TRACKED) {
                g_tracked[g_ntracked].pid = pid;
                g_tracked[g_ntracked].start = start;
                g_tracked[g_ntracked].termed = termed ? 1 : 0;
                g_ntracked++;
            }
            continue;
        }
        if (strncmp(line, "end_message ", 12) == 0) {
            snprintf(end_message, sizeof end_message, "%s", line + 12);
            continue;
        }
        char key[32] = {0}, value[512] = {0};
        if (sscanf(line, "%31s %511s", key, value) != 2) continue;
        if (strcmp(key, "source") == 0 && valid_source_token(value)) {
            strcpy(source, value);
        } else if (strcmp(key, "id") == 0 && valid_id_token(value)) {
            strcpy(id, value);
        } else if (strcmp(key, "rule") == 0) {
            if (valid_rule_text(value)) strcpy(rule, value);
        } else if (strcmp(key, "state") == 0) {
            if (strcmp(value, "opening") == 0) state_num = GS_OPENING;
            else if (strcmp(value, "running") == 0) state_num = GS_RUNNING;
            else if (strcmp(value, "closing") == 0) state_num = GS_CLOSING;
        } else if (strcmp(key, "ever") == 0) {
            ever = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "seen_alive") == 0) {
            seen_alive = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "launch_seen") == 0) {
            launch_seen = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "close_timeout") == 0) {
            int t = atoi(value);
            if (t >= 0 && t <= 3600) close_timeout = t;
        } else if (strcmp(key, "close_deadline") == 0) {
            close_deadline = strtoll(value, NULL, 10);
        } else if (strcmp(key, "launch_sid") == 0) {
            launch_sid = strtoul(value, NULL, 10);
        } else if (strcmp(key, "run") == 0) {
            run = strtoull(value, NULL, 10);
        } else if (strcmp(key, "client_listening") == 0) {
            listening = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "client_absent") == 0) {
            client_absent = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "client_shutdown") == 0) {
            client_shutdown = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "stage") == 0) {
            if (stage_parse(value) != ST_NONE) snprintf(stage_text, sizeof stage_text, "%s", value);
        } else if (strcmp(key, "progress") == 0) {
            int p = atoi(value);
            if (p >= 0 && p <= 100) progress = p;
        } else if (strcmp(key, "end_reason") == 0) {
            if (strcmp(value, "exited") == 0 || strcmp(value, "failed") == 0)
                snprintf(end_reason, sizeof end_reason, "%s", value);
        } else if (strcmp(key, "ack_outcome") == 0) {
            if (strcmp(value, "closed") == 0 || strcmp(value, "cancel_requested") == 0 ||
                strcmp(value, "cancelled") == 0)
                snprintf(ack_outcome, sizeof ack_outcome, "%s", value);
        } else if (strcmp(key, "cancelled_opening") == 0) {
            cancelled_opening = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "client_updating") == 0) {
            client_updating = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "update_restart") == 0) {
            update_restart = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "attention") == 0) {
            attention = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "attention_rule") == 0) {
            if (valid_attention_rule(value) && strcmp(value, "-") != 0)
                strcpy(attention_rule, value);
        } else if (strcmp(key, "ack") == 0) {
            if (strlen(value) < 120 && g_nacks < MAX_ACKS)
                strcpy(g_acks[g_nacks++], value);
        }
        if (source[0] && id[0] && state_num) have = 1;
    }
    free(buf);
    if (!have) {
        reset_game();
        return;
    }
    g_have_game = 1;
    strcpy(g_source, source);
    strcpy(g_id, id);
    if (rule[0]) strcpy(g_rule, rule);
    else strcpy(g_rule, "tree");
    parse_rule(g_rule, &g_spec);
    g_state = (enum game_state)state_num;
    g_stage = stage_text[0] ? stage_parse(stage_text) : ST_NONE;
    g_progress = (g_stage != ST_NONE && progress >= 0 && progress <= 100)
                     ? progress : -1;
    if (end_reason[0]) strcpy(g_end_reason, end_reason);
    if (end_message[0]) strcpy(g_end_message, end_message);
    if (ack_outcome[0]) strcpy(g_ack_outcome, ack_outcome);
    g_opening_cancelled = cancelled_opening ? true : false;
    g_client_updating = client_updating ? true : false;
    if (g_stage == ST_UPDATING_CLIENT) g_client_updating = true;
    g_update_restart = update_restart ? true : false;
    if (attention_rule[0]) strcpy(g_attention_rule, attention_rule);
    g_attention = (attention && g_state == GS_OPENING) ? 1 : 0;
    g_ever_running = ever;
    g_run = run;
    g_client_listening = listening >= 0 ? (listening != 0) : (ever != 0);
    g_client_absent = client_absent ? true : false;
    g_client_shutdown_seen = client_shutdown ? true : false;
    g_source_gone_since = 0;
    g_source_seen = seen_alive ? 1 : 0;
    g_launch_seen = launch_seen ? 1 : 0;
    g_launch_sid = launch_sid;
    g_close_timeout = close_timeout;
    g_close_deadline = close_deadline;
    g_last_report_valid = 1;
    g_last_state = g_state;
    g_last_stage = g_stage;
    g_last_progress = g_progress;
    g_last_attention = g_attention;
    g_last_report_ms = now_ms();
    sort_tracks(g_baseline, g_nbaseline);
    sort_tracks(g_tracked, g_ntracked);
}

static void load_guard_file(void) {
    size_t max = 1024 * 1024;
    char *buf = malloc(max);
    if (!buf) return;
    if (!read_file(GUARD_FILE, buf, max)) {
        free(buf);
        return;
    }
    char source[64] = {0}, id[128] = {0}, rule[256] = {0}, state_str[32] = {0};
    int seen_alive = 0, close_timeout = 10;
    long long close_deadline = 0, created = 0;
    unsigned long launch_sid = 0;
    (void)state_str;
    char *save = NULL;
    char *raw = buf;
    char *line;
    while ((line = strtok_r(raw, "\n", &save)) != NULL) {
        raw = NULL;
        if (line[0] == 'b' && line[1] == ' ') {
            int pid = 0;
            unsigned long long start = 0;
            if (sscanf(line + 2, "%d %llu", &pid, &start) == 2 && pid > 1 && start > 0 &&
                g_guard.nbaseline < MAX_BASELINE) {
                g_guard.baseline[g_guard.nbaseline].pid = pid;
                g_guard.baseline[g_guard.nbaseline].start = start;
                g_guard.nbaseline++;
            }
            continue;
        }
        if (line[0] == 't' && line[1] == ' ') {
            int pid = 0, termed = 0;
            unsigned long long start = 0;
            if (sscanf(line + 2, "%d %llu %d", &pid, &start, &termed) == 3 && pid > 1 &&
                start > 0 && g_guard.ntracked < MAX_TRACKED) {
                g_guard.tracked[g_guard.ntracked].pid = pid;
                g_guard.tracked[g_guard.ntracked].start = start;
                g_guard.tracked[g_guard.ntracked].termed = termed ? 1 : 0;
                g_guard.ntracked++;
            }
            continue;
        }
        char key[32] = {0}, value[512] = {0};
        if (sscanf(line, "%31s %511s", key, value) != 2) continue;
        if (strcmp(key, "source") == 0 && valid_source_token(value)) {
            strcpy(source, value);
        } else if (strcmp(key, "id") == 0 && valid_id_token(value)) {
            strcpy(id, value);
        } else if (strcmp(key, "rule") == 0) {
            if (valid_rule_text(value)) strcpy(rule, value);
        } else if (strcmp(key, "seen_alive") == 0) {
            seen_alive = atoi(value) ? 1 : 0;
        } else if (strcmp(key, "close_timeout") == 0) {
            int t = atoi(value);
            if (t >= 0 && t <= 3600) close_timeout = t;
        } else if (strcmp(key, "close_deadline") == 0) {
            close_deadline = strtoll(value, NULL, 10);
        } else if (strcmp(key, "created") == 0) {
            created = strtoll(value, NULL, 10);
        } else if (strcmp(key, "launch_sid") == 0) {
            launch_sid = strtoul(value, NULL, 10);
        }
    }
    free(buf);
    if (!source[0] || !id[0]) {
        reset_guard();
        return;
    }
    g_guard.active = true;
    strcpy(g_guard.source, source);
    strcpy(g_guard.id, id);
    if (rule[0]) strcpy(g_guard.rule, rule);
    else strcpy(g_guard.rule, "tree");
    parse_rule(g_guard.rule, &g_guard.spec);
    g_guard.source_seen = seen_alive ? 1 : 0;
    g_guard.close_timeout = close_timeout;
    g_guard.close_deadline = close_deadline;
    g_guard.created_ms = created > 0 ? created : now_ms();
    g_guard.launch_sid = launch_sid;
    sort_tracks(g_guard.baseline, g_guard.nbaseline);
    sort_tracks(g_guard.tracked, g_guard.ntracked);
}

static void arm_guard_from_game(int timeout) {
    char old_source[64], old_id[128], old_rule[256];
    strcpy(old_source, g_source);
    strcpy(old_id, g_id);
    strcpy(old_rule, g_rule);
    struct rule_spec old_spec = g_spec;
    bool old_seen = g_source_seen;
    unsigned long old_launch_sid = g_launch_sid;
    int old_nb = g_nbaseline;
    struct track *old_b = calloc((size_t)(old_nb > 0 ? old_nb : 1), sizeof *old_b);
    if (old_b) memcpy(old_b, g_baseline, (size_t)old_nb * sizeof *old_b);
    reset_guard();
    g_guard.active = true;
    strcpy(g_guard.source, old_source);
    strcpy(g_guard.id, old_id);
    strcpy(g_guard.rule, old_rule);
    g_guard.spec = old_spec;
    g_guard.source_seen = old_seen;
    g_guard.launch_sid = old_launch_sid;
    g_guard.close_timeout = timeout;
    g_guard.close_deadline = 0;
    g_guard.created_ms = now_ms();
    if (old_b) {
        if (old_nb > MAX_BASELINE) old_nb = MAX_BASELINE;
        memcpy(g_guard.baseline, old_b, (size_t)old_nb * sizeof *old_b);
        g_guard.nbaseline = old_nb;
        free(old_b);
    }
    sort_tracks(g_guard.baseline, g_guard.nbaseline);
    write_guard_file();
}

static void close_guard_late_starts(void) {
    if (!g_guard.active) return;
    for (int i = 0; i < g_guard.ntracked; i++) {
        char st = 0, comm[32] = {0};
        pid_t ppid = 0;
        unsigned long long start = 0;
        if (!parse_stat(g_guard.tracked[i].pid, &st, &ppid, &start, comm,
                        sizeof comm, NULL))
            continue;
        if (start != g_guard.tracked[i].start) continue;
        (void)kill(g_guard.tracked[i].pid, SIGKILL);
    }
}

static void begin_game(const char *source, const char *id, const char *rule,
                       int timeout, const char *attention_rule) {
    reset_game();
    snapshot_baseline();
    g_have_game = 1;
    strcpy(g_source, source);
    strcpy(g_id, id);
    strcpy(g_rule, rule);
    parse_rule(rule, &g_spec);
    if (attention_rule && valid_attention_rule(attention_rule) &&
        strcmp(attention_rule, "-") != 0) {
        strcpy(g_attention_rule, attention_rule);
    } else {
        g_attention_rule[0] = '\0';
    }
    g_attention = 0;
    g_state = GS_OPENING;
    g_stage = source_has_client() ? ST_STARTING_CLIENT : ST_LAUNCHING;
    g_progress = -1;
    g_ever_running = 0;
    g_client_listening = 0;
    g_client_absent = 0;
    g_client_shutdown_seen = 0;
    g_update_restart = 0;
    g_run_seq++;
    g_run = ((unsigned long long)now_ms() << 8) ^
            ((unsigned long long)g_run_seq << 1) ^ (unsigned long long)getpid();
    if (g_run == 0) g_run = 1;
    g_source_seen = 0;
    g_launch_seen = 0;
    g_launch_gone_since = 0;
    g_source_gone_since = 0;
    g_close_timeout = timeout;
    g_close_deadline = 0;
    g_nacks = 0;
    g_ntracked = 0;
    write_state_file();
    report_state_change();
    att_start();
}

static void handle_request(const char *line) {
    char token[128], action[32], source[64] = {0}, id[128] = {0}, rule[256] = {0}, cancel[32] = {0};
    char attention_rule[64] = "-";
    int timeout = 10;
    int fields = sscanf(line, "%127s %31s %63s %127s %255s %d %31s %63s",
                        token, action, source, id, rule, &timeout, cancel, attention_rule);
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
        if (g_have_game) {
            if (strcmp(g_source, source) == 0 && strcmp(g_id, id) == 0 &&
                (g_state == GS_OPENING || g_state == GS_RUNNING)) {
                write_ack(token, "ok", "-");
            } else {
                write_ack(token, "busy", "-");
            }
            return;
        }
        unlink(CTL "/launch-done");
        if (g_guard.active) {
            /* A cancelled opening's late starts are closed unseen; the new
             * opening takes a fresh baseline and never reuses the guard's
             * baseline or tracked set (Z4). */
            close_guard_late_starts();
            reset_guard();
        }
        begin_game(source, id, rule, timeout, attention_rule);
        write_ack(token, "ok", "-");
        return;
    }

    if (strcmp(action, "clear") == 0 || strcmp(action, "abort") == 0) {
        clear_all_state();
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
        if (g_state == GS_OPENING) {
            /* Cancelling an opening arms the late-start guard and closes the
             * source client the same way; the close answer waits until the
             * client is gone (T11). */
            char outcome[32];
            if (strcmp(cancel, "cancelled") == 0) strcpy(outcome, "cancelled");
            else strcpy(outcome, "cancel_requested");
            bool guard_needed = strcmp(outcome, "cancel_requested") == 0;
            if (guard_needed) arm_guard_from_game(timeout);
            else reset_guard();
            g_attention = 0;
            set_pending_end("exited", NULL, outcome);
            g_nacks = 0;
            if (g_nacks < MAX_ACKS) strcpy(g_acks[g_nacks++], token);
            if (source_has_client()) {
                g_opening_cancelled = true;
                g_close_timeout = timeout;
                g_close_deadline = now_ms() + (long long)timeout * 1000;
                start_client_closing_phase();
            } else {
                g_state = GS_CLOSING;
                g_stage = ST_CLOSING_GAME;
                g_progress = -1;
                write_state_file();
                report_state_change();
                finish_game_end();
            }
            return;
        }
        if (g_state == GS_RUNNING) {
            g_state = GS_CLOSING;
            g_stage = ST_CLOSING_GAME;
            g_progress = -1;
            g_attention = 0;
            set_pending_end("exited", NULL, "closed");
            g_close_timeout = timeout;
            g_close_deadline = now_ms() + (long long)g_close_timeout * 1000;
            g_nacks = 0;
            if (g_nacks < MAX_ACKS) strcpy(g_acks[g_nacks++], token);
            write_state_file();
            report_state_change();
            return;
        }
        if (g_state == GS_CLOSING) {
            bool have = false;
            for (int i = 0; i < g_nacks; i++)
                if (strcmp(g_acks[i], token) == 0) have = true;
            if (!have && g_nacks < MAX_ACKS) strcpy(g_acks[g_nacks++], token);
            if (!g_end_reason[0]) strcpy(g_end_reason, "exited");
            if (!g_ack_outcome[0]) strcpy(g_ack_outcome, "closed");
            if (g_close_deadline == 0)
                g_close_deadline = now_ms() + (long long)g_close_timeout * 1000;
            write_state_file();
            maybe_start_client_stop();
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
    unlink(REQUEST_FILE);
    char *nl = strchr(buf, '\n');
    if (nl) *nl = '\0';
    handle_request(buf);
}

static void signal_tracks(const struct track *tracks, int n, int sig, long long now) {
    (void)now;
    for (int i = 0; i < n; i++) {
        char st = 0, comm[32] = {0};
        pid_t ppid = 0;
        unsigned long long start = 0;
        if (!parse_stat(tracks[i].pid, &st, &ppid, &start, comm, sizeof comm, NULL))
            continue;
        if (start != tracks[i].start) continue;
        (void)kill(tracks[i].pid, sig);
    }
}

static bool proton_launch_alive(struct proc_info *procs, int n,
                                const struct track *baseline, int nbaseline,
                                const char *id, unsigned long launch_sid) {
    char exe[512];
    bool have_exe = load_game_exe(id, exe, sizeof exe);
    for (int i = 0; i < n; i++) {
        if (!procs[i].active_profile) continue;
        if (in_track(baseline, nbaseline, procs[i].pid, procs[i].start)) continue;
        if (baseline_has_session(baseline, nbaseline, procs[i].session)) continue;
        if (cmd_is_launch_helper(procs[i].cmd, procs[i].cmd_len)) continue;
        if (cmd_is_source_adapter(procs[i].cmd, procs[i].cmd_len)) continue;
        if ((have_exe &&
             cmd_is_game_exe(procs[i].cmd, procs[i].cmd_len, id, exe)) ||
            cmd_is_game_folder(procs[i].cmd, procs[i].cmd_len, id)) {
            return true;
        }
        if (launch_sid != 0 && procs[i].session != launch_sid) continue;
        if (cmd_is_wine_helper(procs[i].cmd, procs[i].cmd_len)) continue;
        if (cmd_has_launch_runtime(procs[i].cmd, procs[i].cmd_len)) return true;
    }
    return false;
}

static bool launch_done_matches(void) {
    char buf[256];
    if (!read_file(CTL "/launch-done", buf, sizeof buf)) return false;
    unlink(CTL "/launch-done");
    if (!g_have_game) return false;
    char source[64] = {0}, id[128] = {0};
    if (sscanf(buf, "%63s %127s", source, id) != 2) return false;
    return strcmp(source, g_source) == 0 && strcmp(id, g_id) == 0;
}

static void scan_once(void) {
    if (!g_have_game && !g_guard.active) return;
    struct proc_info *procs = NULL;
    int n = collect_processes(&procs);
    long long now = now_ms();

    if (g_have_game) {
        bool dirty = false;
        bool compute_game = !(g_opening_cancelled ||
                              (g_state == GS_CLOSING &&
                               g_stage == ST_CLOSING_CLIENT));
        bool excluded_drop = false;
        bool source_alive = false, helper_present = false;
        if (compute_game) {
            bool allow_new = (g_state == GS_OPENING);
            struct track next[MAX_TRACKED];
            unsigned long old_launch_sid = g_launch_sid;
            int next_n = compute_pids(procs, n, &g_spec, g_baseline, g_nbaseline,
                                      g_tracked, g_ntracked, allow_new, next,
                                      MAX_TRACKED, &excluded_drop, g_id,
                                      &g_launch_sid, g_ever_running, false);
            if (old_launch_sid != g_launch_sid) dirty = true;
            if (!tracks_equal(next, next_n, g_tracked, g_ntracked)) {
                memcpy(g_tracked, next, (size_t)next_n * sizeof *next);
                g_ntracked = next_n;
                dirty = true;
            }
            scan_liveness(procs, n, &g_spec, g_baseline, g_nbaseline,
                          &source_alive, &helper_present);
            if (g_spec.tree && !g_launch_seen && launch_done_matches()) {
                g_launch_seen = true;
                dirty = true;
            }
            if (!g_spec.tree && g_spec.has_alive && source_alive &&
                !g_source_seen) {
                g_source_seen = true;
                dirty = true;
            }
        } else if (g_ntracked != 0) {
            g_ntracked = 0;
            dirty = true;
        }

        if (g_state == GS_OPENING) {
            if (g_ntracked > 0) {
                g_state = GS_RUNNING;
                g_stage = ST_NONE;
                g_progress = -1;
                g_ever_running = 1;
                g_client_listening = 1;
                g_update_restart = 0;
                g_source_gone_since = 0;
                g_launch_gone_since = 0;
                att_stop();
                g_attention = 0;
                write_state_file();
                dirty = false;
                report_state_change();
            } else if (g_spec.proton) {
                bool session_alive = proton_launch_alive(procs, n, g_baseline,
                                                         g_nbaseline, g_id,
                                                         g_launch_sid);
                if (helper_present) {
                    if (!g_launch_seen) {
                        g_launch_seen = true;
                        dirty = true;
                    }
                    g_launch_gone_since = 0;
                } else if (g_launch_seen && !session_alive) {
                    if (g_launch_gone_since == 0) {
                        g_launch_gone_since = now;
                    } else if (now - g_launch_gone_since >= 100) {
                        opening_failed("failed", "the game could not be opened");
                        if (!g_have_game) goto after_game;
                        dirty = false;
                    }
                } else {
                    g_launch_gone_since = 0;
                }
            } else if (!g_spec.tree && g_spec.has_alive && g_source_seen) {
                /* The client's own start-up (steam.sh -> wrapper -> re-exec)
                 * has a gap with no matching process: count it gone only after
                 * a continuous absence, with no launch helper working. During
                 * a self-update the same absence gets a longer but still
                 * finite grace, so an update restart passes and a real death
                 * is reported. Any reappearance (new pid included) resets it. */
                bool updating_gap = g_client_updating || g_update_restart;
                long long grace = updating_gap ? update_gone_grace_ms()
                                               : source_gone_grace_ms();
                /* Once the source was seen, a lingering launch helper never
                 * extends the grace: it is measured from the last client
                 * process. */
                if (source_alive) {
                    g_source_gone_since = 0;
                } else if (g_source_gone_since == 0) {
                    g_source_gone_since = now;
                } else if (now - g_source_gone_since >= grace) {
                    opening_failed("failed", "the source ended before the game started");
                    if (!g_have_game) goto after_game;
                    dirty = false;
                }
            } else if (g_spec.tree) {
                if (helper_present) {
                    if (!g_launch_seen) {
                        g_launch_seen = true;
                        dirty = true;
                    }
                    g_launch_gone_since = 0;
                } else if (g_launch_seen) {
                    if (g_launch_gone_since == 0) {
                        g_launch_gone_since = now;
                    } else if (now - g_launch_gone_since >= 100) {
                        opening_failed("failed", "the game could not be opened");
                        if (!g_have_game) goto after_game;
                        dirty = false;
                    }
                }
            }
        } else if (g_state == GS_RUNNING) {
            if (g_ntracked == 0) {
                if (excluded_drop) {
                    /* A tracked root exec'd into an excluded form (same pid
                     * and start time): drop it without counting the game as
                     * ended; back to opening for a real launch (Z4). */
                    g_state = GS_OPENING;
                    g_stage = ST_LAUNCHING;
                    g_progress = -1;
                    g_ever_running = 0;
                    g_launch_gone_since = 0;
                    write_state_file();
                    dirty = false;
                    report_state_change();
                } else if (source_has_client()) {
                    enter_closing_client("exited", NULL, "closed");
                    dirty = false;
                } else {
                    end_game("exited", NULL);
                    goto after_game;
                }
            }
        } else if (g_state == GS_CLOSING) {
            if (g_stage == ST_CLOSING_CLIENT) {
                /* Waiting for the shared client close helper. */
            } else if (g_ntracked == 0) {
                if (source_has_client()) {
                    start_client_closing_phase();
                    dirty = false;
                } else {
                    finish_game_end();
                    goto after_game;
                }
            } else {
                if (g_close_deadline == 0)
                    g_close_deadline = now + (long long)g_close_timeout * 1000;
                if (now < g_close_deadline) {
                    for (int i = 0; i < g_ntracked; i++) {
                        if (g_tracked[i].termed) continue;
                        signal_tracks(&g_tracked[i], 1, SIGTERM, now);
                        g_tracked[i].termed = 1;
                        dirty = true;
                    }
                } else {
                    signal_tracks(g_tracked, g_ntracked, SIGKILL, now);
                }
            }
        }
        if (g_have_game && dirty) write_state_file();
    }

after_game:
    if (g_guard.active) {
        long long ttl = 300000;
        char ttl_buf[32];
        if (read_file(CTL "/test-guard-ttl-ms", ttl_buf, sizeof ttl_buf)) {
            long long v = atoll(ttl_buf);
            if (v > 0 && v <= 300000) ttl = v;
        }
        if (g_guard.created_ms == 0) g_guard.created_ms = now;
        if (now - g_guard.created_ms >= ttl) {
            reset_guard();
            goto after_guard;
        }
        bool dirty = false;
        struct track next[MAX_TRACKED];
        unsigned long old_guard_sid = g_guard.launch_sid;
        int next_n = compute_pids(procs, n, &g_guard.spec, g_guard.baseline,
                                  g_guard.nbaseline, g_guard.tracked,
                                  g_guard.ntracked, true, next, MAX_TRACKED,
                                  NULL, g_guard.id, &g_guard.launch_sid, 1, true);
        if (old_guard_sid != g_guard.launch_sid) dirty = true;
        if (!tracks_equal(next, next_n, g_guard.tracked, g_guard.ntracked)) {
            memcpy(g_guard.tracked, next, (size_t)next_n * sizeof *next);
            g_guard.ntracked = next_n;
            dirty = true;
        }
        bool source_alive = false, helper_present = false;
        scan_liveness(procs, n, &g_guard.spec, g_guard.baseline, g_guard.nbaseline,
                      &source_alive, &helper_present);
        (void)helper_present;
        if (!g_guard.spec.tree && g_guard.spec.has_alive && source_alive &&
            !g_guard.source_seen) {
            g_guard.source_seen = true;
            dirty = true;
        }
        if (g_guard.ntracked == 0) {
            /* Keep the guard after the cancelled opening's client is gone:
             * a late game process can still appear from an already started
             * Steam action. It ends with the TTL, another game, or after a
             * tracked late process was closed. */
            if (g_guard.close_deadline != 0) {
                reset_guard();
                dirty = false;
            }
        } else {
            if (g_guard.close_deadline == 0)
                g_guard.close_deadline = now + (long long)g_guard.close_timeout * 1000;
            if (now < g_guard.close_deadline) {
                for (int i = 0; i < g_guard.ntracked; i++) {
                    if (g_guard.tracked[i].termed) continue;
                    signal_tracks(&g_guard.tracked[i], 1, SIGTERM, now);
                    g_guard.tracked[i].termed = 1;
                    dirty = true;
                }
            } else {
                signal_tracks(g_guard.tracked, g_guard.ntracked, SIGKILL, now);
            }
        }
        if (g_guard.active && dirty) write_guard_file();
    }
after_guard:
    free_processes(procs, n);
    maybe_start_client_stop();
}

int main(int argc, char **argv) {
    if (argc >= 2 && strcmp(argv[1], "--client-stop") == 0) {
        int timeout_ms = 0;
        bool forced = false;
        for (int i = 2; i < argc; i++) {
            if (strcmp(argv[i], "--forced") == 0) {
                forced = true;
            } else if (strcmp(argv[i], "--timeout") == 0 && i + 1 < argc) {
                long secs = strtol(argv[++i], NULL, 10);
                if (secs > 0 && secs <= 3600) timeout_ms = (int)(secs * 1000);
            }
        }
        return client_stop_run(timeout_ms, forced);
    }
    signal(SIGTERM, on_signal);
    signal(SIGINT, on_signal);
    signal(SIGPIPE, SIG_IGN);
    load_state_file();
    load_guard_file();
    if (g_have_game && g_state == GS_OPENING) att_start();
    if (g_have_game && g_state == GS_CLOSING && g_stage == ST_CLOSING_CLIENT) {
        att_start();
        maybe_start_client_stop();
    }
    while (!stop_requested) {
        process_requests();
        att_poll();
        poll_client_stop();
        scan_once();
        maybe_start_client_stop();
        flush_pending_report();
        int delay = 250;
        if (g_have_game) {
            if (g_state == GS_OPENING) delay = 20;
            else if (g_state == GS_CLOSING &&
                     g_stage == ST_CLOSING_CLIENT) delay = 100;
            else delay = 250;
        } else if (g_guard.active) {
            delay = 100;
        }
        msleep(delay);
    }
    return 0;
}
