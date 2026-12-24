#define _GNU_SOURCE
// Spike 07 (throwaway): minimal WebKitGTK fullscreen launcher for one console
// slot. It proves the mechanisms for the T6 launcher without Tauri:
//   - fullscreen Wayland window (WebKitGTK) with no injected input;
//   - wlr-foreign-toplevel-management client: sees every window appear,
//     change focus and close, and can activate a toplevel (launcher or game);
//   - gamepad handling from evdev (or fake regular event files in the test):
//     ignores non-chord input while a game is active, toggles with
//     SELECT+START, hot-plugs pads, and would EVIOCGRAB pads only while the
//     launcher is in front over a running game.
#include <gtk/gtk.h>
#include <glib-unix.h>
#include <stdatomic.h>
#include <strings.h>
#include <webkit2/webkit2.h>
#include <gdk/gdkwayland.h>
#include <wayland-client.h>
#include <linux/input.h>
#include <sys/stat.h>
#include <sys/ioctl.h>
#include <fcntl.h>
#include <unistd.h>
#include <pthread.h>
#include <poll.h>
#include <errno.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <dirent.h>
#include <time.h>

#include "wlr-foreign-toplevel-management-client-protocol.h"

#define LAUNCHER_APP_ID "open-console-launcher"
#define CHORD_SELECT 314
#define CHORD_START 315
#define MAX_PADS 32
#define MAX_KEYS 0x300

static int log_fd = -1;
static pthread_mutex_t log_mu = PTHREAD_MUTEX_INITIALIZER;
static pid_t my_pid;

static void logmsg(const char *fmt, ...)
{
    char buf[1024];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(buf, sizeof(buf), fmt, ap);
    va_end(ap);
    if (n < 0) return;
    if (n >= (int)sizeof(buf)) n = (int)sizeof(buf) - 1;
    pthread_mutex_lock(&log_mu);
    if (log_fd >= 0) {
        dprintf(log_fd, "[launcher pid=%d +%ldms] %.*s\n", (int)my_pid,
                (long)(({ struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts);
                         ts.tv_sec * 1000L + ts.tv_nsec / 1000000L; })), n, buf);
    }
    if (log_fd < 0) {
        dprintf(2, "[launcher] %.*s\n", n, buf);
    }
    pthread_mutex_unlock(&log_mu);
}

static long now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000L + ts.tv_nsec / 1000000L;
}

// ---------------------------------------------------------------------------
// Wayland foreign-toplevel manager
// ---------------------------------------------------------------------------
struct toplevel {
    uint32_t id;
    struct zwlr_foreign_toplevel_handle_v1 *handle;
    struct wl_list link;
    char app_id[256];
    char title[256];
    int activated;
    int fullscreen;
    int minimized;
    int maximized;
    int closed;
};

static struct wl_display *wl_disp;
static struct wl_seat *wl_seat;
static struct zwlr_foreign_toplevel_manager_v1 *wl_manager;
static gboolean show_launcher_idle(gpointer p);
static struct wl_list toplevels;
static uint32_t next_tid = 1;
static struct toplevel *own_tl;
static struct toplevel *last_game_tl;
static int want_activate_self;
static int own_initial_done;
static int init_done;
static pthread_mutex_t init_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t init_cv = PTHREAD_COND_INITIALIZER;
static int startup_existing_toplevels;
static int cmd_pipe[2];

static _Atomic int g_launcher_active;
static _Atomic int g_game_active;
static _Atomic int g_any_game;
static _Atomic int g_launcher_shown;
static _Atomic int g_any_other_toplevel;

enum cmd_type { CMD_ACTIVATE_SELF = 1, CMD_ACTIVATE_GAME = 2, CMD_QUIT = 3 };
struct cmd_msg { int type; };

// Source-neutral role: only the launcher itself is special; every other
// toplevel is a game/foreground window regardless of its class or source.
static const char *classify_app(const char *app_id)
{
    if (app_id && strcmp(app_id, LAUNCHER_APP_ID) == 0) return "launcher";
    return "game";
}

