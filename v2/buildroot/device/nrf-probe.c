// Hold the Lyra carrier's SWD switch on for one probe-rs command.
#include <errno.h>
#include <fcntl.h>
#include <linux/gpio.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <unistd.h>

#define GPIO_CHIP "/dev/gpiochip0"
#define PROBE_RS "/usr/bin/probe-rs"

static int enable_swd(void)
{
    // U1 pin 26 (GPIO0_B1) wired to SW1 pad 2. Acquire and drive high
    // atomically. The exclusive request also serializes concurrent callers.
    struct gpio_v2_line_request req = {
        .offsets = { 9 },
        .num_lines = 1,
        .consumer = "nrf-probe",
        .config = {
            .flags = GPIO_V2_LINE_FLAG_OUTPUT,
            .num_attrs = 1,
            .attrs = {{
                .attr = { .id = GPIO_V2_LINE_ATTR_ID_OUTPUT_VALUES, .values = 1 },
                .mask = 1,
            }},
        },
    };
    int chip = open(GPIO_CHIP, O_RDONLY | O_CLOEXEC);
    if (chip < 0) {
        perror("nrf-probe: " GPIO_CHIP);
        return -1;
    }
    int rc = ioctl(chip, GPIO_V2_GET_LINE_IOCTL, &req);
    if (rc < 0)
        perror("nrf-probe: request GPIO0_B1 (line 9)");
    close(chip);
    return rc < 0 ? -1 : req.fd;
}

static _Noreturn void exec_probe(char **args)
{
    execv(PROBE_RS, args);
    perror("nrf-probe: " PROBE_RS);
    _exit(127);
}

static int run_probe(char **args)
{
    // Block termination before raising the line, including the fork window.
    // Only the supervisor owns the GPIO and it waits for probe-rs to stop
    // using SPI before disconnecting SWD.
    sigset_t signals, old;
    const int watched[] = { SIGCHLD, SIGHUP, SIGINT, SIGQUIT, SIGTERM };
    sigemptyset(&signals);
    for (size_t i = 0; i < sizeof(watched) / sizeof(watched[0]); ++i)
        sigaddset(&signals, watched[i]);
    if (sigprocmask(SIG_BLOCK, &signals, &old) < 0) {
        perror("nrf-probe: sigprocmask");
        return 1;
    }
    for (size_t i = 0; i < sizeof(watched) / sizeof(watched[0]); ++i)
        signal(watched[i], SIG_DFL);

    int line = enable_swd();
    if (line < 0)
        return 1;

    int result = 1;
    pid_t pid = fork();
    if (pid == 0) {
        close(line);
        sigprocmask(SIG_SETMASK, &old, NULL);
        exec_probe(args);
    }
    if (pid < 0) {
        perror("nrf-probe: fork");
    } else {
        for (;;) {
            int sig, status;
            int err = sigwait(&signals, &sig);
            if (err == EINTR)
                continue;
            if (err) {
                fprintf(stderr, "nrf-probe: sigwait: %s\n", strerror(err));
                kill(pid, SIGKILL);
                waitpid(pid, NULL, 0);
                break;
            }
            if (sig != SIGCHLD) {
                kill(pid, sig);
                continue;
            }
            // SIGCHLD also reports a stopped or resumed child.
            pid_t done;
            do {
                done = waitpid(pid, &status, WNOHANG);
            } while (done < 0 && errno == EINTR);
            if (done == 0)
                continue;
            if (done < 0)
                perror("nrf-probe: waitpid");
            else
                result = WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
            break;
        }
    }

    // Releasing a GPIO alone need not reset its output latch.
    struct gpio_v2_line_values low = { .mask = 1, .bits = 0 };
    if (ioctl(line, GPIO_V2_LINE_SET_VALUES_IOCTL, &low) < 0) {
        perror("nrf-probe: failed to disable SWD on GPIO0_B1");
        result = 1;
    }
    close(line);
    return result;
}

int main(int argc, char **argv)
{
    if (argc < 2 || !strcmp(argv[1], "--help") || !strcmp(argv[1], "-h")) {
        puts("Usage: nrf-probe COMMAND [probe-rs options]\n"
             "  nrf-probe info [--verbose] [--speed 500]\n"
             "  nrf-probe download --verify --reset /tmp/manager\n"
             "Requires Lyra pin 26 wired to SW1 pad 2 with SW1 removed.");
        return argc < 2 ? 2 : 0;
    }

    argv[0] = PROBE_RS;
    const char *cmd = argv[1];
    if (!strcmp(cmd, "list") || !strcmp(cmd, "chip") || !strcmp(cmd, "help") ||
        !strcmp(cmd, "--version") || !strcmp(cmd, "-V"))
        exec_probe(argv);

    const char *commands[] = {
        "info", "download", "verify", "reset", "erase", "run", "attach",
        "read", "write", "debug", "gdb", "trace", "itm", "benchmark", "profile", NULL
    };
    int i = 0;
    while (commands[i] && strcmp(cmd, commands[i]))
        ++i;
    if (!commands[i]) {
        fprintf(stderr, "nrf-probe: unsupported command '%s'\n", cmd);
        return 2;
    }
    for (i = 2; i < argc && strcmp(argv[i], "--"); ++i) {
        if (!strcmp(argv[i], "-h") || !strcmp(argv[i], "--help"))
            exec_probe((char *[]){ PROBE_RS, "help", argv[1], NULL });
    }

    // Explicit arguments pin the port and protocol. CLI --speed takes
    // precedence over the environment default. Let info detect the chip.
    if (setenv("PROBE_RS_SPEED", "1000", 1) < 0) {
        perror("nrf-probe: speed");
        return 1;
    }
    char *args[argc + 7];
    int n = 0;
    args[n++] = PROBE_RS;
    args[n++] = argv[1];
    args[n++] = "--probe";
    args[n++] = "0:0:/dev/spidev1.1";
    args[n++] = "--protocol";
    args[n++] = "swd";
    if (strcmp(cmd, "info")) {
        args[n++] = "--chip";
        args[n++] = "nRF52840_xxAA";
    }
    memcpy(args + n, argv + 2, (argc - 1) * sizeof(*args));
    return run_probe(args);
}
