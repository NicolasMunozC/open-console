// Test-only Wayland window for the console image tests: a solid xdg_toplevel
// (optionally fullscreen) that logs keyboard focus changes and, with
// --lock-pointer, locks the pointer, logs relative motion and draws its own
// moving marker inside the window. Never part of the product image.
#define _GNU_SOURCE
#include <wayland-client.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include "xdg-shell-client-protocol.h"
#include "pointer-constraints-unstable-v1-client-protocol.h"
#include "relative-pointer-unstable-v1-client-protocol.h"

struct buffer {
    struct wl_buffer *wl;
    void *data;
    size_t size;
    int busy;
};

static struct wl_display *dpy;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm_base;
static struct wl_seat *seat;
static struct zwp_pointer_constraints_v1 *constraints;
static struct zwp_relative_pointer_manager_v1 *relative_mgr;
static struct wl_surface *surface;
static struct xdg_surface *xdg_surface;
static struct xdg_toplevel *toplevel;
static struct wl_pointer *pointer;
static struct zwp_locked_pointer_v1 *locked;
static struct zwp_relative_pointer_v1 *relative;
static struct buffer bufs[2];
static int cur_buf;
static int width = 1280, height = 720;
static int configured;
static int fullscreen;
static int lock_pointer;
static int pending_draw;
static uint32_t color = 0x002a3a4a;
static double own_x = 100, own_y = 100;
static const char *title = "Wayland";
static const char *app_id = "oc-testwayland";
static FILE *winlog;
static volatile sig_atomic_t stop;

static void logmsg(const char *fmt, ...)
{
    va_list ap;
    if (!winlog) return;
    va_start(ap, fmt);
    fprintf(winlog, "waylandwin pid=%d ", (int)getpid());
    vfprintf(winlog, fmt, ap);
    fprintf(winlog, "\n");
    fflush(winlog);
    va_end(ap);
}

static void on_sig(int s) { (void)s; stop = 1; }

static void buf_release(void *data, struct wl_buffer *wl)
{
    (void)wl;
    struct buffer *b = data;
    b->busy = 0;
}
static const struct wl_buffer_listener buf_listener = { buf_release };

static void create_buffer(struct buffer *b, int w, int h)
{
    int stride = w * 4;
    size_t size = (size_t)stride * (size_t)h;
    int fd = memfd_create("oc-testwayland", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, (off_t)size) < 0) {
        fprintf(stderr, "waylandwin: shm fd failed\n");
        exit(1);
    }
    void *data = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (data == MAP_FAILED) {
        fprintf(stderr, "waylandwin: mmap failed\n");
        exit(1);
    }
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int)size);
    b->wl = wl_shm_pool_create_buffer(pool, 0, w, h, stride,
        WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    b->data = data;
    b->size = size;
    b->busy = 0;
    wl_buffer_add_listener(b->wl, &buf_listener, b);
}

static void destroy_buffer(struct buffer *b)
{
    if (b->data && b->data != MAP_FAILED) munmap(b->data, b->size);
    if (b->wl) wl_buffer_destroy(b->wl);
    memset(b, 0, sizeof(*b));
}

static void redraw(void)
{
    if (!configured || stop) return;
    struct buffer *b = &bufs[cur_buf];
    if (b->busy) {
        struct buffer *other = &bufs[cur_buf ^ 1];
        if (other->busy) {
            pending_draw = 1;
            return;
        }
        cur_buf ^= 1;
        b = &bufs[cur_buf];
    }
    uint32_t *px = b->data;
    int stride = width;
    uint32_t bg = 0xff000000u | color;
    for (int y = 0; y < height; y++) {
        for (int x = 0; x < width; x++) px[y * stride + x] = bg;
    }
    if (lock_pointer) {
        int ox = (int)own_x, oy = (int)own_y;
        for (int y = oy - 6; y < oy + 6; y++) {
            for (int x = ox - 6; x < ox + 6; x++) {
                if (x >= 0 && x < width && y >= 0 && y < height) {
                    px[y * stride + x] = 0xffffe08a;
                }
            }
        }
    }
    wl_surface_damage_buffer(surface, 0, 0, width, height);
    wl_surface_attach(surface, b->wl, 0, 0);
    wl_surface_commit(surface);
    b->busy = 1;
}