// Diagnostic hint only; never used for game/launcher decisions.
static const char *classify_hint(const char *app_id)
{
    if (!app_id || !*app_id) return "other";
    if (strcmp(app_id, LAUNCHER_APP_ID) == 0) return "launcher";
    if (strncmp(app_id, "steam_app_", 10) == 0) return "steam-appid";
    if (strncasecmp(app_id, "steam", 5) == 0 || strstr(app_id, "steamwebhelper")) return "steam-own";
    return "other";
}

static struct toplevel *find_active(void)
{
    struct toplevel *tl;
    wl_list_for_each(tl, &toplevels, link) {
        if (!tl->closed && tl->activated) return tl;
    }
    return NULL;
}

static void update_global_state(void)
{
    struct toplevel *active = find_active();
    int any_game = 0, any_other = 0;
    struct toplevel *tl;
    wl_list_for_each(tl, &toplevels, link) {
        if (tl->closed) continue;
        if (strcmp(classify_app(tl->app_id), "game") == 0) any_game = 1;
        if (strcmp(classify_app(tl->app_id), "launcher") != 0) any_other = 1;
    }
    int launcher_active = active && strcmp(classify_app(active->app_id), "launcher") == 0;
    int game_active = active && strcmp(classify_app(active->app_id), "game") == 0;
    atomic_store(&g_launcher_active, launcher_active ? 1 : 0);
    atomic_store(&g_game_active, game_active ? 1 : 0);
    atomic_store(&g_any_game, any_game);
    atomic_store(&g_any_other_toplevel, any_other);
    if (game_active) {
        last_game_tl = active;
    }
}

static void activate_toplevel(struct toplevel *tl, const char *why)
{
    if (!tl || tl->closed || !wl_seat) {
        logmsg("wayland: activate skipped (%s) tl=%p seat=%p", why, (void *)tl, (void *)wl_seat);
        return;
    }
    logmsg("wayland: request activate reason=%s id=%u app_id=%s class=%s hint=%s",
           why, tl->id, tl->app_id, classify_app(tl->app_id), classify_hint(tl->app_id));
    zwlr_foreign_toplevel_handle_v1_activate(tl->handle, wl_seat);
}

static void tl_handle_title(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, const char *title)
{
    (void)h;
    struct toplevel *tl = data;
    snprintf(tl->title, sizeof(tl->title), "%s", title ? title : "");
    logmsg("toplevel id=%u event=title value=%s", tl->id, tl->title);
}

static void tl_handle_app_id(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, const char *app_id)
{
    (void)h;
    struct toplevel *tl = data;
    snprintf(tl->app_id, sizeof(tl->app_id), "%s", app_id ? app_id : "");
    logmsg("toplevel id=%u event=app_id value=%s class=%s hint=%s",
           tl->id, tl->app_id, classify_app(tl->app_id), classify_hint(tl->app_id));
    if (strcmp(tl->app_id, LAUNCHER_APP_ID) == 0) {
        own_tl = tl;
        own_initial_done = 0;
    }
}

static void tl_handle_output_enter(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_output *o)
{ (void)data; (void)h; (void)o; }
static void tl_handle_output_leave(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_output *o)
{ (void)data; (void)h; (void)o; }

static void tl_handle_state(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_array *state)
{
    (void)h;
    struct toplevel *tl = data;
    int max = 0, min = 0, act = 0, full = 0;
    uint32_t *p;
    wl_array_for_each(p, state) {
        switch (*p) {
        case ZWLR_FOREIGN_TOPLEVEL_HANDLE_V1_STATE_MAXIMIZED: max = 1; break;
        case ZWLR_FOREIGN_TOPLEVEL_HANDLE_V1_STATE_MINIMIZED: min = 1; break;
        case ZWLR_FOREIGN_TOPLEVEL_HANDLE_V1_STATE_ACTIVATED: act = 1; break;
        case ZWLR_FOREIGN_TOPLEVEL_HANDLE_V1_STATE_FULLSCREEN: full = 1; break;
        default: break;
        }
    }
    tl->maximized = max;
    tl->minimized = min;
    tl->activated = act;
    tl->fullscreen = full;
    logmsg("toplevel id=%u event=state activated=%d fullscreen=%d minimized=%d maximized=%d",
           tl->id, act, full, min, max);
}

