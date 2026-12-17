/* Olo owns the channel and callback for the lifetime of a single engine.
 * Run and close on the thread that opened it. None of the borrowed bytes
 * or descriptors in a callback survive its return. */
#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct OloEngine OloEngine;
typedef int (*OloEvent)(void* context, const char* bytes, size_t length, const int* files, size_t count);

typedef struct {
    uint32_t size;
    int command_fd;
    const char* bin;
    const char* profile;
    const char* language;
    uint8_t dark;
    uint8_t private_session;
    uint8_t spelling;
    const uint64_t* modifiers;
    size_t modifier_count;
    uint32_t memory_limit_mib;
    OloEvent event;
    void* context;
} OloLaunch;

typedef struct {
    uint32_t size;
    uint32_t version;
    const char* revision;
    const char* hub_sha256;
    uint64_t features;
    OloEngine* (*open)(const OloLaunch*);
    int (*run)(OloEngine*);
    void (*close)(OloEngine*);
} OloApi;

const OloApi* olo_browser_engine_v1(void);

#ifdef __cplusplus
}
#endif
