// Spike T3 (throwaway): LD_PRELOAD shim for Sunshine that tags every
// virtual input device it creates with the slot, so host udev rules and the
// slot itself can tell slot A's devices from slot B's.
//
// Sunshine (libvirtualhid) creates devices with fixed names ("... X-Box 360
// Controller", "... PS5 Controller", keyboard, mouse) and the same phys in
// every instance, so two slots are indistinguishable. This shim appends
// "@<OC_SLOT_TAG>" to the phys string:
//   - uinput: on UI_SET_PHYS, and on UI_DEV_CREATE if no phys was set;
//   - uhid:   on UHID_CREATE2 / UHID_CREATE writes.
// Names, vendor/product ids and report descriptors are left untouched.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <linux/uhid.h>
#include <linux/uinput.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>

#define UINPUT_MINOR 223
#define UHID_MINOR 239
#define MAX_FD 4096

static char phys_set[MAX_FD];

static const char *tag(void) {
    const char *t = getenv("OC_SLOT_TAG");
    return (t && *t) ? t : NULL;
}

static int misc_minor(int fd) {
    struct stat st;
    if (fd < 0 || fstat(fd, &st) < 0 || !S_ISCHR(st.st_mode) || major(st.st_rdev) != 10) return -1;
    return (int)minor(st.st_rdev);
}

static void tagged(char *dst, size_t n, const char *orig) {
    snprintf(dst, n, "%s@%s", orig ? orig : "oc", tag());
}

static void note(const char *what, const char *phys) {
    if (getenv("OC_DEVTAG_DEBUG")) fprintf(stderr, "[oc-devtag] %s phys=%s\n", what, phys);
}

int ioctl(int fd, unsigned long req, ...) {
    static int (*real)(int, unsigned long, ...);
    if (!real) real = dlsym(RTLD_NEXT, "ioctl");
    va_list ap; va_start(ap, req); void *arg = va_arg(ap, void *); va_end(ap);
    if (tag() && misc_minor(fd) == UINPUT_MINOR) {
        if (req == UI_SET_PHYS && arg) {
            char buf[128]; tagged(buf, sizeof buf, (const char *)arg);
            if (fd < MAX_FD) phys_set[fd] = 1;
            note("uinput UI_SET_PHYS", buf);
            return real(fd, req, buf);
        }
        if (req == UI_DEV_CREATE && (fd >= MAX_FD || !phys_set[fd])) {
            char buf[128]; tagged(buf, sizeof buf, "oc");
            real(fd, UI_SET_PHYS, buf);
            note("uinput UI_DEV_CREATE (no phys)", buf);
        }
        if (req == UI_DEV_DESTROY && fd < MAX_FD) phys_set[fd] = 0;
    }
    return real(fd, req, arg);
}

ssize_t write(int fd, const void *buf, size_t n) {
    static ssize_t (*real)(int, const void *, size_t);
    if (!real) real = dlsym(RTLD_NEXT, "write");
    if (tag() && n >= sizeof(__u32) && misc_minor(fd) == UHID_MINOR) {
        __u32 type; memcpy(&type, buf, sizeof type);
        if ((type == UHID_CREATE2 || type == UHID_CREATE) && n <= sizeof(struct uhid_event)) {
            struct uhid_event ev; memset(&ev, 0, sizeof ev); memcpy(&ev, buf, n);
            char *phys = type == UHID_CREATE2 ? (char *)ev.u.create2.phys : (char *)ev.u.create.phys;
            char orig[64]; snprintf(orig, sizeof orig, "%s", phys);
            char out[128]; tagged(out, sizeof out, orig);
            snprintf(phys, 64, "%s", out);
            note("uhid CREATE", phys);
            ssize_t r = real(fd, &ev, n);
            return r;
        }
    }
    return real(fd, buf, n);
}
