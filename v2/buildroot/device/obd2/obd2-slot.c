// Lyra app slots. Only the inactive raw NAND partition is ever programmed.
#define _GNU_SOURCE
#include <endian.h>
#include <err.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <linux/fs.h>
#include <mtd/mtd-user.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>
#include <zlib.h>

enum { PAGE = 2048, ERASE = 128 * 1024, SIZE = 32 * 1024 * 1024, META = SIZE - ERASE };
#define APP "/run/obd2"
#define CHECK "/run/obd2-check"

// Little-endian, shared with mkimage.py. Only the first page of the final
// eraseblock is programmed, after the entire SquashFS has been verified.
struct record {
    char magic[8];
    uint64_t generation, flashed_at;
    uint32_t length;
    unsigned char sha256[32];
    uint32_t crc;
};
_Static_assert(sizeof(struct record) == 64 && offsetof(struct record, crc) == 60,
               "unexpected app record layout");

struct slot {
    const char *name, *dev, *block;
    unsigned index, offset;
    uint64_t generation, flashed_at;
};

static struct slot slots[] = {
    {"app_a", "/dev/mtd3", "/dev/mtdblock3", 3, 128 * 1024 * 1024, 0, 0},
    {"app_b", "/dev/mtd4", "/dev/mtdblock4", 4, 160 * 1024 * 1024, 0, 0},
};

static int open_slot(const struct slot *s, int flags)
{
    char path[80], name[32];
    unsigned offset;
    struct mtd_info_user info;
    struct stat st;

    snprintf(path, sizeof(path), "/sys/class/mtd/mtd%u/name", s->index);
    FILE *f = fopen(path, "r");
    if (!f || fscanf(f, "%31s", name) != 1 || strcmp(name, s->name))
        errx(1, "expected %s at %s, flash the Lyra A/B firmware first", s->name, s->dev);
    fclose(f);
    snprintf(path, sizeof(path), "/sys/class/mtd/mtd%u/offset", s->index);
    f = fopen(path, "r");
    if (!f || fscanf(f, "%u", &offset) != 1 || offset != s->offset)
        errx(1, "unexpected %s offset", s->name);
    fclose(f);

    int fd = open(s->dev, flags | O_CLOEXEC);
    if (fd < 0 || fstat(fd, &st) || ioctl(fd, MEMGETINFO, &info))
        err(1, "%s", s->dev);
    if (!S_ISCHR(st.st_mode) || st.st_rdev != makedev(90, 2 * s->index) ||
        info.type != MTD_NANDFLASH || info.size != SIZE ||
        info.erasesize != ERASE || info.writesize != PAGE)
        errx(1, "unexpected device or geometry for %s", s->name);
    if (stat(s->block, &st) || !S_ISBLK(st.st_mode) ||
        st.st_rdev != makedev(31, s->index))
        errx(1, "unexpected block device %s", s->block);
    return fd;
}

// Unlike read(2) on mtdchar, MEMREAD reports uncorrectable ECC errors.
static int read_nand(int fd, unsigned off, void *data, unsigned len)
{
    struct mtd_read_req req = {.start = off, .len = len, .usr_data = (uintptr_t)data};
    if (ioctl(fd, MEMREAD, &req) && errno != EUCLEAN)
        return -1;
    if (req.len != len || req.ecc_stats.uncorrectable_errors) {
        errno = EIO;
        return -1;
    }
    return 0;
}

static uint32_t checksum(const struct record *r)
{
    return htole32(crc32(0, (const Bytef *)r, offsetof(struct record, crc)));
}

static uint64_t generation(const struct record *r)
{
    unsigned len = le32toh(r->length);
    if (memcmp(r->magic, "LYRAAPP2", 8) || r->crc != checksum(r) ||
        !len || len > META || len % 4096)
        return 0;
    return le64toh(r->generation);
}

static void inspect(struct slot *s, int updating)
{
    int fd = open_slot(s, O_RDONLY);
    union { struct record r; unsigned char page[PAGE]; } data;
    if (read_nand(fd, META, data.page, PAGE)) {
        if (updating)
            err(1, "cannot safely choose inactive slot, reading %s", s->name);
        warn("cannot read %s", s->name);
    } else {
        s->generation = generation(&data.r);
        if (s->generation)
            s->flashed_at = le64toh(data.r.flashed_at);
    }
    close(fd);
}

static int mount_app(const struct slot *s, const char *dir)
{
    if (mkdir(dir, 0755) && errno != EEXIST)
        err(1, "mkdir %s", dir);
    if (mount(s->block, dir, "squashfs", MS_RDONLY | MS_NODEV | MS_NOSUID, NULL)) {
        warn("mount %s", s->name);
        return -1;
    }
    char path[64];
    snprintf(path, sizeof(path), "%s/obd2", dir);
    struct stat st;
    if (!lstat(path, &st) && S_ISREG(st.st_mode) && (st.st_mode & S_IXUSR))
        return 0;
    warnx("missing executable on %s", s->name);
    if (umount(dir))
        err(1, "umount %s", dir);
    return -1;
}

static void require_good(int fd, unsigned off)
{
    int64_t pos = off;
    int bad = ioctl(fd, MEMGETBADBLOCK, &pos);
    if (bad < 0)
        err(1, "check NAND block at %#x", off);
    if (bad)
        errx(1, "bad NAND block at %#x, raw mtdblock cannot skip it", off);
}

static void erase(int fd, unsigned off)
{
    struct erase_info_user block = {.start = off, .length = ERASE};
    if (ioctl(fd, MEMERASE, &block))
        err(1, "erase NAND at %#x", off);
}

