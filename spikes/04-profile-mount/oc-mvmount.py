#!/usr/bin/python3
# Mechanism b helper (root of the slot user namespace, run from R): build a
# DETACHED mount with the new mount API, enter another mount namespace (the
# session namespace P), and attach it there.
#
#   oc-mvmount bind <src> <mnt-ns-file> <dst>                      open_tree(CLONE) + move_mount
#   oc-mvmount overlay <lower> <upper> <work> <mnt-ns-file> <dst>  fsopen/fsconfig/fsmount + move_mount
#
# The source is resolved in R (where /run/oc-profiles is visible); the target
# in P (where it is not). <mnt-ns-file> is /run/oc-ctl/session.mnt, the
# session namespace pinned by root-entrypoint.sh (root of the slot has no
# CAP_SYS_PTRACE, so /proc/<player pid>/ns/mnt cannot be opened). Nothing is
# ever attached in R. x86_64 syscall numbers; Python is single-threaded, so setns(CLONE_NEWNS) is allowed.
import ctypes, os, sys

libc = ctypes.CDLL(None, use_errno=True)
libc.syscall.restype = ctypes.c_long
SYS_open_tree, SYS_move_mount, SYS_fsopen, SYS_fsconfig, SYS_fsmount = 428, 429, 430, 431, 432
AT_FDCWD = -100
OPEN_TREE_CLONE, OPEN_TREE_CLOEXEC, AT_RECURSIVE = 1, 0o2000000, 0x8000
MOVE_MOUNT_F_EMPTY_PATH = 0x4
FSOPEN_CLOEXEC, FSMOUNT_CLOEXEC = 1, 1
FSCONFIG_SET_FLAG, FSCONFIG_SET_STRING, FSCONFIG_CMD_CREATE = 0, 1, 6
L, S = ctypes.c_long, ctypes.c_char_p


def sc(what, n, *args):
    r = libc.syscall(L(n), *args)
    if r < 0:
        e = ctypes.get_errno()
        sys.exit(f"[oc-mvmount] {what}: {os.strerror(e)} (errno {e})")
    return r


def attach(fd, nsfile, dst):
    ns = os.open(nsfile, os.O_RDONLY | os.O_CLOEXEC)
    os.setns(ns, os.CLONE_NEWNS)
    sc(f"move_mount -> {dst}", SYS_move_mount, L(fd), S(b""), L(AT_FDCWD), S(dst.encode()),
       L(MOVE_MOUNT_F_EMPTY_PATH))


def main(argv):
    if len(argv) == 5 and argv[1] == "bind":
        _, _, src, nsfile, dst = argv
        fd = sc(f"open_tree {src}", SYS_open_tree, L(AT_FDCWD), S(src.encode()),
                L(OPEN_TREE_CLONE | OPEN_TREE_CLOEXEC | AT_RECURSIVE))
        attach(fd, nsfile, dst)
    elif len(argv) == 7 and argv[1] == "overlay":
        _, _, lower, upper, work, nsfile, dst = argv
        fs = sc("fsopen overlay", SYS_fsopen, S(b"overlay"), L(FSOPEN_CLOEXEC))
        src = "oc-lib-" + os.path.basename(os.path.dirname(os.path.abspath(upper)))
        for k, v in (("source", src), ("lowerdir", lower), ("upperdir", upper), ("workdir", work)):
            sc(f"fsconfig {k}", SYS_fsconfig, L(fs), L(FSCONFIG_SET_STRING), S(k.encode()), S(v.encode()), L(0))
        sc("fsconfig userxattr", SYS_fsconfig, L(fs), L(FSCONFIG_SET_FLAG), S(b"userxattr"), S(None), L(0))
        sc("fsconfig create", SYS_fsconfig, L(fs), L(FSCONFIG_CMD_CREATE), S(None), S(None), L(0))
        fd = sc("fsmount", SYS_fsmount, L(fs), L(FSMOUNT_CLOEXEC), L(0))
        attach(fd, nsfile, dst)
    else:
        sys.exit("usage: oc-mvmount bind <src> <mnt-ns-file> <dst> | overlay <lower> <upper> <work> <mnt-ns-file> <dst>")


main(sys.argv)