static void tl_handle_done(void *data, struct zwlr_foreign_toplevel_handle_v1 *h)
{
    (void)h;
    struct toplevel *tl = data;
    update_global_state();
    logmsg("toplevel id=%u event=done app_id=%s class=%s hint=%s title=%s activated=%d fullscreen=%d",
           tl->id, tl->app_id, classify_app(tl->app_id), classify_hint(tl->app_id), tl->title,
           tl->activated, tl->fullscreen);
    if (tl == own_tl && tl->activated && want_activate_self) {
        want_activate_self = 0;
    }
    if (tl == own_tl && !own_initial_done) {
        own_initial_done = 1;
        logmsg("wayland: own first done activated=%d fullscreen=%d", tl->activated, tl->fullscreen);
        if (!tl->activated && atomic_load(&g_launcher_shown)) {
            logmsg("wayland: own window mapped but not activated; requesting activate");
            activate_toplevel(tl, "self-after-map");
        }
    }
}

static void tl_handle_closed(void *data, struct zwlr_foreign_toplevel_handle_v1 *h)
{
    (void)h;
    struct toplevel *tl = data;
    tl->closed = 1;
    logmsg("toplevel id=%u event=closed app_id=%s class=%s hint=%s title=%s",
           tl->id, tl->app_id, classify_app(tl->app_id), classify_hint(tl->app_id), tl->title);
    if (own_tl == tl) { own_tl = NULL; own_initial_done = 0; }
    if (last_game_tl == tl) last_game_tl = NULL;
    wl_list_remove(&tl->link);
    // Keep the struct until after callbacks return; do not free on closed.
    // (Proc dies eventually; spike only has a handful of windows.)
    update_global_state();
    int any_other = atomic_load(&g_any_other_toplevel);
    if (!any_other && !atomic_load(&g_launcher_shown)) {
        logmsg("wayland: no other window remains and launcher hidden; show launcher");
        g_main_context_invoke(NULL, (GSourceFunc)show_launcher_idle, NULL);
    }
}

static void tl_handle_parent(void *data, struct zwlr_foreign_toplevel_handle_v1 *h,
                             struct zwlr_foreign_toplevel_handle_v1 *parent)
{
    (void)data; (void)h; (void)parent;
}

static const struct zwlr_foreign_toplevel_handle_v1_listener tl_listener = {
    .title = tl_handle_title,
    .app_id = tl_handle_app_id,
    .output_enter = tl_handle_output_enter,
    .output_leave = tl_handle_output_leave,
    .state = tl_handle_state,
    .done = tl_handle_done,
    .closed = tl_handle_closed,
    .parent = tl_handle_parent,
};

static void mgr_handle_toplevel(void *data, struct zwlr_foreign_toplevel_manager_v1 *m,
                                struct zwlr_foreign_toplevel_handle_v1 *handle)
{
    (void)data; (void)m;
    struct toplevel *tl = calloc(1, sizeof(*tl));
    if (!tl) return;
    tl->id = next_tid++;
    tl->handle = handle;
    wl_list_insert(toplevels.prev, &tl->link);
    zwlr_foreign_toplevel_handle_v1_add_listener(handle, &tl_listener, tl);
    logmsg("toplevel id=%u event=new handle=%p", tl->id, (void *)handle);
}

static void mgr_handle_finished(void *data, struct zwlr_foreign_toplevel_manager_v1 *m)
{
    (void)data; (void)m;
    logmsg("wayland: foreign-toplevel manager finished");
}

static const struct zwlr_foreign_toplevel_manager_v1_listener mgr_listener = {
    .toplevel = mgr_handle_toplevel,
    .finished = mgr_handle_finished,
};

