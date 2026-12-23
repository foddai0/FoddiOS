/* The UEFI part of the stand-in for another system (tools/mkother.sh): a
 * freestanding EFI program, written from the UEFI specification 2.10. It
 * prints on COM1. When the firmware has no boot entry for it yet, it adds
 * one named "Other OS", as the installers of real systems do. */

#include <stdint.h>

typedef uint64_t status;
#define API __attribute__((ms_abi))
#define NOT_FOUND 0x800000000000000eULL

struct guid {
    uint32_t a;
    uint16_t b, c;
    uint8_t d[8];
};

typedef status(API *get_variable)(const uint16_t *, const struct guid *, uint32_t *, uint64_t *, void *);
typedef status(API *set_variable)(const uint16_t *, const struct guid *, uint32_t, uint64_t, const void *);
typedef status(API *handle_protocol)(void *, const struct guid *, void **);

static const struct guid global = {0x8be4df61, 0x93ca, 0x11d2, {0xaa, 0x0d, 0, 0xe0, 0x98, 3, 0x2b, 0x8c}};
static const struct guid loaded_image = {0x5b1b31a1, 0x9562, 0x11d2, {0x8e, 0x3f, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b}};
static const struct guid device_path = {0x09576e91, 0x6d3f, 0x11d2, {0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b}};

static void out(uint16_t port, uint8_t v) { __asm__ volatile("outb %0, %1" : : "a"(v), "Nd"(port)); }
static uint8_t in(uint16_t port) {
    uint8_t v;
    __asm__ volatile("inb %1, %0" : "=a"(v) : "Nd"(port));
    return v;
}

static void print(const char *s) {
    for (; *s; s++) {
        while (!(in(0x3fd) & 0x20)) {
        }
        out(0x3f8, (uint8_t)*s);
    }
}

static uint8_t entry[1024];
static uint16_t order[256];

static void copy(uint8_t **to, const void *from, uint64_t n) {
    for (uint64_t i = 0; i < n; i++)
        *(*to)++ = ((const uint8_t *)from)[i];
}

/* Adds Boot0042 for \EFI\OTHER\START.EFI on our partition and puts it in
 * front. */
static void add_entry(void *image, uint8_t *boot, uint8_t *runtime) {
    handle_protocol protocol = *(handle_protocol *)(boot + 152);
    get_variable get = *(get_variable *)(runtime + 72);
    set_variable set = *(set_variable *)(runtime + 88);
    const uint16_t *name = (const uint16_t *)L"Boot0042";
    uint64_t size = sizeof entry;
    if (get(name, &global, 0, &size, entry) != NOT_FOUND) {
        print("OTHER: its boot entry is there\r\n");
        return;
    }
    uint8_t *info, *path;
    if (protocol(image, &loaded_image, (void **)&info) ||
        protocol(*(void **)(info + 24), &device_path, (void **)&path)) {
        print("OTHER: no device path\r\n");
        return;
    }
    uint8_t *drive = 0;
    for (uint8_t *n = path; n[0] != 0x7f; n += n[2] | n[3] << 8)
        if (n[0] == 4 && n[1] == 1)
            drive = n;
    if (!drive) {
        print("OTHER: not on a partition\r\n");
        return;
    }
    static const uint16_t file[] = L"\\EFI\\OTHER\\START.EFI";
    static const uint16_t title[] = L"Other OS";
    const uint32_t active = 1;
    const uint16_t node = 4 + sizeof file, length = 42 + node + 4;
    const uint8_t kind[2] = {4, 4}, end[4] = {0x7f, 0xff, 4, 0};
    uint8_t *p = entry;
    copy(&p, &active, 4);
    copy(&p, &length, 2);
    copy(&p, title, sizeof title);
    copy(&p, drive, 42);
    copy(&p, kind, 2);
    copy(&p, &node, 2);
    copy(&p, file, sizeof file);
    copy(&p, end, 4);
    const uint16_t *order_name = (const uint16_t *)L"BootOrder";
    size = sizeof order - 2;
    if (get(order_name, &global, 0, &size, order + 1))
        size = 0;
    order[0] = 0x42;
    if (set(name, &global, 7, (uint64_t)(p - entry), entry) || set(order_name, &global, 7, size + 2, order))
        print("OTHER: the firmware refused its boot entry\r\n");
    else
        print("OTHER: boot entry added\r\n");
}

status API efi_main(void *image, uint8_t *system) {
    print("\r\nOTHER: EFI program running\r\n");
    add_entry(image, *(uint8_t **)(system + 96), *(uint8_t **)(system + 88));
    print("OTHER: ready\r\n");
    for (;;)
        __asm__ volatile("hlt");
}
