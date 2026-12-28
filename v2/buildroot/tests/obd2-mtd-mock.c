// GNU ld --wrap shims for obd2-slots.sh. No access to real flash devices.
#define _GNU_SOURCE
#include <stdlib.h>
#include <stdio.h>
#include <sys/ioctl.h>
#include <linux/fs.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <mtd/mtd-user.h>
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <string.h>
#include <unistd.h>
#include <stdint.h>
#include <assert.h>

int __real_open(const char *, int, ...);
int __real_fstat(int, struct stat *);
#define ERASE 131072
#define META (32 * 1024 * 1024 - ERASE)
static int index_of[256];
int __wrap_open(const char *p, int flags, ...)
{
    if (!strncmp(p, "/dev/mtdblock", 13)) {
        if (getenv("BUSY")) {
            errno = EBUSY;
            return -1;
        }
        return __real_open("/dev/null", O_RDONLY);
    }
    if (!strncmp(p, "/dev/mtd", 8)) {
        int i = p[8] - '0';
        assert(i == 3 || i == 4);
        int fd = __real_open(i == 3 ? "A" : "B", flags);
        assert(fd >= 0 && fd < 256);
        index_of[fd] = i;
        return fd;
    }
    if (!strcmp(p, "/run/obd2-slot.lock"))
        return __real_open("lock", O_CREAT | O_RDWR, 0600);
    assert(!strcmp(p, "app.sqfs"));
    int f = __real_open(p, flags);
    assert(f >= 0 && f < 256);
    index_of[f] = 0;
    return f;
}
FILE *__wrap_fopen(const char *path, const char *mode)
{
    char *data;
    if (strstr(path, "mtd3/"))
        data = strstr(path, "name") ? "app_a" : "134217728";
    else
        data = strstr(path, "name") ? "app_b" : "167772160";
    return fmemopen(data, strlen(data), mode);
}
int __wrap_fstat(int fd, struct stat *st)
{
    int r = __real_fstat(fd, st);
    if (index_of[fd]) {
        st->st_mode = S_IFCHR;
        st->st_rdev = makedev(90, index_of[fd] * 2);
    }
    return r;
}
int __wrap_stat(const char *p, struct stat *st)
{
    if (!strcmp(p, "/run/obd2") && getenv("RUNNING")) {
        st->st_dev = makedev(31, atoi(getenv("RUNNING")));
        return 0;
    }
    if (strncmp(p, "/dev/mtdblock", 13))
        return -1;
    st->st_mode = S_IFBLK;
    st->st_rdev = makedev(31, p[13] - '0');
    return 0;
}
int __wrap_ioctl(int fd, unsigned long op, ...)
{
    if (op == BLKFLSBUF)
        return 0;
    va_list ap;
    va_start(ap, op);
    void *arg = va_arg(ap, void *);
    va_end(ap);
    if (op == MEMGETINFO) {
        *(struct mtd_info_user *)arg = (struct mtd_info_user){.type = MTD_NANDFLASH,
                                                              .size = META + ERASE,
                                                              .erasesize = ERASE,
                                                              .writesize = 2048};
        return 0;
    }
    if (op == MEMREAD) {
        struct mtd_read_req *q = arg;
        unsigned char *ptr = (void *)(uintptr_t)q->usr_data;
        assert(pread(fd, ptr, q->len, q->start) == (ssize_t)q->len);
        if (getenv("FLIP") && q->start == 0)
            ptr[0] ^= 1;
        if (getenv("ECC") && index_of[fd] == 3) {
            errno = EBADMSG;
            return -1;
        }
        return 0;
    }
    if (op == MEMGETBADBLOCK)
        return getenv("BAD") && *(int64_t *)arg == ERASE;
    if (op == MEMERASE) {
        struct erase_info_user *e = arg;
        assert(e->start % ERASE == 0 && e->length == ERASE);
        unsigned char buf[ERASE];
        memset(buf, 255, ERASE);
        assert(pwrite(fd, buf, ERASE, e->start) == ERASE);
        if (getenv("POWER") && e->start == ERASE)
            _exit(22);
        return 0;
    }
    abort();
}
int __wrap_mkdir(const char *p, mode_t mode) { return 0; }
int __wrap_mount(const char *p, const char *d, const char *t, unsigned long f, const void *x)
{
    printf("mount %s\n", p);
    if (getenv("FAILMOUNT")) {
        errno = EINVAL;
        return -1;
    }
    return 0;
}
int __wrap_umount(const char *p) { return 0; }
int __wrap_lstat(const char *p, struct stat *st)
{
    st->st_mode = S_IFREG | 0755;
    return 0;
}