static void rel_motion(void *data, struct zwp_relative_pointer_v1 *r,
    uint32_t utime_hi, uint32_t utime_lo, wl_fixed_t dx, wl_fixed_t dy,
    wl_fixed_t dx_unaccel, wl_fixed_t dy_unaccel);
static const struct zwp_relative_pointer_v1_listener rel_listener = {
    rel_motion
};
static void locked_event(void *data, struct zwp_locked_pointer_v1 *c);
static void unlocked_event(void *data, struct zwp_locked_pointer_v1 *c);
static const struct zwp_locked_pointer_v1_listener locked_listener = {
    locked_event, unlocked_event
};

static void pointer_enter(void *data, struct wl_pointer *p, uint32_t serial,
    struct wl_surface *surf, wl_fixed_t sx, wl_fixed_t sy)
{
    (void)data; (void)p; (void)serial; (void)surf; (void)sx; (void)sy;
    if (lock_pointer && !locked && pointer && constraints && relative_mgr) {
        locked = zwp_pointer_constraints_v1_lock_pointer(constraints, surface,
            pointer, NULL, ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_PERSISTENT);
        zwp_locked_pointer_v1_add_listener(locked, &locked_listener, NULL);
        relative = zwp_relative_pointer_manager_v1_get_relative_pointer(
            relative_mgr, pointer);
        zwp_relative_pointer_v1_add_listener(relative, &rel_listener, NULL);
        logmsg("event=lock-requested");
    }
}
static void pointer_leave(void *data, struct wl_pointer *p, uint32_t serial,
    struct wl_surface *surf)
{
    (void)data; (void)p; (void)serial; (void)surf;
}
static void pointer_motion(void *data, struct wl_pointer *p, uint32_t time,
    wl_fixed_t sx, wl_fixed_t sy)
{
    (void)data; (void)p; (void)time; (void)sx; (void)sy;
}
static void pointer_button(void *data, struct wl_pointer *p, uint32_t serial,
    uint32_t time, uint32_t button, uint32_t state)
{
    (void)data; (void)p; (void)serial; (void)time; (void)button; (void)state;
}
static void pointer_axis(void *data, struct wl_pointer *p, uint32_t time,
    uint32_t axis, wl_fixed_t value)
{
    (void)data; (void)p; (void)time; (void)axis; (void)value;
}
static void pointer_frame(void *data, struct wl_pointer *p) { (void)data; (void)p; }
static void pointer_axis_source(void *data, struct wl_pointer *p, uint32_t src)
{
    (void)data; (void)p; (void)src;
}
static void pointer_axis_stop(void *data, struct wl_pointer *p, uint32_t time,
    uint32_t axis)
{
    (void)data; (void)p; (void)time; (void)axis;
}
static void pointer_axis_discrete(void *data, struct wl_pointer *p,
    uint32_t axis, int32_t discrete)
{
    (void)data; (void)p; (void)axis; (void)discrete;
}
static const struct wl_pointer_listener pointer_listener = {
    .enter = pointer_enter,
    .leave = pointer_leave,
    .motion = pointer_motion,
    .button = pointer_button,
    .axis = pointer_axis,
    .frame = pointer_frame,
    .axis_source = pointer_axis_source,
    .axis_stop = pointer_axis_stop,
    .axis_discrete = pointer_axis_discrete,
};

static void rel_motion(void *data, struct zwp_relative_pointer_v1 *r,
    uint32_t utime_hi, uint32_t utime_lo, wl_fixed_t dx, wl_fixed_t dy,
    wl_fixed_t dx_unaccel, wl_fixed_t dy_unaccel)
{
    (void)data; (void)r; (void)utime_hi; (void)utime_lo;
    (void)dx_unaccel; (void)dy_unaccel;
    double fdx = wl_fixed_to_double(dx);
    double fdy = wl_fixed_to_double(dy);
    logmsg("event=relative dx=%.3f dy=%.3f", fdx, fdy);
    own_x += fdx;
    own_y += fdy;
    if (own_x < 20) own_x = 20;
    if (own_y < 20) own_y = 20;
    if (own_x > width - 20) own_x = width - 20;
    if (own_y > height - 20) own_y = height - 20;
    redraw();
    wl_display_flush(dpy);
}
static void locked_event(void *data, struct zwp_locked_pointer_v1 *c)
{
    (void)data; (void)c;
    logmsg("event=lock-active");
}
static void unlocked_event(void *data, struct zwp_locked_pointer_v1 *c)
{
    (void)data; (void)c;
    logmsg("event=lock-unlocked");
}

