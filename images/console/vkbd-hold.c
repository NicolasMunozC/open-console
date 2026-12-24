// Hold one Wayland virtual keyboard device open so headless labwc
// (WLR_LIBINPUT_NO_DEVICES=1, no physical input) advertises the keyboard
// seat capability and gives keyboard focus to the active window (T6d). It
// sends no key, modifier or pointer event. Restarted by the session supervisor
// with a short backoff; a crash never ends the stream.
#define _GNU_SOURCE
#include <wayland-client.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include "virtual-keyboard-unstable-v1-client-protocol.h"

static struct wl_seat *seat;
static struct zwp_virtual_keyboard_manager_v1 *mgr;
static struct zwp_virtual_keyboard_v1 *vkbd;
static volatile sig_atomic_t stop;
static void on_sig(int s) { (void)s; stop = 1; }

static void reg_global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t ver)
{
    (void)d;
    if (!strcmp(iface, wl_seat_interface.name)) {
        seat = wl_registry_bind(r, name, &wl_seat_interface, ver < 7 ? ver : 7);
    } else if (!strcmp(iface, zwp_virtual_keyboard_manager_v1_interface.name)) {
        mgr = wl_registry_bind(r, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
    }
}
static void reg_remove(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }
static const struct wl_registry_listener reg_listener = { reg_global, reg_remove };

int main(void)
{
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) { fprintf(stderr, "vkbd: no display\n"); return 1; }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!seat || !mgr) { fprintf(stderr, "vkbd: missing seat or manager\n"); return 1; }
    vkbd = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(mgr, seat);
    wl_display_roundtrip(dpy);
    fprintf(stderr, "vkbd: held virtual keyboard (no key events)\n");
    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);
    int fd = wl_display_get_fd(dpy);
    while (!stop) {
        struct pollfd pfd = { .fd = fd, .events = POLLIN };
        if (poll(&pfd, 1, 500) > 0 && (pfd.revents & POLLIN)) {
            if (wl_display_dispatch(dpy) < 0) break;
        }
        wl_display_flush(dpy);
    }
    if (vkbd) zwp_virtual_keyboard_v1_destroy(vkbd);
    wl_display_roundtrip(dpy);
    return 0;
}
