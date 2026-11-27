#define _GNU_SOURCE
#include "screencopy.h"
#include "virtual-keyboard-unstable-v1.h"
#include <linux/input-event-codes.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>
static struct wl_display *display;
static struct wl_output *output;
static struct wl_seat *seat;
static struct wl_shm *shm;
static struct zwlr_screencopy_manager_v1 *screencopy;
static struct zwp_virtual_keyboard_manager_v1 *keyboard_manager;
static struct zwp_virtual_keyboard_v1 *keyboard;
static struct wl_buffer *pixel_buffer;
static uint32_t *pixels, format;
static bool have_frame;
static uint32_t control_mask;

static void require(bool condition, const char *message) {
  if (!condition) {
    fprintf(stderr, "%s\n", message);
    exit(EXIT_FAILURE);
  }
}
static long long monotonic_ns(void) {
  struct timespec t;
  clock_gettime(CLOCK_MONOTONIC, &t);
  return t.tv_sec * 1000000000LL + t.tv_nsec;
}
static void bind_global(void *d, struct wl_registry *r, uint32_t n,
                        const char *i, uint32_t v) {
  if (!strcmp(i, "wl_output"))
    output = wl_registry_bind(r, n, &wl_output_interface, 1);
  if (!strcmp(i, "wl_seat"))
    seat = wl_registry_bind(r, n, &wl_seat_interface, 1);
  if (!strcmp(i, "wl_shm"))
    shm = wl_registry_bind(r, n, &wl_shm_interface, 1);
  if (v >= 2 && !strcmp(i, "zwlr_screencopy_manager_v1"))
    screencopy =
        wl_registry_bind(r, n, &zwlr_screencopy_manager_v1_interface, 2);
  if (!strcmp(i, "zwp_virtual_keyboard_manager_v1"))
    keyboard_manager =
        wl_registry_bind(r, n, &zwp_virtual_keyboard_manager_v1_interface, 1);
}
static void global_removed(void *d, struct wl_registry *r, uint32_t n) {}
static struct wl_registry_listener registry_listener = {bind_global,
                                                        global_removed};
static void capture_frame(void);
static void prepare_buffer(void *d, struct zwlr_screencopy_frame_v1 *f,
                           uint32_t fmt, uint32_t w, uint32_t h,
                           uint32_t stride) {
  if (!pixel_buffer) {
    int fd = memfd_create("capture", 0);
    require(fd >= 0 && ftruncate(fd, stride * h) == 0,
            "could not allocate capture buffer");
    pixels = mmap(NULL, stride * h, PROT_READ, MAP_SHARED, fd, 0);
    require(pixels != MAP_FAILED, "could not map capture buffer");
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, stride * h);
    pixel_buffer = wl_shm_pool_create_buffer(pool, 0, w, h, stride, fmt);
    wl_shm_pool_destroy(pool);
    close(fd);
    format = fmt;
    fprintf(stderr, "format=%u %ux%u pitch %u\n", fmt, w, h, stride);
  }
  require(fmt == format && w == 461 && h == 1,
          "unexpected capture region or pixel format");
  // After the first snapshot, keep one damaged-frame request outstanding.
  if (have_frame)
    zwlr_screencopy_frame_v1_copy_with_damage(f, pixel_buffer);
  else
    zwlr_screencopy_frame_v1_copy(f, pixel_buffer);
}
static void frame_flags(void *d, struct zwlr_screencopy_frame_v1 *f,
                        uint32_t frame_flags) {}
static uint32_t pixel_color(uint32_t val) {
  int red = (val >> 16) & 255, green = (val >> 8) & 255, blue = val & 255;
  if (format == WL_SHM_FORMAT_ABGR8888 || format == WL_SHM_FORMAT_XBGR8888) {
    int tmp = red;
    red = blue;
    blue = tmp;
  } else if (format != WL_SHM_FORMAT_XRGB8888 &&
             format != WL_SHM_FORMAT_ARGB8888) {
    fprintf(stderr, "Unsupported Wayland pixel format %u\n", format);
    exit(2);
  }
  return red * 65536 + green * 256 + blue;
}
static void frame_ready(void *d, struct zwlr_screencopy_frame_v1 *f,
                        uint32_t hi, uint32_t lo, uint32_t nano) {
  long long t = monotonic_ns(),
            pts = ((((uint64_t)hi << 32) | lo) * 1000000000ULL) + nano;
  printf("P %lld %lld %06x %06x\n", t, pts, pixel_color(pixels[0]),
         pixel_color(pixels[460]));
  fflush(stdout);
  have_frame = true;
  zwlr_screencopy_frame_v1_destroy(f);
  capture_frame();
}
static void capture_failed(void *d, struct zwlr_screencopy_frame_v1 *f) {
  fprintf(stderr, "Wayland frame capture failed\n");
  exit(3);
}
static void frame_damage(void *d, struct zwlr_screencopy_frame_v1 *f,
                         uint32_t x, uint32_t y, uint32_t w, uint32_t h) {}