static void seat_handle_capabilities(void *data, struct wl_seat *s, uint32_t caps)
{ (void)data; (void)s; (void)caps; }
static void seat_handle_name(void *data, struct wl_seat *s, const char *name)
{ (void)data; (void)s; (void)name; }
static const struct wl_seat_listener seat_listener = {
    .capabilities = seat_handle_capabilities,
    .name = seat_handle_name,
};

static void registry_handle_global(void *data, struct wl_registry *reg,
                                   uint32_t name, const char *iface, uint32_t version)
{
    (void)data;
    if (strcmp(iface, wl_seat_interface.name) == 0) {
        uint32_t v = version < 7 ? version : 7;
        wl_seat = wl_registry_bind(reg, name, &wl_seat_interface, v);
        wl_seat_add_listener(wl_seat, &seat_listener, NULL);
        logmsg("wayland: bound wl_seat version=%u", v);
    } else if (strcmp(iface, zwlr_foreign_toplevel_manager_v1_interface.name) == 0) {
        uint32_t v = version < 3 ? version : 3;
        wl_manager = wl_registry_bind(reg, name, &zwlr_foreign_toplevel_manager_v1_interface, v);
        zwlr_foreign_toplevel_manager_v1_add_listener(wl_manager, &mgr_listener, NULL);
        logmsg("wayland: bound zwlr_foreign_toplevel_manager_v1 version=%u", v);
    }
}

static void registry_handle_global_remove(void *data, struct wl_registry *reg, uint32_t name)
{ (void)data; (void)reg; (void)name; }

static const struct wl_registry_listener registry_listener = {
    .global = registry_handle_global,
    .global_remove = registry_handle_global_remove,
};

static void write_cmd(int type)
{
    struct cmd_msg m = { .type = type };
    ssize_t r = write(cmd_pipe[1], &m, sizeof(m));
    (void)r;
}

static void lock_init_done(void)
{
    pthread_mutex_lock(&init_mu);
    init_done = 1;
    pthread_cond_broadcast(&init_cv);
    pthread_mutex_unlock(&init_mu);
}

static void *wayland_thread(void *arg)
{
    (void)arg;
    wl_list_init(&toplevels);
    wl_disp = wl_display_connect(NULL);
    if (!wl_disp) {
        logmsg("wayland: cannot connect: %s", strerror(errno));
        lock_init_done();
        return NULL;
    }
    struct wl_registry *reg = wl_display_get_registry(wl_disp);
    wl_registry_add_listener(reg, &registry_listener, NULL);
    (void)reg;
    wl_display_roundtrip(wl_disp);
    if (!wl_manager) {
        logmsg("wayland: compositor has no zwlr_foreign_toplevel_manager_v1");
    }
    // A few round trips so initial toplevel app_id/title/state/done arrive.
    for (int i = 0; i < 3; i++) wl_display_roundtrip(wl_disp);
    update_global_state();

    int existing = 0;
    struct toplevel *tl;
    wl_list_for_each(tl, &toplevels, link) if (!tl->closed) existing++;
    startup_existing_toplevels = existing;
    int show = (existing == 0);
    logmsg("wayland: init-done existing=%d show=%d active=%s any_game=%d",
           existing, show, find_active() ? find_active()->app_id : "-",
           atomic_load(&g_any_game));
    lock_init_done();

    while (1) {
        while (wl_display_prepare_read(wl_disp) != 0)
            wl_display_dispatch_pending(wl_disp);
        wl_display_flush(wl_disp);
        struct pollfd pfds[2] = {
            { .fd = wl_display_get_fd(wl_disp), .events = POLLIN },
            { .fd = cmd_pipe[0], .events = POLLIN },
        };
        int pr = poll(pfds, 2, -1);
        if (pr > 0 && (pfds[0].revents & POLLIN)) {
            wl_display_read_events(wl_disp);
        } else {
            wl_display_cancel_read(wl_disp);
        }
        wl_display_dispatch_pending(wl_disp);
        if (pr > 0 && (pfds[1].revents & POLLIN)) {
            struct cmd_msg m;
            while (read(cmd_pipe[0], &m, sizeof(m)) == (ssize_t)sizeof(m)) {
                if (m.type == CMD_QUIT) goto out;
                if (m.type == CMD_ACTIVATE_SELF) {
                    if (own_tl && !own_tl->closed) {
                        activate_toplevel(own_tl, "chord-launcher");
                    } else {
                        want_activate_self = 1;
                        logmsg("wayland: activate self deferred until window maps");
                    }
                } else if (m.type == CMD_ACTIVATE_GAME) {
                    struct toplevel *target = last_game_tl;
                    if (!target || target->closed) {
                        target = NULL;
                        wl_list_for_each(tl, &toplevels, link) {
                            if (!tl->closed && strcmp(classify_app(tl->app_id), "game") == 0) {
                                target = tl;
                            }
                        }
                    }
                    if (target) {
                        activate_toplevel(target, "chord-game");
                    } else {
                        logmsg("wayland: activate game skipped (no game window)");
                    }
                }
            }
        }
        wl_display_flush(wl_disp);
    }
out:
    return NULL;
}

