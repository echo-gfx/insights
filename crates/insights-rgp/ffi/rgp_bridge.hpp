#ifndef INSIGHTS_RGP_BRIDGE_HPP
#define INSIGHTS_RGP_BRIDGE_HPP

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef void (*InsightsRgpChunkCallback)(
    void* ctx,
    const char* identifier,
    int64_t chunk_index,
    uint32_t version,
    const uint8_t* header_data,
    size_t header_size,
    const uint8_t* payload_data,
    size_t payload_size
);

typedef struct InsightsRgpWriteChunk {
    const char* identifier;
    uint32_t version;
    const uint8_t* header_data;
    size_t header_size;
    const uint8_t* payload_data;
    size_t payload_size;
    int32_t compressed;
} InsightsRgpWriteChunk;

int32_t insights_rgp_read_chunks(
    const char* path,
    InsightsRgpChunkCallback cb,
    void* ctx,
    char* err_buf,
    size_t err_buf_len
);

int32_t insights_rgp_write_chunks(
    const char* path,
    const InsightsRgpWriteChunk* chunks,
    size_t chunk_count,
    char* err_buf,
    size_t err_buf_len
);

#ifdef __cplusplus
}
#endif

#endif
