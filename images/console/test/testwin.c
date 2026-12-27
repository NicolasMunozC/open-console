// Test-only synthetic game/Steam window (Xwayland) for the launcher image
// tests: sets an arbitrary WM_CLASS/app_id and title, draws a solid window,
// logs shown/destroyed and exits cleanly on SIGTERM/WM_DELETE. Never part of
// the product image.
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <X11/Xutil.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static Display *dpy;
static Window win;
static volatile sig_atomic_t stopping;
static FILE *logf;

static void logmsg(const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    if (logf) {
        fprintf(logf, "testwin pid=%d ", (int)getpid());
        vfprintf(logf, fmt, ap);
        fprintf(logf, "\n");
        fflush(logf);
    }
    va_end(ap);
}

static void on_signal(int sig)
{
    (void)sig;
    stopping = 1;
}

int main(int argc, char **argv)
{
    const char *title = "Game";
    const char *app_id = "steam_app_100";
    const char *logpath = NULL;
    int width = 1280, height = 720;
    unsigned long color = 0x15241e;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--title") && i + 1 < argc) title = argv[++i];
        else if (!strcmp(argv[i], "--app-id") && i + 1 < argc) app_id = argv[++i];
        else if (!strcmp(argv[i], "--log") && i + 1 < argc) logpath = argv[++i];
        else if (!strcmp(argv[i], "--width") && i + 1 < argc) width = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--height") && i + 1 < argc) height = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--color") && i + 1 < argc) color = strtoul(argv[++i], NULL, 0);
    }
    if (logpath) logf = fopen(logpath, "a");
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = on_signal;
    sigaction(SIGTERM, &sa, NULL);
    sigaction(SIGINT, &sa, NULL);
    dpy = XOpenDisplay(NULL);
    if (!dpy) {
        logmsg("event=error no-display");
        return 1;
    }
    int screen = DefaultScreen(dpy);
    win = XCreateSimpleWindow(dpy, RootWindow(dpy, screen), 0, 0, width, height,
                              0, BlackPixel(dpy, screen), color);
    XStoreName(dpy, win, title);
    XClassHint ch;
    ch.res_name = (char *)app_id;
    ch.res_class = (char *)app_id;
    XSetClassHint(dpy, win, &ch);
    Atom net_wm_name = XInternAtom(dpy, "_NET_WM_NAME", False);
    Atom utf8 = XInternAtom(dpy, "UTF8_STRING", False);
    XChangeProperty(dpy, win, net_wm_name, utf8, 8, PropModeReplace,
                    (unsigned char *)title, (int)strlen(title));
    Atom wm_delete = XInternAtom(dpy, "WM_DELETE_WINDOW", False);
    XSetWMProtocols(dpy, win, &wm_delete, 1);
    XSelectInput(dpy, win, ExposureMask | StructureNotifyMask | FocusChangeMask);
    XMapWindow(dpy, win);
    XFlush(dpy);
    logmsg("event=shown title=%s app_id=%s width=%d height=%d", title, app_id, width, height);
    XEvent ev;
    while (!stopping) {
        while (XPending(dpy) > 0) {
            XNextEvent(dpy, &ev);
            if (ev.type == Expose) {
                XSetForeground(dpy, DefaultGC(dpy, screen), color);
                XFillRectangle(dpy, win, DefaultGC(dpy, screen), 0, 0, width, height);
                XFlush(dpy);
            } else if (ev.type == FocusIn) {
                logmsg("event=focused");
            } else if (ev.type == FocusOut) {
                logmsg("event=unfocused");
            } else if (ev.type == ClientMessage &&
                       (Atom)ev.xclient.data.l[0] == wm_delete) {
                stopping = 1;
            } else if (ev.type == DestroyNotify) {
                stopping = 1;
            }
        }
        usleep(30000);
    }
    logmsg("event=closing");
    if (dpy) {
        XDestroyWindow(dpy, win);
        XCloseDisplay(dpy);
    }
    if (logf) fclose(logf);
    return 0;
}
