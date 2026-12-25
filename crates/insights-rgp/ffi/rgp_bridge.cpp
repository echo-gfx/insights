#include "rgp_bridge.hpp"

#include <cstdio>
#include <cstring>
#include <exception>
#include <string>
#include <vector>

#include "amdrdf.h"

namespace {

void write_error(char* err_buf, size_t err_buf_len, const char* msg) {
    if (!err_buf || err_buf_len == 0) {
        return;
    }
    if (!msg) {
        err_buf[0] = '\0';
        return;
    }
    std::snprintf(err_buf, err_buf_len, "%s", msg);
}

}  // namespace

extern "C" int32_t insights_rgp_read_chunks(
    const char* path,
    InsightsRgpChunkCallback cb,
    void* ctx,
    char* err_buf,
    size_t err_buf_len
) {
    if (!path || !cb) {
        write_error(err_buf, err_buf_len, "invalid null path or callback");
        return 1;
    }

    try {
        rdf::ChunkFile chunk_file(path);
        auto it = chunk_file.GetIterator();

        while (!it.IsAtEnd()) {
            char raw_id[RDF_IDENTIFIER_SIZE + 1];
            std::memset(raw_id, 0, sizeof(raw_id));
            it.GetChunkIdentifier(raw_id);

            const int chunk_index = it.GetChunkIndex();
            const uint32_t version = chunk_file.GetChunkVersion(raw_id, chunk_index);
            const std::int64_t header_size = chunk_file.GetChunkHeaderSize(raw_id, chunk_index);
            const std::int64_t payload_size = chunk_file.GetChunkDataSize(raw_id, chunk_index);
            constexpr uint64_t kMaxChunkBytes = 256ULL * 1024ULL * 1024ULL;
            if (header_size < 0 || payload_size < 0
                || static_cast<uint64_t>(header_size) > kMaxChunkBytes
                || static_cast<uint64_t>(payload_size) > kMaxChunkBytes
                || static_cast<uint64_t>(header_size) > SIZE_MAX
                || static_cast<uint64_t>(payload_size) > SIZE_MAX) {
                write_error(err_buf, err_buf_len, "RDF chunk size is negative or exceeds limit");
                return 2;
            }

            std::vector<uint8_t> header_buf;
            if (header_size > 0) {
                header_buf.resize(static_cast<size_t>(header_size));
                chunk_file.ReadChunkHeaderToBuffer(raw_id, chunk_index, header_buf.data());
            }

            std::vector<uint8_t> payload_buf;
            if (payload_size > 0) {
                payload_buf.resize(static_cast<size_t>(payload_size));
                chunk_file.ReadChunkDataToBuffer(raw_id, chunk_index, payload_buf.data());
            }

            cb(
                ctx,
                raw_id,
                static_cast<int64_t>(chunk_index),
                version,
                header_buf.empty() ? nullptr : header_buf.data(),
                header_buf.size(),
                payload_buf.empty() ? nullptr : payload_buf.data(),
                payload_buf.size()
            );

            it.Advance();
        }

        return 0;
    } catch (const rdf::ApiException& e) {
        write_error(err_buf, err_buf_len, e.what());
        return 2;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return 3;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception while reading RDF/RGP file");
        return 4;
    }
}

extern "C" int32_t insights_rgp_write_chunks(
    const char* path,
    const InsightsRgpWriteChunk* chunks,
    size_t chunk_count,
    char* err_buf,
    size_t err_buf_len
) {
    if (!path || (!chunks && chunk_count > 0)) {
        write_error(err_buf, err_buf_len, "invalid null argument");
        return 1;
    }

    try {
        auto stream = rdf::Stream::CreateFile(path);
        rdf::ChunkFileWriter writer(stream);
        for (size_t i = 0; i < chunk_count; ++i) {
            const auto& chunk = chunks[i];
            if (!chunk.identifier) {
                write_error(err_buf, err_buf_len, "chunk identifier must not be null");
                return 2;
            }
            const rdfCompression compression =
                chunk.compressed ? rdfCompressionZstd : rdfCompressionNone;
            writer.WriteChunk(
                chunk.identifier,
                static_cast<std::int64_t>(chunk.header_size),
                chunk.header_data,
                static_cast<std::int64_t>(chunk.payload_size),
                chunk.payload_data,
                compression,
                chunk.version
            );
        }
        writer.Close();
        stream.Close();
        return 0;
    } catch (const rdf::ApiException& e) {
        write_error(err_buf, err_buf_len, e.what());
        return 3;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return 4;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception while writing RDF/RGP file");
        return 5;
    }
}
