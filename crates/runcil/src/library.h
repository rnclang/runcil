/* A scenario as a library. Written by runcil build. */

#ifndef RUNCIL_LIBRARY_VERSION
#define RUNCIL_LIBRARY_VERSION 0

#include <stddef.h>
#include <stdint.h>

/* length bytes. Each can be zero, and no zero is needed after them. */
typedef struct runcil_text {
    const char *bytes;
    size_t length;
} runcil_text;

typedef struct runcil_secret {
    runcil_text name;
    runcil_text value;
} runcil_secret;

typedef struct runcil_request {
    runcil_text arguments;
    const runcil_secret *secrets;
    size_t secret_count;
    const runcil_text *options;
    size_t option_count;
    void (*event)(void *context, runcil_text event);
    void *context;
} runcil_request;

typedef struct runcil_run runcil_run;

typedef struct runcil_library {
    uint32_t version;
    runcil_text (*describe)(void);
    runcil_run *(*create)(const runcil_request *request);
    int32_t (*perform)(runcil_run *run);
    void (*cancel)(runcil_run *run);
    runcil_text (*result)(const runcil_run *run);
    void (*destroy)(runcil_run *run);
} runcil_library;

#endif

const runcil_library *NAME_library(void);