static struct zwlr_screencopy_frame_v1_listener frames = {
    .buffer = prepare_buffer,
    .flags = frame_flags,
    .ready = frame_ready,
    .failed = capture_failed,
    .damage = frame_damage};
static void capture_frame(void) {
  struct zwlr_screencopy_frame_v1 *f =
      zwlr_screencopy_manager_v1_capture_output_region(screencopy, 0, output,
                                                       100, 127, 461, 1);
  zwlr_screencopy_frame_v1_add_listener(f, &frames, NULL);
}
static void key_event(int key, int state) {
  zwp_virtual_keyboard_v1_key(keyboard, (uint32_t)(monotonic_ns() / 1000000LL),
                              key, state);
}
static void send_key(char cmd) {
  // Timestamp before writing any Wayland requests for this key.
  long long t = monotonic_ns();
  int key = cmd == 's' ? KEY_TAB : cmd == 'a' ? KEY_A : KEY_B;
  if (cmd == 's') {
    key_event(KEY_LEFTCTRL, 1);
    zwp_virtual_keyboard_v1_modifiers(keyboard, control_mask, 0, 0, 0);
  }
  key_event(key, 1);
  key_event(key, 0);
  if (cmd == 's') {
    key_event(KEY_LEFTCTRL, 0);
    zwp_virtual_keyboard_v1_modifiers(keyboard, 0, 0, 0, 0);
  }
  wl_display_flush(display);
  printf("K %lld %c\n", t, cmd);
  fflush(stdout);
}
int main(void) {
  display = wl_display_connect(NULL);
  require(display, "could not connect to Wayland");
  struct wl_registry *r = wl_display_get_registry(display);
  wl_registry_add_listener(r, &registry_listener, NULL);
  wl_display_roundtrip(display);
  require(shm && output && seat && screencopy && keyboard_manager,
          "compositor lacks keyboard or screencopy support");
  keyboard = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(
      keyboard_manager, seat);
  struct xkb_context *context = xkb_context_new(0);
  struct xkb_rule_names names = {.layout = "us"};
  struct xkb_keymap *keymap = xkb_keymap_new_from_names(context, &names, 0);
  require(keymap, "could not create US keyboard layout");
  xkb_mod_index_t ctrl_index =
      xkb_keymap_mod_get_index(keymap, XKB_MOD_NAME_CTRL);
  require(ctrl_index < 32, "Control missing from keyboard layout");
  control_mask = 1u << ctrl_index;
  char *keymap_text =
      xkb_keymap_get_as_string(keymap, XKB_KEYMAP_FORMAT_TEXT_V1);
  size_t len = strlen(keymap_text) + 1;
  int fd = memfd_create("keymap", 0);
  require(fd >= 0 && write(fd, keymap_text, len) == (ssize_t)len,
          "could not write keymap");
  zwp_virtual_keyboard_v1_keymap(keyboard, 1, fd, len);
  close(fd);
  free(keymap_text);
  xkb_keymap_unref(keymap);
  xkb_context_unref(context);
  wl_display_roundtrip(display);
  capture_frame();
  struct pollfd p[2] = {{wl_display_get_fd(display), POLLIN, 0},
                        {0, POLLIN, 0}};
  for (;;) {
    wl_display_flush(display);
    if (poll(p, 2, 60000) <= 0)
      return 1;
    if (p[0].revents && wl_display_dispatch(display) < 0)
      return 1;
    if (p[1].revents) {
      char c;
      if (read(0, &c, 1) != 1 || c == 'q')
        return 0;
      if (c == 'a' || c == 'b' || c == 's')
        send_key(c);
    }
  }
}
