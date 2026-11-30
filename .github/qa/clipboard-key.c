#include <wayland-client.h>
#include "virtual-keyboard.h"
#include "virtual-pointer.h"
#include <xkbcommon/xkbcommon.h>
#include <linux/input-event-codes.h>
#include <sys/mman.h>
#include <unistd.h>
#include <time.h>
static uint32_t tick(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint32_t)(t.tv_sec*1000 + t.tv_nsec/1000000); }
#include <string.h>
#include <stdio.h>
#include <stdlib.h>
static struct zwlr_virtual_pointer_manager_v1 *pm;
static struct wl_seat *seat;
static struct zwp_virtual_keyboard_manager_v1 *manager;
static void global(void *data, struct wl_registry *r, uint32_t n, const char *i, uint32_t v) {
    if (!strcmp(i, "zwlr_virtual_pointer_manager_v1")) pm = wl_registry_bind(r,n,&zwlr_virtual_pointer_manager_v1_interface,1);
    if (!strcmp(i, "wl_seat") && !seat) seat = wl_registry_bind(r,n,&wl_seat_interface,1);
    if (!strcmp(i, "zwp_virtual_keyboard_manager_v1")) manager = wl_registry_bind(r,n,&zwp_virtual_keyboard_manager_v1_interface,1);
}
static void removed(void *data, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener events = {global, removed};
int main(int argc,char **argv) {
    struct wl_display *d=wl_display_connect(NULL);
    if (!d || (argc != 2 && argc != 4)) return 1;
    struct wl_registry *r=wl_display_get_registry(d);
    wl_registry_add_listener(r,&events,NULL);wl_display_roundtrip(d);
    if (argc == 4) {
        if (!pm || !seat) return 4;
        struct zwlr_virtual_pointer_v1 *p=zwlr_virtual_pointer_manager_v1_create_virtual_pointer(pm,seat);
        zwlr_virtual_pointer_v1_motion_absolute(p,tick(),atoi(argv[1]),atoi(argv[2]),1280,900);
        zwlr_virtual_pointer_v1_frame(p);wl_display_roundtrip(d);usleep(150000);
        for(int j=0;j<atoi(argv[3]);j++) {
            zwlr_virtual_pointer_v1_button(p,tick(),BTN_LEFT,1);zwlr_virtual_pointer_v1_frame(p);wl_display_roundtrip(d);usleep(35000);
            zwlr_virtual_pointer_v1_button(p,215+j*95,BTN_LEFT,0);zwlr_virtual_pointer_v1_frame(p);wl_display_roundtrip(d);usleep(60000);
        }
        usleep(150000);zwlr_virtual_pointer_v1_destroy(p);wl_display_roundtrip(d);return 0;
    }
    if (!manager || !seat) return 2;
    struct zwp_virtual_keyboard_v1 *k=zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(manager,seat);
    struct xkb_context *ctx=xkb_context_new(0);
    struct xkb_rule_names names={.layout="us"};
    struct xkb_keymap *km=xkb_keymap_new_from_names(ctx,&names,0);
    char *map=xkb_keymap_get_as_string(km,XKB_KEYMAP_FORMAT_TEXT_V1);
    size_t len=strlen(map)+1; int fd=memfd_create("keymap",0);
    if(fd<0 || write(fd,map,len)!=(ssize_t)len) return 3;
    zwp_virtual_keyboard_v1_keymap(k,WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1,fd,len);
    wl_display_roundtrip(d);usleep(200000);
    uint32_t ctrl=1u<<xkb_keymap_mod_get_index(km,XKB_MOD_NAME_CTRL);
    char input[16];
    while (fgets(input,sizeof(input),stdin)) {
        int key=input[0]=='a'?KEY_A:input[0]=='c'?KEY_C:input[0]=='v'?KEY_V:KEY_F;
        zwp_virtual_keyboard_v1_key(k,tick(),KEY_LEFTCTRL,1);
        zwp_virtual_keyboard_v1_modifiers(k,ctrl,0,0,0);wl_display_roundtrip(d);usleep(50000);
        zwp_virtual_keyboard_v1_key(k,tick(),key,1);wl_display_roundtrip(d);usleep(80000);
        zwp_virtual_keyboard_v1_key(k,tick(),key,0);zwp_virtual_keyboard_v1_key(k,tick(),KEY_LEFTCTRL,0);
        zwp_virtual_keyboard_v1_modifiers(k,0,0,0,0);wl_display_roundtrip(d);usleep(150000);
        puts("done");fflush(stdout);
    }
    zwp_virtual_keyboard_v1_destroy(k);wl_display_roundtrip(d);wl_display_disconnect(d);return 0;
}
