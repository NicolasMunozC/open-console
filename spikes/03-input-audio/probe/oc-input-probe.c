// Spike T3 (throwaway): create ONE virtual input device through /dev/uinput
// or /dev/uhid, print where the kernel put it, hold it, then destroy it.
// It never sends key or pointer events; only `pad` mode with --press sends
// gamepad button presses (BTN_SOUTH), which no desktop consumer acts on.
//
// usage: oc-input-probe <pad|kbd|mouse|touch|uhid-pad> <name> [--phys P]
//            [--id VVVV:PPPP] [--hold SECONDS] [--press]
#include <errno.h>
#include <fcntl.h>
#include <linux/uhid.h>
#include <linux/uinput.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <sys/ioctl.h>

static volatile sig_atomic_t stop;
static void on_sig(int s) { (void)s; stop = 1; }

static void die(const char *what) { fprintf(stderr, "probe: %s: %s\n", what, strerror(errno)); exit(1); }

static void bit(int fd, unsigned long req, int code) { if (ioctl(fd, req, code) < 0) die("UI_SET_*BIT"); }

static void absinfo(int fd, int code, int min, int max) {
    struct uinput_abs_setup a = {0};
    a.code = code; a.absinfo.minimum = min; a.absinfo.maximum = max;
    if (ioctl(fd, UI_ABS_SETUP, &a) < 0) die("UI_ABS_SETUP");
}

static void emit(int fd, int type, int code, int val) {
    struct input_event ev = {0};
    ev.type = type; ev.code = code; ev.value = val;
    if (write(fd, &ev, sizeof ev) != sizeof ev) die("write event");
}

// Minimal HID gamepad: 8 buttons + X/Y axes (hid-generic binds it).
static const unsigned char pad_rd[] = {
    0x05, 0x01, 0x09, 0x05, 0xa1, 0x01,             // Usage Page GD, Gamepad, Collection App
    0x05, 0x09, 0x19, 0x01, 0x29, 0x08, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02,             // 8 buttons
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x81, 0x25, 0x7f,
    0x75, 0x08, 0x95, 0x02, 0x81, 0x02,             // X, Y
    0xc0,
};