static void kb_keymap(void *data, struct wl_keyboard *k, uint32_t fmt,
    int fd, uint32_t size)
{
    (void)data; (void)k; (void)fmt; close(fd); (void)size;
}
static void kb_enter(void *data, struct wl_keyboard *k, uint32_t serial,
    struct wl_surface *surf, struct wl_array *keys)
{
    (void)data; (void)k; (void)serial; (void)keys;
    if (surf == surface) logmsg("event=focus-in");
}
static void kb_leave(void *data, struct wl_keyboard *k, uint32_t serial,
    struct wl_surface *surf)
{
    (void)data; (void)k; (void)serial;
    if (surf == surface) logmsg("event=focus-out");
}
static void kb_key(void *data, struct wl_keyboard *k, uint32_t serial,
    uint32_t time, uint32_t key, uint32_t state)
{
    (void)data; (void)k; (void)serial; (void)time;
    logmsg("event=key code=%u state=%u", key, state);
}
static void kb_modifiers(void *data, struct wl_keyboard *k, uint32_t serial,
    uint32_t dep, uint32_t lat, uint32_t lock, uint32_t group)
{
    (void)data; (void)k; (void)serial; (void)dep; (void)lat; (void)lock;
    (void)group;
}
static void kb_repeat(void *data, struct wl_keyboard *k, int32_t rate,
    int32_t delay)
{
    (void)data; (void)k; (void)rate; (void)delay;
}
static const struct wl_keyboard_listener keyboard_listener = {
    kb_keymap, kb_enter, kb_leave, kb_key, kb_modifiers, kb_repeat
};
static struct wl_keyboard *keyboard;

static void seat_caps(void *data, struct wl_seat *s, uint32_t caps)
{
    (void)data; (void)s;
    if ((caps & WL_SEAT_CAPABILITY_KEYBOARD) && !keyboard) {
        keyboard = wl_seat_get_keyboard(seat);
        wl_keyboard_add_listener(keyboard, &keyboard_listener, NULL);
    }
    if ((caps & WL_SEAT_CAPABILITY_POINTER) && !pointer && lock_pointer) {
        pointer = wl_seat_get_pointer(seat);
        wl_pointer_add_listener(pointer, &pointer_listener, NULL);
    }
}
static void seat_name(void *data, struct wl_seat *s, const char *name)
{
    (void)data; (void)s; (void)name;
}
static const struct wl_seat_listener seat_listener = {
    seat_caps, seat_name
};

static void wm_ping(void *data, struct xdg_wm_base *wm, uint32_t serial)
{
    (void)data;
    xdg_wm_base_pong(wm, serial);
}
static const struct xdg_wm_base_listener wm_listener = { wm_ping };

static void toplevel_configure(void *data, struct xdg_toplevel *t,
    int32_t w, int32_t h, struct wl_array *states)
{
    (void)data; (void)t; (void)states;
    if (w > 0 && h > 0) {
        width = w;
        height = h;
    }
}
static void toplevel_close(void *data, struct xdg_toplevel *t)
{
    (void)data; (void)t;
    stop = 1;
}
static void toplevel_bounds(void *data, struct xdg_toplevel *t,
    int32_t w, int32_t h)
{
    (void)data; (void)t; (void)w; (void)h;
}
static void toplevel_caps(void *data, struct xdg_toplevel *t,
    struct wl_array *caps)
{
    (void)data; (void)t; (void)caps;
}
static const struct xdg_toplevel_listener toplevel_listener = {
    toplevel_configure, toplevel_close, toplevel_bounds, toplevel_caps
};

static void surface_configure(void *data, struct xdg_surface *xs,
    uint32_t serial)
{
    (void)data;
    xdg_surface_ack_configure(xs, serial);
    if (!configured) {
        configured = 1;
        destroy_buffer(&bufs[0]);
        destroy_buffer(&bufs[1]);
        create_buffer(&bufs[0], width, height);
        create_buffer(&bufs[1], width, height);
        cur_buf = 0;
        redraw();
        logmsg("event=shown title=%s app_id=%s width=%d height=%d",
            title, app_id, width, height);
    }
    redraw();
}
static const struct xdg_surface_listener xdg_surface_listener = {
    surface_configure
};