static void program(int fd, unsigned off, const void *buf, unsigned len)
{
    static unsigned char verify[ERASE];
    if (pwrite(fd, buf, len, off) != (ssize_t)len)
        err(1, "NAND write at %#x", off);
    if (read_nand(fd, off, verify, len))
        err(1, "NAND readback at %#x", off);
    if (memcmp(buf, verify, len))
        errx(1, "NAND verification failed at %#x", off);
}

static void install(const struct slot *s, uint64_t next, const char *image, const char *sha,
                    const char *timestamp)
{
    union { struct record r; unsigned char page[PAGE]; } data;
    static unsigned char buf[ERASE];
    struct stat st;
    int in = open(image, O_RDONLY | O_NOFOLLOW);
    if (in < 0 || fstat(in, &st))
        err(1, "%s", image);
    if (!S_ISREG(st.st_mode) || st.st_size <= 0 || st.st_size > META ||
        st.st_size % 4096 || pread(in, buf, 96, 0) != 96 ||
        memcmp(buf, "hsqs", 4) || buf[20] != 5 || buf[21] || buf[28] != 4)
        errx(1, "expected a page-aligned LZ4 SquashFS v4 image within slot capacity");
    if (!next || strlen(sha) != 64 || strspn(sha, "0123456789abcdef") != 64)
        errx(1, "invalid generation or SHA-256");
    errno = 0;
    uint64_t flashed_at = strtoull(timestamp, NULL, 10);
    if (errno || !flashed_at || flashed_at > 253402300799ULL ||
        strspn(timestamp, "0123456789") != strlen(timestamp))
        errx(1, "invalid host Unix timestamp");
    memset(data.page, 0xff, PAGE);
    data.r.flashed_at = htole64(flashed_at);
    memcpy(data.r.magic, "LYRAAPP2", 8);
    data.r.generation = htole64(next);
    data.r.length = htole32(st.st_size);
    for (unsigned i = 0; i < 32; ++i)
        sscanf(sha + 2 * i, "%2hhx", &data.r.sha256[i]);
    data.r.crc = checksum(&data.r);

    unsigned size = st.st_size;
    int fd = open_slot(s, O_RDWR);
    // Also protects a mounted fallback if its peer has a newer but broken image.
    int block = open(s->block, O_RDONLY | O_EXCL);
    if (block < 0)
        err(1, "cannot claim inactive %s", s->block);
    require_good(fd, META);
    for (unsigned off = 0; off < size; off += ERASE)
        require_good(fd, off);

    printf("Writing %s, generation %" PRIu64 "\n", s->name, next);
    erase(fd, META);
    if (read_nand(fd, META, buf, PAGE))
        err(1, "read erased %s record", s->name);
    for (unsigned i = 0; i < PAGE; ++i)
        if (buf[i] != 0xff)
            errx(1, "failed to erase %s record", s->name);
    for (unsigned off = 0; off < size; off += ERASE) {
        unsigned len = size - off;
        if (len > ERASE)
            len = ERASE;
        if (pread(in, buf, len, off) != (ssize_t)len)
            err(1, "read %s at %#x", image, off);
        erase(fd, off);
        program(fd, off, buf, len);
    }
    close(in);
    // Invalidate any cached block reads after writing via the character device.
    if (ioctl(block, BLKFLSBUF))
        err(1, "invalidate %s", s->block);
    close(block);
    if (mount_app(s, CHECK))
        errx(1, "refusing to commit an unusable image");
    if (umount(CHECK))
        err(1, "umount %s", CHECK);
    program(fd, META, data.page, PAGE);
    close(fd);
    printf("Verified and committed %s\n", s->name);
}

int main(int argc, char **argv)
{
    int updating = argc == 5 && !strcmp(argv[1], "install");
    if (!updating && (argc != 2 || (strcmp(argv[1], "mount") && strcmp(argv[1], "status"))))
        errx(1, "usage: obd2-slot mount | status | install IMAGE SHA256 UNIX_TIME");
    if (updating) {
        int lock = open("/run/obd2-slot.lock", O_CREAT | O_RDWR, 0600);
        if (lock < 0 || flock(lock, LOCK_EX | LOCK_NB))
            err(1, "lock slot updater");
    }
    inspect(&slots[0], updating);
    inspect(&slots[1], updating);
    unsigned best = slots[1].generation > slots[0].generation;
    struct slot *active = &slots[best], *other = &slots[!best];
    if (!strcmp(argv[1], "status")) {
        // The actual mount may be a fallback or the previous generation
        // during an update. Never show the preferred slot as the running one.
        struct stat st;
        const struct slot *running = NULL;
        if (!stat(APP, &st))
            for (unsigned i = 0; i < 2; ++i)
                if (st.st_dev == makedev(31, slots[i].index))
                    running = &slots[i];
        printf("app_a=%" PRIu64 " app_b=%" PRIu64 " selected=%s"
               " running=%s flashed_at=%" PRIu64 "\n",
               slots[0].generation, slots[1].generation,
               active->generation ? active->name : "none",
               running ? running->name : "none", running ? running->flashed_at : 0);
        return 0;
    }
    if (updating) {
        if (!active->generation)
            errx(1, "no valid app slot, restore factory firmware");
        install(other, active->generation + 1, argv[2], argv[3], argv[4]);
        return 0;
    }
    struct stat st;
    if (!stat(APP, &st) && (st.st_dev == makedev(31, active->index) ||
                            st.st_dev == makedev(31, other->index)))
        errx(1, "dashboard already mounted");
    if (active->generation && !mount_app(active, APP))
        return 0;
    if (other->generation && !mount_app(other, APP))
        return 0;
    errx(1, "no mountable dashboard slot");
}
