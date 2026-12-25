#ifndef ECHO_INSIGHTS_H
#define ECHO_INSIGHTS_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* One writer per recorder. Serialize calls, including delayed GPU results.
 * All timestamps are nanoseconds on one calibrated monotonic clock.
 * Pass live handles from insights_create and destroy exactly once.
 * Names/paths are borrowed NUL-terminated UTF-8, copied before return.
 * False signals invalid input, eviction, frozen capture or write failure.
 * Marker hooks run synchronously and must neither reenter nor throw.
 * Only change the hook outside pass scopes. Finish all scopes before destroy.
 * On end the name is NULL. Keep user and callback valid until unregistered. */
typedef struct EchoInsights EchoInsights;
typedef void (*InsightsMarkerHook)(void *user, bool begin, uint64_t pass, const char *name);
EchoInsights *insights_create(size_t frames);
void insights_destroy(EchoInsights *);
bool insights_set_marker_hook(EchoInsights *, InsightsMarkerHook hook, void *user);
bool insights_frame_begin(EchoInsights *, uint64_t frame, uint64_t time);
bool insights_frame_end(EchoInsights *, uint64_t time);
bool insights_pass_begin(EchoInsights *, uint64_t pass, const char *name, uint64_t time);
bool insights_pass_end(EchoInsights *, uint64_t time);
bool insights_submit(EchoInsights *, uint64_t submit, uint64_t start, uint64_t end);
bool insights_gpu_zone(EchoInsights *, uint64_t frame, const char *queue, uint64_t pass, const char *name, uint64_t submit, uint64_t start, uint64_t end);
bool insights_counter(EchoInsights *, const char *name, const char *unit, uint64_t time, double value);
bool insights_checkpoint(EchoInsights *, const char *name, uint64_t time);
bool insights_resource(EchoInsights *, uint64_t id, uint64_t bytes, bool created, uint64_t time);
bool insights_arm(EchoInsights *, uint64_t budget, size_t post_frames);
bool insights_trigger(EchoInsights *, size_t post_frames);
bool insights_frozen(EchoInsights *);
bool insights_resume(EchoInsights *);
bool insights_save(EchoInsights *, const char *path);
#ifdef __cplusplus
}
#endif
#endif