static void reg_global(void *d, struct wl_registry *r, uint32_t name,
    const char *iface, uint32_t ver)
{
    (void)d;
    if (!strcmp(iface, wl_compositor_interface.name)) {
        compositor = wl_registry_bind(r, name, &wl_compositor_interface,
            ver < 4 ? ver : 4);
    } else if (!strcmp(iface, wl_shm_interface.name)) {
        shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
    } else if (!strcmp(iface, xdg_wm_base_interface.name)) {
        wm_base = wl_registry_bind(r, name, &xdg_wm_base_interface, 1);
        xdg_wm_base_add_listener(wm_base, &wm_listener, NULL);
    } else if (!strcmp(iface, wl_seat_interface.name)) {
        seat = wl_registry_bind(r, name, &wl_seat_interface, 1);
        wl_seat_add_listener(seat, &seat_listener, NULL);
    } else if (!strcmp(iface,
        zwp_pointer_constraints_v1_interface.name)) {
        constraints = wl_registry_bind(r, name,
            &zwp_pointer_constraints_v1_interface, 1);
    } else if (!strcmp(iface,
        zwp_relative_pointer_manager_v1_interface.name)) {
        relative_mgr = wl_registry_bind(r, name,
            &zwp_relative_pointer_manager_v1_interface, 1);
    }
}
static void reg_remove(void *d, struct wl_registry *r, uint32_t n)
{
    (void)d; (void)r; (void)n;
}
static const struct wl_registry_listener reg_listener = {
    reg_global, reg_remove
};

int main(int argc, char **argv)
{
    const char *logpath = NULL;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--title") && i + 1 < argc) title = argv[++i];
        else if (!strcmp(argv[i], "--app-id") && i + 1 < argc) app_id = argv[++i];
        else if (!strcmp(argv[i], "--log") && i + 1 < argc) logpath = argv[++i];
        else if (!strcmp(argv[i], "--width") && i + 1 < argc) width = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--height") && i + 1 < argc) height = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--color") && i + 1 < argc)
            color = (uint32_t)strtoul(argv[++i], NULL, 0);
        else if (!strcmp(argv[i], "--fullscreen")) fullscreen = 1;
        else if (!strcmp(argv[i], "--lock-pointer")) lock_pointer = 1;
    }
    if (logpath) winlog = fopen(logpath, "a");
    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);
    dpy = wl_display_connect(NULL);
    if (!dpy) {
        fprintf(stderr, "waylandwin: no display\n");
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!compositor || !shm || !wm_base || !seat) {
        fprintf(stderr, "waylandwin: missing globals\n");
        return 1;
    }
    surface = wl_compositor_create_surface(compositor);
    xdg_surface = xdg_wm_base_get_xdg_surface(wm_base, surface);
    xdg_surface_add_listener(xdg_surface, &xdg_surface_listener, NULL);
    toplevel = xdg_surface_get_toplevel(xdg_surface);
    xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
    xdg_toplevel_set_title(toplevel, title);
    xdg_toplevel_set_app_id(toplevel, app_id);
    if (fullscreen) xdg_toplevel_set_fullscreen(toplevel, NULL);
    wl_surface_commit(surface);
    wl_display_roundtrip(dpy);

    int wfd = wl_display_get_fd(dpy);
    while (!stop) {
        while (wl_display_prepare_read(dpy) != 0) wl_display_dispatch_pending(dpy);
        wl_display_flush(dpy);
        struct pollfd pfd = { .fd = wfd, .events = POLLIN };
        int pr = poll(&pfd, 1, 200);
        if (pr > 0 && (pfd.revents & POLLIN)) {
            wl_display_read_events(dpy);
            wl_display_dispatch_pending(dpy);
        } else {
            wl_display_cancel_read(dpy);
        }
        if (pending_draw && !stop) {
            pending_draw = 0;
            redraw();
        }
    }
    logmsg("event=closing");
    if (relative) zwp_relative_pointer_v1_destroy(relative);
    if (locked) zwp_locked_pointer_v1_destroy(locked);
    if (pointer) wl_pointer_destroy(pointer);
    if (keyboard) wl_keyboard_destroy(keyboard);
    if (toplevel) xdg_toplevel_destroy(toplevel);
    if (xdg_surface) xdg_surface_destroy(xdg_surface);
    if (surface) wl_surface_destroy(surface);
    wl_display_roundtrip(dpy);
    wl_display_disconnect(dpy);
    if (winlog) fclose(winlog);
    return 0;
}
