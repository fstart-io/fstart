// Linux PID 1 on the disposable update ESP. Only Linux sets OsIndications.
// A separate variable survives firmware consuming and clearing the request.
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <unistd.h>

#define EFI "/sys/firmware/efi/efivars/"
#define GLOBAL "-8be4df61-93ca-11d2-aa0d-00e098032b8c"
#define MARKER EFI "FstartProbe-1ddce35c-e915-4e31-b698-62bb844afb84"
#define FILE_CAPSULE 4
#define CONFIRMED EFI "FstartConfirmed-1ddce35c-e915-4e31-b698-62bb844afb84"

static int put(const char *path, uint32_t value)
{
    // efivarfs prefixes the little-endian UINT64 with NV | BS | RT.
    uint32_t data[] = {7, value, 0};
    int fd = open(path, O_WRONLY | O_CREAT, 0600);
    if (fd < 0 || write(fd, data, sizeof(data)) != sizeof(data)) {
        perror(path);
        return -1;
    }
    return close(fd);
}

int main(void)
{
    uint32_t bits[3];
    if (mount("sysfs", "/sys", "sysfs", 0, NULL) ||
        mount("efivarfs", EFI, "efivarfs", 0, NULL)) {
        perror("mount efivarfs");
        goto off;
    }
    if (!access(MARKER, F_OK)) {
        // Leave the trial boot. RO must now see a stable journal, or
        // finish the TPM floor advance after synchronizing both slots.
        if (access(CONFIRMED, F_OK)) {
            if (put(CONFIRMED, 1))
                goto off;
            dprintf(2, "LINUX restarting after trial\n");
            reboot(RB_AUTOBOOT);
            goto off;
        }
        dprintf(2, "LINUX returned after reboot\n");
        goto off;
    }
    int fd = open(EFI "OsIndicationsSupported" GLOBAL, O_RDONLY);
    if (fd < 0 || read(fd, bits, sizeof(bits)) != sizeof(bits) ||
        !(bits[1] & FILE_CAPSULE)) {
        dprintf(2, "Missing file capsule support\n");
        goto off;
    }
    if (put(MARKER, 1) || put(EFI "OsIndications" GLOBAL, FILE_CAPSULE))
        goto off;
    dprintf(2, "LINUX requested file capsule\n");
    reboot(RB_AUTOBOOT);
off:
    reboot(RB_POWER_OFF);
    for (;;)
        pause();
}
