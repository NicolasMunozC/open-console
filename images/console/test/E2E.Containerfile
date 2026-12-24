ARG PRODUCT_IMAGE=localhost/open-console:dev
# Test-only image for the real-session launcher tests (T6d): keeps the product
# session (labwc, Xwayland, Sunshine, launcher, virtual keyboard), replaces
# only /usr/bin/steam with the fake stand-in and adds test-only grim + a
# synthetic X11 window helper. Never part of the product image.
FROM docker.io/library/archlinux:latest AS testtools
RUN pacman -Sy --noconfirm --needed gcc libx11 && pacman -Scc --noconfirm
COPY test/testwin.c /src/testwin.c
RUN gcc -O2 -Wall -Wextra -o /out-oc-testwin /src/testwin.c -lX11

FROM ${PRODUCT_IMAGE}
USER root
RUN pacman -Sy --noconfirm --needed grim && pacman -Scc --noconfirm
COPY test/fake-steam /usr/bin/steam
COPY --from=testtools /out-oc-testwin /usr/local/bin/oc-testwin
RUN chmod 0755 /usr/bin/steam /usr/local/bin/oc-testwin \
    && ! ldd /usr/local/bin/oc-testwin | grep 'not found'
