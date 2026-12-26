// Test-only persistent wlroots virtual pointer: keeps one pointer device on
// the seat (so Wayland clients get pointer capability and pointer focus) and
// executes motion commands from stdin. Used by the console image tests to
// act as the compositor-level virtual mouse; never part of the product image.
// Commands (one per line): "move X Y" (absolute in 1920x1080 output),
// "motion DX DY" (relative), "button BTN STATE", "quit".
#define _GNU_SOURCE
#include <wayland-client.h>
#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include "wlr-virtual-pointer-unstable-v1-client-protocol.h"

static struct wl_seat *seat;
static struct zwlr_virtual_pointer_manager_v1 *mgr;
static struct zwlr_virtual_pointer_v1 *vp;
static volatile sig_atomic_t stop;

static void on_sig(int s) { (void)s; stop = 1; }

static uint32_t now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint32_t)(ts.tv_sec * 1000 + ts.tv_nsec / 1000000);
}

static void reg_global(void *d, struct wl_registry *r, uint32_t name,
    const char *iface, uint32_t ver)
{
    (void)d;
    if (!strcmp(iface, wl_seat_interface.name)) {
        seat = wl_registry_bind(r, name, &wl_seat_interface, ver < 1 ? ver : 1);
    } else if (!strcmp(iface, zwlr_virtual_pointer_manager_v1_interface.name)) {
        mgr = wl_registry_bind(r, name,
            &zwlr_virtual_pointer_manager_v1_interface, ver < 1 ? ver : 1);
    }
}
static void reg_remove(void *d, struct wl_registry *r, uint32_t n)
{
    (void)d; (void)r; (void)n;
}
static const struct wl_registry_listener reg_listener = {
    reg_global, reg_remove
};

static int handle_line(struct wl_display *dpy, char *line)
{
    char cmd[32];
    double a = 0, b = 0;
    unsigned int u = 0, st = 0;
    if (sscanf(line, "%31s %lf %lf", cmd, &a, &b) == 3 &&
        !strcmp(cmd, "move")) {
        zwlr_virtual_pointer_v1_motion_absolute(vp, now_ms(),
            (uint32_t)a, (uint32_t)b, 1920, 1080);
        zwlr_virtual_pointer_v1_frame(vp);
        fprintf(stdout, "ok move %u %u\n", (unsigned)a, (unsigned)b);
    } else if (sscanf(line, "%31s %lf %lf", cmd, &a, &b) == 3 &&
        !strcmp(cmd, "motion")) {
        zwlr_virtual_pointer_v1_motion(vp, now_ms(),
            wl_fixed_from_double(a), wl_fixed_from_double(b));
        zwlr_virtual_pointer_v1_frame(vp);
        fprintf(stdout, "ok motion %.2f %.2f\n", a, b);
    } else if (sscanf(line, "%31s %u %u", cmd, &u, &st) == 3 &&
        !strcmp(cmd, "button")) {
        zwlr_virtual_pointer_v1_button(vp, now_ms(), u, st);
        zwlr_virtual_pointer_v1_frame(vp);
        fprintf(stdout, "ok button %u %u\n", u, st);
    } else if (!strcmp(line, "quit")) {
        return 1;
    } else {
        fprintf(stdout, "bad command: %s\n", line);
    }
    fflush(stdout);
    wl_display_flush(dpy);
    return 0;
}

int main(void)
{
    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) {
        fprintf(stderr, "testpointer: no display\n");
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!seat || !mgr) {
        fprintf(stderr, "testpointer: missing seat or virtual pointer manager\n");
        return 1;
    }
    vp = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(mgr, seat);
    wl_display_roundtrip(dpy);
    fprintf(stdout, "ready\n");
    fflush(stdout);

    int wfd = wl_display_get_fd(dpy);
    char buf[512];
    size_t used = 0;
    while (!stop) {
        struct pollfd pfds[2] = {
            { .fd = wfd, .events = POLLIN },
            { .fd = STDIN_FILENO, .events = POLLIN },
        };
        int pr = poll(pfds, 2, 500);
        if (pr < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (pfds[0].revents & (POLLIN | POLLHUP | POLLERR)) {
            if (wl_display_dispatch(dpy) < 0) break;
        }
        if (pfds[1].revents & (POLLIN | POLLHUP | POLLERR)) {
            ssize_t got = read(STDIN_FILENO, buf + used, sizeof(buf) - used - 1);
            if (got > 0) {
                used += (size_t)got;
                buf[used] = '\0';
                char *nl;
                while ((nl = strchr(buf, '\n'))) {
                    *nl = '\0';
                    if (*buf && handle_line(dpy, buf)) {
                        stop = 1;
                        break;
                    }
                    size_t rest = used - (size_t)(nl + 1 - buf);
                    memmove(buf, nl + 1, rest);
                    used = rest;
                    buf[used] = '\0';
                }
            } else if (got == 0) {
                break;
            }
        }
        wl_display_flush(dpy);
    }
    if (vp) zwlr_virtual_pointer_v1_destroy(vp);
    if (mgr) zwlr_virtual_pointer_manager_v1_destroy(mgr);
    wl_display_roundtrip(dpy);
    wl_display_disconnect(dpy);
    return 0;
}