// ---------------------------------------------------------------------------
// GTK + WebKitGTK window
// ---------------------------------------------------------------------------
static GtkWidget *window_widget;
static GtkWidget *webview_widget;

static gboolean log_focus_cb(gpointer p)
{
    (void)p;
    logmsg("ui: focus-check active=%d toplevel_focus=%d",
           gtk_window_is_active(GTK_WINDOW(window_widget)) ? 1 : 0,
           gtk_window_has_toplevel_focus(GTK_WINDOW(window_widget)) ? 1 : 0);
    return G_SOURCE_REMOVE;
}

static gboolean show_launcher_idle(gpointer p)
{
    (void)p;
    if (atomic_load(&g_launcher_shown)) return G_SOURCE_REMOVE;
    atomic_store(&g_launcher_shown, 1);
    logmsg("ui: show window fullscreen");
    gtk_widget_show_all(window_widget);
    gtk_window_fullscreen(GTK_WINDOW(window_widget));
    g_timeout_add(500, log_focus_cb, NULL);
    return G_SOURCE_REMOVE;
}

static void on_script_message(WebKitUserContentManager *ucm, WebKitJavascriptResult *res, gpointer data)
{
    (void)ucm; (void)data;
    JSCValue *v = webkit_javascript_result_get_js_value(res);
    char *s = jsc_value_to_string(v);
    logmsg("page: %s", s ? s : "(null)");
    g_free(s);
}

static gboolean on_focus_in(GtkWidget *w, GdkEvent *e, gpointer d)
{ (void)w; (void)e; (void)d; logmsg("ui: gtk focus-in"); return FALSE; }

static gboolean on_focus_out(GtkWidget *w, GdkEvent *e, gpointer d)
{ (void)w; (void)e; (void)d; logmsg("ui: gtk focus-out"); return FALSE; }

static void on_is_active(GObject *obj, GParamSpec *pspec, gpointer d)
{
    (void)pspec; (void)d;
    logmsg("ui: gtk is-active=%d", gtk_window_is_active(GTK_WINDOW(obj)) ? 1 : 0);
}

static void on_realize(GtkWidget *w, gpointer d)
{
    (void)d;
#ifdef GDK_WINDOWING_WAYLAND
    GdkWindow *gw = gtk_widget_get_window(w);
    if (gw && GDK_IS_WAYLAND_WINDOW(gw)) {
        gdk_wayland_window_set_application_id(gw, LAUNCHER_APP_ID);
        logmsg("ui: wayland application_id=%s", LAUNCHER_APP_ID);
    }
#else
    (void)w;
#endif
}

