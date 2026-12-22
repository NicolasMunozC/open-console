// Minimal PID 1 reaper for the profile pid namespace: reaps orphaned
// descendants and forwards termination signals to the profile session
// supervisor. It exits when the supervisor exits; the kernel then kills the
// rest of the pid namespace.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

static volatile pid_t main_child = 0;
static volatile sig_atomic_t pending_sig = 0;

static void forward_signal(int sig) {
    if (sig == SIGCHLD) return;
    pid_t p = main_child;
    if (p > 0) {
        if (kill(p, sig) < 0 && errno != ESRCH) {
            /* the supervisor may already be gone */
        }
    } else {
        pending_sig = sig;
    }
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: oc-reaper <command> [args...]\n");
        return 2;
    }
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = forward_signal;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = 0;
    sigaction(SIGTERM, &sa, NULL);
    sigaction(SIGINT, &sa, NULL);
    sigaction(SIGQUIT, &sa, NULL);
    sigaction(SIGCHLD, &sa, NULL);

    pid_t pid = fork();
    if (pid < 0) {
        perror("oc-reaper: fork");
        return 1;
    }
    if (pid == 0) {
        signal(SIGTERM, SIG_DFL);
        signal(SIGINT, SIG_DFL);
        signal(SIGQUIT, SIG_DFL);
        signal(SIGCHLD, SIG_DFL);
        execvp(argv[1], &argv[1]);
        fprintf(stderr, "oc-reaper: exec %s: %s\n", argv[1], strerror(errno));
        _exit(127);
    }
    main_child = pid;
    if (pending_sig) {
        int sig = (int)pending_sig;
        pending_sig = 0;
        kill(pid, sig);
    }

    int status = 0;
    for (;;) {
        pid_t w = waitpid(-1, &status, 0);
        if (w < 0) {
            if (errno == EINTR) continue;
            if (errno == ECHILD) return 0;
            perror("oc-reaper: waitpid");
            return 1;
        }
        if (w == pid) {
            int main_status = status;
            while (waitpid(-1, NULL, WNOHANG) > 0) {
            }
            if (WIFEXITED(main_status)) _exit(WEXITSTATUS(main_status));
            if (WIFSIGNALED(main_status)) _exit(128 + WTERMSIG(main_status));
            _exit(0);
        }
    }
}
