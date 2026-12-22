// LD_PRELOAD shim for Sunshine: tags every virtual input device it creates
// with the console's OC_SLOT_TAG, so host udev rules and the in-container
// broker can tell one console's devices from another's.
//
// Sunshine (libvirtualhid) creates devices with fixed names ("... X-Box 360
// Controller", "... PS5 Controller", keyboard, mouse) and the same phys in
// every instance, so two slots are indistinguishable. This shim appends
// "@<OC_SLOT_TAG>" to the phys string:
//   - uinput: on UI_SET_PHYS, and on UI_DEV_CREATE if no phys was set;
//   - uhid:   on UHID_CREATE2 / UHID_CREATE writes.
// Names, vendor/product ids and report descriptors are left untouched.
//
// Fail closed (T6): when the tagged phys does not fit the field (the uhid
// limits come from the installed linux/uhid.h: legacy UHID_CREATE and
// UHID_CREATE2 have separate phys fields; uinput phys is limited to PHYS_MAX
// here) the shim refuses the call with ENAMETOOLONG and logs it, instead of
// truncating the tag away.
// Per-fd "phys already set" state is cleared when the fd is closed (close,
// close_range, dup2/dup3 onto it), so a reused fd number never inherits it.
// Closes that bypass the PLT (e.g. inside fclose) are not seen; the stale
// state would then only skip the "oc@<tag>" default, not an explicit phys.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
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
#define PHYS_MAX 128            // uinput phys buffer, including the NUL
// Field widths from linux/uhid.h: UHID_CREATE2 is 64 bytes and the legacy
// UHID_CREATE phys has its own width (128 bytes in kernels with the enlarged
// legacy field; older UAPI headers still declare 64), so derive both instead
// of using one shared limit.
#define UHID_CREATE2_PHYS_LEN sizeof(((struct uhid_create2_req *)0)->phys)
#define UHID_CREATE_PHYS_LEN  sizeof(((struct uhid_create_req *)0)->phys)
#define UHID_PHYS_MAX (UHID_CREATE2_PHYS_LEN > UHID_CREATE_PHYS_LEN \
                      ? UHID_CREATE2_PHYS_LEN : UHID_CREATE_PHYS_LEN)
_Static_assert(UHID_CREATE2_PHYS_LEN == 64, "uhid_create2_req.phys must be 64 bytes");
_Static_assert(UHID_CREATE_PHYS_LEN == 64 || UHID_CREATE_PHYS_LEN == 128,
               "unexpected uhid_create_req.phys size");
#define UINPUT_PHYS_SCAN 1024   // the kernel's own strndup_user limit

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

static void forget_fd(int fd) {
    if (fd >= 0 && fd < MAX_FD) phys_set[fd] = 0;
}

// Writes "<orig>@<tag>" (orig_len bytes of orig) into dst[n]. Returns 0, or
// -1 when it does not fit (nothing truncated, dst untouched).
static int tagged(char *dst, size_t n, const char *orig, size_t orig_len) {
    const char *t = tag();
    size_t need = orig_len + 1 + strlen(t) + 1;
    if (need > n) return -1;
    memcpy(dst, orig, orig_len);
    dst[orig_len] = '@';
    memcpy(dst + orig_len + 1, t, strlen(t) + 1);
    return 0;
}

static void note(const char *what, const char *phys) {
    if (getenv("OC_DEVTAG_DEBUG")) fprintf(stderr, "[oc-devtag] %s phys=%s\n", what, phys);
}

static int refuse(const char *what, const char *orig, size_t orig_len, size_t limit) {
    fprintf(stderr, "[oc-devtag] REFUSED %s: phys \"%.*s\" + \"@%s\" does not fit in %zu bytes\n",
            what, (int)orig_len, orig, tag(), limit);
    errno = ENAMETOOLONG;
    return -1;
}