static void build_window(void)
{
    g_set_prgname(LAUNCHER_APP_ID);
    gdk_set_program_class(LAUNCHER_APP_ID);
    window_widget = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window_widget), "Open Console");
    gtk_window_set_default_size(GTK_WINDOW(window_widget), 1920, 1080);
    gtk_window_set_decorated(GTK_WINDOW(window_widget), FALSE);
    g_signal_connect(window_widget, "realize", G_CALLBACK(on_realize), NULL);
    g_signal_connect(window_widget, "focus-in-event", G_CALLBACK(on_focus_in), NULL);
    g_signal_connect(window_widget, "focus-out-event", G_CALLBACK(on_focus_out), NULL);
    g_signal_connect(window_widget, "notify::is-active", G_CALLBACK(on_is_active), NULL);

    WebKitUserContentManager *ucm = webkit_user_content_manager_new();
    webkit_user_content_manager_register_script_message_handler(ucm, "ui");
    g_signal_connect(ucm, "script-message-received::ui", G_CALLBACK(on_script_message), NULL);
    webview_widget = GTK_WIDGET(webkit_web_view_new_with_user_content_manager(ucm));
    gtk_container_add(GTK_CONTAINER(window_widget), webview_widget);
    const char *html =
        "<!doctype html><html><body style='margin:0;background:#111820;color:#dff;"
        "font:28px sans-serif'><div style='padding:40px'>Open Console spike launcher"
        "<div id='nav' style='margin-top:20px'>nav=0</div></div>"
        "<script>"
        "function report(s){try{window.webkit.messageHandlers.ui.postMessage(s);}catch(e){}}"
        "requestAnimationFrame(function(){requestAnimationFrame(function(){report('first-frame');});});"
        "window.addEventListener('focus',function(){report('focus='+document.hasFocus());});"
        "setTimeout(function(){report('hasFocus='+document.hasFocus());},700);"
        "window.setNav=function(n){document.getElementById('nav').textContent='nav='+n;};"
        "</script></body></html>";
    webkit_web_view_load_html(WEBKIT_WEB_VIEW(webview_widget), html, "http://localhost/");
}

// ---------------------------------------------------------------------------
// Pad reader (evdev in the product, fake regular event files in this spike)
// ---------------------------------------------------------------------------
struct pad {
    char path[160];
    char name[128];
    int fd;
    int fake;
    off_t offset;
    int grabbed;
    int rejected;
    int connected_logged;
    int has_keys;
};

static struct pad pads[MAX_PADS];
static int npads;
static pthread_t pad_thread_id;
static int pad_run = 1;

static int key_state[MAX_KEYS];
static int chord_armed = 1;
static int nav_count;

static void pad_remove(int idx)
{
    logmsg("pad: disconnected path=%s", pads[idx].path);
    if (pads[idx].fd >= 0) close(pads[idx].fd);
    pads[idx] = pads[idx + 1];
    for (int i = idx + 1; i < npads - 1; i++) pads[i] = pads[i + 1];
    npads--;
}

static int real_is_gamepad(int fd)
{
    unsigned long keybits[(KEY_MAX + 1) / (8 * sizeof(unsigned long)) + 1];
    memset(keybits, 0, sizeof(keybits));
    if (ioctl(fd, EVIOCGBIT(EV_KEY, sizeof(keybits)), keybits) < 0) return 0;
    for (int code = 0x120; code <= 0x13f; code++) {
        if (keybits[code / (8 * sizeof(unsigned long))] &
            (1UL << (code % (8 * sizeof(unsigned long))))) return 1;
    }
    return 0;
}

