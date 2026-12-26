// Hold one Wayland virtual keyboard device open so headless labwc
// (WLR_LIBINPUT_NO_DEVICES=1, no physical input) advertises the keyboard
// seat capability and gives keyboard focus to the active window (T6d), and
// keep the compositor pointer hidden: labwc's HideCursor action is bound to
// F24 in the session rc.xml and this helper sends that key once at start and
// again after a few seconds without input (ext-idle-notify-v1). The key is
// consumed by the compositor keybind, never sent to clients; pointer motion
// still makes labwc show the cursor itself (HideCursor only hides). Restarted
// by the session supervisor with a short backoff; a crash never ends the
// stream.
#define _GNU_SOURCE
#include <wayland-client.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input-event-codes.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <xkbcommon/xkbcommon.h>
#include "virtual-keyboard-unstable-v1-client-protocol.h"
#include "ext-idle-notify-v1-client-protocol.h"

#define HIDE_CURSOR_KEY KEY_F24
#define HIDE_CURSOR_IDLE_MS 3000

static struct wl_display *dpy;
static struct wl_seat *seat;
static struct zwp_virtual_keyboard_manager_v1 *mgr;
static struct zwp_virtual_keyboard_v1 *vkbd;
static struct ext_idle_notifier_v1 *idle_notifier;
static uint32_t idle_notifier_ver;
static struct ext_idle_notification_v1 *idle_notification;
static volatile sig_atomic_t stop;

static void on_sig(int s) { (void)s; stop = 1; }

static uint32_t now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint32_t)(ts.tv_sec * 1000 + ts.tv_nsec / 1000000);
}

static void send_hide_cursor(void)
{
    uint32_t t = now_ms();
    zwp_virtual_keyboard_v1_key(vkbd, t, HIDE_CURSOR_KEY,
        WL_KEYBOARD_KEY_STATE_PRESSED);
    zwp_virtual_keyboard_v1_key(vkbd, t, HIDE_CURSOR_KEY,
        WL_KEYBOARD_KEY_STATE_RELEASED);
    wl_display_flush(dpy);
}

static void on_idled(void *data, struct ext_idle_notification_v1 *n)
{
    (void)data; (void)n;
    send_hide_cursor();
}
static void on_resumed(void *data, struct ext_idle_notification_v1 *n)
{
    (void)data; (void)n;
}
static const struct ext_idle_notification_v1_listener idle_listener = {
    on_idled, on_resumed
};

static void reg_global(void *d, struct wl_registry *r, uint32_t name,
    const char *iface, uint32_t ver)
{
    (void)d;
    if (!strcmp(iface, wl_seat_interface.name)) {
        seat = wl_registry_bind(r, name, &wl_seat_interface, ver < 7 ? ver : 7);
    } else if (!strcmp(iface,
        zwp_virtual_keyboard_manager_v1_interface.name)) {
        mgr = wl_registry_bind(r, name,
            &zwp_virtual_keyboard_manager_v1_interface, 1);
    } else if (!strcmp(iface, ext_idle_notifier_v1_interface.name)) {
        idle_notifier_ver = ver < 2 ? ver : 2;
        idle_notifier = wl_registry_bind(r, name,
            &ext_idle_notifier_v1_interface, idle_notifier_ver);
    }
}
static void reg_remove(void *d, struct wl_registry *r, uint32_t n)
{
    (void)d; (void)r; (void)n;
}
static const struct wl_registry_listener reg_listener = {
    reg_global, reg_remove
};

static int send_keymap(void)
{
    struct xkb_context *ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    if (!ctx) return 1;
    struct xkb_rule_names names = {
        .rules = "evdev",
        .model = "pc105",
        .layout = "us",
        .variant = "",
        .options = "",
    };
    struct xkb_keymap *keymap = xkb_keymap_new_from_names(ctx, &names,
        XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (!keymap) {
        xkb_context_unref(ctx);
        return 1;
    }
    char *text = xkb_keymap_get_as_string(keymap, XKB_KEYMAP_FORMAT_TEXT_V1);
    xkb_keymap_unref(keymap);
    xkb_context_unref(ctx);
    if (!text) return 1;
    size_t len = strlen(text) + 1;
    int fd = memfd_create("oc-vkbd-keymap", MFD_CLOEXEC);
    if (fd < 0) {
        free(text);
        return 1;
    }
    size_t off = 0;
    while (off < len) {
        ssize_t w = write(fd, text + off, len - off);
        if (w < 0) {
            if (errno == EINTR) continue;
            close(fd);
            free(text);
            return 1;
        }
        off += (size_t)w;
    }
    free(text);
    if (lseek(fd, 0, SEEK_SET) < 0) {
        close(fd);
        return 1;
    }
    zwp_virtual_keyboard_v1_keymap(vkbd,
        WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, (uint32_t)len);
    /* Flush the keymap before closing the fd, then the key can follow. */
    wl_display_roundtrip(dpy);
    close(fd);
    return 0;
}

int main(void)
{
    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);
    dpy = wl_display_connect(NULL);
    if (!dpy) {
        fprintf(stderr, "vkbd: no display\n");
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!seat || !mgr) {
        fprintf(stderr, "vkbd: missing seat or manager\n");
        return 1;
    }
    if (!idle_notifier) {
        fprintf(stderr, "vkbd: missing ext_idle_notifier_v1\n");
        return 1;
    }
    vkbd = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(mgr, seat);
    wl_display_roundtrip(dpy);
    if (send_keymap() != 0) {
        fprintf(stderr, "vkbd: cannot send keymap\n");
        return 1;
    }
    if (idle_notifier_ver >= 2) {
        /* get_input_idle_notification ignores idle inhibitors. */
        idle_notification = ext_idle_notifier_v1_get_input_idle_notification(
            idle_notifier, HIDE_CURSOR_IDLE_MS, seat);
    } else {
        idle_notification = ext_idle_notifier_v1_get_idle_notification(
            idle_notifier, HIDE_CURSOR_IDLE_MS, seat);
    }
    ext_idle_notification_v1_add_listener(idle_notification, &idle_listener,
        NULL);
    send_hide_cursor();
    wl_display_roundtrip(dpy);
    fprintf(stderr,
        "vkbd: held virtual keyboard (cursor hidden, re-hide after %d ms idle)\n",
        HIDE_CURSOR_IDLE_MS);

    int fd = wl_display_get_fd(dpy);
    while (!stop) {
        struct pollfd pfd = { .fd = fd, .events = POLLIN };
        if (poll(&pfd, 1, 500) > 0 && (pfd.revents & POLLIN)) {
            if (wl_display_dispatch(dpy) < 0) break;
        }
        wl_display_flush(dpy);
    }
    if (idle_notification) ext_idle_notification_v1_destroy(idle_notification);
    if (idle_notifier) ext_idle_notifier_v1_destroy(idle_notifier);
    if (vkbd) zwp_virtual_keyboard_v1_destroy(vkbd);
    wl_display_roundtrip(dpy);
    wl_display_disconnect(dpy);
    return 0;
}
