ARG PRODUCT_IMAGE=localhost/open-console:dev
# Test-only image for the real-session launcher tests (T6d): keeps the product
# session (labwc, Xwayland, Sunshine, launcher, virtual keyboard), replaces
# only /usr/bin/steam with the fake stand-in and adds test-only grim + a
# synthetic X11 window helper, a synthetic Wayland window/pointer-lock helper
# and a persistent virtual pointer. Never part of the product image.
FROM docker.io/library/archlinux:latest AS testtools
RUN pacman -Sy --noconfirm --needed gcc libx11 pkgconf wayland wayland-protocols \
    && pacman -Scc --noconfirm
COPY test/testwin.c test/waylandwin.c test/testpointer.c \
    test/wlr-virtual-pointer-unstable-v1.xml /src/
RUN gcc -O2 -Wall -Wextra -o /out-oc-testwin /src/testwin.c -lX11 \
    && wayland-scanner client-header /usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml /src/xdg-shell-client-protocol.h \
    && wayland-scanner private-code /usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml /src/xdg-shell-private.c \
    && wayland-scanner client-header /usr/share/wayland-protocols/unstable/pointer-constraints/pointer-constraints-unstable-v1.xml /src/pointer-constraints-unstable-v1-client-protocol.h \
    && wayland-scanner private-code /usr/share/wayland-protocols/unstable/pointer-constraints/pointer-constraints-unstable-v1.xml /src/pointer-constraints-private.c \
    && wayland-scanner client-header /usr/share/wayland-protocols/unstable/relative-pointer/relative-pointer-unstable-v1.xml /src/relative-pointer-unstable-v1-client-protocol.h \
    && wayland-scanner private-code /usr/share/wayland-protocols/unstable/relative-pointer/relative-pointer-unstable-v1.xml /src/relative-pointer-private.c \
    && wayland-scanner client-header /src/wlr-virtual-pointer-unstable-v1.xml /src/wlr-virtual-pointer-unstable-v1-client-protocol.h \
    && wayland-scanner private-code /src/wlr-virtual-pointer-unstable-v1.xml /src/wlr-virtual-pointer-private.c \
    && gcc -O2 -Wall -Wextra -o /out-oc-testwayland /src/waylandwin.c \
        /src/xdg-shell-private.c /src/pointer-constraints-private.c \
        /src/relative-pointer-private.c $(pkg-config --cflags --libs wayland-client) \
    && gcc -O2 -Wall -Wextra -o /out-oc-testpointer /src/testpointer.c \
        /src/wlr-virtual-pointer-private.c $(pkg-config --cflags --libs wayland-client)

FROM ${PRODUCT_IMAGE}
USER root
RUN pacman -Sy --noconfirm --needed grim && pacman -Scc --noconfirm
COPY test/fake-steam /usr/bin/steam
COPY --from=testtools /out-oc-testwin /usr/local/bin/oc-testwin
COPY --from=testtools /out-oc-testwayland /usr/local/bin/oc-testwayland
COPY --from=testtools /out-oc-testpointer /usr/local/bin/oc-testpointer
RUN chmod 0755 /usr/bin/steam /usr/local/bin/oc-testwin \
        /usr/local/bin/oc-testwayland /usr/local/bin/oc-testpointer \
    && ! ldd /usr/local/bin/oc-testwin | grep 'not found' \
    && ! ldd /usr/local/bin/oc-testwayland | grep 'not found' \
    && ! ldd /usr/local/bin/oc-testpointer | grep 'not found'