static void scan_pads(void)
{
    DIR *d = opendir("/dev/input");
    if (!d) return;
    struct dirent *de;
    while ((de = readdir(d)) != NULL) {
        if (strncmp(de->d_name, "event", 5) != 0) continue;
        char path[300];
        snprintf(path, sizeof(path), "/dev/input/%.120s", de->d_name);
        int seen = 0;
        for (int i = 0; i < npads; i++) {
            if (strcmp(pads[i].path, path) == 0) { seen = 1; break; }
        }
        if (seen) continue;
        int fd = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
        if (fd < 0) continue;
        struct stat st;
        if (fstat(fd, &st) != 0) { close(fd); continue; }
        int fake = S_ISREG(st.st_mode) ? 1 : 0;
        if (!fake && !S_ISCHR(st.st_mode)) { close(fd); continue; }
        char name[128] = "fake-pad";
        if (!fake) {
            char nm[128] = {0};
            if (ioctl(fd, EVIOCGNAME(sizeof(nm) - 1), nm) >= 0) snprintf(name, sizeof(name), "%s", nm);
            if (!real_is_gamepad(fd)) { close(fd); continue; }
        }
        if (npads >= MAX_PADS) { close(fd); continue; }
        struct pad *p = &pads[npads++];
        memset(p, 0, sizeof(*p));
        snprintf(p->path, sizeof(p->path), "%s", path);
        snprintf(p->name, sizeof(p->name), "%s", name);
        p->fd = fd;
        p->fake = fake;
        // Real evdev has no history; fake files are tailed from current size.
        p->offset = fake ? st.st_size : 0;
        p->has_keys = 1;
        logmsg("pad: connected path=%s name=%s fake=%d keys=gamepad",
               p->path, p->name, p->fake);
        p->connected_logged = 1;
    }
    closedir(d);
}

static void set_grab_state(void)
{
    int want = atomic_load(&g_launcher_active) && atomic_load(&g_any_game);
    for (int i = 0; i < npads; i++) {
        struct pad *p = &pads[i];
        if (p->fake) {
            if (p->grabbed != want) {
                p->grabbed = want;
                logmsg("grab want=%d path=%s fake=1 (EVIOCGRAB not exercised on fake node)",
                       want, p->path);
            }
            continue;
        }
        if (want && !p->grabbed) {
            if (ioctl(p->fd, EVIOCGRAB, (void *)1) == 0) {
                p->grabbed = 1;
                logmsg("grab EVIOCGRAB=1 path=%s ok", p->path);
            } else {
                logmsg("grab EVIOCGRAB=1 path=%s failed errno=%d", p->path, errno);
            }
        } else if (!want && p->grabbed) {
            if (ioctl(p->fd, EVIOCGRAB, (void *)0) == 0) {
                p->grabbed = 0;
                logmsg("grab EVIOCGRAB=0 path=%s ok", p->path);
            } else {
                logmsg("grab EVIOCGRAB=0 path=%s failed errno=%d", p->path, errno);
            }
        }
    }
}

static void trigger_chord(void)
{
    if (atomic_load(&g_launcher_active)) {
        if (atomic_load(&g_any_game)) {
            logmsg("chord: action=to-game");
            write_cmd(CMD_ACTIVATE_GAME);
        } else {
            logmsg("chord: action=none (launcher active, no game)");
        }
    } else {
        logmsg("chord: action=to-launcher");
        if (!atomic_load(&g_launcher_shown)) {
            g_main_context_invoke(NULL, (GSourceFunc)show_launcher_idle, NULL);
        }
        write_cmd(CMD_ACTIVATE_SELF);
    }
}

static void handle_event(const struct input_event *ev)
{
    if (ev->type == EV_KEY) {
        int code = ev->code;
        int val = ev->value;
        if (code < MAX_KEYS) key_state[code] = val;
        logmsg("pad: key code=%d value=%d launcher_active=%d game_active=%d",
               code, val, atomic_load(&g_launcher_active), atomic_load(&g_game_active));
        if (code == CHORD_SELECT || code == CHORD_START) {
            int both = key_state[CHORD_SELECT] && key_state[CHORD_START];
            if (both && chord_armed) {
                chord_armed = 0;
                trigger_chord();
            } else if (!both) {
                chord_armed = 1;
            }
            return;
        }
        if (val == 1) {
            if (atomic_load(&g_launcher_active)) {
                nav_count++;
                if (code == 304) {
                    logmsg("ui: nav accept count=%d", nav_count);
                } else {
                    logmsg("ui: nav code=%d count=%d", code, nav_count);
                }
            } else {
                logmsg("pad: ignored (not launcher active) code=%d", code);
            }
        }
    } else if (ev->type == EV_ABS) {
        if (ev->code == ABS_HAT0X || ev->code == ABS_HAT0Y) {
            if (ev->value != 0) {
                if (atomic_load(&g_launcher_active)) {
                    nav_count++;
                    logmsg("ui: nav abs code=%d value=%d count=%d",
                           ev->code, ev->value, nav_count);
                } else {
                    logmsg("pad: ignored (not launcher active) abs code=%d", ev->code);
                }
            }
        }
        logmsg("pad: abs code=%d value=%d", ev->code, ev->value);
    }
}

