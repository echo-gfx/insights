#ifndef INSIGHTS_TRACY_BRIDGE_HPP
#define INSIGHTS_TRACY_BRIDGE_HPP

#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct InsightsTracySessionMeta {
    const char* capture_name;
    const char* capture_program;
    const char* host_info;
    uint64_t pid;
    int64_t first_time;
    int64_t last_time;
    int32_t trace_version;
    uint64_t capture_time;
} InsightsTracySessionMeta;

// All strings are borrowed from the locked Worker for one callback only.
typedef struct InsightsTracyZone {
    int64_t start_ns;
    int64_t end_ns;
    const char* name;
    const char* function_name;
    const char* file_name;
    uint32_t line;
    uint16_t depth;
    int16_t source_id;
    bool open;
} InsightsTracyZone;

typedef struct InsightsTracyCallbacks {
    void (*on_meta)(void* ctx, const InsightsTracySessionMeta* meta);
    void (*on_segment_begin)(void* ctx);
    void (*on_worker_disconnect)(void* ctx);
    void (*on_snapshot_begin)(void* ctx);
    // A later cutoff requests another pass with the expired prefix removed.
    int64_t (*on_snapshot_complete)(void* ctx, int64_t cutoff_ns);
    bool (*should_stop)(void* ctx);
    void (*on_frame)(void* ctx, uint64_t frame_index, int64_t start_ns, int64_t end_ns);
    void (*on_cpu_thread_begin)(void* ctx, uint64_t tid, const char* name);
    void (*on_cpu_zone)(void* ctx, const InsightsTracyZone* zone, const char* text);
    void (*on_cpu_thread_end)(void* ctx);
    void (*on_gpu_ctx_begin)(void* ctx, uint32_t ctx_index, const char* name, const char* backend);
    void (*on_gpu_zone)(void* ctx, const InsightsTracyZone* zone, int64_t cpu_start_ns, uint64_t cpu_tid);
    void (*on_gpu_ctx_end)(void* ctx);
    void (*on_plot_begin)(void* ctx, const char* name, const char* unit);
    void (*on_plot_sample)(void* ctx, int64_t time_ns, double value);
    void (*on_plot_end)(void* ctx);
} InsightsTracyCallbacks;

int32_t insights_tracy_stream(
    const char* address,
    uint16_t port,
    int64_t memory_limit_bytes,
    uint32_t snapshot_interval_ms,
    const InsightsTracyCallbacks* cb,
    void* ctx,
    char* err_buf,
    size_t err_buf_len
);

int32_t insights_tracy_parse_file(
    const char* path,
    const InsightsTracyCallbacks* cb,
    void* ctx,
    char* err_buf,
    size_t err_buf_len
);

int32_t insights_tracy_write_sample_file(
    const char* path,
    char* err_buf,
    size_t err_buf_len
);

#ifdef __cplusplus
}
#endif

#endif
