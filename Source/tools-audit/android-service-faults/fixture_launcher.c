/* Isolated android:testOnly APK. Same child PID and stdin passed by CoreService.
 * Only the test relay is reachable. This fixture is not a production input. */
#include <limits.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv) {
    char binary[PATH_MAX];
    if (argc < 1 || argc > 40 || strlen(argv[0]) >= sizeof(binary)) return 2;
    strcpy(binary, argv[0]);
    char *base = strrchr(binary, '/');
    if (!base || sizeof(binary) - (size_t)(base - binary) < sizeof("/libfly_fixture_host.so")) return 2;
    strcpy(base, "/libfly_fixture_host.so");
    char *args[44] = { binary };
    int count = 1;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--onion") || !strcmp(argv[i], "--chain")) {
            if (++i >= argc) return 2;
        } else if (!strcmp(argv[i], "--relay")) {
            if (++i >= argc) return 2;
            args[count++] = "--relay";
            args[count++] = "ws://127.0.0.1:37481";
        } else {
            args[count++] = argv[i];
        }
    }
    args[count++] = "--nostr-direct-chat";
    args[count] = NULL;
    execv(binary, args);
    return 126;
}