int main(int argc, char **argv) {
    if (argc < 3) { fprintf(stderr, "usage: %s <pad|kbd|mouse|touch|uhid-pad> <name> [--phys P] [--id V:P] [--hold S] [--press]\n", argv[0]); return 2; }
    const char *mode = argv[1], *name = argv[2], *phys = NULL;
    unsigned vid = 0x1209, pid = 0x0001; // pid.codes test ids unless --id
    int hold = 10, press = 0;
    for (int i = 3; i < argc; i++) {
        if (!strcmp(argv[i], "--phys") && i + 1 < argc) phys = argv[++i];
        else if (!strcmp(argv[i], "--id") && i + 1 < argc) sscanf(argv[++i], "%x:%x", &vid, &pid);
        else if (!strcmp(argv[i], "--hold") && i + 1 < argc) hold = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--press")) press = 1;
        else { fprintf(stderr, "probe: unknown arg %s\n", argv[i]); return 2; }
    }
    signal(SIGINT, on_sig); signal(SIGTERM, on_sig);

    if (!strcmp(mode, "uhid-pad")) {
        int fd = open("/dev/uhid", O_RDWR | O_CLOEXEC);
        if (fd < 0) die("open /dev/uhid");
        struct uhid_event ev; memset(&ev, 0, sizeof ev);
        ev.type = UHID_CREATE2;
        snprintf((char *)ev.u.create2.name, sizeof ev.u.create2.name, "%s", name);
        snprintf((char *)ev.u.create2.phys, sizeof ev.u.create2.phys, "%s", phys ? phys : "oc-input-probe/uhid");
        ev.u.create2.rd_size = sizeof pad_rd;
        ev.u.create2.bus = BUS_USB; ev.u.create2.vendor = vid; ev.u.create2.product = pid;
        memcpy(ev.u.create2.rd_data, pad_rd, sizeof pad_rd);
        if (write(fd, &ev, sizeof ev) < 0) die("UHID_CREATE2");
        printf("probe: created uhid device name=\"%s\" phys=\"%s\" id=%04x:%04x\n", name, phys ? phys : "oc-input-probe/uhid", vid, pid);
        fflush(stdout);
        for (int t = 0; t < hold * 10 && !stop; t++) usleep(100000);
        memset(&ev, 0, sizeof ev); ev.type = UHID_DESTROY;
        if (write(fd, &ev, sizeof ev) < 0) die("UHID_DESTROY");
        close(fd);
        printf("probe: destroyed\n");
        return 0;
    }

    int fd = open("/dev/uinput", O_WRONLY | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) die("open /dev/uinput");
    if (!strcmp(mode, "pad")) {
        bit(fd, UI_SET_EVBIT, EV_KEY); bit(fd, UI_SET_EVBIT, EV_ABS);
        int btns[] = { BTN_SOUTH, BTN_EAST, BTN_NORTH, BTN_WEST, BTN_TL, BTN_TR, BTN_SELECT, BTN_START, BTN_MODE, BTN_THUMBL, BTN_THUMBR };
        for (unsigned i = 0; i < sizeof btns / sizeof *btns; i++) bit(fd, UI_SET_KEYBIT, btns[i]);
        int axes[] = { ABS_X, ABS_Y, ABS_RX, ABS_RY };
        for (unsigned i = 0; i < 4; i++) { bit(fd, UI_SET_ABSBIT, axes[i]); absinfo(fd, axes[i], -32768, 32767); }
        int trig[] = { ABS_Z, ABS_RZ };
        for (unsigned i = 0; i < 2; i++) { bit(fd, UI_SET_ABSBIT, trig[i]); absinfo(fd, trig[i], 0, 255); }
        int hat[] = { ABS_HAT0X, ABS_HAT0Y };
        for (unsigned i = 0; i < 2; i++) { bit(fd, UI_SET_ABSBIT, hat[i]); absinfo(fd, hat[i], -1, 1); }
    } else if (!strcmp(mode, "kbd")) {
        bit(fd, UI_SET_EVBIT, EV_KEY);
        for (int k = KEY_ESC; k <= KEY_KPDOT; k++) bit(fd, UI_SET_KEYBIT, k);
    } else if (!strcmp(mode, "mouse")) {
        bit(fd, UI_SET_EVBIT, EV_KEY); bit(fd, UI_SET_EVBIT, EV_REL);
        bit(fd, UI_SET_KEYBIT, BTN_LEFT); bit(fd, UI_SET_KEYBIT, BTN_RIGHT); bit(fd, UI_SET_KEYBIT, BTN_MIDDLE);
        bit(fd, UI_SET_RELBIT, REL_X); bit(fd, UI_SET_RELBIT, REL_Y); bit(fd, UI_SET_RELBIT, REL_WHEEL);
    } else if (!strcmp(mode, "touch")) {
        bit(fd, UI_SET_EVBIT, EV_KEY); bit(fd, UI_SET_EVBIT, EV_ABS);
        bit(fd, UI_SET_KEYBIT, BTN_TOUCH);
        bit(fd, UI_SET_PROPBIT, INPUT_PROP_DIRECT);
        int axes[] = { ABS_X, ABS_Y, ABS_MT_SLOT, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_TRACKING_ID };
        int max[] = { 1919, 1079, 9, 1919, 1079, 65535 };
        for (unsigned i = 0; i < 6; i++) { bit(fd, UI_SET_ABSBIT, axes[i]); absinfo(fd, axes[i], 0, max[i]); }
    } else { fprintf(stderr, "probe: unknown mode %s\n", mode); return 2; }

    if (phys && ioctl(fd, UI_SET_PHYS, phys) < 0) die("UI_SET_PHYS");
    struct uinput_setup us = {0};
    us.id.bustype = BUS_VIRTUAL; us.id.vendor = vid; us.id.product = pid; us.id.version = 1;
    snprintf(us.name, sizeof us.name, "%s", name);
    if (ioctl(fd, UI_DEV_SETUP, &us) < 0) die("UI_DEV_SETUP");
    if (ioctl(fd, UI_DEV_CREATE) < 0) die("UI_DEV_CREATE");
    char sys[64] = "";
    ioctl(fd, UI_GET_SYSNAME(sizeof sys), sys);
    printf("probe: created %s name=\"%s\" phys=\"%s\" sysfs=/sys/devices/virtual/input/%s\n", mode, name, phys ? phys : "", sys);
    fflush(stdout);
    for (int t = 0; t < hold * 10 && !stop; t++) {
        if (press && strcmp(mode, "pad") == 0 && t % 20 == 10) {
            emit(fd, EV_KEY, BTN_SOUTH, 1); emit(fd, EV_SYN, SYN_REPORT, 0);
            usleep(50000);
            emit(fd, EV_KEY, BTN_SOUTH, 0); emit(fd, EV_SYN, SYN_REPORT, 0);
        }
        usleep(100000);
    }
    ioctl(fd, UI_DEV_DESTROY);
    close(fd);
    printf("probe: destroyed\n");
    return 0;
}
