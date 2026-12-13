// Spike 05 (throwaway): one uhid gamepad that PRESSES buttons, so the
// launcher's two gamepad paths can be checked by machine. Run inside the slot
// (it has /dev/uhid); the phys ends in "@<slot>" so the slot's broker binds the
// evdev/hidraw nodes into the slot and the host udev rule gives them to the
// slot's group (LIBINPUT_IGNORE_DEVICE, not seat0).
//
// usage: oc-pad --phys P [--name N] [--id VVVV:PPPP] [--ver 0xNNNN] [--wait S] [--presses N] [--hold S]
//   --id 045e:028e --ver 0x110 matches an SDL/libmanette mapping (X360 Controller).
//   waits S seconds, then N times: button 1 (BTN_SOUTH) down/up, X axis
//   right/center, hat down/center (1 s apart), then holds S seconds.
#include <errno.h>
#include <fcntl.h>
#include <linux/uhid.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static volatile sig_atomic_t stop;
static void on_sig(int s) { (void)s; stop = 1; }
static void die(const char *w) { fprintf(stderr, "oc-pad: %s: %s\n", w, strerror(errno)); exit(1); }

// Gamepad: 16 buttons, hat (4 bits + 4 padding), X Y Z Rz (int8).
static const unsigned char rd[] = {
    0x05, 0x01, 0x09, 0x05, 0xa1, 0x01,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x10, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x10, 0x81, 0x02,
    0x05, 0x01, 0x09, 0x39, 0x15, 0x00, 0x25, 0x07, 0x35, 0x00, 0x46, 0x3b, 0x01, 0x65, 0x14,
    0x75, 0x04, 0x95, 0x01, 0x81, 0x42, 0x65, 0x00, 0x75, 0x04, 0x95, 0x01, 0x81, 0x03,
    0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x04, 0x81, 0x02,
    0xc0,
};

static int fd;
static void report(unsigned short buttons, unsigned char hat, signed char x) {
    struct uhid_event ev; memset(&ev, 0, sizeof ev);
    ev.type = UHID_INPUT2;
    unsigned char *d = ev.u.input2.data;
    d[0] = buttons & 0xff; d[1] = buttons >> 8; d[2] = hat & 0x0f;
    d[3] = (unsigned char)x; d[4] = 0; d[5] = 0; d[6] = 0;
    ev.u.input2.size = 7;
    if (write(fd, &ev, sizeof ev) < 0) die("UHID_INPUT2");
}
static void nap(int ms) { for (int t = 0; t < ms / 50 && !stop; t++) usleep(50000); }

int main(int argc, char **argv) {
    const char *phys = NULL, *name = "Open Console test pad";
    unsigned vid = 0x1209, pid = 0x0002, ver = 0x100;
    int wait = 5, presses = 3, hold = 2;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--phys") && i + 1 < argc) phys = argv[++i];
        else if (!strcmp(argv[i], "--name") && i + 1 < argc) name = argv[++i];
        else if (!strcmp(argv[i], "--id") && i + 1 < argc) sscanf(argv[++i], "%x:%x", &vid, &pid);
        else if (!strcmp(argv[i], "--ver") && i + 1 < argc) ver = strtoul(argv[++i], NULL, 0);
        else if (!strcmp(argv[i], "--wait") && i + 1 < argc) wait = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--presses") && i + 1 < argc) presses = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--hold") && i + 1 < argc) hold = atoi(argv[++i]);
        else { fprintf(stderr, "oc-pad: unknown arg %s\n", argv[i]); return 2; }
    }
    if (!phys || !strchr(phys, '@')) { fprintf(stderr, "oc-pad: --phys must end in @<slot>\n"); return 2; }
    signal(SIGINT, on_sig); signal(SIGTERM, on_sig);
    fd = open("/dev/uhid", O_RDWR | O_CLOEXEC);
    if (fd < 0) die("open /dev/uhid");
    struct uhid_event ev; memset(&ev, 0, sizeof ev);
    ev.type = UHID_CREATE2;
    snprintf((char *)ev.u.create2.name, sizeof ev.u.create2.name, "%s", name);
    snprintf((char *)ev.u.create2.phys, sizeof ev.u.create2.phys, "%s", phys);
    ev.u.create2.rd_size = sizeof rd;
    ev.u.create2.bus = BUS_USB; ev.u.create2.vendor = vid; ev.u.create2.product = pid; ev.u.create2.version = ver;
    memcpy(ev.u.create2.rd_data, rd, sizeof rd);
    if (write(fd, &ev, sizeof ev) < 0) die("UHID_CREATE2");
    printf("oc-pad: created \"%s\" phys=%s id=%04x:%04x ver=%04x\n", name, phys, vid, pid, ver); fflush(stdout);
    report(0, 8, 0); // neutral (hat 8 = null state)
    nap(wait * 1000);
    for (int i = 0; i < presses && !stop; i++) {
        printf("oc-pad: press %d: button 1\n", i + 1); fflush(stdout);
        report(1, 8, 0); nap(300); report(0, 8, 0); nap(700);
        printf("oc-pad: press %d: X right\n", i + 1); fflush(stdout);
        report(0, 8, 127); nap(300); report(0, 8, 0); nap(700);
        printf("oc-pad: press %d: hat down\n", i + 1); fflush(stdout);
        report(0, 4, 0); nap(300); report(0, 8, 0); nap(700);
    }
    nap(hold * 1000);
    memset(&ev, 0, sizeof ev); ev.type = UHID_DESTROY;
    if (write(fd, &ev, sizeof ev) < 0) die("UHID_DESTROY");
    close(fd);
    printf("oc-pad: destroyed\n");
    return 0;
}
