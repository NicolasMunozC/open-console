// Spike 07 (throwaway): synthetic game/Steam window in the profile namespace.
// Real GTK window on Xwayland (GDK_BACKEND=x11) or native Wayland. It can
// read the same fake event file as the launcher to prove the game still gets
// pad input while the launcher ignores it.
#define _GNU_SOURCE
#include <gtk/gtk.h>
#include <glib-unix.h>
#include <gdk/gdkwayland.h>
#include <linux/input.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>

static FILE *tlog_file;
static const char *role = "game";
static const char *app_id = "steam_app_100";
static const char *title = "Game";
static const char *pad_path = NULL;
static int pad_fd = -1;
static off_t pad_off = 0;
static GtkWidget *win;
static int hold_ms = 0;
static int delay_ms = 0;
static int kind_dialog = 0;
static int width = 640, height = 480;

static void tlog(const char *fmt, ...)
{
    char buf[1024];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof(buf), fmt, ap);
    va_end(ap);
    if (tlog_file) {
        fprintf(tlog_file, "testwin role=%s app_id=%s pid=%d %s\n", role, app_id, (int)getpid(), buf);
        fflush(tlog_file);
    } else {
        fprintf(stderr, "testwin role=%s app_id=%s pid=%d %s\n", role, app_id, (int)getpid(), buf);
    }
}

static gboolean hold_cb(gpointer p)
{
    (void)p;
    tlog("event=hold-elapsed");
    gtk_widget_destroy(win);
    return G_SOURCE_REMOVE;
}

static void on_destroy(GtkWidget *w, gpointer d)
{
    (void)w; (void)d;
    tlog("event=destroyed");
    gtk_main_quit();
}

static void on_realize(GtkWidget *w, gpointer d)
{
    (void)d;
#ifdef GDK_WINDOWING_WAYLAND
    GdkWindow *gw = gtk_widget_get_window(w);
    if (gw && GDK_IS_WAYLAND_WINDOW(gw)) {
        gdk_wayland_window_set_application_id(gw, app_id);
        tlog("event=wayland-application-id value=%s", app_id);
    }
#endif
}

static void on_show(GtkWidget *w, gpointer d)
{
    (void)w; (void)d;
    tlog("event=shown");
    if (hold_ms > 0) g_timeout_add((guint)hold_ms, hold_cb, NULL);
}

static void build_window(void)
{
    g_set_prgname(app_id);
    gdk_set_program_class(app_id);
    win = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(win), title);
    gtk_window_set_default_size(GTK_WINDOW(win), width, height);
    if (kind_dialog) gtk_window_set_type_hint(GTK_WINDOW(win), GDK_WINDOW_TYPE_HINT_DIALOG);
    g_signal_connect(win, "realize", G_CALLBACK(on_realize), NULL);
    g_signal_connect(win, "show", G_CALLBACK(on_show), NULL);
    g_signal_connect(win, "destroy", G_CALLBACK(on_destroy), NULL);
    GtkWidget *label = gtk_label_new(title);
    gtk_container_add(GTK_CONTAINER(win), label);
}

static void handle_ev(const struct input_event *ev)
{
    if (ev->type == EV_KEY) {
        tlog("event=pad-key code=%d value=%d", ev->code, ev->value);
    } else if (ev->type == EV_ABS) {
        tlog("event=pad-abs code=%d value=%d", ev->code, ev->value);
    }
}

static gboolean poll_pad(gpointer p)
{
    (void)p;
    if (!pad_path) return G_SOURCE_CONTINUE;
    if (pad_fd < 0) {
        pad_fd = open(pad_path, O_RDONLY | O_CLOEXEC);
        if (pad_fd < 0) return G_SOURCE_CONTINUE;
        struct stat st;
        if (fstat(pad_fd, &st) == 0) pad_off = st.st_size;
        tlog("event=pad-open path=%s", pad_path);
    }
    struct stat st;
    if (fstat(pad_fd, &st) != 0 || st.st_size <= pad_off) return G_SOURCE_CONTINUE;
    unsigned char buf[4096];
    ssize_t n = pread(pad_fd, buf, sizeof(buf), pad_off);
    if (n <= 0) return G_SOURCE_CONTINUE;
    size_t off = 0;
    while (off + sizeof(struct input_event) <= (size_t)n) {
        struct input_event ev;
        memcpy(&ev, buf + off, sizeof(ev));
        off += sizeof(ev);
        pad_off += (off_t)sizeof(ev);
        handle_ev(&ev);
    }
    return G_SOURCE_CONTINUE;
}

static gboolean show_cb(gpointer p)
{
    (void)p;
    tlog("event=show-now");
    gtk_widget_show_all(win);
    return G_SOURCE_REMOVE;
}

static gboolean sig_cb(gpointer p)
{
    (void)p;
    tlog("event=signal-term");
    gtk_main_quit();
    return G_SOURCE_CONTINUE;
}

int main(int argc, char **argv)
{
    const char *logpath = NULL;
    const char *backend = "wayland";
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--backend") && i + 1 < argc) backend = argv[++i];
        else if (!strcmp(argv[i], "--app-id") && i + 1 < argc) app_id = argv[++i];
        else if (!strcmp(argv[i], "--title") && i + 1 < argc) title = argv[++i];
        else if (!strcmp(argv[i], "--role") && i + 1 < argc) role = argv[++i];
        else if (!strcmp(argv[i], "--log") && i + 1 < argc) logpath = argv[++i];
        else if (!strcmp(argv[i], "--pad") && i + 1 < argc) pad_path = argv[++i];
        else if (!strcmp(argv[i], "--width") && i + 1 < argc) width = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--height") && i + 1 < argc) height = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--hold-ms") && i + 1 < argc) hold_ms = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--delay-ms") && i + 1 < argc) delay_ms = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--kind") && i + 1 < argc) kind_dialog = !strcmp(argv[++i], "dialog");
    }
    if (logpath) {
        tlog_file = fopen(logpath, "a");
        if (tlog_file) setvbuf(tlog_file, NULL, _IOLBF, 0);
    }
    if (!strcmp(backend, "x11")) {
        setenv("GDK_BACKEND", "x11", 1);
        setenv("DISPLAY", ":0", 1);
    } else {
        setenv("GDK_BACKEND", "wayland", 1);
        setenv("WAYLAND_DISPLAY", "wayland-0", 1);
    }
    tlog("event=start backend=%s title=%s uid=%d HOME=%s OC_PROFILE=%s DISPLAY=%s WAYLAND_DISPLAY=%s XDG_RUNTIME_DIR=%s",
         backend, title, (int)getuid(), getenv("HOME") ? getenv("HOME") : "-",
         getenv("OC_PROFILE") ? getenv("OC_PROFILE") : "-",
         getenv("DISPLAY") ? getenv("DISPLAY") : "-",
         getenv("WAYLAND_DISPLAY") ? getenv("WAYLAND_DISPLAY") : "-",
         getenv("XDG_RUNTIME_DIR") ? getenv("XDG_RUNTIME_DIR") : "-");
    gtk_init(&argc, &argv);
    build_window();
    g_unix_signal_add(SIGTERM, sig_cb, NULL);
    g_unix_signal_add(SIGINT, sig_cb, NULL);
    g_timeout_add(30, poll_pad, NULL);
    if (delay_ms > 0) g_timeout_add((guint)delay_ms, show_cb, NULL);
    else show_cb(NULL);
    gtk_main();
    return 0;
}
