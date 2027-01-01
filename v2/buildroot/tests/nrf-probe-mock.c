// Link-time stand-ins for the Lyra GPIO chip and probe-rs executable.
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/gpio.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <unistd.h>

static int line = -1;

int __wrap_open(const char *path, int flags)
{
    assert(!strcmp(path, "/dev/gpiochip0"));
    return openat(AT_FDCWD, "chip", flags);
}

int __wrap_ioctl(int fd, unsigned long op, ...)
{
    va_list ap;
    va_start(ap, op);
    if (op == GPIO_V2_GET_LINE_IOCTL) {
        struct gpio_v2_line_request *r = va_arg(ap, struct gpio_v2_line_request *);
        va_end(ap);
        assert(r->num_lines == 1 && r->offsets[0] == 9);
        assert(r->config.flags == GPIO_V2_LINE_FLAG_OUTPUT);
        assert(r->config.num_attrs == 1 && r->config.attrs[0].mask == 1);
        assert(r->config.attrs[0].attr.id == GPIO_V2_LINE_ATTR_ID_OUTPUT_VALUES);
        assert(r->config.attrs[0].attr.values == 1);
        if (flock(fd, LOCK_EX | LOCK_NB))
            return -1;
        r->fd = line = dup(fd);
        assert(line >= 0);
        dprintf(1, "high\n");
    } else {
        struct gpio_v2_line_values *v = va_arg(ap, struct gpio_v2_line_values *);
        va_end(ap);
        assert(op == GPIO_V2_LINE_SET_VALUES_IOCTL && fd == line);
        assert(v->mask == 1 && v->bits == 0);
        dprintf(1, "low\n");
    }
    return 0;
}

int __wrap_execv(const char *path, char *const argv[])
{
    assert(!strcmp(path, "/usr/bin/probe-rs"));
    if (line >= 0) {
        assert(fcntl(line, F_GETFD) < 0 && errno == EBADF);
        assert(!strcmp(getenv("PROBE_RS_SPEED"), "1000"));
    }
    if (getenv("NO_PROBE")) {
        errno = ENOENT;
        return -1;
    }
    for (int i = 1; argv[i]; ++i)
        dprintf(1, "[%s]", argv[i]);
    dprintf(1, "\n");
    if (getenv("HOLD"))
        pause();
    _exit(getenv("FAIL") ? 42 : 0);
}
