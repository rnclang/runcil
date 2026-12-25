/* A host of the library `site` (docs/library.md). Without arguments it prints
   the description. With them it runs the scenario: the first argument is the
   argument file, and the others are options. */
#include <stdio.h>
#include <string.h>

#include "site.h"

static runcil_text text(const char *s) {
    runcil_text t = {s, strlen(s)};
    return t;
}

struct seen {
    const runcil_library *site;
    runcil_run *run;
    int events;
    int cancel;
};

static void event(void *context, runcil_text line) {
    struct seen *seen = context;
    seen->events++;
    printf("event %.*s\n", (int)line.length, line.bytes);
    if (seen->cancel) seen->site->cancel(seen->run);
}

int main(int argc, char **argv) {
    const runcil_library *site = site_library();
    if (site->version != RUNCIL_LIBRARY_VERSION) return 9;
    if (argc < 2) {
        runcil_text about = site->describe();
        printf("%.*s\n", (int)about.length, about.bytes);
        return 0;
    }
    struct seen seen = {site, NULL, 0, 0};
    runcil_secret secret = {text("token"), text("s3cret")};
    runcil_text options[8];
    size_t count = 0;
    for (int i = 2; i < argc && count < 8; i++) {
        /* The word of this host for a run that its first event cancels. */
        if (strcmp(argv[i], "cancel") == 0) {
            seen.cancel = 1;
        } else {
            options[count++] = text(argv[i]);
        }
    }
    runcil_request request = {text(argv[1]), &secret, 1, options, count, event, &seen};
    runcil_run *run = site->create(&request);
    seen.run = run;
    int status = site->perform(run);
    runcil_text result = site->result(run);
    printf("result %.*s\n", (int)result.length, result.bytes);
    site->destroy(run);
    printf("events %d\n", seen.events);
    return status;
}
