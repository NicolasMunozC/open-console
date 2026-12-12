// Spike T3 (throwaway): an X11 window that prints the key/button/motion
// events it receives, to prove Sunshine's XTest fallback reaches X11 clients
// inside the slot (labwc's Xwayland, DISPLAY=:0) and nothing else.
// usage: oc-xkeylog [seconds]
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

int main(int argc, char **argv) {
    int secs = argc > 1 ? atoi(argv[1]) : 30;
    Display *d = XOpenDisplay(NULL);
    if (!d) { fprintf(stderr, "xkeylog: cannot open display\n"); return 1; }
    int s = DefaultScreen(d);
    Window w = XCreateSimpleWindow(d, RootWindow(d, s), 0, 0, 1920, 1080, 0, 0, WhitePixel(d, s));
    XStoreName(d, w, "oc-xkeylog");
    XSelectInput(d, w, KeyPressMask | KeyReleaseMask | ButtonPressMask | PointerMotionMask | FocusChangeMask);
    XMapRaised(d, w);
    XFlush(d);
    time_t end = time(NULL) + secs;
    printf("xkeylog: window mapped on %s\n", DisplayString(d)); fflush(stdout);
    while (time(NULL) < end) {
        while (XPending(d)) {
            XEvent e; XNextEvent(d, &e);
            if (e.type == KeyPress || e.type == KeyRelease) {
                char buf[16] = ""; KeySym ks; XLookupString(&e.xkey, buf, sizeof buf - 1, &ks, NULL);
                printf("xkeylog: %s keysym=%s\n", e.type == KeyPress ? "KeyPress" : "KeyRelease", XKeysymToString(ks) ? XKeysymToString(ks) : "?");
            } else if (e.type == ButtonPress) printf("xkeylog: ButtonPress %u at %d,%d\n", e.xbutton.button, e.xbutton.x, e.xbutton.y);
            else if (e.type == MotionNotify) printf("xkeylog: Motion %d,%d\n", e.xmotion.x, e.xmotion.y);
            else if (e.type == FocusIn) printf("xkeylog: FocusIn\n");
            fflush(stdout);
        }
        struct timespec ts = {0, 20000000}; nanosleep(&ts, NULL);
    }
    return 0;
}