static void *pad_thread(void *arg)
{
    (void)arg;
    long last_scan = 0;
    while (pad_run) {
        long now = now_ms();
        if (now - last_scan >= 100) {
            last_scan = now;
            scan_pads();
        }
        for (int i = 0; i < npads; ) {
            struct pad *p = &pads[i];
            if (p->fake) {
                struct stat st;
                if (fstat(p->fd, &st) != 0) { pad_remove(i); continue; }
                if (st.st_size <= p->offset) { i++; continue; }
                unsigned char buf[4096];
                size_t want = sizeof(buf);
                ssize_t n = pread(p->fd, buf, want, p->offset);
                if (n <= 0) { i++; continue; }
                size_t off = 0;
                while (off + sizeof(struct input_event) <= (size_t)n) {
                    struct input_event ev;
                    memcpy(&ev, buf + off, sizeof(ev));
                    off += sizeof(ev);
                    p->offset += (off_t)sizeof(ev);
                    handle_event(&ev);
                }
                i++;
            } else {
                struct input_event evs[32];
                ssize_t n = read(p->fd, evs, sizeof(evs));
                if (n < 0) {
                    if (errno == ENODEV || errno == EBADF) { pad_remove(i); continue; }
                    i++;
                    continue;
                }
                size_t count = (size_t)n / sizeof(struct input_event);
                for (size_t k = 0; k < count; k++) handle_event(&evs[k]);
                i++;
            }
        }
        set_grab_state();
        usleep(30000);
    }
    return NULL;
}

static gboolean quit_signal(gpointer p)
{
    (void)p;
    write_cmd(CMD_QUIT);
    gtk_main_quit();
    return G_SOURCE_CONTINUE;
}

int main(int argc, char **argv)
{
    (void)argc; (void)argv;
    my_pid = getpid();
    const char *logpath = getenv("OC_LAUNCHER_LOG");
    if (logpath && *logpath) {
        log_fd = open(logpath, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0644);
    }
    logmsg("start wd=%s WAYLAND_DISPLAY=%s DISPLAY=%s",
           getenv("XDG_RUNTIME_DIR") ? getenv("XDG_RUNTIME_DIR") : "-",
           getenv("WAYLAND_DISPLAY") ? getenv("WAYLAND_DISPLAY") : "-",
           getenv("DISPLAY") ? getenv("DISPLAY") : "-");
    if (pipe(cmd_pipe) != 0) { logmsg("pipe failed"); return 1; }
    int flags = fcntl(cmd_pipe[0], F_GETFL, 0);
    fcntl(cmd_pipe[0], F_SETFL, flags | O_NONBLOCK);

    pthread_t wl_tid;
    pthread_create(&wl_tid, NULL, wayland_thread, NULL);
    pthread_mutex_lock(&init_mu);
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    ts.tv_sec += 5;
    while (!init_done) {
        if (pthread_cond_timedwait(&init_cv, &init_mu, &ts) == ETIMEDOUT) break;
    }
    pthread_mutex_unlock(&init_mu);

    gtk_init(&argc, &argv);
    build_window();
    g_unix_signal_add(SIGTERM, quit_signal, NULL);
    g_unix_signal_add(SIGINT, quit_signal, NULL);
    pthread_create(&pad_thread_id, NULL, pad_thread, NULL);

    int show = (startup_existing_toplevels == 0);
    if (show) {
        show_launcher_idle(NULL);
    } else {
        logmsg("ui: startup hidden because %d existing toplevel(s) present",
               startup_existing_toplevels);
    }
    gtk_main();
    pad_run = 0;
    write_cmd(CMD_QUIT);
    return 0;
}