int ioctl(int fd, unsigned long req, ...) {
    static int (*real)(int, unsigned long, ...);
    if (!real) real = dlsym(RTLD_NEXT, "ioctl");
    va_list ap; va_start(ap, req); void *arg = va_arg(ap, void *); va_end(ap);
    if (tag() && misc_minor(fd) == UINPUT_MINOR) {
        if (req == UI_SET_PHYS && arg) {
            const char *orig = arg;
            size_t len = strnlen(orig, UINPUT_PHYS_SCAN);
            char buf[PHYS_MAX];
            if (tagged(buf, sizeof buf, orig, len) < 0)
                return refuse("uinput UI_SET_PHYS", orig, len, sizeof buf);
            note("uinput UI_SET_PHYS", buf);
            int r = real(fd, req, buf);
            if (r == 0 && fd < MAX_FD) phys_set[fd] = 1;
            return r;
        }
        if (req == UI_DEV_CREATE && (fd >= MAX_FD || !phys_set[fd])) {
            char buf[PHYS_MAX];
            if (tagged(buf, sizeof buf, "oc", 2) < 0)
                return refuse("uinput UI_DEV_CREATE", "oc", 2, sizeof buf);
            if (real(fd, UI_SET_PHYS, buf) < 0) {
                int e = errno;
                fprintf(stderr, "[oc-devtag] REFUSED uinput UI_DEV_CREATE: UI_SET_PHYS failed (%s)\n", strerror(e));
                errno = e;
                return -1;
            }
            note("uinput UI_DEV_CREATE (no phys)", buf);
        }
        if (req == UI_DEV_DESTROY) forget_fd(fd);
    }
    return real(fd, req, arg);
}

ssize_t write(int fd, const void *buf, size_t n) {
    static ssize_t (*real)(int, const void *, size_t);
    if (!real) real = dlsym(RTLD_NEXT, "write");
    if (tag() && n >= sizeof(__u32) && misc_minor(fd) == UHID_MINOR) {
        __u32 type; memcpy(&type, buf, sizeof type);
        if (type == UHID_CREATE2 || type == UHID_CREATE) {
            // The kernel reads at most sizeof(struct uhid_event) and zero-fills
            // the rest; do the same so a short or long write is still tagged.
            size_t len = n < sizeof(struct uhid_event) ? n : sizeof(struct uhid_event);
            struct uhid_event ev; memset(&ev, 0, sizeof ev); memcpy(&ev, buf, len);
            size_t limit = type == UHID_CREATE2 ? UHID_CREATE2_PHYS_LEN : UHID_CREATE_PHYS_LEN;
            char *phys = type == UHID_CREATE2 ? (char *)ev.u.create2.phys : (char *)ev.u.create.phys;
            size_t olen = strnlen(phys, limit);   // the field may lack a NUL
            char orig[UHID_PHYS_MAX]; memcpy(orig, phys, olen);
            char out[UHID_PHYS_MAX];
            if (tagged(out, limit, orig, olen) < 0)
                return refuse("uhid CREATE", orig, olen, limit);
            memset(phys, 0, limit);
            memcpy(phys, out, strlen(out));
            note("uhid CREATE", phys);
            ssize_t r = real(fd, &ev, len);
            // The kernel reports the caller's full count on success.
            return (r >= 0 && (size_t)r == len) ? (ssize_t)n : r;
        }
    }
    return real(fd, buf, n);
}

int close(int fd) {
    static int (*real)(int);
    if (!real) real = dlsym(RTLD_NEXT, "close");
    forget_fd(fd);
    return real(fd);
}

int close_range(unsigned int first, unsigned int last, int flags) {
    static int (*real)(unsigned int, unsigned int, int);
    if (!real) real = dlsym(RTLD_NEXT, "close_range");
    if (!real) { errno = ENOSYS; return -1; }
    int r = real(first, last, flags);
    // CLOSE_RANGE_CLOEXEC (4) only marks fds; they are not closed yet.
    if (r == 0 && !(flags & 4))
        for (unsigned int fd = first; fd <= last && fd < MAX_FD; fd++) phys_set[fd] = 0;
    return r;
}

int dup2(int oldfd, int newfd) {
    static int (*real)(int, int);
    if (!real) real = dlsym(RTLD_NEXT, "dup2");
    int r = real(oldfd, newfd);
    if (r >= 0 && oldfd != newfd) forget_fd(newfd);
    return r;
}

int dup3(int oldfd, int newfd, int flags) {
    static int (*real)(int, int, int);
    if (!real) real = dlsym(RTLD_NEXT, "dup3");
    int r = real(oldfd, newfd, flags);
    if (r >= 0) forget_fd(newfd);
    return r;
}
